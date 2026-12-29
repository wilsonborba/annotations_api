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
use serde::{Deserialize, Serialize};
use std::{
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const MULTIPART_OVERHEAD_BYTES: usize = 256 * 1024;

#[derive(Serialize)]
struct Availability {
    available: bool,
    version: Option<String>,
    filename: Option<String>,
    size_bytes: Option<u64>,
    sha256: Option<String>,
    download_path: &'static str,
    source: Option<&'static str>,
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
        .route("/downloads/macos", get(macos_metadata))
        .route("/downloads/macos/installer", get(macos_installer_metadata))
        .route(
            "/downloads/macos/installer.dmg",
            get(macos_installer_download).head(macos_installer_download),
        )
        .route(
            "/downloads/macos/development.zip",
            get(macos_download).head(macos_download),
        )
        .route("/downloads/ios", get(ios_metadata))
        .route(
            "/downloads/ios/manual.ipa",
            get(ios_download).head(ios_download),
        )
        .merge(admin)
}

fn parse_platform(raw: &str) -> Result<ReleasePlatform, NoteError> {
    ReleasePlatform::parse(raw).ok_or_else(|| {
        NoteError::invalid(
            "invalid_platform",
            "Platform must be android, linux-x64, macos, or ios",
        )
    })
}

async fn android_metadata(State(app): State<App>) -> Result<Response, NoteError> {
    metadata(&app, ReleasePlatform::Android).await
}

async fn linux_metadata(State(app): State<App>) -> Result<Response, NoteError> {
    metadata(&app, ReleasePlatform::LinuxX64).await
}

async fn macos_metadata(State(app): State<App>) -> Result<Response, NoteError> {
    metadata(&app, ReleasePlatform::Macos).await
}

async fn ios_metadata(State(app): State<App>) -> Result<Response, NoteError> {
    metadata(&app, ReleasePlatform::Ios).await
}

#[derive(Clone, Debug)]
struct GithubAssetMeta {
    installer: bool,
    platform: ReleasePlatform,
    prerelease: bool,
    version: String,
    filename: String,
    size_bytes: u64,
    sha256: String,
    download_url: String,
}

#[derive(Deserialize)]
struct GithubReleaseResponse {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GithubReleaseAsset>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

#[derive(Deserialize)]
struct GithubReleaseAsset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

type GithubReleaseCache = std::collections::HashMap<String, (Instant, Vec<GithubAssetMeta>)>;

static GITHUB_CACHE: OnceLock<Mutex<GithubReleaseCache>> = OnceLock::new();

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

fn is_trusted_github_asset_url(url: &reqwest::Url, allow_loopback: bool) -> bool {
    if allow_loopback && url.scheme() == "http" && url.host_str().is_some_and(is_loopback_host) {
        return true;
    }
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host == "github.com" || host.ends_with(".githubusercontent.com"))
}

fn trusted_redirect_policy(allow_loopback: bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 6 {
            return attempt.error("too many redirects");
        }
        if is_trusted_github_asset_url(attempt.url(), allow_loopback) {
            attempt.follow()
        } else {
            attempt.error("untrusted redirect target")
        }
    })
}

fn github_client() -> Result<reqwest::Client, NoteError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::limited(6))
        .user_agent("annotations-api/2.10")
        .build()
        .map_err(|_| NoteError::from(crate::core::Error::unavailable()))
}

