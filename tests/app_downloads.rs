use annotations_api::{
    core::Settings,
    dal::{Store, files::Files},
    domain::App,
    presentation,
};
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, Request, Response, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::RwLock, task::JoinHandle};
use tower::ServiceExt;

const FSM_TOKEN: &str = "fixture-fsm-token";
const RELEASE_KEY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ADMIN: (&str, &str) = ("x-access-level", "1");

#[derive(Clone)]
struct FakeArtifact {
    status: StatusCode,
    bytes: Vec<u8>,
    etag: String,
    content_type: String,
    reported_size: u64,
}

#[derive(Clone)]
struct FakeFsm {
    upload_delay: Arc<RwLock<Duration>>,
    artifact: Arc<RwLock<FakeArtifact>>,
    auth_headers: Arc<Mutex<Vec<String>>>,
}

struct FakeServer {
    base_url: String,
    state: FakeFsm,
    task: JoinHandle<()>,
}

async fn fake_media(
    State(state): State<FakeFsm>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response<Body> {
    state.auth_headers.lock().unwrap().push(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned(),
    );
    if key != RELEASE_KEY
        || headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            != Some("Bearer fixture-fsm-token")
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let artifact = state.artifact.read().await.clone();
    if artifact.status != StatusCode::OK {
        return artifact.status.into_response();
    }
    let range = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|value| value.split_once('-'))
        .and_then(|(first, last)| {
            Some((first.parse::<usize>().ok()?, last.parse::<usize>().ok()?))
        });
    let (status, body, content_range) = match range {
        Some((first, last)) if first <= last && last < artifact.bytes.len() => (
            StatusCode::PARTIAL_CONTENT,
            artifact.bytes[first..=last].to_vec(),
            Some(format!("bytes {first}-{last}/{}", artifact.reported_size)),
        ),
        Some(_) => return StatusCode::RANGE_NOT_SATISFIABLE.into_response(),
        None => (StatusCode::OK, artifact.bytes.clone(), None),
    };
    let mut response = Response::new(Body::from(body.clone()));
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(header::ETAG, HeaderValue::from_str(&artifact.etag).unwrap());
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&artifact.content_type).unwrap(),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(body.len() as u64));
    if let Some(content_range) = content_range {
        h.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&content_range).unwrap(),
        );
    }
    response
}

async fn fake_upload(State(state): State<FakeFsm>, _body: axum::body::Bytes) -> Response<Body> {
    tokio::time::sleep(*state.upload_delay.read().await).await;
    let artifact = state.artifact.read().await.clone();
    axum::Json(serde_json::json!({
        "item": {
            "key": RELEASE_KEY,
            "filename": "annotations-android.apk",
            "content_type": artifact.content_type,
            "size_bytes": artifact.bytes.len() as i64,
            "album": "app-releases",
            "checksum_sha256": format!("{:x}", Sha256::digest(&artifact.bytes)),
        }
    }))
    .into_response()
}

