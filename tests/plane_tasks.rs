//! Owner task card routes (`/me/tasks`) against a Plane Slim double enforcing containers.
use annotations_api::{
    core::{Error as CoreError, Result as CoreResult},
    dal::{
        Store,
        plane::{
            BoxFuture, CreateWorkItem, PlaneClient, PlaneState, PlaneWorkItem, PlaneWorkItemPage,
            UpdateWorkItem,
        },
    },
    domain::App,
    presentation,
};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tower::ServiceExt;

const A: &str = "user-a";
const B: &str = "user-b";

struct MockPlane {
    seq: AtomicUsize,
    projects: Mutex<HashMap<String, Vec<PlaneWorkItem>>>,
    identifiers: Mutex<HashSet<String>>,
    fail_update: AtomicBool,
}

impl MockPlane {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            seq: AtomicUsize::new(0),
            projects: Mutex::new(HashMap::new()),
            identifiers: Mutex::new(HashSet::new()),
            fail_update: AtomicBool::new(false),
        })
    }
}

impl PlaneClient for MockPlane {
    fn is_configured(&self) -> bool {
        true
    }
    fn create_project<'a>(
        &'a self,
        _name: &'a str,
        identifier: &'a str,
    ) -> BoxFuture<'a, CoreResult<String>> {
        Box::pin(async move {
            let mut ids = self.identifiers.lock().unwrap();
            if ids.contains(identifier) {
                return Err(CoreError(
                    StatusCode::CONFLICT,
                    "plane_identifier_exists: Plane project identifier already exists".into(),
                ));
            }
            ids.insert(identifier.to_string());
            let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            let pid = format!("proj-{n}");
            self.projects.lock().unwrap().insert(pid.clone(), vec![]);
            Ok(pid)
        })
    }
    fn list_states<'a>(
        &'a self,
        project_id: &'a str,
    ) -> BoxFuture<'a, CoreResult<Vec<PlaneState>>> {
        Box::pin(async move {
            Ok(vec![
                PlaneState {
                    id: format!("{project_id}-open"),
                    group: "unstarted".into(),
                },
                PlaneState {
                    id: format!("{project_id}-done"),
                    group: "completed".into(),
                },
            ])
        })
    }
    fn list_work_items<'a>(
        &'a self,
        project_id: &'a str,
        _cursor: Option<&'a str>,
        _limit: i64,
    ) -> BoxFuture<'a, CoreResult<PlaneWorkItemPage>> {
        Box::pin(async move {
            let projects = self.projects.lock().unwrap();
            let results = projects.get(project_id).cloned().unwrap_or_default();
            Ok(PlaneWorkItemPage {
                results,
                next_cursor: None,
            })
        })
    }
    fn create_work_item<'a>(
        &'a self,
        project_id: &'a str,
        input: &'a CreateWorkItem,
    ) -> BoxFuture<'a, CoreResult<PlaneWorkItem>> {
        Box::pin(async move {
            let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            let item = PlaneWorkItem {
                id: format!("wi-{n}"),
                name: input.name.clone(),
                description_html: input.description_html.clone().unwrap_or_default(),
                target_date: input.target_date.clone(),
                state: input.state.clone(),
                created_at: Some("2026-11-18T00:00:00Z".into()),
                updated_at: Some("2026-11-18T00:00:00Z".into()),
            };
            self.projects
                .lock()
                .unwrap()
                .entry(project_id.to_string())
                .or_default()
                .push(item.clone());
            Ok(item)
        })
    }
    fn get_work_item<'a>(
        &'a self,
        project_id: &'a str,
        task_id: &'a str,
    ) -> BoxFuture<'a, CoreResult<PlaneWorkItem>> {
        Box::pin(async move {
            let projects = self.projects.lock().unwrap();
            projects
                .get(project_id)
                .and_then(|items| items.iter().find(|i| i.id == task_id))
                .cloned()
                .ok_or_else(CoreError::missing)
        })
    }
    fn update_work_item<'a>(
        &'a self,
        project_id: &'a str,
        task_id: &'a str,
        input: &'a UpdateWorkItem,
    ) -> BoxFuture<'a, CoreResult<PlaneWorkItem>> {
        Box::pin(async move {
            if self.fail_update.load(Ordering::SeqCst) {
                return Err(CoreError::bad(
                    "plane_rejected: Plane rejected the task request",
                ));
            }
            let mut projects = self.projects.lock().unwrap();
            let item = projects
                .get_mut(project_id)
                .and_then(|items| items.iter_mut().find(|i| i.id == task_id))
                .ok_or_else(CoreError::missing)?;
            if let Some(name) = &input.name {
                item.name = name.clone();
            }
            if let Some(desc) = &input.description_html {
                item.description_html = desc.clone();
            }
            if let Some(date) = &input.target_date {
                item.target_date = date.clone();
            }
            if let Some(state) = &input.state {
                item.state = state.clone();
            }
            Ok(item.clone())
        })
    }
    fn delete_work_item<'a>(
        &'a self,
        project_id: &'a str,
        task_id: &'a str,
    ) -> BoxFuture<'a, CoreResult<()>> {
        Box::pin(async move {
            let mut projects = self.projects.lock().unwrap();
            let items = projects
                .get_mut(project_id)
                .ok_or_else(CoreError::missing)?;
            let before = items.len();
            items.retain(|i| i.id != task_id);
            if items.len() == before {
                return Err(CoreError::missing());
            }
            Ok(())
        })
    }
}

