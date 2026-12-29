//! Integration tests for `tasks_api` CRUD, per-owner workspace isolation,
//! `cortex-t0` semantic task extraction into synchronized drafts, and capability gates.
use annotations_api::{
    core::{Settings, logs::Redactor},
    dal::{Store, cortex::HttpCortex, tasks_api::HttpTasksApi},
    domain::App,
    presentation,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path as AxumPath, Query as AxumQuery, State as AxumState},
    http::{HeaderMap, Request, StatusCode},
    routing::{delete, get, post},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tower::ServiceExt;

const USER_A: &str = "11111111-1111-4111-8111-111111111111";
const USER_B: &str = "22222222-2222-4222-8222-222222222222";
const TEST_TASKS_APP_KEY: &str = "tasks-app-key-secret-fixture";

#[derive(Clone)]
struct StoredTask {
    id: String,
    workspace_id: String,
    title: String,
    description: Option<String>,
    due_date: Option<String>,
    status: String,
    revision: i64,
}

#[derive(Default)]
struct MockTasksBackendState {
    seq: AtomicUsize,
    workspaces: Mutex<Vec<Value>>,
    tasks: Mutex<HashMap<String, StoredTask>>,
    drafts: Mutex<HashMap<String, Value>>,
    seen_auth_headers: Mutex<Vec<(Option<String>, Option<String>)>>,
}

fn check_service_auth(
    headers: &HeaderMap,
    state: &MockTasksBackendState,
) -> Result<String, StatusCode> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let x_uuid = headers
        .get("x-uuid")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    state
        .seen_auth_headers
        .lock()
        .unwrap()
        .push((auth.clone(), x_uuid.clone()));
    if auth.as_deref() != Some(&format!("Bearer {TEST_TASKS_APP_KEY}")) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    x_uuid.ok_or(StatusCode::UNAUTHORIZED)
}

fn envelope(code: &str, text: &str, data: Value) -> Value {
    json!({
        "message": { "code": code, "text": text },
        "data": data
    })
}

