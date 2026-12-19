pub mod admin;
pub mod app_downloads;
pub mod cli;
pub mod content_jobs;
pub mod discovery;
pub mod files;
pub mod logs;
pub mod media;
pub mod models;
pub mod notes;
pub mod plane_tasks;
mod posts;
pub mod projects;
mod rooms;
pub mod transcriptions;
use crate::{
    core::Result,
    domain::{App, schemas},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post},
};
pub fn router(app: App) -> Router {
    Router::new()
        .route("/logs/stream", get(logs::stream))
        .route(
            "/health",
            get(|| async { Json(serde_json::json!({"status":"ok"})) }),
        )
        .route("/version", get(version))
        .route("/ready", get(ready))
        .route("/admin/schemas", get(list).post(draft))
        .route(
            "/admin/schemas/{name}/versions/{version}/publish",
            post(publish),
        )
        .merge(posts::routes())
        .merge(discovery::routes())
        .merge(models::routes())
        .merge(notes::routes())
        .merge(files::routes())
        .merge(app_downloads::routes())
        .merge(projects::routes())
        .merge(media::routes())
        .merge(rooms::routes())
        .merge(transcriptions::routes())
        .merge(content_jobs::routes())
        .merge(plane_tasks::routes())
        .merge(admin::routes())
        // Every `/admin` route, old and new, needs the administrator access level.
        .layer(axum::middleware::from_fn(admin::guard))
        .layer(axum::middleware::map_response(
            |mut response: axum::response::Response| async move {
                response
                    .headers_mut()
                    .insert("cache-control", "no-store".parse().unwrap());
                response
            },
        ))
        .layer(axum::middleware::from_fn(logs::request_log))
        .with_state(app)
}
async fn version() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "message": {
            "code": "version_retrieved",
            "text": "Annotations backend version retrieved."
        },
        "data": {
            "app_id": "annotations",
            "version": env!("CARGO_PKG_VERSION"),
            "deployed_at": env!("ANNOTATIONS_DEPLOYED_AT")
        }
    }))
}
async fn ready(State(app): State<App>) -> Result<Json<serde_json::Value>> {
    app.store.ready().await?;
    Ok(Json(serde_json::json!({"status":"ready"})))
}
async fn list(State(app): State<App>) -> Result<Json<serde_json::Value>> {
    Ok(Json(schemas::list(&app.store).await?))
}
async fn draft(
    State(app): State<App>,
    Json(input): Json<schemas::Draft>,
) -> Result<Json<serde_json::Value>> {
    Ok(Json(schemas::draft(&app.store, input).await?))
}
#[derive(serde::Deserialize)]
struct PublishOptions {
    make_default: Option<bool>,
}
async fn publish(
    State(app): State<App>,
    Path((name, version)): Path<(String, i64)>,
    Query(options): Query<PublishOptions>,
) -> Result<Json<serde_json::Value>> {
    Ok(Json(
        schemas::publish_with_default(
            &app.store,
            &name,
            version,
            options.make_default.unwrap_or(true),
        )
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dal::Store;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn version_endpoint_follows_rule_29_without_db_query() {
        let store = Store::fixture().await;
        let app = router(App { store });
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/version")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["message"]["code"], "version_retrieved");
        assert_eq!(
            body["message"]["text"],
            "Annotations backend version retrieved."
        );
        assert_eq!(body["data"]["app_id"], "annotations");
        assert_eq!(body["data"]["version"], env!("CARGO_PKG_VERSION"));
        let deployed_at = body["data"]["deployed_at"].as_str().unwrap();
        assert!(
            deployed_at.ends_with("+07:00"),
            "expected ICT +07:00 offset, got {deployed_at}"
        );
        assert_eq!(deployed_at.len(), 25, "expected YYYY-MM-DDTHH:MM:SS+07:00");
    }
}