async fn setup(plane: Arc<MockPlane>) -> Router {
    let mut store = Store::fixture().await;
    store.plane = plane;
    presentation::router(App { store })
}

async fn call(
    router: &Router,
    method: &str,
    uri: &str,
    owner: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(o) = owner {
        req = req.header("x-uuid", o);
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
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn user_isolation_update_failure_preserves_state_and_no_plane_secrets_leak() {
    let plane = MockPlane::new();
    let router = setup(plane.clone()).await;

    // Anonymous request fails with 401.
    let (s, _) = call(&router, "GET", "/me/tasks", None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // User A creates a task.
    let (s, created) = call(
        &router,
        "POST",
        "/me/tasks",
        Some(A),
        Some(json!({
            "title": "Review cell biology",
            "description": "Chapter 3",
            "due_date": "2026-11-30"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let task_id = created["task_id"].as_str().unwrap().to_string();
    assert_eq!(created["status"], "open");

    // User B cannot list or read User A's task.
    let (sb_list, b_list) = call(&router, "GET", "/me/tasks", Some(B), None).await;
    assert_eq!(sb_list, StatusCode::OK);
    assert!(b_list["items"].as_array().unwrap().is_empty());
    let (sb_get, _) = call(
        &router,
        "GET",
        &format!("/me/tasks/{task_id}"),
        Some(B),
        None,
    )
    .await;
    assert_eq!(sb_get, StatusCode::NOT_FOUND);

    // Foreign updates and deletes are denied before the Plane adapter is called.
    let (sb_update, _) = call(
        &router,
        "PATCH",
        &format!("/me/tasks/{task_id}"),
        Some(B),
        Some(json!({"status": "completed"})),
    )
    .await;
    assert_eq!(sb_update, StatusCode::NOT_FOUND);
    let (sb_delete, _) = call(
        &router,
        "DELETE",
        &format!("/me/tasks/{task_id}"),
        Some(B),
        None,
    )
    .await;
    assert_eq!(sb_delete, StatusCode::NOT_FOUND);
    let (_, owner_view) = call(
        &router,
        "GET",
        &format!("/me/tasks/{task_id}"),
        Some(A),
        None,
    )
    .await;
    assert_eq!(owner_view["status"], "open");

    // Update failure leaves the old state and returns the Plane error category.
    plane.fail_update.store(true, Ordering::SeqCst);
    let (sf, err) = call(
        &router,
        "PATCH",
        &format!("/me/tasks/{task_id}"),
        Some(A),
        Some(json!({"status": "completed"})),
    )
    .await;
    assert_eq!(sf, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["code"], "plane_rejected");
    let err_str = err.to_string();
    assert!(!err_str.contains("X-Api-Key") && !err_str.contains("http://"));
    let (_, after_fail) = call(
        &router,
        "GET",
        &format!("/me/tasks/{task_id}"),
        Some(A),
        None,
    )
    .await;
    assert_eq!(after_fail["status"], "open");
    assert_eq!(after_fail["title"], "Review cell biology");

    // Successful update + filter + delete.
    plane.fail_update.store(false, Ordering::SeqCst);
    let (su, updated) = call(
        &router,
        "PATCH",
        &format!("/me/tasks/{task_id}"),
        Some(A),
        Some(json!({"status": "completed"})),
    )
    .await;
    assert_eq!(su, StatusCode::OK);
    assert_eq!(updated["status"], "completed");

    let (_, filtered) = call(
        &router,
        "GET",
        "/me/tasks?status=completed&q=biology",
        Some(A),
        None,
    )
    .await;
    assert_eq!(filtered["items"].as_array().unwrap().len(), 1);

    let (sd, _) = call(
        &router,
        "DELETE",
        &format!("/me/tasks/{task_id}"),
        Some(A),
        None,
    )
    .await;
    assert_eq!(sd, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn identifier_collision_retries_with_next_hash_slice_and_stores_accepted() {
    use sha2::{Digest, Sha256};
    use sqlx::Row;

    let plane = MockPlane::new();
    let hash = format!("{:x}", Sha256::digest(A.as_bytes()));
    let first = format!("AN{}", &hash[..10].to_ascii_uppercase());
    let expected = format!("AN{}", &hash[1..11].to_ascii_uppercase());
    assert_eq!(first.len(), 12);
    assert_eq!(expected.len(), 12);
    plane.identifiers.lock().unwrap().insert(first);

    let mut store = Store::fixture().await;
    store.plane = plane.clone();
    let router = presentation::router(App {
        store: store.clone(),
    });

    let (status, created) = call(
        &router,
        "POST",
        "/me/tasks",
        Some(A),
        Some(json!({"title": "Retry collided identifier"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["title"], "Retry collided identifier");
    assert!(plane.identifiers.lock().unwrap().contains(&expected));

    let row = sqlx::query("SELECT plane_identifier FROM owner_plane_containers WHERE owner_id=$1")
        .bind(A)
        .fetch_one(&store.db)
        .await
        .unwrap();
    let stored: String = row.get("plane_identifier");
    assert_eq!(stored, expected);
}

struct FullPlaneMock {
    seq: AtomicUsize,
    list_states_calls: AtomicUsize,
    page_size: usize,
    projects: Mutex<HashMap<String, Vec<PlaneWorkItem>>>,
}

impl FullPlaneMock {
    fn new(page_size: usize) -> Arc<Self> {
        Arc::new(Self {
            seq: AtomicUsize::new(0),
            list_states_calls: AtomicUsize::new(0),
            page_size,
            projects: Mutex::new(HashMap::new()),
        })
    }

    fn seed_item(&self, project_id: &str, item: PlaneWorkItem) {
        self.projects
            .lock()
            .unwrap()
            .entry(project_id.to_string())
            .or_default()
            .push(item);
    }
}

impl PlaneClient for FullPlaneMock {
    fn is_configured(&self) -> bool {
        true
    }
    fn create_project<'a>(
        &'a self,
        _name: &'a str,
        _identifier: &'a str,
    ) -> BoxFuture<'a, CoreResult<String>> {
        Box::pin(async move {
            let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            let pid = format!("proj-{n}");
            self.projects.lock().unwrap().insert(pid.clone(), vec![]);
            Ok(pid)
        })
    }
    fn list_states<'a>(
        &'a self,
        project_id: &'a str,
    ) -> BoxFuture<'a, CoreResult<Vec<PlaneState>>> {
        Box::pin(async move {
            self.list_states_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![
                PlaneState {
                    id: format!("{project_id}-backlog"),
                    group: "backlog".into(),
                },
                PlaneState {
                    id: format!("{project_id}-open"),
                    group: "unstarted".into(),
                },
                PlaneState {
                    id: format!("{project_id}-started"),
                    group: "started".into(),
                },
                PlaneState {
                    id: format!("{project_id}-done"),
                    group: "completed".into(),
                },
                PlaneState {
                    id: format!("{project_id}-cancelled"),
                    group: "cancelled".into(),
                },
            ])
        })
    }
    fn list_work_items<'a>(
        &'a self,
        project_id: &'a str,
        cursor: Option<&'a str>,
        limit: i64,
    ) -> BoxFuture<'a, CoreResult<PlaneWorkItemPage>> {
        Box::pin(async move {
            let projects = self.projects.lock().unwrap();
            let all = projects.get(project_id).cloned().unwrap_or_default();
            let offset: usize = cursor
                .and_then(|c| c.strip_prefix("p:"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let step = if self.page_size > 0 {
                self.page_size.min(limit.max(1) as usize)
            } else {
                limit.max(1) as usize
            };
            if offset >= all.len() {
                return Ok(PlaneWorkItemPage {
                    results: vec![],
                    next_cursor: None,
                });
            }
            let end = (offset + step).min(all.len());
            let next_cursor = (end < all.len()).then(|| format!("p:{end}"));
            Ok(PlaneWorkItemPage {
                results: all[offset..end].to_vec(),
                next_cursor,
            })
        })
    }
    fn create_work_item<'a>(
        &'a self,
        project_id: &'a str,
        input: &'a CreateWorkItem,
    ) -> BoxFuture<'a, CoreResult<PlaneWorkItem>> {
        Box::pin(async move {
            let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            let ts = format!("2026-12-13T18:00:{:02}Z", n % 60);
            let item = PlaneWorkItem {
                id: format!("wi-{n}"),
                name: input.name.clone(),
                description_html: input.description_html.clone().unwrap_or_default(),
                target_date: input.target_date.clone(),
                state: input.state.clone(),
                created_at: Some(ts.clone()),
                updated_at: Some(ts),
            };
            self.projects
                .lock()
                .unwrap()
                .entry(project_id.to_string())
                .or_default()
                .push(item.clone());
            Ok(item)
        })
    }
    fn get_work_item<'a>(
        &'a self,
        project_id: &'a str,
        task_id: &'a str,
    ) -> BoxFuture<'a, CoreResult<PlaneWorkItem>> {
        Box::pin(async move {
            let projects = self.projects.lock().unwrap();
            projects
                .get(project_id)
                .and_then(|items| items.iter().find(|i| i.id == task_id))
                .cloned()
                .ok_or_else(CoreError::missing)
        })
    }
    fn update_work_item<'a>(
        &'a self,
        project_id: &'a str,
        task_id: &'a str,
        input: &'a UpdateWorkItem,
    ) -> BoxFuture<'a, CoreResult<PlaneWorkItem>> {
        Box::pin(async move {
            let mut projects = self.projects.lock().unwrap();
            let item = projects
                .get_mut(project_id)
                .and_then(|items| items.iter_mut().find(|i| i.id == task_id))
                .ok_or_else(CoreError::missing)?;
            if let Some(name) = &input.name {
                item.name = name.clone();
            }
            if let Some(desc) = &input.description_html {
                item.description_html = desc.clone();
            }
            if let Some(date) = &input.target_date {
                item.target_date = date.clone();
            }
            if let Some(state) = &input.state {
                item.state = state.clone();
            }
            Ok(item.clone())
        })
    }
    fn delete_work_item<'a>(
        &'a self,
        project_id: &'a str,
        task_id: &'a str,
    ) -> BoxFuture<'a, CoreResult<()>> {
        Box::pin(async move {
            let mut projects = self.projects.lock().unwrap();
            let items = projects
                .get_mut(project_id)
                .ok_or_else(CoreError::missing)?;
            let before = items.len();
            items.retain(|i| i.id != task_id);
            if items.len() == before {
                return Err(CoreError::missing());
            }
            Ok(())
        })
    }
}