fn mock_tasks_router(state: Arc<MockTasksBackendState>) -> Router {
    Router::new()
        .route(
            "/workspaces",
            get(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>, headers: HeaderMap| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let list = st.workspaces.lock().unwrap().clone();
                    (
                        StatusCode::OK,
                        Json(envelope("workspaces_listed", "ok", json!({ "workspaces": list }))),
                    )
                },
            )
            .post(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let owner = match check_service_auth(&headers, &st) {
                        Ok(o) => o,
                        Err(code) => return (code, Json(envelope("unauthorized", "bad auth", Value::Null))),
                    };
                    let n = st.seq.fetch_add(1, Ordering::SeqCst) + 1;
                    let ws = json!({
                        "id": format!("ws-{n}"),
                        "slug": format!("annotations-{owner}"),
                        "name": body["name"].as_str().unwrap_or("Annotations"),
                        "kind": body["kind"].as_str().unwrap_or("team"),
                        "owner_app_id": "annotations",
                        "owner_user_uuid_id": owner
                    });
                    st.workspaces.lock().unwrap().push(ws.clone());
                    (
                        StatusCode::CREATED,
                        Json(envelope("workspace_created", "ok", json!({ "workspace": ws }))),
                    )
                },
            ),
        )
        .route(
            "/workspaces/{ws_id}/tasks",
            get(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(ws_id): AxumPath<String>,
                 AxumQuery(q): AxumQuery<HashMap<String, String>>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let status_filter = q.get("status").cloned();
                    let items: Vec<Value> = st
                        .tasks
                        .lock()
                        .unwrap()
                        .values()
                        .filter(|t| {
                            t.workspace_id == ws_id
                                && status_filter
                                    .as_deref()
                                    .is_none_or(|s| t.status == s)
                        })
                        .map(|t| {
                            json!({
                                "id": t.id,
                                "workspace_id": t.workspace_id,
                                "title": t.title,
                                "due_date": t.due_date,
                                "status": t.status,
                                "visibility": "private",
                                "revision": t.revision,
                                "created_at": "2026-12-26T00:00:00Z",
                                "updated_at": "2026-12-26T00:00:00Z"
                            })
                        })
                        .collect();
                    (
                        StatusCode::OK,
                        Json(envelope(
                            "tasks_listed",
                            "ok",
                            json!({ "items": items, "next_cursor": null, "has_more": false }),
                        )),
                    )
                },
            )
            .post(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(ws_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let n = st.seq.fetch_add(1, Ordering::SeqCst) + 1;
                    let id = format!("task-{n}");
                    let task = StoredTask {
                        id: id.clone(),
                        workspace_id: ws_id.clone(),
                        title: body["title"].as_str().unwrap().to_owned(),
                        description: body["description"].as_str().map(str::to_owned),
                        due_date: body["due_date"].as_str().map(str::to_owned),
                        status: body["status"].as_str().unwrap_or("todo").to_owned(),
                        revision: 1,
                    };
                    let out = json!({
                        "id": task.id,
                        "workspace_id": task.workspace_id,
                        "title": task.title,
                        "description": task.description,
                        "due_date": task.due_date,
                        "status": task.status,
                        "visibility": "private",
                        "revision": task.revision,
                        "created_at": "2026-12-26T00:00:00Z",
                        "updated_at": "2026-12-26T00:00:00Z"
                    });
                    st.tasks.lock().unwrap().insert(id, task);
                    (
                        StatusCode::CREATED,
                        Json(envelope("task_created", "ok", json!({ "task": out }))),
                    )
                },
            ),
        )
        .route(
            "/tasks/{task_id}",
            get(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(task_id): AxumPath<String>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let guard = st.tasks.lock().unwrap();
                    let Some(t) = guard.get(&task_id) else {
                        return (StatusCode::NOT_FOUND, Json(envelope("not_found", "missing", Value::Null)));
                    };
                    (
                        StatusCode::OK,
                        Json(envelope(
                            "task_retrieved",
                            "ok",
                            json!({
                                "task": {
                                    "id": t.id,
                                    "workspace_id": t.workspace_id,
                                    "title": t.title,
                                    "description": t.description,
                                    "due_date": t.due_date,
                                    "status": t.status,
                                    "visibility": "private",
                                    "revision": t.revision,
                                    "created_at": "2026-12-26T00:00:00Z",
                                    "updated_at": "2026-12-26T00:00:00Z"
                                }
                            }),
                        )),
                    )
                },
            )
            .patch(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(task_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let mut guard = st.tasks.lock().unwrap();
                    let Some(t) = guard.get_mut(&task_id) else {
                        return (StatusCode::NOT_FOUND, Json(envelope("not_found", "missing", Value::Null)));
                    };
                    if let Some(title) = body["title"].as_str() {
                        t.title = title.to_owned();
                    }
                    if body.get("description").is_some() {
                        t.description = body["description"].as_str().map(str::to_owned);
                    }
                    if body.get("due_date").is_some() {
                        t.due_date = body["due_date"].as_str().map(str::to_owned);
                    }
                    if let Some(status) = body["status"].as_str() {
                        t.status = status.to_owned();
                    }
                    t.revision += 1;
                    (
                        StatusCode::OK,
                        Json(envelope(
                            "task_updated",
                            "ok",
                            json!({
                                "task": {
                                    "id": t.id,
                                    "workspace_id": t.workspace_id,
                                    "title": t.title,
                                    "description": t.description,
                                    "due_date": t.due_date,
                                    "status": t.status,
                                    "visibility": "private",
                                    "revision": t.revision,
                                    "created_at": "2026-12-26T00:00:00Z",
                                    "updated_at": "2026-12-26T00:00:00Z"
                                }
                            }),
                        )),
                    )
                },
            )
            .delete(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(task_id): AxumPath<String>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    if st.tasks.lock().unwrap().remove(&task_id).is_none() {
                        return (StatusCode::NOT_FOUND, Json(envelope("not_found", "missing", Value::Null)));
                    }
                    (
                        StatusCode::OK,
                        Json(envelope("task_deleted", "ok", json!({ "task_id": task_id }))),
                    )
                },
            ),
        )
        .route(
            "/drafts",
            get(|AxumState(st): AxumState<Arc<MockTasksBackendState>>, headers: HeaderMap| async move {
                let owner = match check_service_auth(&headers, &st) {
                    Ok(o) => o,
                    Err(code) => return (code, Json(envelope("unauthorized", "bad auth", Value::Null))),
                };
                let drafts: Vec<Value> = st
                    .drafts
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|d| d["user_uuid_id"] == owner)
                    .cloned()
                    .collect();
                (
                    StatusCode::OK,
                    Json(envelope("drafts_listed", "ok", json!({ "drafts": drafts }))),
                )
            })
            .post(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let owner = match check_service_auth(&headers, &st) {
                        Ok(o) => o,
                        Err(code) => return (code, Json(envelope("unauthorized", "bad auth", Value::Null))),
                    };
                    let n = st.seq.fetch_add(1, Ordering::SeqCst) + 1;
                    let draft_id = format!("draft-{n}");
                    let draft = json!({
                        "id": draft_id,
                        "owner_app_id": "annotations",
                        "user_uuid_id": owner,
                        "source_note_id": body["source_note_id"],
                        "status": "pending_review",
                        "draft_kind": body["draft_kind"],
                        "model_id": body["model_id"],
                        "source_excerpt": body["source_excerpt"],
                        "items": body["items"]
                    });
                    st.drafts
                        .lock()
                        .unwrap()
                        .insert(draft_id.clone(), draft.clone());
                    (
                        StatusCode::CREATED,
                        Json(envelope("draft_created", "ok", json!({ "draft": draft }))),
                    )
                },
            ),
        )
        .route(
            "/drafts/{draft_id}",
            get(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(draft_id): AxumPath<String>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let Some(d) = st.drafts.lock().unwrap().get(&draft_id).cloned() else {
                        return (StatusCode::NOT_FOUND, Json(envelope("not_found", "missing", Value::Null)));
                    };
                    (StatusCode::OK, Json(envelope("draft_retrieved", "ok", json!({ "draft": d }))))
                },
            )
            .patch(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(draft_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let mut guard = st.drafts.lock().unwrap();
                    let Some(d) = guard.get_mut(&draft_id) else {
                        return (StatusCode::NOT_FOUND, Json(envelope("not_found", "missing", Value::Null)));
                    };
                    if let Some(items) = body.get("items") {
                        d["items"] = items.clone();
                    }
                    (StatusCode::OK, Json(envelope("draft_updated", "ok", json!({ "draft": d.clone() }))))
                },
            ),
        )
        .route(
            "/drafts/{draft_id}/apply",
            post(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(draft_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let ws_id = body["workspace_id"].as_str().unwrap_or("").to_owned();
                    let mut guard = st.drafts.lock().unwrap();
                    let Some(d) = guard.get_mut(&draft_id) else {
                        return (StatusCode::NOT_FOUND, Json(envelope("not_found", "missing", Value::Null)));
                    };
                    d["status"] = json!("applied");
                    (
                        StatusCode::OK,
                        Json(envelope(
                            "draft_applied",
                            "ok",
                            json!({
                                "draft": d.clone(),
                                "workspace_id": ws_id,
                                "created_tasks": []
                            }),
                        )),
                    )
                },
            ),
        )
        .route(
            "/drafts/{draft_id}/discard",
            post(
                |AxumState(st): AxumState<Arc<MockTasksBackendState>>,
                 headers: HeaderMap,
                 AxumPath(draft_id): AxumPath<String>| async move {
                    if let Err(code) = check_service_auth(&headers, &st) {
                        return (code, Json(envelope("unauthorized", "bad auth", Value::Null)));
                    }
                    let mut guard = st.drafts.lock().unwrap();
                    let Some(d) = guard.get_mut(&draft_id) else {
                        return (StatusCode::NOT_FOUND, Json(envelope("not_found", "missing", Value::Null)));
                    };
                    d["status"] = json!("discarded");
                    (StatusCode::OK, Json(envelope("draft_discarded", "ok", json!({ "draft": d.clone() }))))
                },
            ),
        )
        .with_state(state)
}