fn valid_hex_sha256(raw: &str) -> Option<String> {
    let hex = raw
        .trim()
        .strip_prefix("sha256:")
        .unwrap_or(raw.trim())
        .to_ascii_lowercase();
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

const MAC_INSTALLER_PATH: &str = "/downloads/macos/installer.dmg";

fn mac_installer_name(version: &str) -> String {
    format!("annotations-{version}-macos-universal-development.dmg")
}

async fn github_assets(api_url: &str) -> Result<Vec<GithubAssetMeta>, NoteError> {
    if api_url.trim().is_empty() {
        return Err(NoteError::from(crate::core::Error::unavailable()));
    }
    let cache = GITHUB_CACHE.get_or_init(|| Mutex::new(GithubReleaseCache::new()));
    if let Ok(guard) = cache.lock()
        && let Some((at, assets)) = guard.get(api_url)
        && at.elapsed() < Duration::from_secs(300)
    {
        return Ok(assets.clone());
    }
    let client = github_client()?;
    let payload: serde_json::Value = client
        .get(api_url)
        .header(header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?
        .error_for_status()
        .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?
        .json()
        .await
        .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?;
    let releases: Vec<GithubReleaseResponse> = serde_json::from_value(if payload.is_array() {
        payload
    } else {
        serde_json::json!([payload])
    })
    .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?;
    let mut out: Vec<GithubAssetMeta> = Vec::new();
    for release in releases.into_iter().take(100) {
        if release.draft {
            continue;
        }
        if ReleasePlatform::ALL.into_iter().all(|p| {
            out.iter()
                .any(|a| a.platform == p && !a.installer && !a.prerelease)
        }) {
            break;
        }
        let version = release.tag_name.trim().trim_start_matches('v').to_owned();
        if version.is_empty() {
            return Err(NoteError::from(crate::core::Error::unavailable()));
        }
        let sums_url = release
            .assets
            .iter()
            .find(|a| a.name == "SHA256SUMS")
            .map(|a| a.browser_download_url.clone());
        let mut sum_by_name = std::collections::HashMap::new();
        let needs_sums = release.assets.iter().any(|a| {
            ReleasePlatform::from_github_asset(&a.name).is_some()
                && a.digest.as_deref().and_then(valid_hex_sha256).is_none()
        });
        if needs_sums
            && let Some(url) = sums_url
            && let Ok(resp) = client.get(&url).send().await
            && let Ok(text) = resp.text().await
        {
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                if let (Some(hash), Some(name)) = (parts.next(), parts.next())
                    && let Some(clean) = valid_hex_sha256(hash)
                {
                    let fname = name.trim_start_matches("./").trim_start_matches('*');
                    sum_by_name.insert(fname.to_owned(), clean);
                }
            }
        }
        for asset in release.assets {
            let installer = asset.name == mac_installer_name(&version);
            let platform = if installer {
                ReleasePlatform::Macos
            } else if let Some(platform) = ReleasePlatform::from_github_asset(&asset.name) {
                platform
            } else {
                continue;
            };
            let sha256 = asset
                .digest
                .as_deref()
                .and_then(valid_hex_sha256)
                .or_else(|| sum_by_name.get(&asset.name).cloned());
            let Some(sha256) = sha256 else {
                continue;
            };
            if asset.size == 0 {
                continue;
            }
            out.push(GithubAssetMeta {
                platform,
                installer,
                prerelease: release.prerelease,
                version: version.clone(),
                filename: asset.name,
                size_bytes: asset.size,
                sha256,
                download_url: asset.browser_download_url,
            });
        }
    }
    if let Ok(mut guard) = cache.lock() {
        guard.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
        if guard.len() >= 16 {
            guard.clear();
        }
        guard.insert(api_url.to_owned(), (Instant::now(), out.clone()));
    }
    Ok(out)
}

async fn github_asset_for(
    app: &App,
    platform: ReleasePlatform,
) -> Result<Option<GithubAssetMeta>, NoteError> {
    if app.store.github_release_api_url.trim().is_empty() {
        return Ok(None);
    }
    // A single-platform latest tag must never replace or hide another active
    // release. With an active pointer, resolve its tag and require exact bytes.
    // Without one, use bounded published history independently per platform,
    // preferring non-prerelease releases and falling back to prereleases only
    // when no stable release carries an asset for that platform.
    let active = app_releases::get_active(&app.store, platform).await?;
    let configured = app.store.github_release_api_url.trim();
    let api_url = if let Some(root) = configured.strip_suffix("/latest") {
        match &active {
            Some(release) => format!("{root}/tags/v{}", release.version),
            None => format!("{root}?per_page=100"),
        }
    } else {
        configured.to_owned()
    };
    let assets = github_assets(&api_url).await?;
    if let Some(release) = active {
        return Ok(assets.into_iter().find(|a| {
            a.platform == platform
                && !a.installer
                && a.version == release.version
                && a.sha256 == release.sha256
                && a.size_bytes == release.size_bytes
        }));
    }
    let stable = assets
        .iter()
        .find(|a| a.platform == platform && !a.installer && !a.prerelease)
        .cloned();
    if stable.is_some() {
        return Ok(stable);
    }
    Ok(assets
        .into_iter()
        .find(|a| a.platform == platform && !a.installer && a.prerelease))
}

async fn metadata(app: &App, platform: ReleasePlatform) -> Result<Response, NoteError> {
    let release = app_releases::get_active(&app.store, platform).await?;
    if let Some(release) = &release {
        let mut probe_headers = HeaderMap::new();
        probe_headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-0"));
        match stream_checked(
            app,
            &release.fsm_key,
            release.size_bytes,
            &release.sha256,
            HeaderValue::from_static(platform.content_type()),
            &probe_headers,
            true,
        )
        .await
        {
            Ok(_) => {
                return Ok(Json(Availability {
                    available: true,
                    version: Some(release.version.clone()),
                    filename: Some(release.filename.clone()),
                    size_bytes: Some(release.size_bytes),
                    sha256: Some(release.sha256.clone()),
                    download_path: platform.download_path(),
                    source: Some("fsm"),
                })
                .into_response());
            }
            Err(err) => {
                if app.store.github_release_api_url.trim().is_empty() {
                    return Err(err);
                }
            }
        }
    }
    if let Some(gh) = github_asset_for(app, platform).await? {
        return Ok(Json(Availability {
            available: true,
            version: Some(gh.version),
            filename: Some(gh.filename),
            size_bytes: Some(gh.size_bytes),
            sha256: Some(gh.sha256),
            download_path: platform.download_path(),
            source: Some("github"),
        })
        .into_response());
    }
    Ok(Json(Availability {
        available: false,
        version: None,
        filename: None,
        size_bytes: None,
        sha256: None,
        download_path: platform.download_path(),
        source: None,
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

async fn macos_download(
    State(app): State<App>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, NoteError> {
    download(&app, ReleasePlatform::Macos, method, &headers).await
}

async fn macos_installer_asset(app: &App) -> Result<Option<GithubAssetMeta>, NoteError> {
    let configured = app.store.github_release_api_url.trim();
    if configured.is_empty() {
        return Ok(None);
    }
    if let Some(active) = app_releases::get_active(&app.store, ReleasePlatform::Macos).await? {
        let api_url = configured
            .strip_suffix("/latest")
            .map(|root| format!("{root}/tags/v{}", active.version))
            .unwrap_or_else(|| configured.to_owned());
        let assets = github_assets(&api_url).await?;
        // A companion installer is published for the same verified active ZIP release.
        if !assets.iter().any(|asset| {
            !asset.installer
                && asset.platform == ReleasePlatform::Macos
                && asset.version == active.version
                && asset.sha256 == active.sha256
                && asset.size_bytes == active.size_bytes
        }) {
            return Ok(None);
        }
        return Ok(assets
            .into_iter()
            .find(|asset| asset.installer && asset.version == active.version));
    }
    let assets = github_assets(configured).await?;
    Ok(assets.into_iter().find(|asset| asset.installer))
}

async fn macos_installer_metadata(State(app): State<App>) -> Result<Json<Availability>, NoteError> {
    let asset = macos_installer_asset(&app).await?;
    if let Some(asset) = &asset {
        stream_github_asset(
            asset,
            ReleasePlatform::Macos,
            Method::HEAD,
            &HeaderMap::new(),
        )
        .await?;
    }
    Ok(Json(Availability {
        available: asset.is_some(),
        version: asset.as_ref().map(|asset| asset.version.clone()),
        filename: asset.as_ref().map(|asset| asset.filename.clone()),
        size_bytes: asset.as_ref().map(|asset| asset.size_bytes),
        sha256: asset.as_ref().map(|asset| asset.sha256.clone()),
        download_path: MAC_INSTALLER_PATH,
        source: asset.as_ref().map(|_| "github"),
    }))
}

async fn macos_installer_download(
    State(app): State<App>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, NoteError> {
    let Some(asset) = macos_installer_asset(&app).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    stream_github_asset(&asset, ReleasePlatform::Macos, method, &headers).await
}

async fn ios_download(
    State(app): State<App>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, NoteError> {
    download(&app, ReleasePlatform::Ios, method, &headers).await
}

fn attach_download_headers(response: &mut Response, filename: &str, sha256: &str, head: bool) {
    if response.status() != StatusCode::RANGE_NOT_SATISFIABLE {
        let response_headers = response.headers_mut();
        if let Ok(etag) = HeaderValue::from_str(&format!("\"{sha256}\"")) {
            response_headers.insert(header::ETAG, etag);
        }
        let ascii_name = filename.replace(['"', '\\', '\r', '\n'], "_");
        let disposition = format!(
            "attachment; filename=\"{ascii_name}\"; filename*=UTF-8''{}",
            url::form_urlencoded::byte_serialize(filename.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        );
        if let Ok(value) = HeaderValue::from_str(&disposition) {
            response_headers.insert(header::CONTENT_DISPOSITION, value);
        }
        if head {
            *response.body_mut() = Body::empty();
        }
    }
}

async fn stream_github_asset(
    gh: &GithubAssetMeta,
    platform: ReleasePlatform,
    method: Method,
    headers: &HeaderMap,
) -> Result<Response, NoteError> {
    let parsed = reqwest::Url::parse(&gh.download_url)
        .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?;
    let allow_loopback =
        parsed.scheme() == "http" && parsed.host_str().is_some_and(is_loopback_host);
    if !is_trusted_github_asset_url(&parsed, allow_loopback) {
        return Err(NoteError::from(crate::core::Error::unavailable()));
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(900))
        .redirect(trusted_redirect_policy(allow_loopback))
        .user_agent("annotations-api/2.10")
        .build()
        .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?;
    let mut req = client.request(
        if method == Method::HEAD {
            reqwest::Method::HEAD
        } else {
            reqwest::Method::GET
        },
        parsed,
    );
    let expected_etag = format!("\"{}\"", gh.sha256);
    let if_range_matches = headers
        .get(header::IF_RANGE)
        .is_none_or(|v| v.as_bytes() == expected_etag.as_bytes());
    if if_range_matches && let Some(range) = headers.get(header::RANGE) {
        req = req.header(header::RANGE, range);
    }
    let upstream = req
        .send()
        .await
        .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?;
    if upstream.status() == StatusCode::RANGE_NOT_SATISFIABLE {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
        let h = response.headers_mut();
        h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        if let Some(cr) = upstream.headers().get(header::CONTENT_RANGE).cloned() {
            h.insert(header::CONTENT_RANGE, cr);
        }
        return Ok(response);
    }
    if !upstream.status().is_success() {
        return Err(NoteError::from(crate::core::Error::unavailable()));
    }
    let status = upstream.status();
    let header_len = upstream
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| !(method == Method::HEAD && status == StatusCode::OK && n == 0));
    let content_length = header_len
        .or_else(|| {
            upstream
                .content_length()
                .filter(|&n| !(method == Method::HEAD && status == StatusCode::OK && n == 0))
        })
        .or_else(|| (status == StatusCode::OK).then_some(gh.size_bytes));
    let content_range = upstream.headers().get(header::CONTENT_RANGE).cloned();
    let mut response = if method == Method::HEAD {
        Response::new(Body::empty())
    } else {
        Response::new(Body::from_stream(upstream.bytes_stream()))
    };
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(if gh.installer {
            "application/x-apple-diskimage"
        } else {
            platform.content_type()
        }),
    );
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Some(len) = content_length {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    }
    if let Some(cr) = content_range {
        h.insert(header::CONTENT_RANGE, cr);
    }
    attach_download_headers(
        &mut response,
        &gh.filename,
        &gh.sha256,
        method == Method::HEAD,
    );
    Ok(response)
}

async fn download(
    app: &App,
    platform: ReleasePlatform,
    method: Method,
    headers: &HeaderMap,
) -> Result<Response, NoteError> {
    if let Some(release) = app_releases::get_active(&app.store, platform).await? {
        match stream_checked(
            app,
            &release.fsm_key,
            release.size_bytes,
            &release.sha256,
            HeaderValue::from_static(platform.content_type()),
            headers,
            method == Method::HEAD,
        )
        .await
        {
            Ok(mut response) => {
                attach_download_headers(
                    &mut response,
                    &release.filename,
                    &release.sha256,
                    method == Method::HEAD,
                );
                return Ok(response);
            }
            Err(err) => {
                if app.store.github_release_api_url.trim().is_empty() {
                    return Err(err);
                }
            }
        }
    }
    if let Some(gh) = github_asset_for(app, platform).await? {
        return stream_github_asset(&gh, platform, method, headers).await;
    }
    Ok(StatusCode::NOT_FOUND.into_response())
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
    let filename = filename.unwrap_or_else(|| platform.default_filename().to_owned());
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