#[tokio::test]
async fn all_four_statuses_and_canceled_alias_work_across_crud_and_two_state_fallback() {
    let plane = FullPlaneMock::new(50);
    let mut store = Store::fixture().await;
    store.plane = plane.clone();
    let router = presentation::router(App { store });

    // Create tasks in all 4 statuses (including single-l "canceled" alias).
    let mut created_ids = vec![];
    for (title, status, expected) in [
        ("Task Open", None, "open"),
        ("Task Active", Some("in_progress"), "in_progress"),
        ("Task Done", Some("completed"), "completed"),
        ("Task Cancelled", Some("cancelled"), "cancelled"),
        ("Task Canceled Alias", Some("canceled"), "cancelled"),
    ] {
        let mut body = json!({"title": title});
        if let Some(st) = status {
            body["status"] = json!(st);
        }
        let (code, resp) = call(&router, "POST", "/me/tasks", Some(A), Some(body)).await;
        assert_eq!(code, StatusCode::CREATED, "{resp}");
        assert_eq!(resp["status"], expected);
        assert!(resp["created_at"].as_str().is_some());
        assert!(resp["updated_at"].as_str().is_some());
        created_ids.push(resp["task_id"].as_str().unwrap().to_string());
    }

    // Invalid status is rejected with 422.
    let (bad_code, bad_body) = call(
        &router,
        "POST",
        "/me/tasks",
        Some(A),
        Some(json!({"title": "Bad", "status": "archived"})),
    )
    .await;
    assert_eq!(bad_code, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_body["code"], "invalid_task_status");

    // GET /me/tasks/{id} returns canonical statuses.
    for (id, expected) in
        created_ids
            .iter()
            .zip(["open", "in_progress", "completed", "cancelled", "cancelled"])
    {
        let (code, item) = call(&router, "GET", &format!("/me/tasks/{id}"), Some(A), None).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(item["status"], expected);
    }

    // Filter by each status and by the single-l alias.
    for (query_status, expected_count) in [
        ("open", 1),
        ("in_progress", 1),
        ("completed", 1),
        ("cancelled", 2),
        ("canceled", 2),
    ] {
        let (code, listed) = call(
            &router,
            "GET",
            &format!("/me/tasks?status={query_status}"),
            Some(A),
            None,
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{listed}");
        let items = listed["items"].as_array().unwrap();
        assert_eq!(items.len(), expected_count, "status={query_status}");
        let expected_canonical = if query_status == "canceled" {
            "cancelled"
        } else {
            query_status
        };
        for item in items {
            assert_eq!(item["status"], expected_canonical);
        }
    }

    // PATCH transitions across all 4 statuses including "canceled" alias.
    let first_id = &created_ids[0];
    for (next_status, expected) in [
        ("in_progress", "in_progress"),
        ("completed", "completed"),
        ("canceled", "cancelled"),
        ("open", "open"),
    ] {
        let (code, patched) = call(
            &router,
            "PATCH",
            &format!("/me/tasks/{first_id}"),
            Some(A),
            Some(json!({"status": next_status})),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{patched}");
        assert_eq!(patched["status"], expected);
    }

    // DELETE works cleanly for tasks in every status.
    for id in &created_ids {
        let (code, _) = call(&router, "DELETE", &format!("/me/tasks/{id}"), Some(A), None).await;
        assert_eq!(code, StatusCode::NO_CONTENT);
    }

    // Backward compatibility: 2-state Plane mock allows open/completed and returns 503 for missing states.
    let legacy_plane = MockPlane::new();
    let legacy_router = setup(legacy_plane).await;
    let (s_open, _) = call(
        &legacy_router,
        "POST",
        "/me/tasks",
        Some(A),
        Some(json!({"title": "Legacy Open", "status": "open"})),
    )
    .await;
    assert_eq!(s_open, StatusCode::CREATED);
    let (s_ip, err_ip) = call(
        &legacy_router,
        "POST",
        "/me/tasks",
        Some(A),
        Some(json!({"title": "Missing Started", "status": "in_progress"})),
    )
    .await;
    assert_eq!(s_ip, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(err_ip["code"], "plane_unavailable");
    let (s_can, err_can) = call(
        &legacy_router,
        "POST",
        "/me/tasks",
        Some(A),
        Some(json!({"title": "Missing Cancelled", "status": "cancelled"})),
    )
    .await;
    assert_eq!(s_can, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(err_can["code"], "plane_unavailable");
}

#[tokio::test]
async fn legacy_container_lazily_backfills_in_progress_and_cancelled_states() {
    use sqlx::Row;

    let plane = FullPlaneMock::new(50);
    let mut store = Store::fixture().await;
    store.plane = plane.clone();
    let router = presentation::router(App {
        store: store.clone(),
    });

    // Seed an existing pre-v2.8.0 container row with NULL in_progress_state_id and cancelled_state_id.
    sqlx::query("INSERT INTO owners(id,display_name) VALUES($1,'')")
        .bind(A)
        .execute(&store.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO owner_plane_containers(owner_id,plane_project_id,plane_identifier,open_state_id,completed_state_id,created_at) VALUES($1,'legacy-proj','ANLEGACY0001','legacy-proj-open','legacy-proj-done',1)",
    )
    .bind(A)
    .execute(&store.db)
    .await
    .unwrap();

    // Creating an in_progress task triggers lazy backfill from Plane list_states.
    let (code, created) = call(
        &router,
        "POST",
        "/me/tasks",
        Some(A),
        Some(json!({"title": "Backfilled In Progress", "status": "in_progress"})),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{created}");
    assert_eq!(created["status"], "in_progress");
    assert_eq!(plane.list_states_calls.load(Ordering::SeqCst), 1);

    // Verify DB row was updated with both resolved state IDs.
    let row = sqlx::query(
        "SELECT in_progress_state_id,cancelled_state_id FROM owner_plane_containers WHERE owner_id=$1",
    )
    .bind(A)
    .fetch_one(&store.db)
    .await
    .unwrap();
    let ip: Option<String> = row.try_get("in_progress_state_id").unwrap();
    let can: Option<String> = row.try_get("cancelled_state_id").unwrap();
    assert_eq!(ip.as_deref(), Some("legacy-proj-started"));
    assert_eq!(can.as_deref(), Some("legacy-proj-cancelled"));

    // Subsequent transition to cancelled uses persisted columns without calling list_states again.
    let task_id = created["task_id"].as_str().unwrap();
    let (code, updated) = call(
        &router,
        "PATCH",
        &format!("/me/tasks/{task_id}"),
        Some(A),
        Some(json!({"status": "cancelled"})),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{updated}");
    assert_eq!(updated["status"], "cancelled");
    assert_eq!(plane.list_states_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn filtered_search_and_status_paginate_across_multiple_plane_pages_most_recent_first() {
    let plane = FullPlaneMock::new(3);
    let mut store = Store::fixture().await;
    store.plane = plane.clone();
    let router = presentation::router(App {
        store: store.clone(),
    });

    // Provision container first via one task, then seed 10 items across 4 Plane pages out of timestamp order.
    sqlx::query("INSERT INTO owners(id,display_name) VALUES($1,'')")
        .bind(A)
        .execute(&store.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO owner_plane_containers(owner_id,plane_project_id,plane_identifier,open_state_id,in_progress_state_id,completed_state_id,cancelled_state_id,created_at) VALUES($1,'paged-proj','ANPAGED00001','paged-proj-open','paged-proj-started','paged-proj-done','paged-proj-cancelled',1)",
    )
    .bind(A)
    .execute(&store.db)
    .await
    .unwrap();

    // Seed items across 4 Plane pages (page_size = 3) with unsorted timestamps.
    let fixtures = [
        (
            "t-01",
            "Noise 1",
            "<p>other</p>",
            "paged-proj-open",
            Some("2026-12-13T10:00:01Z"),
        ),
        (
            "t-02",
            "Quantum Intro",
            "<p>basics</p>",
            "paged-proj-started",
            Some("2026-12-13T10:00:05Z"),
        ),
        (
            "t-03",
            "Noise 2",
            "<p>other</p>",
            "paged-proj-done",
            Some("2026-12-13T10:00:02Z"),
        ),
        // Page 2
        (
            "t-04",
            "Noise 3",
            "<p>other</p>",
            "paged-proj-open",
            Some("2026-12-13T10:00:03Z"),
        ),
        (
            "t-05",
            "Noise 4",
            "<p>Read QUANTUM notes</p>",
            "paged-proj-started",
            Some("2026-12-13T10:00:12Z"),
        ),
        (
            "t-06",
            "Noise 5",
            "<p>other</p>",
            "paged-proj-cancelled",
            Some("2026-12-13T10:00:04Z"),
        ),
        // Page 3
        (
            "t-07",
            "Noise 6",
            "<p>other</p>",
            "paged-proj-started",
            Some("2026-12-13T10:00:09Z"),
        ),
        (
            "t-08",
            "Quantum Exam",
            "<p>prep</p>",
            "paged-proj-open",
            Some("2026-12-13T10:00:20Z"),
        ),
        (
            "t-09",
            "Noise 7",
            "<p>other</p>",
            "paged-proj-open",
            Some("2026-12-13T10:00:06Z"),
        ),
        // Page 4
        (
            "t-10",
            "Quantum Lab",
            "<p>experiment</p>",
            "paged-proj-started",
            Some("2026-12-13T10:00:15Z"),
        ),
    ];
    for (id, name, html, state, created_at) in fixtures {
        plane.seed_item(
            "paged-proj",
            PlaneWorkItem {
                id: id.into(),
                name: name.into(),
                description_html: html.into(),
                target_date: None,
                state: state.into(),
                created_at: created_at.map(String::from),
                updated_at: created_at.map(String::from),
            },
        );
    }

    // Filtered search by q=quantum spans all 4 Plane pages and sorts most-recent-first.
    let (s1, p1) = call(&router, "GET", "/me/tasks?q=quantum&limit=2", Some(A), None).await;
    assert_eq!(s1, StatusCode::OK, "{p1}");
    let ids1: Vec<&str> = p1["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["task_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids1, vec!["t-08", "t-10"]);
    assert_eq!(p1["next_cursor"], "f:2");

    let (s2, p2) = call(
        &router,
        "GET",
        "/me/tasks?q=quantum&limit=2&cursor=f:2",
        Some(A),
        None,
    )
    .await;
    assert_eq!(s2, StatusCode::OK, "{p2}");
    let ids2: Vec<&str> = p2["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["task_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids2, vec!["t-05", "t-02"]);
    assert_eq!(p2["next_cursor"], Value::Null);

    // Status filter spans all 4 Plane pages and paginates deterministically.
    let (ss1, sp1) = call(
        &router,
        "GET",
        "/me/tasks?status=in_progress&limit=3",
        Some(A),
        None,
    )
    .await;
    assert_eq!(ss1, StatusCode::OK);
    let sids1: Vec<&str> = sp1["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["task_id"].as_str().unwrap())
        .collect();
    assert_eq!(sids1, vec!["t-10", "t-05", "t-07"]);
    assert_eq!(sp1["next_cursor"], "f:3");

    let (ss2, sp2) = call(
        &router,
        "GET",
        "/me/tasks?status=in_progress&limit=3&cursor=f:3",
        Some(A),
        None,
    )
    .await;
    assert_eq!(ss2, StatusCode::OK);
    let sids2: Vec<&str> = sp2["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["task_id"].as_str().unwrap())
        .collect();
    assert_eq!(sids2, vec!["t-02"]);
    assert_eq!(sp2["next_cursor"], Value::Null);

    // Invalid cursor on filtered mode returns 422 invalid_cursor.
    let (sbad, bad) = call(
        &router,
        "GET",
        "/me/tasks?status=open&cursor=not-a-filter-cursor",
        Some(A),
        None,
    )
    .await;
    assert_eq!(sbad, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad["code"], "invalid_cursor");

    // Unfiltered list returns the page sorted most-recent-first and omits absent timestamps.
    let (su, unfiltered) = call(&router, "GET", "/me/tasks?limit=3", Some(A), None).await;
    assert_eq!(su, StatusCode::OK);
    let uids: Vec<&str> = unfiltered["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["task_id"].as_str().unwrap())
        .collect();
    assert_eq!(uids, vec!["t-02", "t-03", "t-01"]);
    assert_eq!(unfiltered["next_cursor"], "p:3");

    // Item without timestamps omits created_at and updated_at keys cleanly.
    plane.seed_item(
        "paged-proj",
        PlaneWorkItem {
            id: "t-notime".into(),
            name: "No Timestamps".into(),
            description_html: String::new(),
            target_date: None,
            state: "paged-proj-open".into(),
            created_at: None,
            updated_at: None,
        },
    );
    let (snt, nt) = call(&router, "GET", "/me/tasks/t-notime", Some(A), None).await;
    assert_eq!(snt, StatusCode::OK);
    let obj = nt.as_object().unwrap();
    assert!(!obj.contains_key("created_at"));
    assert!(!obj.contains_key("updated_at"));
}

#[tokio::test]
async fn http_plane_adapter_sends_order_by_desc_and_honors_next_page_results() {
    use annotations_api::dal::plane::HttpPlane;
    use axum::{Json, extract::Query, routing::get};

    let seen_queries: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_srv = seen_queries.clone();
    let fake_plane = Router::new().route(
        "/api/v1/workspaces/asodya/projects/p-1/work-items/",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let seen = seen_srv.clone();
            async move {
                let cursor = params.get("cursor").cloned();
                seen.lock().unwrap().push(params);
                if cursor.as_deref() == Some("2:1:0") {
                    Json(json!({
                        "next_cursor": "2:2:0",
                        "next_page_results": false,
                        "results": [
                            {
                                "id": "wi-old",
                                "name": "Older Task",
                                "description_html": "<p>old</p>",
                                "target_date": null,
                                "state": "st-open",
                                "created_at": "2026-12-13T10:00:00Z",
                                "updated_at": "2026-12-13T10:00:00Z"
                            }
                        ]
                    }))
                } else {
                    Json(json!({
                        "next_cursor": "2:1:0",
                        "next_page_results": true,
                        "results": [
                            {
                                "id": "wi-new",
                                "name": "Newer Task",
                                "description_html": "<p>new</p>",
                                "target_date": null,
                                "state": "st-started",
                                "created_at": "2026-12-13T12:00:00Z",
                                "updated_at": "2026-12-13T12:00:00Z"
                            }
                        ]
                    }))
                }
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, fake_plane).await.unwrap();
    });

    let client = HttpPlane::client(
        format!("http://{addr}"),
        "test-plane-key".into(),
        "asodya".into(),
        reqwest::Client::new(),
    );

    let page1 = client.list_work_items("p-1", None, 2).await.unwrap();
    assert_eq!(page1.results.len(), 1);
    assert_eq!(page1.results[0].id, "wi-new");
    assert_eq!(page1.next_cursor.as_deref(), Some("2:1:0"));

    let page2 = client
        .list_work_items("p-1", page1.next_cursor.as_deref(), 2)
        .await
        .unwrap();
    assert_eq!(page2.results.len(), 1);
    assert_eq!(page2.results[0].id, "wi-old");
    assert_eq!(page2.next_cursor, None);

    let recorded = seen_queries.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(
        recorded[0].get("order_by").map(String::as_str),
        Some("-created_at")
    );
    assert_eq!(recorded[0].get("per_page").map(String::as_str), Some("2"));
    assert_eq!(
        recorded[1].get("order_by").map(String::as_str),
        Some("-created_at")
    );
    assert_eq!(recorded[1].get("cursor").map(String::as_str), Some("2:1:0"));
}
