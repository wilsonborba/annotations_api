//! Owner task card, selected-text AI extraction, and draft review routes (`/tasks`).
use crate::{
    domain::{App, notes::NoteError, task_cards},
    presentation::notes::Owner,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        rejection::{BytesRejection, PathRejection, QueryRejection},
    },
    http::{HeaderValue, StatusCode},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_util::stream;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/tasks", get(list).post(create))
        .route("/tasks/ai-extract", post(ai_extract))
        .route("/tasks/ai-extract/stream", post(ai_extract_stream))
        .route("/tasks/drafts", get(list_drafts))
        .route(
            "/tasks/drafts/{draft_id}",
            get(get_draft).patch(update_draft),
        )
        .route("/tasks/drafts/{draft_id}/apply", post(apply_draft))
        .route("/tasks/drafts/{draft_id}/discard", post(discard_draft))
        .route("/tasks/{task_id}", get(detail).patch(update).delete(remove))
        .layer(DefaultBodyLimit::max(65_536))
}

#[derive(serde::Deserialize)]
struct ListParams {
    q: Option<String>,
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<i64>,
}

#[derive(serde::Deserialize)]
struct DraftListParams {
    status: Option<String>,
}

async fn list(
    State(app): State<App>,
    Owner(owner): Owner,
    Query(p): Query<ListParams>,
) -> Result<Json<Value>, NoteError> {
    Ok(Json(
        task_cards::list(
            &app.store,
            &owner,
            p.q.as_deref(),
            p.status.as_deref(),
            p.cursor.as_deref(),
            p.limit.unwrap_or(50),
        )
        .await?,
    ))
}