async fn start_fake_fsm(bytes: &[u8]) -> FakeServer {
    let state = FakeFsm {
        upload_delay: Arc::new(RwLock::new(Duration::ZERO)),
        artifact: Arc::new(RwLock::new(FakeArtifact {
            status: StatusCode::OK,
            bytes: bytes.to_vec(),
            etag: format!("\"{:x}\"", Sha256::digest(bytes)),
            content_type: "application/vnd.android.package-archive".into(),
            reported_size: bytes.len() as u64,
        })),
        auth_headers: Arc::new(Mutex::new(Vec::new())),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/annotations/media", axum::routing::post(fake_upload))
        .route(
            "/annotations/media/{key}",
            get(fake_media).delete(|| async { StatusCode::NO_CONTENT }),
        )
        .with_state(state.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    FakeServer {
        base_url: format!("http://{addr}"),
        state,
        task,
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

async fn call(
    router: &Router,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    body: Body,
) -> Reply {
    let mut builder = Request::builder().method(method).uri(path);
    for &(k, v) in extra {
        builder = builder.header(k, v);
    }
    let response = router
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    Reply {
        status,
        headers,
        body: bytes,
    }
}

fn multipart_body(
    boundary: &str,
    version: &str,
    filename: &str,
    file_bytes: &[u8],
    extra_fields: &[(&str, &str)],
) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in std::iter::once(&("version", version)).chain(extra_fields.iter()) {
        out.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                .as_bytes(),
        );
    }
    out.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n")
            .as_bytes(),
    );
    out.extend_from_slice(file_bytes);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

#[tokio::test]
async fn empty_db_releases_are_unavailable() {
    let store = Store::fixture().await;
    let router = presentation::router(App { store });
    for (meta, bin) in [
        ("/downloads/android", "/downloads/android/apk"),
        ("/downloads/linux-x64", "/downloads/linux-x64/tar.gz"),
        ("/downloads/macos", "/downloads/macos/development.zip"),
        ("/downloads/ios", "/downloads/ios/manual.ipa"),
    ] {
        let r = call(&router, "GET", meta, &[], Body::empty()).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.json()["available"], false);
        assert_eq!(r.json()["source"], serde_json::Value::Null);
        assert_eq!(r.json()["download_path"], bin);
        let dl = call(&router, "GET", bin, &[], Body::empty()).await;
        assert_eq!(dl.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn admin_download_crud_requires_admin_and_serves_verified_releases() {
    let store = Store::fixture().await;
    let router = presentation::router(App {
        store: store.clone(),
    });
    let apk_v1 = b"PK\x03\x04annotations-apk-v1-payload".to_vec();
    let apk_v2 = b"PK\x03\x04annotations-apk-v2-payload".to_vec();
    let tgz_v1 = [0x1f, 0x8b, 0x08, 0x00, b'l', b'i', b'n', b'u', b'x'].to_vec();

    // Non-admin rejected across all admin download endpoints.
    assert_eq!(
        call(
            &router,
            "GET",
            "/admin/downloads/android",
            &[],
            Body::empty()
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &router,
            "POST",
            "/admin/downloads/android",
            &[("x-access-level", "0")],
            Body::empty(),
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );

    // Invalid magic bytes rejected.
    let bad_body = multipart_body("B0", "2.0.0", "bad.apk", b"not-a-zip", &[]);
    let bad = call(
        &router,
        "POST",
        "/admin/downloads/android",
        &[ADMIN, ("content-type", "multipart/form-data; boundary=B0")],
        Body::from(bad_body),
    )
    .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Upload Android v1 (activated by default).
    let up1_body = multipart_body(
        "B1",
        "2.0.0+1",
        "annotations-android.apk",
        &apk_v1,
        &[("version_code", "1"), ("channel", "stable")],
    );
    let up1 = call(
        &router,
        "POST",
        "/admin/downloads/android",
        &[
            ADMIN,
            ("content-type", "multipart/form-data; boundary=B1"),
            ("x-uuid", "admin-user"),
        ],
        Body::from(up1_body),
    )
    .await;
    assert_eq!(up1.status, StatusCode::CREATED);
    let rel1 = up1.json()["release"].clone();
    let rel1_id = rel1["release_id"].as_str().unwrap().to_owned();
    assert_eq!(rel1["is_active"], true);
    assert_eq!(rel1["sha256"], format!("{:x}", Sha256::digest(&apk_v1)));

    // Duplicate version rejected with 409.
    let dup_body = multipart_body("B1D", "2.0.0+1", "annotations-android.apk", &apk_v1, &[]);
    let dup = call(
        &router,
        "POST",
        "/admin/downloads/android",
        &[ADMIN, ("content-type", "multipart/form-data; boundary=B1D")],
        Body::from(dup_body),
    )
    .await;
    assert_eq!(dup.status, StatusCode::CONFLICT);

    // Upload Linux x64 archive independently.
    let up_linux_body = multipart_body("B2", "2.0.0", "annotations-linux-x64.tar.gz", &tgz_v1, &[]);
    let up_linux = call(
        &router,
        "POST",
        "/admin/downloads/linux-x64",
        &[ADMIN, ("content-type", "multipart/form-data; boundary=B2")],
        Body::from(up_linux_body),
    )
    .await;
    assert_eq!(up_linux.status, StatusCode::CREATED);

    // Public metadata never leaks fsm_key.
    let meta = call(&router, "GET", "/downloads/android", &[], Body::empty()).await;
    assert_eq!(meta.status, StatusCode::OK);
    let mj = meta.json();
    assert_eq!(mj["available"], true);
    assert_eq!(mj["version"], "2.0.0+1");
    assert!(mj.get("fsm_key").is_none());

    // Public binary download + Range + HEAD.
    let dl = call(&router, "GET", "/downloads/android/apk", &[], Body::empty()).await;
    assert_eq!(dl.status, StatusCode::OK);
    assert_eq!(dl.body, apk_v1);
    assert_eq!(
        dl.headers[header::CONTENT_TYPE],
        "application/vnd.android.package-archive"
    );
    let head = call(
        &router,
        "HEAD",
        "/downloads/android/apk",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    assert_eq!(
        head.headers[header::CONTENT_LENGTH],
        apk_v1.len().to_string()
    );

    let linux_dl = call(
        &router,
        "GET",
        "/downloads/linux-x64/tar.gz",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(linux_dl.status, StatusCode::OK);
    assert_eq!(linux_dl.body, tgz_v1);

    // Upload Android v2 unactivated, then activate it and delete v1.
    let up2_body = multipart_body(
        "B3",
        "2.0.1+2",
        "annotations-android-2.0.1.apk",
        &apk_v2,
        &[("activate", "false")],
    );
    let up2 = call(
        &router,
        "POST",
        "/admin/downloads/android",
        &[ADMIN, ("content-type", "multipart/form-data; boundary=B3")],
        Body::from(up2_body),
    )
    .await;
    assert_eq!(up2.status, StatusCode::CREATED);
    let rel2_id = up2.json()["release"]["release_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(up2.json()["release"]["is_active"], false);

    let act = call(
        &router,
        "POST",
        &format!("/admin/downloads/android/{rel2_id}/activate"),
        &[ADMIN],
        Body::empty(),
    )
    .await;
    assert_eq!(act.status, StatusCode::OK);
    assert_eq!(act.json()["release"]["is_active"], true);

    let active_dl = call(&router, "GET", "/downloads/android/apk", &[], Body::empty()).await;
    assert_eq!(active_dl.body, apk_v2);

    // The active Android pointer is a deletion guard, including operator mistakes.
    let protected = call(
        &router,
        "DELETE",
        &format!("/admin/downloads/android/{rel2_id}"),
        &[ADMIN],
        Body::empty(),
    )
    .await;
    assert_eq!(protected.status, StatusCode::UNPROCESSABLE_ENTITY);
    let still_active = call(&router, "GET", "/downloads/android/apk", &[], Body::empty()).await;
    assert_eq!(still_active.body, apk_v2);

    // Delete rel1 cleans Postgres, CouchDB doc and FSM entry.
    let del = call(
        &router,
        "DELETE",
        &format!("/admin/downloads/android/{rel1_id}"),
        &[ADMIN],
        Body::empty(),
    )
    .await;
    assert_eq!(del.status, StatusCode::NO_CONTENT);
    let list = call(
        &router,
        "GET",
        "/admin/downloads/android",
        &[ADMIN],
        Body::empty(),
    )
    .await;
    assert_eq!(list.json()["releases"].as_array().unwrap().len(), 1);
    assert!(
        store
            .docs
            .get(rel1["fsm_key"].as_str().unwrap())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn upstream_fsm_header_mismatch_fails_closed_with_503() {
    let bytes = b"PK\x03\x04verified-release-bytes";
    let fsm = start_fake_fsm(bytes).await;
    let mut store = Store::fixture().await;
    let mut settings = Settings::load();
    settings.fsm_url = fsm.base_url.clone();
    settings.fsm_key = FSM_TOKEN.to_owned();
    store.files = Files::with_limit(settings, Duration::from_secs(2)).unwrap();
    let router = presentation::router(App { store });

    let up_body = multipart_body("BF", "2.0.0", "annotations-android.apk", bytes, &[]);
    let up = call(
        &router,
        "POST",
        "/admin/downloads/android",
        &[ADMIN, ("content-type", "multipart/form-data; boundary=BF")],
        Body::from(up_body),
    )
    .await;
    assert_eq!(up.status, StatusCode::CREATED);

    let ok = call(
        &router,
        "GET",
        "/downloads/android/apk",
        &[("range", "bytes=0-3")],
        Body::empty(),
    )
    .await;
    assert_eq!(ok.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(ok.body, &bytes[0..=3]);

    // Tamper upstream ETag -> metadata & HEAD fail closed with 503.
    fsm.state.artifact.write().await.etag =
        "\"0000000000000000000000000000000000000000000000000000000000000000\"".into();
    assert_eq!(
        call(&router, "GET", "/downloads/android", &[], Body::empty())
            .await
            .status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        call(
            &router,
            "HEAD",
            "/downloads/android/apk",
            &[],
            Body::empty()
        )
        .await
        .status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    fsm.task.abort();
}

#[tokio::test]
async fn github_release_fallback_proxies_metadata_and_apk_bytes_through_api() {
    let apk_bytes = b"PK\x03\x04mock-apk-payload".to_vec();
    let sha = format!("{:x}", Sha256::digest(&apk_bytes));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let base_meta = base.clone();
    let apk_serve = apk_bytes.clone();
    let sha_serve = sha.clone();
    let gh_app = Router::new()
        .route(
            "/release",
            get(move || {
                let b = base_meta.clone();
                let s = sha_serve.clone();
                let sz = apk_serve.len() as u64;
                async move {
                    axum::Json(serde_json::json!({
                        "tag_name": "v2.2.3",
                        "assets": [{
                            "name": "annotations-android.apk",
                            "size": sz,
                            "digest": format!("sha256:{s}"),
                            "browser_download_url": format!("{b}/asset.apk")
                        }]
                    }))
                }
            }),
        )
        .route(
            "/asset.apk",
            get(move || {
                let body = apk_bytes.clone();
                async move {
                    (
                        [(
                            header::CONTENT_TYPE,
                            "application/vnd.android.package-archive",
                        )],
                        body,
                    )
                }
            }),
        );
    let task = tokio::spawn(async move {
        axum::serve(listener, gh_app).await.unwrap();
    });

    let mut store = Store::fixture().await;
    store.github_release_api_url = format!("{base}/release");
    let router = presentation::router(App { store });

    let meta = call(&router, "GET", "/downloads/android", &[], Body::empty()).await;
    assert_eq!(meta.status, StatusCode::OK);
    let j = meta.json();
    assert_eq!(j["available"], true);
    assert_eq!(j["version"], "2.2.3");
    assert_eq!(j["filename"], "annotations-android.apk");
    assert_eq!(j["sha256"], sha);
    assert_eq!(j["download_path"], "/downloads/android/apk");

    let dl = call(&router, "GET", "/downloads/android/apk", &[], Body::empty()).await;
    assert_eq!(dl.status, StatusCode::OK);
    assert_eq!(dl.body, b"PK\x03\x04mock-apk-payload");
    task.abort();
}

#[tokio::test]
async fn release_upload_waits_for_storage_recovery_without_extending_note_uploads() {
    let bytes = b"PK\x03\x04recovered-release";
    let fsm = start_fake_fsm(bytes).await;
    *fsm.state.upload_delay.write().await = Duration::from_millis(250);
    let mut settings = Settings::load();
    settings.fsm_url = fsm.base_url.clone();
    settings.fsm_key = FSM_TOKEN.to_owned();
    let files = Files::with_limit(settings, Duration::from_millis(30)).unwrap();
    let staged = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(staged.path(), bytes).unwrap();
    assert!(
        files
            .upload_path(
                staged.path(),
                "note.pdf",
                "application/pdf",
                "note",
                bytes.len() as i64
            )
            .await
            .is_err()
    );
    let artifact = files
        .upload_release_path(
            staged.path(),
            "annotations-android.apk",
            "application/vnd.android.package-archive",
            "app-releases",
            bytes.len() as i64,
        )
        .await
        .unwrap();
    assert_eq!(
        artifact.checksum_sha256,
        format!("{:x}", Sha256::digest(bytes))
    );
    fsm.task.abort();
}

#[tokio::test]
async fn mixed_github_history_keeps_each_platform_and_pins_active_integrity() {
    use annotations_api::dal::app_releases::{self, NewAppRelease, ReleasePlatform};
    let apk = b"PK\x03\x04android-260".to_vec();
    let linux = b"\x1f\x8blinux-261".to_vec();
    let apk_sha = format!("{:x}", Sha256::digest(&apk));
    let linux_sha = format!("{:x}", Sha256::digest(&linux));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let android_release = serde_json::json!({"tag_name":"v2.6.0","assets":[{"name":"annotations-android.apk","size":apk.len(),"digest":format!("sha256:{apk_sha}"),"browser_download_url":format!("{base}/asset.apk")}]});
    let linux_release = serde_json::json!({"tag_name":"v2.6.1","assets":[{"name":"annotations-linux-x64.tar.gz","size":linux.len(),"digest":format!("sha256:{linux_sha}"),"browser_download_url":format!("{base}/asset.tar.gz")}]});
    let mut unpublished = android_release.clone();
    unpublished["tag_name"] = "v9.9.9".into();
    unpublished["draft"] = true.into();
    let history = serde_json::json!([unpublished, linux_release.clone(), android_release.clone()]);
    let latest = linux_release.clone();
    let tagged_android = android_release.clone();
    let tagged_linux = linux_release.clone();
    let served_apk = apk.clone();
    let served_linux = linux.clone();
    let gh = Router::new()
        .route(
            "/releases/latest",
            get(move || {
                let value = latest.clone();
                async move { axum::Json(value) }
            }),
        )
        .route(
            "/releases",
            get(move || {
                let value = history.clone();
                async move { axum::Json(value) }
            }),
        )
        .route(
            "/releases/tags/v2.6.0",
            get(move || {
                let value = tagged_android.clone();
                async move { axum::Json(value) }
            }),
        )
        .route(
            "/releases/tags/v2.6.1",
            get(move || {
                let value = tagged_linux.clone();
                async move { axum::Json(value) }
            }),
        )
        .route(
            "/asset.apk",
            get(move || {
                let bytes = served_apk.clone();
                async move {
                    (
                        [(
                            header::CONTENT_TYPE,
                            "application/vnd.android.package-archive",
                        )],
                        bytes,
                    )
                }
            }),
        )
        .route(
            "/asset.tar.gz",
            get(move || {
                let bytes = served_linux.clone();
                async move { ([(header::CONTENT_TYPE, "application/gzip")], bytes) }
            }),
        );
    let task = tokio::spawn(async move {
        axum::serve(listener, gh).await.unwrap();
    });
    let mut store = Store::fixture().await;
    store.github_release_api_url = format!("{base}/releases/latest");
    let router = presentation::router(App {
        store: store.clone(),
    });
    // No stable pointer: a newer Linux-only release must not hide Android.
    for (path, version, expected) in [
        ("android", "2.6.0", &apk_sha),
        ("linux-x64", "2.6.1", &linux_sha),
    ] {
        let response = call(
            &router,
            "GET",
            &format!("/downloads/{path}"),
            &[],
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(response.json()["version"], version);
        assert_eq!(response.json()["sha256"], *expected);
    }
    // Active pointers pin exact archived bytes even while FSM has no copy.
    for (platform, version, bytes, sha, filename, id) in [
        (
            ReleasePlatform::Android,
            "2.6.0",
            &apk,
            &apk_sha,
            "annotations-android.apk",
            "android-active",
        ),
        (
            ReleasePlatform::LinuxX64,
            "2.6.1",
            &linux,
            &linux_sha,
            "annotations-linux-x64.tar.gz",
            "linux-active",
        ),
    ] {
        app_releases::insert(
            &store,
            NewAppRelease {
                release_id: id.into(),
                platform,
                version: version.into(),
                fsm_key: RELEASE_KEY.into(),
                sha256: sha.clone(),
                size_bytes: bytes.len() as u64,
                filename: filename.into(),
                activate: true,
                created_by: None,
                document_id: format!("release-{id}"),
                version_code: None,
                release_notes: None,
                channel: Some("stable".into()),
            },
        )
        .await
        .unwrap();
    }
    let android_meta = call(&router, "GET", "/downloads/android", &[], Body::empty()).await;
    assert_eq!(android_meta.json()["version"], "2.6.0");
    assert_eq!(android_meta.json()["sha256"], apk_sha);
    let android_bytes = call(&router, "GET", "/downloads/android/apk", &[], Body::empty()).await;
    assert_eq!(android_bytes.status, StatusCode::OK);
    assert_eq!(android_bytes.body, apk);
    let linux_bytes = call(
        &router,
        "GET",
        "/downloads/linux-x64/tar.gz",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(linux_bytes.status, StatusCode::OK);
    assert_eq!(linux_bytes.body, linux);
    // A same-version artifact with another digest cannot silently replace it.
    sqlx::query("UPDATE app_releases SET sha256=$1 WHERE release_id='android-active'")
        .bind("0".repeat(64))
        .execute(&store.db)
        .await
        .unwrap();
    let rejected = call(&router, "GET", "/downloads/android", &[], Body::empty()).await;
    assert_eq!(rejected.json()["available"], false);
    assert_eq!(
        call(&router, "GET", "/downloads/android/apk", &[], Body::empty())
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    task.abort();
}

#[tokio::test]
async fn apple_github_prerelease_fallback_prefers_stable_and_streams_ranges() {
    let macos_preview = b"PK\x03\x04macos-preview-zip-payload".to_vec();
    let ios_preview = b"PK\x03\x04ios-preview-ipa-payload".to_vec();
    let macos_stable = b"PK\x03\x04macos-stable-zip-payload".to_vec();
    let android_stable = b"PK\x03\x04android-stable-apk".to_vec();
    let android_pre = b"PK\x03\x04android-newer-prerelease".to_vec();
    let macos_preview_sha = format!("{:x}", Sha256::digest(&macos_preview));
    let ios_preview_sha = format!("{:x}", Sha256::digest(&ios_preview));
    let macos_stable_sha = format!("{:x}", Sha256::digest(&macos_stable));
    let android_stable_sha = format!("{:x}", Sha256::digest(&android_stable));
    let android_pre_sha = format!("{:x}", Sha256::digest(&android_pre));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());

    let pre_only_history = serde_json::json!([
        {
            "tag_name": "v2.10.0-rc.1",
            "draft": false,
            "prerelease": true,
            "assets": [
                {
                    "name": "annotations-android.apk",
                    "size": android_pre.len(),
                    "digest": format!("sha256:{android_pre_sha}"),
                    "browser_download_url": format!("{base}/android-pre.apk")
                }
            ]
        },
        {
            "tag_name": "v2.9.2-apple-preview.1",
            "draft": false,
            "prerelease": true,
            "assets": [
                {
                    "name": "annotations-2.9.2-macos-universal-development.zip",
                    "size": macos_preview.len(),
                    "digest": format!("sha256:{macos_preview_sha}"),
                    "browser_download_url": format!("{base}/macos-preview.zip")
                },
                {
                    "name": "annotations-2.9.2-ios-universal-manual.ipa",
                    "size": ios_preview.len(),
                    "digest": format!("sha256:{ios_preview_sha}"),
                    "browser_download_url": format!("{base}/ios-preview.ipa")
                }
            ]
        },
        {
            "tag_name": "v2.9.1",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "annotations-android.apk",
                    "size": android_stable.len(),
                    "digest": format!("sha256:{android_stable_sha}"),
                    "browser_download_url": format!("{base}/android-stable.apk")
                }
            ]
        },
        {
            "tag_name": "v2.9.0",
            "draft": true,
            "prerelease": false,
            "assets": [
                {
                    "name": "annotations-2.9.0-macos-universal-development.zip",
                    "size": 100,
                    "digest": format!("sha256:{}", "a".repeat(64)),
                    "browser_download_url": format!("{base}/draft-macos.zip")
                }
            ]
        }
    ]);
    let stable_history = serde_json::json!([
        {
            "tag_name": "v2.11.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "annotations-2.11.0-macos-universal-development.zip",
                    "size": macos_stable.len(),
                    "digest": format!("sha256:{macos_stable_sha}"),
                    "browser_download_url": format!("{base}/macos-stable.zip")
                }
            ]
        },
        {
            "tag_name": "v2.9.2-apple-preview.1",
            "draft": false,
            "prerelease": true,
            "assets": [
                {
                    "name": "annotations-2.9.2-macos-universal-development.zip",
                    "size": macos_preview.len(),
                    "digest": format!("sha256:{macos_preview_sha}"),
                    "browser_download_url": format!("{base}/macos-preview.zip")
                }
            ]
        }
    ]);

    let mac_prev_bytes = macos_preview.clone();
    let mac_prev_head_len = macos_preview.len();
    let ios_prev_bytes = ios_preview.clone();
    let ios_prev_head_len = ios_preview.len();
    let gh = Router::new()
        .route(
            "/pre/releases",
            get(move || {
                let v = pre_only_history.clone();
                async move { axum::Json(v) }
            }),
        )
        .route(
            "/stable/releases",
            get(move || {
                let v = stable_history.clone();
                async move { axum::Json(v) }
            }),
        )
        .route(
            "/macos-preview.zip",
            get(move |headers: axum::http::HeaderMap| {
                let bytes = mac_prev_bytes.clone();
                async move {
                    if headers.contains_key(header::RANGE) {
                        (
                            StatusCode::PARTIAL_CONTENT,
                            [
                                (header::CONTENT_TYPE, "application/zip".to_owned()),
                                (header::CONTENT_RANGE, format!("bytes 0-3/{}", bytes.len())),
                            ],
                            bytes[..4].to_vec(),
                        )
                            .into_response()
                    } else {
                        ([(header::CONTENT_TYPE, "application/zip")], bytes).into_response()
                    }
                }
            })
            .head(move || async move {
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "application/zip".to_owned()),
                        (header::CONTENT_LENGTH, mac_prev_head_len.to_string()),
                    ],
                )
                    .into_response()
            }),
        )
        .route(
            "/ios-preview.ipa",
            get(move || {
                let bytes = ios_prev_bytes.clone();
                async move { ([(header::CONTENT_TYPE, "application/octet-stream")], bytes) }
            })
            .head(move || async move {
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
                        (header::CONTENT_LENGTH, ios_prev_head_len.to_string()),
                    ],
                )
                    .into_response()
            }),
        )
        .route(
            "/untrusted-redirect.zip",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "https://evil.example.com/payload.zip")],
                )
            }),
        );
    let task = tokio::spawn(async move {
        axum::serve(listener, gh).await.unwrap();
    });

    // 1. Prerelease fallback serves macOS and iOS while Android keeps older stable over newer rc.
    let mut store = Store::fixture().await;
    store.github_release_api_url = format!("{base}/pre/releases/latest");
    let router = presentation::router(App {
        store: store.clone(),
    });

    let android_meta = call(&router, "GET", "/downloads/android", &[], Body::empty()).await;
    assert_eq!(android_meta.status, StatusCode::OK);
    assert_eq!(android_meta.json()["version"], "2.9.1");
    assert_eq!(android_meta.json()["source"], "github");

    let mac_meta = call(&router, "GET", "/downloads/macos", &[], Body::empty()).await;
    assert_eq!(mac_meta.status, StatusCode::OK);
    assert_eq!(mac_meta.json()["available"], true);
    assert_eq!(mac_meta.json()["source"], "github");
    assert_eq!(mac_meta.json()["version"], "2.9.2-apple-preview.1");
    assert_eq!(
        mac_meta.json()["filename"],
        "annotations-2.9.2-macos-universal-development.zip"
    );
    assert_eq!(mac_meta.json()["size_bytes"], macos_preview.len());
    assert_eq!(mac_meta.json()["sha256"], macos_preview_sha);
    assert_eq!(
        mac_meta.json()["download_path"],
        "/downloads/macos/development.zip"
    );

    let ios_meta = call(&router, "GET", "/downloads/ios", &[], Body::empty()).await;
    assert_eq!(ios_meta.status, StatusCode::OK);
    assert_eq!(ios_meta.json()["available"], true);
    assert_eq!(ios_meta.json()["source"], "github");
    assert_eq!(ios_meta.json()["version"], "2.9.2-apple-preview.1");
    assert_eq!(
        ios_meta.json()["filename"],
        "annotations-2.9.2-ios-universal-manual.ipa"
    );
    assert_eq!(ios_meta.json()["size_bytes"], ios_preview.len());
    assert_eq!(ios_meta.json()["sha256"], ios_preview_sha);
    assert_eq!(
        ios_meta.json()["download_path"],
        "/downloads/ios/manual.ipa"
    );

    // HEAD, GET, Range, ETag, Content-Disposition, Content-Length on macOS and iOS.
    let mac_head = call(
        &router,
        "HEAD",
        "/downloads/macos/development.zip",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(mac_head.status, StatusCode::OK);
    assert!(mac_head.body.is_empty());
    assert_eq!(
        mac_head.headers.get(header::CONTENT_LENGTH).unwrap(),
        &macos_preview.len().to_string()
    );
    assert_eq!(
        mac_head.headers.get(header::ETAG).unwrap(),
        &format!("\"{macos_preview_sha}\"")
    );
    assert!(
        mac_head
            .headers
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("annotations-2.9.2-macos-universal-development.zip")
    );

    let mac_range = call(
        &router,
        "GET",
        "/downloads/macos/development.zip",
        &[("range", "bytes=0-3")],
        Body::empty(),
    )
    .await;
    assert_eq!(mac_range.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(mac_range.body, b"PK\x03\x04");

    let ios_head = call(
        &router,
        "HEAD",
        "/downloads/ios/manual.ipa",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(ios_head.status, StatusCode::OK);
    assert!(ios_head.body.is_empty());
    assert_eq!(
        ios_head.headers.get(header::CONTENT_LENGTH).unwrap(),
        &ios_preview.len().to_string()
    );

    let ios_get = call(
        &router,
        "GET",
        "/downloads/ios/manual.ipa",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(ios_get.status, StatusCode::OK);
    assert_eq!(ios_get.body, ios_preview);
    assert_eq!(
        ios_get.headers.get(header::CONTENT_TYPE).unwrap(),
        "application/octet-stream"
    );

    // 2. When a stable macOS release exists, it supersedes the prerelease.
    let mut stable_store = Store::fixture().await;
    stable_store.github_release_api_url = format!("{base}/stable/releases/latest");
    let stable_router = presentation::router(App {
        store: stable_store,
    });
    let stable_mac = call(
        &stable_router,
        "GET",
        "/downloads/macos",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(stable_mac.status, StatusCode::OK);
    assert_eq!(stable_mac.json()["version"], "2.11.0");
    assert_eq!(stable_mac.json()["sha256"], macos_stable_sha);
    assert_eq!(stable_mac.json()["source"], "github");

    // 3. Admin upload/activate validation for macos and ios.
    let boundary = "apple-boundary";
    let mac_bad_magic = multipart_body(
        boundary,
        "2.11.0",
        "annotations-2.11.0-macos-universal-development.zip",
        b"not-a-zip",
        &[],
    );
    let r = call(
        &router,
        "POST",
        "/admin/downloads/macos",
        &[
            ADMIN,
            (
                "content-type",
                &format!("multipart/form-data; boundary={boundary}"),
            ),
        ],
        Body::from(mac_bad_magic),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    let ios_bad_ext = multipart_body(
        boundary,
        "2.11.0",
        "annotations-2.11.0-ios-universal.zip",
        &ios_preview,
        &[],
    );
    let r = call(
        &router,
        "POST",
        "/admin/downloads/ios",
        &[
            ADMIN,
            (
                "content-type",
                &format!("multipart/form-data; boundary={boundary}"),
            ),
        ],
        Body::from(ios_bad_ext),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    let mac_ok = multipart_body(
        boundary,
        "2.11.0",
        "annotations-2.11.0-macos-universal-development.zip",
        &macos_stable,
        &[("activate", "false")],
    );
    let created = call(
        &router,
        "POST",
        "/admin/downloads/macos",
        &[
            ADMIN,
            ("x-uuid", "admin-1"),
            (
                "content-type",
                &format!("multipart/form-data; boundary={boundary}"),
            ),
        ],
        Body::from(mac_ok),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let rel_id = created.json()["release"]["release_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let act = call(
        &router,
        "POST",
        &format!("/admin/downloads/macos/{rel_id}/activate"),
        &[ADMIN],
        Body::empty(),
    )
    .await;
    assert_eq!(act.status, StatusCode::OK);
    let mac_fsm = call(&router, "GET", "/downloads/macos", &[], Body::empty()).await;
    assert_eq!(mac_fsm.status, StatusCode::OK);
    assert_eq!(mac_fsm.json()["source"], "fsm");
    assert_eq!(mac_fsm.json()["version"], "2.11.0");

    let ios_ok = multipart_body(
        boundary,
        "2.11.0",
        "annotations-2.11.0-ios-universal-manual.ipa",
        &ios_preview,
        &[("activate", "true")],
    );
    let created_ios = call(
        &router,
        "POST",
        "/admin/downloads/ios",
        &[
            ADMIN,
            ("x-uuid", "admin-1"),
            (
                "content-type",
                &format!("multipart/form-data; boundary={boundary}"),
            ),
        ],
        Body::from(ios_ok),
    )
    .await;
    assert_eq!(created_ios.status, StatusCode::CREATED);
    let ios_fsm = call(&router, "GET", "/downloads/ios", &[], Body::empty()).await;
    assert_eq!(ios_fsm.status, StatusCode::OK);
    assert_eq!(ios_fsm.json()["source"], "fsm");
    assert_eq!(ios_fsm.json()["version"], "2.11.0");

    // 4. Untrusted redirects off GitHub / githubusercontent hosts are rejected.
    let mut redir_store = Store::fixture().await;
    let redir_history = serde_json::json!([
        {
            "tag_name": "v2.9.2-apple-preview.1",
            "draft": false,
            "prerelease": true,
            "assets": [
                {
                    "name": "annotations-2.9.2-macos-universal-development.zip",
                    "size": macos_preview.len(),
                    "digest": format!("sha256:{macos_preview_sha}"),
                    "browser_download_url": format!("{base}/untrusted-redirect.zip")
                }
            ]
        }
    ]);
    let redir_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redir_base = format!("http://{}", redir_listener.local_addr().unwrap());
    let redir_gh = Router::new().route(
        "/releases",
        get(move || {
            let v = redir_history.clone();
            async move { axum::Json(v) }
        }),
    );
    let redir_task = tokio::spawn(async move {
        axum::serve(redir_listener, redir_gh).await.unwrap();
    });
    redir_store.github_release_api_url = format!("{redir_base}/releases/latest");
    let redir_router = presentation::router(App { store: redir_store });
    let blocked = call(
        &redir_router,
        "GET",
        "/downloads/macos/development.zip",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(blocked.status, StatusCode::SERVICE_UNAVAILABLE);
    redir_task.abort();

    task.abort();
}

#[tokio::test]
async fn macos_installer_is_a_separate_companion_of_the_active_zip() {
    let zip = b"PK\x03\x04legacy-mac-archive";
    let dmg = b"synthetic installer file";
    let zip_sha = format!("{:x}", Sha256::digest(zip));
    let dmg_sha = format!("{:x}", Sha256::digest(dmg));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let release = serde_json::json!({
        "tag_name": "v2.13.0", "draft": false, "prerelease": false,
        "assets": [
            {"name":"annotations-2.13.0-macos-universal-development.zip","size": zip.len(),
             "digest":format!("sha256:{zip_sha}"),"browser_download_url":format!("{base}/mac.zip")},
            {"name":"annotations-2.13.0-macos-universal-development.dmg","size": dmg.len(),
             "digest":format!("sha256:{dmg_sha}"),"browser_download_url":format!("{base}/mac.dmg")}
        ]
    });
    let upstream = Router::new()
        .route(
            "/releases/tags/v2.13.0",
            get(move || {
                let release = release.clone();
                async move { axum::Json(release) }
            }),
        )
        .route(
            "/mac.dmg",
            get(move |headers: axum::http::HeaderMap| async move {
                if headers.get(header::RANGE).is_some() {
                    return (
                        StatusCode::PARTIAL_CONTENT,
                        [(header::CONTENT_RANGE, format!("bytes 0-3/{}", dmg.len()))],
                        dmg[..4].to_vec(),
                    )
                        .into_response();
                }
                dmg.as_slice().into_response()
            })
            .head(move || async move { [(header::CONTENT_LENGTH, dmg.len().to_string())] }),
        );
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let mut store = Store::fixture().await;
    store.github_release_api_url = format!("{base}/releases/latest");
    let router = presentation::router(App { store });
    let missing = call(
        &router,
        "GET",
        "/downloads/macos/installer",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(missing.json()["available"], false);

    let upload = multipart_body(
        "apple-dmg",
        "2.13.0",
        "annotations-2.13.0-macos-universal-development.zip",
        zip,
        &[],
    );
    let stored = call(
        &router,
        "POST",
        "/admin/downloads/macos",
        &[
            ADMIN,
            ("content-type", "multipart/form-data; boundary=apple-dmg"),
        ],
        Body::from(upload),
    )
    .await;
    assert_eq!(stored.status, StatusCode::CREATED, "{:?}", stored.json());
    let legacy = call(&router, "GET", "/downloads/macos", &[], Body::empty()).await;
    assert_eq!(legacy.json()["sha256"], zip_sha);
    assert_eq!(
        legacy.json()["download_path"],
        "/downloads/macos/development.zip"
    );
    let legacy_bytes = call(
        &router,
        "GET",
        "/downloads/macos/development.zip",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(legacy_bytes.body, zip);
    assert_eq!(
        legacy_bytes.headers[header::CONTENT_TYPE],
        "application/zip"
    );

    let metadata = call(
        &router,
        "GET",
        "/downloads/macos/installer",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(metadata.status, StatusCode::OK);
    assert_eq!(metadata.json()["version"], "2.13.0");
    assert_eq!(metadata.json()["sha256"], dmg_sha);
    assert_eq!(metadata.json()["source"], "github");
    let path = "/downloads/macos/installer.dmg";
    assert_eq!(metadata.json()["download_path"], path);
    let head = call(&router, "HEAD", path, &[], Body::empty()).await;
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    assert_eq!(head.headers[header::CONTENT_LENGTH], dmg.len().to_string());
    let full = call(&router, "GET", path, &[], Body::empty()).await;
    assert_eq!(full.body, dmg);
    assert_eq!(
        full.headers[header::CONTENT_TYPE],
        "application/x-apple-diskimage"
    );
    let partial = call(
        &router,
        "GET",
        path,
        &[("range", "bytes=0-3")],
        Body::empty(),
    )
    .await;
    assert_eq!(partial.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.body, dmg[..4]);
}
