//! Cloud execution adapter for server-owned transcription runs.
use crate::{
    core::{self, NOTE_LIMITS, TRANSCRIPTION_LIMITS},
    dal::{
        Store,
        transcriptions::{self as repository, ResultRow},
    },
    domain::{
        note_documents::{self, FileScope},
        paddle_ocr::{PaddleRecognizer, parse_ink_lines},
        transcriptions::request_hash,
    },
};
use anyhow::{Context, Result, anyhow};
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tar::Archive;
use tokio::sync::Semaphore;

const MAX_MODEL_ARCHIVE_BYTES: usize = 200 * 1024 * 1024;

/// Context handed to the cloud worker right after a run registers.
#[derive(Clone, Debug)]
pub struct CloudJob {
    pub run_id: String,
    pub owner_id: String,
    pub model_version: String,
    pub language: String,
    pub ink_document_id: Option<String>,
}

/// A server runtime that can execute transcription runs of a model release.
pub trait CloudExecution: Send + Sync {
    /// True when a server runtime can run this model release.
    fn supports(&self, model_version: &str) -> bool;

    /// True when Postgres `model_capabilities` must list `cloud` and a `linux` artifact.
    fn requires_cloud_capability(&self) -> bool {
        false
    }

    /// Launch execution for a newly created `cloud` run.
    fn enqueue(&self, _store: Store, _job: CloudJob) {}

    /// Signal an active worker to stop cleanly without saving a result.
    fn cancel(&self, _run_id: &str) {}
}

/// The default adapter when no local ONNX Runtime shared library is available.
pub struct NoCloudRuntime;
impl CloudExecution for NoCloudRuntime {
    fn supports(&self, _model_version: &str) -> bool {
        false
    }
}

pub fn none() -> Arc<dyn CloudExecution> {
    Arc::new(NoCloudRuntime)
}

pub struct PaddleCloudRuntime {
    dylib_path: PathBuf,
    cache_dir: PathBuf,
    workers: Arc<Semaphore>,
    cancels: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    models: Arc<Mutex<HashMap<String, Arc<PaddleRecognizer>>>>,
}

struct CancelGuard {
    run_id: String,
    cancels: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.cancels.lock() {
            guard.remove(&self.run_id);
        }
    }
}