async fn create(
    State(app): State<App>,
    Owner(owner): Owner,
    body: Bytes,
) -> Result<Response, NoteError> {
    let created = task_cards::create(&app.store, &owner, &body).await?;
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

async fn detail(
    State(app): State<App>,
    Owner(owner): Owner,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, NoteError> {
    Ok(Json(task_cards::get(&app.store, &owner, &task_id).await?))
}

async fn update(
    State(app): State<App>,
    Owner(owner): Owner,
    Path(task_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, NoteError> {
    Ok(Json(
        task_cards::update(&app.store, &owner, &task_id, &body).await?,
    ))
}

async fn remove(
    State(app): State<App>,
    Owner(owner): Owner,
    Path(task_id): Path<String>,
) -> Result<StatusCode, NoteError> {
    task_cards::delete(&app.store, &owner, &task_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn draft_reply(status: StatusCode, code: &str, text: &str, data: Value) -> Response {
    (
        status,
        Json(json!({
            "message": { "code": code, "text": text },
            "data": data,
        })),
    )
        .into_response()
}

fn draft_error(error: NoteError) -> Response {
    let mut message = json!({
        "code": error.code,
        "text": error.message,
    });
    if let Some(revision) = error.current_revision {
        message["details"] = json!({ "current_revision": revision });
    }
    (
        error.status,
        Json(json!({
            "message": message,
            "data": Value::Null,
        })),
    )
        .into_response()
}

fn draft_response(
    status: StatusCode,
    code: &str,
    text: &str,
    result: Result<Value, NoteError>,
) -> Response {
    match result {
        Ok(data) => draft_reply(status, code, text, data),
        Err(error) => draft_error(error),
    }
}

fn read_bytes(body: Result<Bytes, BytesRejection>) -> Result<Bytes, NoteError> {
    body.map_err(|error| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            NoteError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                "The request body is larger than allowed.",
            )
        } else {
            NoteError::new(
                error.status(),
                "invalid_body",
                "The request body could not be read.",
            )
        }
    })
}

fn read_path(path: Result<Path<String>, PathRejection>) -> Result<String, NoteError> {
    path.map(|Path(value)| value).map_err(|_| {
        NoteError::new(
            StatusCode::BAD_REQUEST,
            "invalid_path",
            "The path parameter is not valid.",
        )
    })
}

async fn ai_extract(
    State(app): State<App>,
    owner: Result<Owner, NoteError>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Owner(owner) = match owner {
        Ok(owner) => owner,
        Err(error) => return draft_error(error),
    };
    let body = match read_bytes(body) {
        Ok(body) => body,
        Err(error) => return draft_error(error),
    };
    draft_response(
        StatusCode::CREATED,
        "draft_created",
        "AI task draft created.",
        task_cards::ai_extract(&app.store, &owner, &body).await,
    )
}

struct ExtractCancelGuard {
    store: crate::dal::Store,
    owner: String,
    active_ids: Arc<Mutex<Option<(String, String)>>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for ExtractCancelGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.task.take() {
            handle.abort();
        }
        let ids = self
            .active_ids
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some((sid, oid)) = ids {
            let store = self.store.clone();
            let owner = self.owner.clone();
            tokio::spawn(async move {
                let _ = store.cortex.cancel_output(&owner, &sid, &oid).await;
                let _ = store.cortex.delete_chat(&owner, &sid).await;
            });
        }
    }
}

async fn ai_extract_stream(
    State(app): State<App>,
    owner: Result<Owner, NoteError>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Owner(owner) = match owner {
        Ok(owner) => owner,
        Err(error) => return draft_error(error),
    };
    let body = match read_bytes(body) {
        Ok(body) => body,
        Err(error) => return draft_error(error),
    };

    let (tx, rx) = mpsc::unbounded_channel::<Event>();
    let active_ids: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
    let store = app.store.clone();
    let task_owner = owner.clone();
    let task_ids = Arc::clone(&active_ids);
    let progress_tx = tx.clone();

    let handle = tokio::spawn(async move {
        let progress_cb: task_cards::ExtractProgressCallback = Arc::new(move |ev| {
            if let Ok(payload) = serde_json::to_string(&ev) {
                let _ = progress_tx.send(Event::default().event("progress").data(payload));
            }
        });
        let result = task_cards::ai_extract_with_progress(
            &store,
            &task_owner,
            &body,
            Some(progress_cb),
            Some(task_ids),
        )
        .await;
        match result {
            Ok(data) => {
                let envelope = json!({
                    "message": { "code": "draft_created", "text": "AI task draft created." },
                    "data": data,
                });
                let _ = tx.send(Event::default().event("draft").data(envelope.to_string()));
            }
            Err(error) => {
                let envelope = json!({
                    "message": { "code": error.code, "text": error.message },
                    "data": Value::Null,
                });
                let _ = tx.send(Event::default().event("error").data(envelope.to_string()));
            }
        }
    });

    let guard = ExtractCancelGuard {
        store: app.store.clone(),
        owner,
        active_ids,
        task: Some(handle),
    };

    let sse_stream = stream::unfold((rx, guard), |(mut rx, guard)| async move {
        rx.recv()
            .await
            .map(|event| (Ok::<Event, Infallible>(event), (rx, guard)))
    });

    let mut response = Sse::new(sse_stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(5)))
        .into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    response
}

async fn list_drafts(
    State(app): State<App>,
    owner: Result<Owner, NoteError>,
    query: Result<Query<DraftListParams>, QueryRejection>,
) -> Response {
    let Owner(owner) = match owner {
        Ok(owner) => owner,
        Err(error) => return draft_error(error),
    };
    let Query(p) = match query {
        Ok(query) => query,
        Err(_) => {
            return draft_error(NoteError::invalid(
                "invalid_query",
                "Query parameters are invalid.",
            ));
        }
    };
    draft_response(
        StatusCode::OK,
        "drafts_listed",
        "AI task drafts retrieved.",
        task_cards::list_drafts(&app.store, &owner, p.status.as_deref()).await,
    )
}

async fn get_draft(
    State(app): State<App>,
    owner: Result<Owner, NoteError>,
    draft_id: Result<Path<String>, PathRejection>,
) -> Response {
    let Owner(owner) = match owner {
        Ok(owner) => owner,
        Err(error) => return draft_error(error),
    };
    let draft_id = match read_path(draft_id) {
        Ok(draft_id) => draft_id,
        Err(error) => return draft_error(error),
    };
    draft_response(
        StatusCode::OK,
        "draft_retrieved",
        "AI task draft retrieved.",
        task_cards::get_draft(&app.store, &owner, &draft_id).await,
    )
}

async fn update_draft(
    State(app): State<App>,
    owner: Result<Owner, NoteError>,
    draft_id: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Owner(owner) = match owner {
        Ok(owner) => owner,
        Err(error) => return draft_error(error),
    };
    let draft_id = match read_path(draft_id) {
        Ok(draft_id) => draft_id,
        Err(error) => return draft_error(error),
    };
    let body = match read_bytes(body) {
        Ok(body) => body,
        Err(error) => return draft_error(error),
    };
    draft_response(
        StatusCode::OK,
        "draft_updated",
        "AI task draft updated.",
        task_cards::update_draft(&app.store, &owner, &draft_id, &body).await,
    )
}

async fn apply_draft(
    State(app): State<App>,
    owner: Result<Owner, NoteError>,
    draft_id: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Owner(owner) = match owner {
        Ok(owner) => owner,
        Err(error) => return draft_error(error),
    };
    let draft_id = match read_path(draft_id) {
        Ok(draft_id) => draft_id,
        Err(error) => return draft_error(error),
    };
    let body = match read_bytes(body) {
        Ok(body) => body,
        Err(error) => return draft_error(error),
    };
    draft_response(
        StatusCode::OK,
        "draft_applied",
        "AI task draft applied.",
        task_cards::apply_draft(&app.store, &owner, &draft_id, &body).await,
    )
}

async fn discard_draft(
    State(app): State<App>,
    owner: Result<Owner, NoteError>,
    draft_id: Result<Path<String>, PathRejection>,
) -> Response {
    let Owner(owner) = match owner {
        Ok(owner) => owner,
        Err(error) => return draft_error(error),
    };
    let draft_id = match read_path(draft_id) {
        Ok(draft_id) => draft_id,
        Err(error) => return draft_error(error),
    };
    draft_response(
        StatusCode::OK,
        "draft_discarded",
        "AI task draft discarded.",
        task_cards::discard_draft(&app.store, &owner, &draft_id).await,
    )
}
