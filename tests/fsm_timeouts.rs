//! FSM request limits (fsm#13 follow-up). A download goes to a slow client for
//! minutes, so only a stall of FSM ends it. An upload waits while FSM sends the
//! file to Google Drive. Small requests keep their limit for the whole request.
use annotations_api::{
    core::{STORAGE_REQUEST_TIMEOUT, Settings, storage_upload_timeout},
    dal::files::Files,
};
use axum::{
    Router,
    body::Body,
    routing::{delete, get, post},
};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_millis(300);
const CHUNK: usize = 1000;

fn slow_chunks(count: usize, pause: Duration) -> Body {
    let stream = futures_util::stream::unfold(0usize, move |sent| async move {
        if sent == count {
            return None;
        }
        if sent > 0 {
            tokio::time::sleep(pause).await;
        }
        Some((Ok::<_, std::io::Error>(vec![b'x'; CHUNK]), sent + 1))
    });
    Body::from_stream(stream)
}

/// A fake FSM: `slow` sends 8 chunks over 1.4 s, `stalled` stops after one chunk,
/// and an upload answers after `upload_delay`.
async fn fake_fsm(upload_delay: Duration) -> Files {
    let app = Router::new()
        .route(
            "/annotations/media/slow",
            get(|| async { slow_chunks(8, Duration::from_millis(200)) }),
        )
        .route(
            "/annotations/media/stalled",
            get(|| async { slow_chunks(2, Duration::from_secs(10)) }),
        )
        .route(
            "/annotations/media/{key}",
            delete(|| async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                ""
            }),
        )
        .route(
            "/annotations/albums/{album}",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                "{\"items\":[]}"
            }),
        )
        .route(
            "/annotations/media",
            post(move |body: axum::body::Bytes| async move {
                assert!(!body.is_empty());
                tokio::time::sleep(upload_delay).await;
                axum::Json(serde_json::json!({"item": {
                    "key": "k", "filename": "f.bin", "content_type": "application/octet-stream",
                    "size_bytes": 5, "album": "a", "checksum_sha256": ""
                }}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut settings = Settings::load();
    settings.fsm_url = format!("http://{address}");
    settings.fsm_key = "fixture".into();
    Files::with_limit(settings, LIMIT).unwrap()
}

async fn upload(files: &Files) -> annotations_api::core::Result<annotations_api::dal::files::File> {
    let temp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(temp.path(), b"hello").unwrap();
    files
        .upload_path(temp.path(), "f.bin", "application/octet-stream", "a", 5)
        .await
}

#[tokio::test]
async fn a_slow_download_is_not_cut_after_the_request_limit() {
    let files = fake_fsm(Duration::ZERO).await;
    let started = Instant::now();
    let body = files.read("slow").await.unwrap();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    assert_eq!(bytes.len(), 8 * CHUNK);
    assert!(started.elapsed() > LIMIT * 4);
}

#[tokio::test]
async fn a_stalled_download_fails_after_the_request_limit() {
    let files = fake_fsm(Duration::ZERO).await;
    let started = Instant::now();
    let body = files.read("stalled").await.unwrap();
    assert!(axum::body::to_bytes(body, usize::MAX).await.is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn an_upload_waits_while_fsm_sends_the_file_to_drive() {
    let files = fake_fsm(LIMIT * 2).await;
    assert_eq!(upload(&files).await.unwrap().key, "k");
}

#[tokio::test]
async fn an_upload_without_an_answer_fails_after_the_upload_limit() {
    let files = fake_fsm(Duration::from_secs(10)).await;
    let started = Instant::now();
    assert!(upload(&files).await.is_err());
    let elapsed = started.elapsed();
    assert!(
        elapsed >= LIMIT * 3 && elapsed < Duration::from_secs(3),
        "{elapsed:?}"
    );
}

#[tokio::test]
async fn deletes_and_album_lists_keep_the_request_limit() {
    let files = fake_fsm(Duration::ZERO).await;
    let started = Instant::now();
    assert!(files.delete("k").await.is_err());
    assert!(files.album("a").await.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn the_upload_limit_grows_with_the_size() {
    assert_eq!(
        storage_upload_timeout(STORAGE_REQUEST_TIMEOUT, 5),
        Duration::from_secs(90)
    );
    // The largest app release (256 MiB).
    assert_eq!(
        storage_upload_timeout(STORAGE_REQUEST_TIMEOUT, 256 * 1024 * 1024),
        Duration::from_secs(90 + 256)
    );
}