impl PaddleCloudRuntime {
    pub fn try_new(dylib_path: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Option<Self> {
        let dylib_path = dylib_path.into();
        if !dylib_path.is_file() {
            return None;
        }
        Some(Self {
            dylib_path,
            cache_dir: cache_dir.into(),
            workers: Arc::new(Semaphore::new(TRANSCRIPTION_LIMITS.max_cloud_workers)),
            cancels: Arc::new(Mutex::new(HashMap::new())),
            models: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    async fn load_recognizer(
        &self,
        store: &Store,
        version: &str,
        cancelled: &AtomicBool,
    ) -> Result<Arc<PaddleRecognizer>> {
        let (fsm_ref, expected_sha, expected_size) = repository::cloud_artifact(&store.db, version)
            .await
            .map_err(|e| anyhow!("Model lookup failed: {}", e.message))?
            .ok_or_else(|| anyhow!("Cloud model artifact missing"))?;

        let cache_key = format!("{version}_{expected_sha}");
        if let Ok(guard) = self.models.lock()
            && let Some(cached) = guard.get(&cache_key)
        {
            return Ok(Arc::clone(cached));
        }

        if cancelled.load(Ordering::Relaxed) {
            return Err(anyhow!("Cancelled"));
        }

        let target_dir = self.cache_dir.join(&cache_key);
        let ready_marker = target_dir.join(".ready");
        if !ready_marker.is_file() {
            let expected_u64 = u64::try_from(expected_size)
                .ok()
                .filter(|&s| s > 0 && s as usize <= MAX_MODEL_ARCHIVE_BYTES)
                .ok_or_else(|| anyhow!("Invalid model artifact size"))?;
            let body = store
                .files
                .read_range(&fsm_ref, None)
                .await
                .map_err(|_| anyhow!("Model download from FSM failed"))?;
            let mut stream = body.into_data_stream();
            let mut archive_bytes = Vec::with_capacity(expected_u64 as usize);
            while let Some(chunk) = stream.next().await {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(anyhow!("Cancelled"));
                }
                let chunk = chunk.map_err(|_| anyhow!("FSM stream read interrupted"))?;
                if archive_bytes.len() + chunk.len() > MAX_MODEL_ARCHIVE_BYTES {
                    return Err(anyhow!("Model archive exceeds cap"));
                }
                archive_bytes.extend_from_slice(&chunk);
            }
            if archive_bytes.len() != expected_u64 as usize {
                return Err(anyhow!("Downloaded model byte length mismatch"));
            }
            let actual_sha = format!("{:x}", Sha256::digest(&archive_bytes));
            if actual_sha != expected_sha {
                return Err(anyhow!("Downloaded model checksum mismatch"));
            }

            let unpack_dir = self.cache_dir.join(format!("{cache_key}.unpacking"));
            let unpack_clone = unpack_dir.clone();
            let target_clone = target_dir.clone();
            tokio::task::spawn_blocking(move || {
                unpack_tar_gz(&archive_bytes, &unpack_clone, &target_clone)
            })
            .await
            .map_err(|e| anyhow!("Unpack join failed: {e}"))??;
        }

        let dylib = self.dylib_path.clone();
        let dir = target_dir.clone();
        let loaded = tokio::task::spawn_blocking(move || PaddleRecognizer::load(&dylib, &dir))
            .await
            .map_err(|e| anyhow!("Model load join failed: {e}"))??;
        let arc = Arc::new(loaded);
        if let Ok(mut guard) = self.models.lock() {
            let entry = guard.entry(cache_key).or_insert_with(|| Arc::clone(&arc));
            return Ok(Arc::clone(entry));
        }
        Ok(arc)
    }

    async fn run_job(self: Arc<Self>, store: Store, job: CloudJob, cancelled: Arc<AtomicBool>) {
        let _guard = CancelGuard {
            run_id: job.run_id.clone(),
            cancels: Arc::clone(&self.cancels),
        };
        let Ok(_permit) = self.workers.clone().acquire_owned().await else {
            return;
        };
        if cancelled.load(Ordering::Relaxed) {
            return;
        }

        let result = self.execute_job(&store, &job, &cancelled).await;
        if let Err(err) = result
            && !cancelled.load(Ordering::Relaxed)
        {
            tracing::warn!(run_id = %job.run_id, error = %err, "Cloud transcription run stopped");
            let _ = repository::append_stage(&store.db, &job.run_id, "failed", core::now()).await;
            let _ = repository::cancel(&store.db, &job.run_id, core::now()).await;
        }
    }

    async fn execute_job(
        &self,
        store: &Store,
        job: &CloudJob,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<()> {
        if !repository::append_stage(&store.db, &job.run_id, "preparing", core::now())
            .await
            .map_err(|e| anyhow!("Stage update failed: {}", e.message))?
        {
            return Ok(());
        }
        let recognizer = self
            .load_recognizer(store, &job.model_version, cancelled)
            .await?;
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }

        let lines = match &job.ink_document_id {
            Some(doc_id) => {
                let doc = store
                    .docs
                    .get(doc_id)
                    .await
                    .map_err(|_| anyhow!("Ink document missing"))?;
                let body = doc.get("body").unwrap_or(&doc).clone();
                tokio::task::spawn_blocking(move || parse_ink_lines(&body))
                    .await
                    .map_err(|e| anyhow!("Rasterize join failed: {e}"))?
            }
            None => Vec::new(),
        };
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }

        if !repository::append_stage(&store.db, &job.run_id, "recognizing", core::now())
            .await
            .map_err(|e| anyhow!("Stage update failed: {}", e.message))?
        {
            return Ok(());
        }

        let started = Instant::now();
        let language = job.language.clone();
        let recognized = if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        } else {
            let rec = Arc::clone(&recognizer);
            let lines_owned = lines;
            let cancel_flag = Arc::clone(cancelled);
            tokio::task::spawn_blocking(move || {
                rec.recognize_lines(&language, &lines_owned, &cancel_flag)
            })
            .await
            .map_err(|e| anyhow!("Inference join failed: {e}"))??
        };
        let elapsed_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }

        let mut blocks: Vec<Value> = recognized
            .into_iter()
            .enumerate()
            .map(|(i, line)| {
                json!({
                    "id": format!("b{}", i + 1),
                    "kind": "paragraph",
                    "spans": [{"text": line.text}],
                })
            })
            .collect();
        if blocks.is_empty() {
            blocks.push(json!({
                "id": "b1",
                "kind": "paragraph",
                "spans": [{"text": ""}],
            }));
        }
        let document = json!({"blocks": blocks});
        let validated_version = note_documents::validate_document(
            store,
            "note-typed",
            None,
            FileScope::Owner(&job.owner_id),
            &document,
            &NOTE_LIMITS,
        )
        .await
        .map_err(|e| anyhow!("Generated draft validation failed: {}", e.message()))?;

        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let result_doc_id = format!("transcription-result-{}", core::id());
        let event_id = format!("cloud-{}", core::id());
        let req_hash = request_hash(&json!({
            "run_id": job.run_id,
            "model_version": job.model_version,
            "document": document,
        }));
        store
            .docs
            .put_immutable(
                &result_doc_id,
                &json!({
                    "type": "transcription_result",
                    "run_id": job.run_id,
                    "schema_name": "note-typed",
                    "schema_version": validated_version,
                    "body": document,
                }),
            )
            .await
            .map_err(|_| anyhow!("Failed storing cloud result document"))?;

        let row = ResultRow {
            event_id,
            request_hash: req_hash,
            document_id: result_doc_id.clone(),
            schema_version: validated_version,
            runtime_name: "paddleocr-v5".to_string(),
            runtime_version: job.model_version.clone(),
            elapsed_ms,
            created_at: core::now(),
        };
        let stored = repository::complete(&store.db, &job.run_id, &row)
            .await
            .map_err(|e| anyhow!("Failed committing cloud completion: {}", e.message))?;
        if !stored {
            let _ = store.docs.delete(&result_doc_id).await;
        }
        Ok(())
    }
}