#[derive(Default)]
struct MockCortexState {
    requests: Mutex<Vec<Value>>,
    chats_calls: AtomicUsize,
}

fn mock_cortex_router(state: Arc<MockCortexState>) -> Router {
    Router::new()
        .route(
            "/chats",
            post(
                |AxumState(st): AxumState<Arc<MockCortexState>>, Json(body): Json<Value>| async move {
                    st.chats_calls.fetch_add(1, Ordering::SeqCst);
                    st.requests.lock().unwrap().push(body.clone());
                    let prompt = body["text"].as_str().unwrap_or("");
                    let json_reply = if prompt.contains("Buy milk and email Sam") {
                        json!({
                            "items": [
                                {"title": "Buy milk", "description": null, "suggested_start_date": null, "suggested_due_date": "2027-02-01"},
                                {"title": "Email Sam", "description": null, "suggested_start_date": null, "suggested_due_date": "2027-02-01"}
                            ]
                        })
                    } else {
                        json!({
                            "items": [
                                {
                                    "title": "Prepare quarterly tax audit",
                                    "description": "Collect invoices and verify vendor totals before submission.",
                                    "suggested_start_date": "2027-02-03",
                                    "suggested_due_date": "2027-02-10"
                                }
                            ]
                        })
                    };
                    let sid = "019b07da-4870-7000-8000-000000000011";
                    let oid = "019b07da-4870-7000-8000-000000000012";
                    let sse = format!(
                        "event: stage\ndata: {{\"data\":{{\"stage\":\"accept\",\"status\":\"started\",\"session_id\":\"{sid}\",\"output_id\":\"{oid}\"}}}}\n\n\
                         event: token\ndata: {{\"data\":{{\"text\":{}}}}}\n\n\
                         event: done\ndata: {{\"data\":{{}}}}\n\n",
                        serde_json::to_string(&json_reply.to_string()).unwrap()
                    );
                    (
                        StatusCode::OK,
                        [("content-type", "text/event-stream")],
                        sse,
                    )
                },
            ),
        )
        .route(
            "/temporary/chats/{sid}",
            delete(|| async { StatusCode::NO_CONTENT }),
        )
        .with_state(state)
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    owner: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(o) = owner {
        builder = builder.header("x-uuid", o);
    }
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, parsed)
}

