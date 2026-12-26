//! Owner task card, selected-text AI extraction, and draft review routes (`/tasks`).
use crate::{
    domain::{App, notes::NoteError, task_cards},
    presentation::notes::Owner,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::Value;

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

async fn ai_extract(
    State(app): State<App>,
    Owner(owner): Owner,
    body: Bytes,
) -> Result<Response, NoteError> {
    let draft = task_cards::ai_extract(&app.store, &owner, &body).await?;
    Ok((StatusCode::CREATED, Json(draft)).into_response())
}

async fn list_drafts(
    State(app): State<App>,
    Owner(owner): Owner,
    Query(p): Query<DraftListParams>,
) -> Result<Json<Value>, NoteError> {
    Ok(Json(
        task_cards::list_drafts(&app.store, &owner, p.status.as_deref()).await?,
    ))
}

async fn get_draft(
    State(app): State<App>,
    Owner(owner): Owner,
    Path(draft_id): Path<String>,
) -> Result<Json<Value>, NoteError> {
    Ok(Json(
        task_cards::get_draft(&app.store, &owner, &draft_id).await?,
    ))
}

async fn update_draft(
    State(app): State<App>,
    Owner(owner): Owner,
    Path(draft_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, NoteError> {
    Ok(Json(
        task_cards::update_draft(&app.store, &owner, &draft_id, &body).await?,
    ))
}

async fn apply_draft(
    State(app): State<App>,
    Owner(owner): Owner,
    Path(draft_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, NoteError> {
    Ok(Json(
        task_cards::apply_draft(&app.store, &owner, &draft_id, &body).await?,
    ))
}

async fn discard_draft(
    State(app): State<App>,
    Owner(owner): Owner,
    Path(draft_id): Path<String>,
) -> Result<Json<Value>, NoteError> {
    Ok(Json(
        task_cards::discard_draft(&app.store, &owner, &draft_id).await?,
    ))
}