impl CloudExecution for Arc<PaddleCloudRuntime> {
    fn supports(&self, _model_version: &str) -> bool {
        self.dylib_path.is_file()
    }

    fn requires_cloud_capability(&self) -> bool {
        true
    }

    fn enqueue(&self, store: Store, job: CloudJob) {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.cancels.lock() {
            guard.insert(job.run_id.clone(), Arc::clone(&cancel_flag));
        }
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            runtime.run_job(store, job, cancel_flag).await;
        });
    }

    fn cancel(&self, run_id: &str) {
        if let Ok(guard) = self.cancels.lock()
            && let Some(flag) = guard.get(run_id)
        {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

fn safe_relative_path(raw: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            _ => return Err(anyhow!("Unsafe archive member path")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(anyhow!("Empty archive member path"));
    }
    Ok(clean)
}

fn unpack_tar_gz(archive_bytes: &[u8], staging: &Path, dest: &Path) -> Result<()> {
    if dest.join(".ready").is_file() {
        return Ok(());
    }
    if staging.exists() {
        fs::remove_dir_all(staging)?;
    }
    fs::create_dir_all(staging)?;

    let gz = GzDecoder::new(Cursor::new(archive_bytes));
    let mut tar = Archive::new(gz);
    for entry in tar.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let rel = safe_relative_path(&entry.path()?)?;
        let out_path = staging.join(rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut buf = Vec::new();
        entry
            .by_ref()
            .take(MAX_MODEL_ARCHIVE_BYTES as u64)
            .read_to_end(&mut buf)?;
        fs::write(out_path, buf)?;
    }
    fs::write(staging.join(".ready"), b"ok\n")?;
    if dest.exists() {
        fs::remove_dir_all(staging)?;
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(staging, dest).context("Failed finalizing unpacked model directory")?;
    Ok(())
}