#[tokio::test]
async fn tasks_api_crud_isolation_secret_redaction_and_zero_plane_table_usage() {
    let tasks_state = Arc::new(MockTasksBackendState::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_router = mock_tasks_router(tasks_state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, mock_router).await.unwrap() });

    let mut store = Store::fixture().await;
    store.tasks_api = HttpTasksApi::client(
        format!("http://{addr}"),
        TEST_TASKS_APP_KEY.into(),
        store.http.clone(),
    );
    let router = presentation::router(App {
        store: store.clone(),
    });

    // User A creates task (status "open" maps cleanly to canonical "todo")
    let (st, created) = call(
        &router,
        "POST",
        "/tasks",
        Some(USER_A),
        Some(json!({
            "title": "Draft syllabus",
            "description": "Outline week 1",
            "due_date": "2027-02-01",
            "status": "open"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let task_id = created["task_id"].as_str().unwrap().to_owned();
    assert_eq!(created["status"], "todo");
    assert_eq!(created["title"], "Draft syllabus");

    // Verify zero owner_plane_containers rows touched
    let plane_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM owner_plane_containers")
        .fetch_one(&store.db)
        .await
        .unwrap();
    assert_eq!(plane_rows, 0);

    // Verify bearer key + x-uuid sent to tasks_api
    let auths = tasks_state.seen_auth_headers.lock().unwrap().clone();
    assert!(auths.iter().all(|(a, u)| {
        a.as_deref() == Some(&format!("Bearer {TEST_TASKS_APP_KEY}"))
            && u.as_deref() == Some(USER_A)
    }));

    // Verify log redactor strips TASKS_API_APP_KEY
    let mut settings = Settings::load();
    settings.tasks_api_app_key = TEST_TASKS_APP_KEY.into();
    let redactor = Redactor::new(&settings);
    let cleaned = redactor.clean(&format!("Authorization: Bearer {TEST_TASKS_APP_KEY}"));
    assert!(!cleaned.contains(TEST_TASKS_APP_KEY));
    assert!(cleaned.contains("[redacted]"));
    assert_eq!(
        redactor.clean(&format!("TASKS_API_APP_KEY={TEST_TASKS_APP_KEY}")),
        "TASKS_API_APP_KEY=[redacted]"
    );

    // User B cannot see or mutate User A's task
    let (st, list_b) = call(&router, "GET", "/tasks", Some(USER_B), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(list_b["items"].as_array().unwrap().is_empty());

    let (st, _) = call(
        &router,
        "GET",
        &format!("/tasks/{task_id}"),
        Some(USER_B),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // User A updates task status across 5 canonical statuses + deletes
    for status in ["idea", "in_progress", "completed", "cancelled", "todo"] {
        let (st, updated) = call(
            &router,
            "PATCH",
            &format!("/tasks/{task_id}"),
            Some(USER_A),
            Some(json!({ "status": status })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{updated}");
        assert_eq!(updated["status"], status);
    }

    let (st, _) = call(
        &router,
        "DELETE",
        &format!("/tasks/{task_id}"),
        Some(USER_A),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    server.abort();
}

#[tokio::test]
async fn cortex_t0_semantic_extraction_capability_gate_and_draft_sync_lifecycle() {
    let tasks_state = Arc::new(MockTasksBackendState::default());
    let t_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let t_addr = t_listener.local_addr().unwrap();
    let mock_tasks = mock_tasks_router(tasks_state.clone());
    let t_server = tokio::spawn(async move { axum::serve(t_listener, mock_tasks).await.unwrap() });

    let cortex_state = Arc::new(MockCortexState::default());
    let c_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let c_addr = c_listener.local_addr().unwrap();
    let mock_cortex = mock_cortex_router(cortex_state.clone());
    let c_server = tokio::spawn(async move { axum::serve(c_listener, mock_cortex).await.unwrap() });

    let mut store = Store::fixture().await;
    store.tasks_api = HttpTasksApi::client(
        format!("http://{t_addr}"),
        TEST_TASKS_APP_KEY.into(),
        store.http.clone(),
    );
    store.cortex = HttpCortex::client(format!("http://{c_addr}"), store.http.clone());
    let router = presentation::router(App {
        store: store.clone(),
    });

    // 0. Unauthenticated requests return canonical Rule 28 Option 2 error envelopes
    let (st, unauth) = call(&router, "GET", "/tasks/drafts", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{unauth}");
    assert_eq!(unauth["message"]["code"], "identity_required");
    assert!(
        unauth["message"]["text"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(unauth["data"], Value::Null);

    // 1. Capability gate blocks complex modes (milestone / workspace) with 403 before Cortex call
    for blocked_kind in ["milestone", "workspace"] {
        let (st, err) = call(
            &router,
            "POST",
            "/tasks/ai-extract",
            Some(USER_A),
            Some(json!({
                "selection_text": "Create quarterly roadmap",
                "draft_kind": blocked_kind
            })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{err}");
        assert_eq!(err["message"]["code"], "complex_draft_generation_disabled");
        assert!(
            err["message"]["text"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
        assert_eq!(err["data"], Value::Null);
    }
    assert_eq!(cortex_state.chats_calls.load(Ordering::SeqCst), 0);

    // 2. Single line split into 2 simple tasks using explicit model "cortex-t0"
    let (st, split_resp) = call(
        &router,
        "POST",
        "/tasks/ai-extract",
        Some(USER_A),
        Some(json!({
            "selection_text": "Buy milk and email Sam by 2027-02-01",
            "source_note_id": "note-alpha"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{split_resp}");
    assert_eq!(split_resp["message"]["code"], "draft_created");
    assert_eq!(split_resp["message"]["text"], "AI task draft created.");
    let draft1 = &split_resp["data"]["draft"];
    assert_eq!(draft1["model_id"], "cortex-t0");
    assert_eq!(draft1["source_note_id"], "note-alpha");
    assert_eq!(draft1["items"].as_array().unwrap().len(), 2);
    assert_eq!(draft1["items"][0]["title"], "Buy milk");
    assert_eq!(draft1["items"][1]["title"], "Email Sam");
    let draft1_id = draft1["id"].as_str().unwrap().to_owned();

    // 3. Multi-sentence block merged into 1 simple task with description and start/due dates
    let (st, merge_resp) = call(
        &router,
        "POST",
        "/tasks/ai-extract",
        Some(USER_A),
        Some(json!({
            "selection_text": "We need to finish the quarterly tax audit. Make sure to collect invoices and verify vendor totals before submission between Feb 3 and Feb 10."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{merge_resp}");
    assert_eq!(merge_resp["message"]["code"], "draft_created");
    assert_eq!(merge_resp["message"]["text"], "AI task draft created.");
    let draft2 = &merge_resp["data"]["draft"];
    assert_eq!(draft2["items"].as_array().unwrap().len(), 1);
    assert_eq!(draft2["items"][0]["title"], "Prepare quarterly tax audit");
    assert_eq!(draft2["items"][0]["suggested_start_date"], "2027-02-03");
    assert_eq!(draft2["items"][0]["suggested_due_date"], "2027-02-10");
    let draft2_id = draft2["id"].as_str().unwrap().to_owned();

    // Verify Cortex always received explicit model_id = "cortex-t0"
    let cortex_reqs = cortex_state.requests.lock().unwrap().clone();
    assert_eq!(cortex_reqs.len(), 2);
    assert!(cortex_reqs.iter().all(|r| r["model_id"] == "cortex-t0"));

    // 4. Synchronized draft list, detail, edit, apply, and discard pass-through
    let (st, listed) = call(&router, "GET", "/tasks/drafts", Some(USER_A), None).await;
    assert_eq!(st, StatusCode::OK, "{listed}");
    assert_eq!(listed["message"]["code"], "drafts_listed");
    assert_eq!(listed["message"]["text"], "AI task drafts retrieved.");
    assert_eq!(listed["data"]["drafts"].as_array().unwrap().len(), 2);

    let (st, fetched) = call(
        &router,
        "GET",
        &format!("/tasks/drafts/{draft1_id}"),
        Some(USER_A),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["message"]["code"], "draft_retrieved");
    assert_eq!(fetched["message"]["text"], "AI task draft retrieved.");
    assert_eq!(fetched["data"]["draft"]["id"], draft1_id);

    let (st, missing) = call(
        &router,
        "GET",
        "/tasks/drafts/draft-does-not-exist",
        Some(USER_A),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["message"]["code"], "not_found");
    assert!(
        missing["message"]["text"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(missing["data"], Value::Null);

    let (st, edited) = call(
        &router,
        "PATCH",
        &format!("/tasks/drafts/{draft1_id}"),
        Some(USER_A),
        Some(json!({ "items": [{ "title": "Buy oat milk" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{edited}");
    assert_eq!(edited["message"]["code"], "draft_updated");
    assert_eq!(edited["message"]["text"], "AI task draft updated.");
    assert_eq!(edited["data"]["draft"]["items"][0]["title"], "Buy oat milk");

    let (st, applied) = call(
        &router,
        "POST",
        &format!("/tasks/drafts/{draft1_id}/apply"),
        Some(USER_A),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{applied}");
    assert_eq!(applied["message"]["code"], "draft_applied");
    assert_eq!(applied["message"]["text"], "AI task draft applied.");
    assert_eq!(applied["data"]["draft"]["status"], "applied");
    assert!(
        applied["data"]["workspace_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    let (st, discarded) = call(
        &router,
        "POST",
        &format!("/tasks/drafts/{draft2_id}/discard"),
        Some(USER_A),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{discarded}");
    assert_eq!(discarded["message"]["code"], "draft_discarded");
    assert_eq!(discarded["message"]["text"], "AI task draft discarded.");
    assert_eq!(discarded["data"]["draft"]["status"], "discarded");

    t_server.abort();
    c_server.abort();
}

#[tokio::test]
async fn ensure_owner_workspace_matches_hyphenated_uuid_without_duplicating() {
    let tasks_state = Arc::new(MockTasksBackendState::default());
    let hyphenless = "2117f5d504ce4d75ab516f313b81bdda";
    let hyphenated = "2117f5d5-04ce-4d75-ab51-6f313b81bdda";
    tasks_state.workspaces.lock().unwrap().push(json!({
        "id": "ws-existing-canonical",
        "slug": format!("annotations-{hyphenless}"),
        "name": "Annotations",
        "kind": "team",
        "owner_app_id": "annotations",
        "owner_user_uuid_id": hyphenated
    }));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_router = mock_tasks_router(tasks_state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, mock_router).await.unwrap() });

    let client = HttpTasksApi::client(
        format!("http://{addr}"),
        TEST_TASKS_APP_KEY.into(),
        reqwest::Client::new(),
    );
    let resolved = client
        .ensure_owner_workspace(hyphenless)
        .await
        .expect("should resolve canonical workspace");
    assert_eq!(resolved, "ws-existing-canonical");
    assert_eq!(
        tasks_state.workspaces.lock().unwrap().len(),
        1,
        "must not create duplicate Annotations workspace when UUID hyphenation differs"
    );

    server.abort();
}
