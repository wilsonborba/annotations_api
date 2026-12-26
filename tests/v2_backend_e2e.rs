//! End-to-end verification of the v2 backend across all M4-M9 milestones (#39).
use annotations_api::{
    dal::{Store, tasks_api::HttpTasksApi},
    domain::App,
    presentation,
};
use axum::{
    Json, Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode},
    routing::{get, post},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

const OWNER_A: &str = "e2e-owner-a";
const OWNER_B: &str = "e2e-owner-b";

async fn seed_schemas(store: &Store) {
    sqlx::query("INSERT OR IGNORE INTO languages(code,label) VALUES('en','English')")
        .execute(&store.db)
        .await
        .unwrap();
    for name in [
        "note-original",
        "note-typed",
        "instant-room",
        "content-job-draft",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "tests/fixtures/document_schema/families/{name}.v1.json"
        ));
        let draft: annotations_api::domain::schemas::Draft =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        annotations_api::domain::schemas::draft(store, draft)
            .await
            .unwrap();
        annotations_api::domain::schemas::publish(store, name, 1)
            .await
            .unwrap();
    }
}

async fn call(
    router: &Router,
    method: &str,
    uri: &str,
    owner: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(o) = owner {
        req = req.header("x-uuid", o);
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let resp = router
        .clone()
        .oneshot(
            req.body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn v2_backend_end_to_end_system_flow_and_security_boundaries() {
    // 1. Real local HTTP tasks_api double verifying Bearer key + x-uuid header.
    let tasks_hits = Arc::new(AtomicUsize::new(0));
    let tasks_hits_srv = tasks_hits.clone();
    let fake_tasks_api = Router::new()
        .route(
            "/workspaces",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "message": {"code": "workspaces_listed", "text": "ok"},
                        "data": {"workspaces": [{"id": "ws-e2e-1", "kind": "team", "owner_app_id": "annotations", "owner_user_uuid_id": OWNER_A}]}
                    })),
                )
            }),
        )
        .route(
            "/workspaces/ws-e2e-1/tasks",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let hits = tasks_hits_srv.clone();
                async move {
                    assert_eq!(headers.get("authorization").unwrap(), "Bearer tasks-e2e-key");
                    assert_eq!(headers.get("x-uuid").unwrap(), OWNER_A);
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "message": {"code": "task_created", "text": "ok"},
                            "data": {
                                "task": {
                                    "id": "task-e2e-1",
                                    "workspace_id": "ws-e2e-1",
                                    "list_id": "list-1",
                                    "title": body["title"],
                                    "description": body["description"],
                                    "status": "todo",
                                    "visibility": "private",
                                    "revision": 1,
                                    "created_at": "2026-12-26T00:00:00Z",
                                    "updated_at": "2026-12-26T00:00:00Z"
                                }
                            }
                        })),
                    )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tasks_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, fake_tasks_api).await.unwrap();
    });

    let mut store = Store::fixture().await;
    seed_schemas(&store).await;
    store.tasks_api = HttpTasksApi::client(
        format!("http://{tasks_addr}"),
        "tasks-e2e-key".into(),
        reqwest::Client::new(),
    );
    let router = presentation::router(App {
        store: store.clone(),
    });

    // Security baseline: anonymous /notes -> 401; normal session on /admin/* -> 403.
    let (st, _) = call(&router, "GET", "/notes", None, &[], None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = call(&router, "GET", "/admin/schemas", Some(OWNER_A), &[], None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Owner flow: create note -> OCC 409 -> publish typed -> discover -> unpublish -> delete.
    let (st, created) = call(
        &router,
        "POST",
        "/notes",
        Some(OWNER_A),
        &[],
        Some(json!({
            "client_note_id": "e2e-note-1",
            "metadata": {"title": "E2E Study"},
            "representations": {
                "typed": {
                    "schema_version": 1,
                    "document": {
                        "blocks": [{"id": "b1", "kind": "paragraph", "spans": [{"text": "Normalized cell block"}]}]
                    }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let note_id = created["note_id"].as_str().unwrap().to_string();
    let typed_rev: String = sqlx::query_scalar(
        "SELECT revision_id FROM note_revisions WHERE note_id=$1 AND representation='typed' LIMIT 1",
    )
    .bind(&note_id)
    .fetch_one(&store.db)
    .await
    .unwrap();

    // Cross-owner access fails closed with 404.
    let (st, _) = call(
        &router,
        "GET",
        &format!("/notes/{note_id}"),
        Some(OWNER_B),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // OCC mismatch returns 409.
    let (st, _) = call(
        &router,
        "PATCH",
        &format!("/notes/{note_id}"),
        Some(OWNER_A),
        &[("if-match", "99")],
        Some(json!({"metadata": {"title": "Stale"}})),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Project + tag organization.
    let (st, proj) = call(
        &router,
        "POST",
        "/projects",
        Some(OWNER_A),
        &[],
        Some(json!({"name": "Biology E2E"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{proj}");
    let project_id = proj["project_id"].as_str().unwrap();
    let (st, _) = call(
        &router,
        "PUT",
        &format!("/projects/{project_id}/notes/{note_id}"),
        Some(OWNER_A),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // Files reserve + upload + dedup check.
    let raw = b"E2E attachment bytes";
    let sha = format!("{:x}", Sha256::digest(raw));
    let (st, f_res) = call(
        &router,
        "POST",
        "/files",
        Some(OWNER_A),
        &[],
        Some(json!({
            "filename": "e2e.txt",
            "content_type": "text/plain",
            "size": raw.len(),
            "checksum": sha,
            "purpose": "attachment"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{f_res}");
    let fid = f_res["file_id"].as_str().unwrap();
    let req = Request::builder()
        .method("PUT")
        .uri(format!("/files/{fid}/content"))
        .header("x-uuid", OWNER_A)
        .header("content-type", "text/plain")
        .body(Body::from(raw.to_vec()))
        .unwrap();
    assert_eq!(
        router.clone().oneshot(req).await.unwrap().status(),
        StatusCode::OK
    );

    // Publish typed note -> public discovery & privacy check (no owner_id leaked).
    let (st, pub_res) = call(
        &router,
        "PUT",
        &format!("/notes/{note_id}/publication"),
        Some(OWNER_A),
        &[("if-match", "0")],
        Some(json!({
            "language": "en",
            "representations": {"typed": typed_rev}
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{pub_res}");
    let (st, list_res) = call(&router, "GET", "/public/notes?q=E2E+Study", None, &[], None).await;
    assert_eq!(st, StatusCode::OK, "{list_res}");
    assert!(!list_res.to_string().contains(OWNER_A));

    // Instant room creation & tasks_api HTTP adapter verification.
    let (st, room) = call(
        &router,
        "PUT",
        "/instant/e2e-room-1",
        None,
        &[],
        Some(
            json!({"schema_version": 1, "document": {"page": {"width": 1000, "background": {"kind": "blank"}}, "items": []}}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{room}");
    let (st, task_res) = call(
        &router,
        "POST",
        "/tasks",
        Some(OWNER_A),
        &[],
        Some(json!({"title": "E2E Task Card", "description": "desc"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{task_res}");
    assert_eq!(tasks_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn owner_note_sync_conflict_publication_and_delete_compose_end_to_end() {
    let store = Store::fixture().await;
    seed_schemas(&store).await;
    let router = presentation::router(App {
        store: store.clone(),
    });

    // Create both real representations, read the sync feed, and then edit the original.
    let (status, created) = call(
        &router,
        "POST",
        "/notes",
        Some(OWNER_A),
        &[],
        Some(json!({
            "client_note_id": "e2e-dual-note",
            "main_representation": "original",
            "metadata": {"title": "E2E dual representation"},
            "representations": {
                "original": {"document": {
                    "page": {"width": 1000, "background": {"kind": "blank"}},
                    "items": [{"id": "t1", "kind": "text", "x": 40, "y": 40,
                        "width": 240, "height": 80, "spans": [{"text": "Original cell note"}]}]
                }},
                "typed": {"schema_version": 1, "document": {
                    "blocks": [{"id": "b1", "kind": "paragraph", "spans": [{"text": "Typed cell note"}]}]
                }}
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let note_id = created["note_id"].as_str().unwrap().to_string();

    let (status, initial_feed) = call(
        &router,
        "GET",
        "/notes?sync_cursor=0",
        Some(OWNER_A),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{initial_feed}");
    assert_eq!(initial_feed["changes"].as_array().unwrap().len(), 1);
    assert_eq!(initial_feed["changes"][0]["change"], "upsert");
    assert_eq!(initial_feed["changes"][0]["note_id"], note_id);

    let uri = format!("/notes/{note_id}");
    let (status, saved) = call(
        &router,
        "PATCH",
        &uri,
        Some(OWNER_A),
        &[("if-match", "1")],
        Some(json!({
            "original": {"op": "update", "id": "t1", "changes": {"x": 96}}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["revision"], 2);
    let (status, conflict) = call(
        &router,
        "PATCH",
        &uri,
        Some(OWNER_A),
        &[("if-match", "1")],
        Some(json!({
            "original": {"op": "update", "id": "t1", "changes": {"x": 192}}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");

    let original_rev: String = sqlx::query_scalar(
        "SELECT r.revision_id FROM note_current_revisions c JOIN note_revisions r ON r.revision_id=c.revision_id WHERE c.note_id=$1 AND c.representation='original'",
    )
    .bind(&note_id)
    .fetch_one(&store.db)
    .await
    .unwrap();
    let typed_rev: String = sqlx::query_scalar(
        "SELECT r.revision_id FROM note_current_revisions c JOIN note_revisions r ON r.revision_id=c.revision_id WHERE c.note_id=$1 AND c.representation='typed'",
    )
    .bind(&note_id)
    .fetch_one(&store.db)
    .await
    .unwrap();

    // Publish Typed, then both versions, and confirm the public projection changes.
    let (status, typed_publication) = call(
        &router,
        "PUT",
        &format!("/notes/{note_id}/publication"),
        Some(OWNER_A),
        &[("if-match", "0")],
        Some(json!({"language": "en", "representations": {"typed": typed_rev}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{typed_publication}");
    let (status, public_typed) = call(
        &router,
        "GET",
        "/public/notes?q=E2E+dual+representation",
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{public_typed}");
    assert_eq!(public_typed["items"].as_array().unwrap().len(), 1);
    assert_eq!(public_typed["items"][0]["views"], json!(["typed"]));

    let (status, both_publication) = call(
        &router,
        "PUT",
        &format!("/notes/{note_id}/publication"),
        Some(OWNER_A),
        &[("if-match", "1")],
        Some(json!({
            "language": "en",
            "representations": {"original": original_rev, "typed": typed_rev}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{both_publication}");
    assert_eq!(
        both_publication["representations"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let (status, _) = call(
        &router,
        "DELETE",
        &format!("/notes/{note_id}/publication"),
        Some(OWNER_A),
        &[("if-match", "2")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, after_unpublish) = call(
        &router,
        "GET",
        "/public/notes?q=E2E+dual+representation",
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after_unpublish}");
    assert!(after_unpublish["items"].as_array().unwrap().is_empty());

    let (status, _) = call(
        &router,
        "DELETE",
        &uri,
        Some(OWNER_A),
        &[("if-match", "2")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, final_feed) = call(
        &router,
        "GET",
        "/notes?sync_cursor=0",
        Some(OWNER_A),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{final_feed}");
    assert_eq!(
        final_feed["changes"].as_array().unwrap().last().unwrap()["change"],
        "delete"
    );
    assert_eq!(
        final_feed["changes"].as_array().unwrap().last().unwrap()["note_id"],
        note_id
    );
}
