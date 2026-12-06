//! Public metadata and byte streaming for active application releases stored in FSM,
//! plus admin release management endpoints under `/admin/downloads/{platform}`.
use crate::{
    dal::app_releases::{self, AppReleaseRecord, ReleasePlatform},
    domain::{
        App,
        app_releases::{self as release_service, CreateReleaseInput, MAX_RELEASE_BYTES},
        notes::NoteError,
    },
    presentation::files::stream_checked,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, State, multipart::MultipartRejection},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Serialize;

const MULTIPART_OVERHEAD_BYTES: usize = 256 * 1024;

#[derive(Serialize)]
struct Availability {
    available: bool,
    version: Option<String>,
    filename: Option<String>,
    size_bytes: Option<u64>,
    sha256: Option<String>,
    download_path: &'static str,
}

#[derive(Serialize)]
struct AdminReleaseView {
    release_id: String,
    platform: String,
    version: String,
    filename: String,
    size_bytes: u64,
    sha256: String,
    fsm_key: String,
    is_active: bool,
    version_code: Option<i64>,
    release_notes: Option<String>,
    channel: Option<String>,
    created_by: Option<String>,
    created_at: i64,
    updated_at: i64,
    download_path: &'static str,
}

impl AdminReleaseView {
    fn from_record(r: AppReleaseRecord, platform: ReleasePlatform) -> Self {
        Self {
            release_id: r.release_id,
            platform: r.platform,
            version: r.version,
            filename: r.filename,
            size_bytes: r.size_bytes,
            sha256: r.sha256,
            fsm_key: r.fsm_key,
            is_active: r.is_active,
            version_code: r.version_code,
            release_notes: r.release_notes,
            channel: r.channel,
            created_by: r.created_by,
            created_at: r.created_at,
            updated_at: r.updated_at,
            download_path: platform.download_path(),
        }
    }
}

pub fn routes() -> Router<App> {
    let admin = Router::new()
        .route(
            "/admin/downloads/{platform}",
            get(admin_list).post(admin_upload),
        )
        .route(
            "/admin/downloads/{platform}/{release_id}",
            axum::routing::delete(admin_delete),
        )
        .route(
            "/admin/downloads/{platform}/{release_id}/activate",
            post(admin_activate),
        )
        .layer(DefaultBodyLimit::max(
            MAX_RELEASE_BYTES + MULTIPART_OVERHEAD_BYTES,
        ));
    Router::new()
        .route("/downloads/android", get(android_metadata))
        .route(
            "/downloads/android/apk",
            get(android_download).head(android_download),
        )
        .route("/downloads/linux-x64", get(linux_metadata))
        .route(
            "/downloads/linux-x64/tar.gz",
            get(linux_download).head(linux_download),
        )
        .merge(admin)
}

fn parse_platform(raw: &str) -> Result<ReleasePlatform, NoteError> {
    ReleasePlatform::parse(raw).ok_or_else(|| {
        NoteError::invalid("invalid_platform", "Platform must be android or linux-x64")
    })
}

async fn android_metadata(State(app): State<App>) -> Result<Response, NoteError> {
    metadata(&app, ReleasePlatform::Android).await
}

async fn linux_metadata(State(app): State<App>) -> Result<Response, NoteError> {
    metadata(&app, ReleasePlatform::LinuxX64).await
}

async fn metadata(app: &App, platform: ReleasePlatform) -> Result<Response, NoteError> {
    let release = app_releases::get_active(&app.store, platform).await?;
    if let Some(release) = &release {
        let mut probe_headers = HeaderMap::new();
        probe_headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-0"));
        let _probe = stream_checked(
            app,
            &release.fsm_key,
            release.size_bytes,
            &release.sha256,
            HeaderValue::from_static(platform.content_type()),
            &probe_headers,
            true,
        )
        .await?;
    }
    Ok(Json(Availability {
        available: release.is_some(),
        version: release.as_ref().map(|r| r.version.clone()),
        filename: release.as_ref().map(|r| r.filename.clone()),
        size_bytes: release.as_ref().map(|r| r.size_bytes),
        sha256: release.as_ref().map(|r| r.sha256.clone()),
        download_path: platform.download_path(),
    })
    .into_response())
}

