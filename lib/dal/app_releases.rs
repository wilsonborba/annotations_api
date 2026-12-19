//! Relational and CouchDB storage for application release binaries (Android APK,
//! Linux x64 archive, macOS universal zip, and iOS universal ipa). Release pointers
//! live here rather than in process `.env` files.
use crate::{
    core::{Error, Result, now},
    dal::Store,
    domain::schemas,
};
use serde_json::{Map, Value};
use sqlx::Row;

pub const APP_RELEASE_SCHEMA: &str = "app_release";
pub const APP_RELEASE_ALBUM: &str = "app-releases";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReleasePlatform {
    Android,
    LinuxX64,
    Macos,
    Ios,
}

impl ReleasePlatform {
    pub const ALL: [Self; 4] = [Self::Android, Self::LinuxX64, Self::Macos, Self::Ios];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "android" => Some(Self::Android),
            "linux-x64" => Some(Self::LinuxX64),
            "macos" => Some(Self::Macos),
            "ios" => Some(Self::Ios),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Android => "android",
            Self::LinuxX64 => "linux-x64",
            Self::Macos => "macos",
            Self::Ios => "ios",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Android => ".apk",
            Self::LinuxX64 => ".tar.gz",
            Self::Macos => ".zip",
            Self::Ios => ".ipa",
        }
    }

    pub fn default_filename(self) -> &'static str {
        match self {
            Self::Android => "annotations-android.apk",
            Self::LinuxX64 => "annotations-linux-x64.tar.gz",
            Self::Macos => "annotations-macos-universal-development.zip",
            Self::Ios => "annotations-ios-universal-manual.ipa",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Android => "application/vnd.android.package-archive",
            Self::LinuxX64 => "application/gzip",
            Self::Macos => "application/zip",
            Self::Ios => "application/octet-stream",
        }
    }

    pub fn download_path(self) -> &'static str {
        match self {
            Self::Android => "/downloads/android/apk",
            Self::LinuxX64 => "/downloads/linux-x64/tar.gz",
            Self::Macos => "/downloads/macos/development.zip",
            Self::Ios => "/downloads/ios/manual.ipa",
        }
    }

    pub fn matches_github_asset(self, name: &str) -> bool {
        match self {
            Self::Android => name == "annotations-android.apk",
            Self::LinuxX64 => name == "annotations-linux-x64.tar.gz",
            Self::Macos => {
                name.starts_with("annotations-")
                    && name.ends_with("-macos-universal-development.zip")
                    && name.len() > "annotations--macos-universal-development.zip".len()
            }
            Self::Ios => {
                name.starts_with("annotations-")
                    && name.ends_with("-ios-universal-manual.ipa")
                    && name.len() > "annotations--ios-universal-manual.ipa".len()
            }
        }
    }

    pub fn from_github_asset(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|platform| platform.matches_github_asset(name))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppReleaseRecord {
    pub release_id: String,
    pub platform: String,
    pub version: String,
    pub fsm_key: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub filename: String,
    pub is_active: bool,
    pub created_by: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub document_id: String,
    pub schema_name: String,
    pub schema_version: i64,
    pub version_code: Option<i64>,
    pub release_notes: Option<String>,
    pub channel: Option<String>,
}

pub struct NewAppRelease {
    pub release_id: String,
    pub platform: ReleasePlatform,
    pub version: String,
    pub fsm_key: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub filename: String,
    pub activate: bool,
    pub created_by: Option<String>,
    pub document_id: String,
    pub version_code: Option<i64>,
    pub release_notes: Option<String>,
    pub channel: Option<String>,
}

fn build_document_payload(input: &NewAppRelease) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "platform".into(),
        Value::String(input.platform.as_str().to_owned()),
    );
    obj.insert("version".into(), Value::String(input.version.clone()));
    obj.insert("filename".into(), Value::String(input.filename.clone()));
    obj.insert("sha256".into(), Value::String(input.sha256.clone()));
    obj.insert(
        "size_bytes".into(),
        Value::Number((input.size_bytes as i64).into()),
    );
    obj.insert("fsm_key".into(), Value::String(input.fsm_key.clone()));
    if let Some(code) = input.version_code {
        obj.insert("version_code".into(), Value::Number(code.into()));
    }
    if let Some(notes) = &input.release_notes {
        obj.insert("release_notes".into(), Value::String(notes.clone()));
    }
    if let Some(channel) = &input.channel {
        obj.insert("channel".into(), Value::String(channel.clone()));
    }
    Value::Object(obj)
}

