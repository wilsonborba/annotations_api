//! Domain rules for uploading, validating and managing Android, Linux, macOS and iOS
//! application release artifacts in FSM, CouchDB and PostgreSQL.
use crate::{
    core::id,
    dal::{
        Store,
        app_releases::{self, APP_RELEASE_ALBUM, AppReleaseRecord, NewAppRelease, ReleasePlatform},
    },
    domain::notes::NoteError,
};
use axum::http::StatusCode;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

/// Maximum binary release artifact size (`256 MiB`).
pub const MAX_RELEASE_BYTES: usize = 256 * 1024 * 1024;

pub struct CreateReleaseInput {
    pub platform: ReleasePlatform,
    pub version: String,
    pub filename: String,
    pub bytes: Vec<u8>,
    pub version_code: Option<i64>,
    pub release_notes: Option<String>,
    pub channel: Option<String>,
    pub activate: bool,
    pub created_by: Option<String>,
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+_-".contains(&b))
}

fn valid_filename(value: &str, platform: ReleasePlatform) -> bool {
    !value.is_empty()
        && value.len() <= 180
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && value.ends_with(platform.extension())
}

fn valid_magic(bytes: &[u8], platform: ReleasePlatform) -> bool {
    match platform {
        ReleasePlatform::Android | ReleasePlatform::Macos | ReleasePlatform::Ios => {
            bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
        }
        ReleasePlatform::LinuxX64 => bytes.starts_with(&[0x1f, 0x8b]),
    }
}

pub async fn upload_and_create(
    store: &Store,
    input: CreateReleaseInput,
) -> Result<AppReleaseRecord, NoteError> {
    let version = input.version.trim().to_owned();
    let filename = input.filename.trim().to_owned();
    if !valid_version(&version) {
        return Err(NoteError::invalid(
            "invalid_version",
            "Release version uses 1 to 80 ASCII alphanumeric or .+_- characters",
        ));
    }
    if !valid_filename(&filename, input.platform) {
        return Err(NoteError::invalid(
            "invalid_filename",
            format!(
                "Filename must use safe ASCII characters and end with {}",
                input.platform.extension()
            ),
        ));
    }
    if input.bytes.is_empty() || input.bytes.len() > MAX_RELEASE_BYTES {
        return Err(NoteError::invalid(
            "invalid_release_size",
            "Release file must be non-empty and at most 256 MiB",
        ));
    }
    if !valid_magic(&input.bytes, input.platform) {
        return Err(NoteError::invalid(
            "invalid_release_format",
            format!("File bytes do not match {}", input.platform.extension()),
        ));
    }
    if let Some(code) = input.version_code
        && code <= 0
    {
        return Err(NoteError::invalid(
            "invalid_version_code",
            "version_code must be a positive integer",
        ));
    }
    if let Some(notes) = &input.release_notes
        && notes.len() > 4000
    {
        return Err(NoteError::invalid(
            "invalid_release_notes",
            "release_notes must be at most 4000 characters",
        ));
    }
    if let Some(ch) = &input.channel
        && (ch.is_empty()
            || ch.len() > 64
            || !ch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
    {
        return Err(NoteError::invalid(
            "invalid_channel",
            "channel must use 1 to 64 safe ASCII characters",
        ));
    }
    if app_releases::version_exists(store, input.platform, &version).await? {
        return Err(NoteError::new(
            StatusCode::CONFLICT,
            "duplicate_release_version",
            "A release with this platform and version already exists",
        ));
    }

    let size_bytes = input.bytes.len() as u64;
    let sha256 = format!("{:x}", Sha256::digest(&input.bytes));
    let staging = store.files.staging_file()?;
    {
        let mut f = tokio::fs::File::create(&staging)
            .await
            .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?;
        f.write_all(&input.bytes)
            .await
            .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?;
        f.flush()
            .await
            .map_err(|_| NoteError::from(crate::core::Error::unavailable()))?;
    }

    let fsm_item = store
        .files
        .upload_release_path(
            &staging,
            &filename,
            input.platform.content_type(),
            APP_RELEASE_ALBUM,
            size_bytes as i64,
        )
        .await?;
    let fsm_key = fsm_item.key.trim().to_owned();
    if fsm_key.is_empty()
        || fsm_key.len() > 128
        || !fsm_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        let _ = store.files.delete(&fsm_item.key).await;
        return Err(NoteError::from(crate::core::Error::unavailable()));
    }

    let record_res = app_releases::insert(
        store,
        NewAppRelease {
            release_id: id(),
            platform: input.platform,
            version,
            fsm_key: fsm_key.clone(),
            sha256,
            size_bytes,
            filename,
            activate: input.activate,
            created_by: input.created_by,
            document_id: format!("app-release:{}", id()),
            version_code: input.version_code,
            release_notes: input.release_notes,
            channel: input.channel,
        },
    )
    .await;

    match record_res {
        Ok(record) => Ok(record),
        Err(err) => {
            let _ = store.files.delete(&fsm_key).await;
            Err(NoteError::from(err))
        }
    }
}