async fn android_download(
    State(app): State<App>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, NoteError> {
    download(&app, ReleasePlatform::Android, method, &headers).await
}

async fn linux_download(
    State(app): State<App>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, NoteError> {
    download(&app, ReleasePlatform::LinuxX64, method, &headers).await
}

async fn download(
    app: &App,
    platform: ReleasePlatform,
    method: Method,
    headers: &HeaderMap,
) -> Result<Response, NoteError> {
    let Some(release) = app_releases::get_active(&app.store, platform).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let mut response = stream_checked(
        app,
        &release.fsm_key,
        release.size_bytes,
        &release.sha256,
        HeaderValue::from_static(platform.content_type()),
        headers,
        method == Method::HEAD,
    )
    .await?;
    if response.status() != StatusCode::RANGE_NOT_SATISFIABLE {
        let response_headers = response.headers_mut();
        if let Ok(etag) = HeaderValue::from_str(&format!("\"{}\"", release.sha256)) {
            response_headers.insert(header::ETAG, etag);
        }
        let disposition = format!(
            "attachment; filename*=UTF-8''{}",
            url::form_urlencoded::byte_serialize(release.filename.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        );
        if let Ok(value) = HeaderValue::from_str(&disposition) {
            response_headers.insert(header::CONTENT_DISPOSITION, value);
        }
        if method == Method::HEAD {
            *response.body_mut() = Body::empty();
        }
    }
    Ok(response)
}

async fn admin_list(
    State(app): State<App>,
    Path(platform): Path<String>,
) -> Result<Response, NoteError> {
    let platform = parse_platform(&platform)?;
    let rows = app_releases::list(&app.store, platform).await?;
    let views: Vec<_> = rows
        .into_iter()
        .map(|r| AdminReleaseView::from_record(r, platform))
        .collect();
    Ok(Json(serde_json::json!({ "releases": views })).into_response())
}

async fn admin_upload(
    State(app): State<App>,
    Path(platform): Path<String>,
    headers: HeaderMap,
    multipart: std::result::Result<Multipart, MultipartRejection>,
) -> Result<Response, NoteError> {
    let platform = parse_platform(&platform)?;
    let mut multipart = multipart
        .map_err(|_| NoteError::invalid("invalid_multipart", "Invalid multipart release upload"))?;
    let mut version: Option<String> = None;
    let mut filename: Option<String> = None;
    let mut version_code: Option<i64> = None;
    let mut release_notes: Option<String> = None;
    let mut channel: Option<String> = None;
    let mut activate = true;
    let mut file_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| NoteError::invalid("invalid_multipart", "Malformed multipart field"))?
    {
        let name = field.name().unwrap_or("").to_owned();
        match name.as_str() {
            "file" => {
                if filename.is_none() {
                    filename = field.file_name().map(str::to_owned);
                }
                let bytes = field.bytes().await.map_err(|_| {
                    NoteError::invalid("invalid_multipart", "Failed reading release file upload")
                })?;
                file_bytes = Some(bytes.to_vec());
            }
            "version" => {
                let text = field.text().await.map_err(|_| {
                    NoteError::invalid("invalid_multipart", "Invalid version field")
                })?;
                version = Some(text);
            }
            "filename" => {
                let text = field.text().await.map_err(|_| {
                    NoteError::invalid("invalid_multipart", "Invalid filename field")
                })?;
                if !text.trim().is_empty() {
                    filename = Some(text);
                }
            }
            "version_code" => {
                let text = field.text().await.map_err(|_| {
                    NoteError::invalid("invalid_multipart", "Invalid version_code field")
                })?;
                if !text.trim().is_empty() {
                    let parsed = text.trim().parse::<i64>().map_err(|_| {
                        NoteError::invalid("invalid_version_code", "version_code must be integer")
                    })?;
                    version_code = Some(parsed);
                }
            }
            "release_notes" => {
                let text = field.text().await.map_err(|_| {
                    NoteError::invalid("invalid_multipart", "Invalid release_notes field")
                })?;
                if !text.trim().is_empty() {
                    release_notes = Some(text);
                }
            }
            "channel" => {
                let text = field.text().await.map_err(|_| {
                    NoteError::invalid("invalid_multipart", "Invalid channel field")
                })?;
                if !text.trim().is_empty() {
                    channel = Some(text.trim().to_owned());
                }
            }
            "activate" => {
                let text = field.text().await.map_err(|_| {
                    NoteError::invalid("invalid_multipart", "Invalid activate field")
                })?;
                activate = match text.trim() {
                    "true" | "1" | "" => true,
                    "false" | "0" => false,
                    _ => {
                        return Err(NoteError::invalid(
                            "invalid_activate",
                            "activate must be true or false",
                        ));
                    }
                };
            }
            _ => {}
        }
    }

    let Some(version) = version else {
        return Err(NoteError::invalid(
            "missing_version",
            "version field is required",
        ));
    };
    let Some(bytes) = file_bytes else {
        return Err(NoteError::invalid("missing_file", "file field is required"));
    };
    let default_name = match platform {
        ReleasePlatform::Android => "annotations-android.apk",
        ReleasePlatform::LinuxX64 => "annotations-linux-x64.tar.gz",
    };
    let filename = filename.unwrap_or_else(|| default_name.to_owned());
    let created_by = headers
        .get("x-uuid")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let record = release_service::upload_and_create(
        &app.store,
        CreateReleaseInput {
            platform,
            version,
            filename,
            bytes,
            version_code,
            release_notes,
            channel,
            activate,
            created_by,
        },
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "release": AdminReleaseView::from_record(record, platform) })),
    )
        .into_response())
}

async fn admin_activate(
    State(app): State<App>,
    Path((platform, release_id)): Path<(String, String)>,
) -> Result<Response, NoteError> {
    let platform = parse_platform(&platform)?;
    let record = app_releases::activate(&app.store, platform, &release_id).await?;
    Ok(
        Json(serde_json::json!({ "release": AdminReleaseView::from_record(record, platform) }))
            .into_response(),
    )
}

async fn admin_delete(
    State(app): State<App>,
    Path((platform, release_id)): Path<(String, String)>,
) -> Result<StatusCode, NoteError> {
    let platform = parse_platform(&platform)?;
    app_releases::delete(&app.store, platform, &release_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