fn record_from_row(row: &sqlx::any::AnyRow, doc: Option<Value>) -> Result<AppReleaseRecord> {
    let size_i64: i64 = row.try_get("size_bytes")?;
    let size_bytes = u64::try_from(size_i64).map_err(|_| Error::unavailable())?;
    let version_code = doc
        .as_ref()
        .and_then(|d| d.get("version_code"))
        .and_then(Value::as_i64);
    let release_notes = doc
        .as_ref()
        .and_then(|d| d.get("release_notes"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let channel = doc
        .as_ref()
        .and_then(|d| d.get("channel"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(AppReleaseRecord {
        release_id: row.try_get("release_id")?,
        platform: row.try_get("platform")?,
        version: row.try_get("version")?,
        fsm_key: row.try_get("fsm_key")?,
        sha256: row.try_get("sha256")?,
        size_bytes,
        filename: row.try_get("filename")?,
        is_active: row.try_get::<i64, _>("is_active")? == 1,
        created_by: row.try_get("created_by")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        document_id: row.try_get("document_id")?,
        schema_name: row.try_get("schema_name")?,
        schema_version: row.try_get("schema_version")?,
        version_code,
        release_notes,
        channel,
    })
}

pub async fn version_exists(
    store: &Store,
    platform: ReleasePlatform,
    version: &str,
) -> Result<bool> {
    let row =
        sqlx::query("SELECT release_id FROM app_releases WHERE platform = $1 AND version = $2")
            .bind(platform.as_str())
            .bind(version)
            .fetch_optional(&store.db)
            .await?;
    Ok(row.is_some())
}

pub async fn insert(store: &Store, input: NewAppRelease) -> Result<AppReleaseRecord> {
    let (schema_version, fields) =
        schemas::published_fields(store, APP_RELEASE_SCHEMA, None).await?;
    let doc_payload = build_document_payload(&input);
    schemas::check_fields(&fields, &doc_payload).map_err(|(code, path)| match code {
        "unknown_field" => Error::bad("Release document contains an unregistered field"),
        "missing_field" => Error::bad(format!("Missing required release field: {path}")),
        _ => Error::bad(format!("Invalid release field: {path}")),
    })?;
    store.docs.put(&input.document_id, &doc_payload).await?;

    let ts = now();
    let mut tx = store.db.begin().await?;
    if input.activate {
        sqlx::query(
            "UPDATE app_releases SET is_active = 0, updated_at = $1 WHERE platform = $2 AND is_active = 1",
        )
        .bind(ts)
        .bind(input.platform.as_str())
        .execute(&mut *tx)
        .await?;
    }
    let insert_res = sqlx::query(
        "INSERT INTO app_releases (
            release_id, platform, version, fsm_key, sha256, size_bytes, filename,
            is_active, created_by, created_at, updated_at, document_id, schema_name, schema_version
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(&input.release_id)
    .bind(input.platform.as_str())
    .bind(&input.version)
    .bind(&input.fsm_key)
    .bind(&input.sha256)
    .bind(input.size_bytes as i64)
    .bind(&input.filename)
    .bind(i64::from(input.activate))
    .bind(&input.created_by)
    .bind(ts)
    .bind(ts)
    .bind(&input.document_id)
    .bind(APP_RELEASE_SCHEMA)
    .bind(schema_version)
    .execute(&mut *tx)
    .await;

    if let Err(err) = insert_res {
        drop(tx);
        let _ = store.docs.delete(&input.document_id).await;
        return Err(Error::from(err));
    }
    if let Err(err) = tx.commit().await {
        let _ = store.docs.delete(&input.document_id).await;
        return Err(Error::from(err));
    }

    Ok(AppReleaseRecord {
        release_id: input.release_id,
        platform: input.platform.as_str().to_owned(),
        version: input.version,
        fsm_key: input.fsm_key,
        sha256: input.sha256,
        size_bytes: input.size_bytes,
        filename: input.filename,
        is_active: input.activate,
        created_by: input.created_by,
        created_at: ts,
        updated_at: ts,
        document_id: input.document_id,
        schema_name: APP_RELEASE_SCHEMA.to_owned(),
        schema_version,
        version_code: input.version_code,
        release_notes: input.release_notes,
        channel: input.channel,
    })
}

pub async fn get_active(
    store: &Store,
    platform: ReleasePlatform,
) -> Result<Option<AppReleaseRecord>> {
    let row = sqlx::query(
        "SELECT release_id, platform, version, fsm_key, sha256, size_bytes, filename,
                is_active, created_by, created_at, updated_at, document_id, schema_name, schema_version
         FROM app_releases
         WHERE platform = $1 AND is_active = 1
         LIMIT 1",
    )
    .bind(platform.as_str())
    .fetch_optional(&store.db)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let doc_id: String = row.try_get("document_id")?;
    let doc = store.docs.get(&doc_id).await.ok();
    Ok(Some(record_from_row(&row, doc)?))
}

pub async fn list(store: &Store, platform: ReleasePlatform) -> Result<Vec<AppReleaseRecord>> {
    let rows = sqlx::query(
        "SELECT release_id, platform, version, fsm_key, sha256, size_bytes, filename,
                is_active, created_by, created_at, updated_at, document_id, schema_name, schema_version
         FROM app_releases
         WHERE platform = $1
         ORDER BY is_active DESC, created_at DESC, release_id DESC",
    )
    .bind(platform.as_str())
    .fetch_all(&store.db)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let doc_id: String = row.try_get("document_id")?;
        let doc = store.docs.get(&doc_id).await.ok();
        out.push(record_from_row(&row, doc)?);
    }
    Ok(out)
}

pub async fn activate(
    store: &Store,
    platform: ReleasePlatform,
    release_id: &str,
) -> Result<AppReleaseRecord> {
    let ts = now();
    let mut tx = store.db.begin().await?;
    let select = if store.postgres() {
        "SELECT release_id FROM app_releases WHERE release_id = $1 AND platform = $2 FOR UPDATE"
    } else {
        "SELECT release_id FROM app_releases WHERE release_id = $1 AND platform = $2"
    };
    let existing = sqlx::query(select)
        .bind(release_id)
        .bind(platform.as_str())
        .fetch_optional(&mut *tx)
        .await?;
    if existing.is_none() {
        return Err(Error::missing());
    }
    sqlx::query(
        "UPDATE app_releases SET is_active = 0, updated_at = $1 WHERE platform = $2 AND is_active = 1",
    )
    .bind(ts)
    .bind(platform.as_str())
    .execute(&mut *tx)
    .await?;
    let activated = sqlx::query(
        "UPDATE app_releases SET is_active = 1, updated_at = $1 WHERE release_id = $2 AND platform = $3",
    )
    .bind(ts)
    .bind(release_id)
    .bind(platform.as_str())
    .execute(&mut *tx)
    .await?;
    if activated.rows_affected() != 1 {
        return Err(Error::missing());
    }
    tx.commit().await?;

    let row = sqlx::query(
        "SELECT release_id, platform, version, fsm_key, sha256, size_bytes, filename,
                is_active, created_by, created_at, updated_at, document_id, schema_name, schema_version
         FROM app_releases
         WHERE release_id = $1",
    )
    .bind(release_id)
    .fetch_one(&store.db)
    .await?;
    let doc_id: String = row.try_get("document_id")?;
    let doc = store.docs.get(&doc_id).await.ok();
    record_from_row(&row, doc)
}

pub async fn delete(store: &Store, platform: ReleasePlatform, release_id: &str) -> Result<()> {
    let mut tx = store.db.begin().await?;
    let row = sqlx::query(
        "SELECT fsm_key, document_id, is_active FROM app_releases WHERE release_id = $1 AND platform = $2",
    )
    .bind(release_id)
    .bind(platform.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Err(Error::missing());
    };
    if platform == ReleasePlatform::Android && row.try_get::<i64, _>("is_active")? == 1 {
        return Err(Error::bad(
            "Replace the active Android release before deleting it",
        ));
    }
    let fsm_key: String = row.try_get("fsm_key")?;
    let document_id: String = row.try_get("document_id")?;
    let removed = sqlx::query("DELETE FROM app_releases WHERE release_id = $1 AND platform = $2 AND (platform <> 'android' OR is_active = 0)")
        .bind(release_id)
        .bind(platform.as_str())
        .execute(&mut *tx)
        .await?;
    if removed.rows_affected() != 1 {
        return Err(Error::bad(
            "The Android release became active; deletion stopped",
        ));
    }
    tx.commit().await?;

    let _ = store.docs.delete(&document_id).await;
    let _ = store.files.delete(&fsm_key).await;
    Ok(())
}
