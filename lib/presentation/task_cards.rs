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
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/tasks", get(list).post(create))
        .route("/tasks/ai-extract", post(ai_extract))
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
