pub mod app_releases;
pub mod cache;
pub mod certifications;
pub mod cortex;
pub mod documents;
pub mod execution;
pub mod files;
pub mod links;
pub mod models;
pub mod reports;
pub mod rooms;
pub mod tasks_api;
pub mod training;
pub mod transcriptions;
pub mod transfers;
pub mod waitlist;
use crate::core::{Error, Result, Settings};
use sqlx::{AnyPool, any::AnyPoolOptions};
use std::sync::Arc;
/// Migrations in apply order for SQLite fixtures. 005, 008, 012, 013, 018, 019, 023, 025, 026, 027, 029, 030, 031 and 032 use their tested SQLite equivalents.
pub const SQLITE_MIGRATIONS: [&str; 32] = [
    include_str!("../../migrations/001_schema.sql"),
    include_str!("../../migrations/002_media.sql"),
    include_str!("../../migrations/003_owner_links.sql"),
    include_str!("../../migrations/004_v2_notes.sql"),
    include_str!("../../tests/sqlite/005_v2_note_changes.sql"),
    include_str!("../../migrations/006_v2_projects_tags.sql"),
    include_str!("../../migrations/007_v2_files_operations.sql"),
    include_str!("../../tests/sqlite/008_v2_save_operations.sql"),
    include_str!("../../migrations/009_v2_note_titles.sql"),
    include_str!("../../migrations/010_v2_publication_titles.sql"),
    include_str!("../../migrations/011_v2_project_listing.sql"),
    include_str!("../../tests/sqlite/012_v2_public_discovery.sql"),
    include_str!("../../tests/sqlite/013_v2_managed_files.sql"),
    include_str!("../../migrations/014_v2_model_registry.sql"),
    include_str!("../../migrations/015_v2_model_downloads.sql"),
    include_str!("../../migrations/016_v2_transcription_runs.sql"),
    include_str!("../../migrations/017_v2_training_feedback.sql"),
    include_str!("../../tests/sqlite/018_v2_file_previews.sql"),
    include_str!("../../tests/sqlite/019_v2_model_withdrawn.sql"),
    include_str!("../../migrations/020_v2_study_links.sql"),
    include_str!("../../migrations/021_v2_content_jobs.sql"),
    include_str!("../../migrations/022_v2_task_containers.sql"),
    include_str!("../../tests/sqlite/023_v2_task_container_identifier.sql"),
    include_str!("../../migrations/024_drop_local_waitlist.sql"),
    include_str!("../../tests/sqlite/025_v2_note_report_references.sql"),
    include_str!("../../tests/sqlite/026_v2_app_releases.sql"),
    include_str!("../../tests/sqlite/027_v2_transcription_run_stages.sql"),
    include_str!("../../migrations/028_v2_note_provenance.sql"),
    include_str!("../../tests/sqlite/029_transient_content_job_inputs.sql"),
    include_str!("../../tests/sqlite/030_v2_task_container_states.sql"),
    include_str!("../../tests/sqlite/031_v2_note_auto_sync.sql"),
    include_str!("../../tests/sqlite/032_v2_app_releases_apple_platforms.sql"),
];
#[derive(Clone)]
pub struct Store {
    pub db: AnyPool,
    pub docs: documents::Documents,
    pub cache: cache::Cache,
    pub rooms: rooms::Rooms,
    pub transfers: transfers::Transfers,
    pub files: files::Files,
    pub training_limits: training::FeedbackLimiter,
    /// Optional Cortex API client. Disabled by default when CORTEX_URL is empty.
    pub cortex: Arc<dyn cortex::CortexClient>,
    /// Optional Tasks v2 backend client for task cards, public cards, and AI drafts.
    pub tasks_api: Arc<dyn tasks_api::TasksApiClient>,
    /// Feature flag permitting complex AI draft modes when explicitly enabled.
    pub allow_complex_ai_drafts: bool,
    /// Central gateway waitlist client. Disabled when GATEWAY_URL is empty.
    pub waitlist: Arc<dyn waitlist::WaitlistClient>,
    /// Optional Certifications client for prepared study handoff.
    pub certifications: Arc<dyn certifications::CertificationsClient>,
    /// Optional Reports client for verifying ownership and cascading created-for-note deletes.
    pub reports: Arc<dyn reports::ReportsClient>,
    /// Cloud transcription execution. No server runtime exists yet.
    pub execution: Arc<dyn execution::CloudExecution>,
    pub http: reqwest::Client,
    pub github_release_api_url: String,
}
impl Store {
    pub async fn connect(settings: Settings) -> Result<Self> {
        sqlx::any::install_default_drivers();
        let db = AnyPoolOptions::new()
            .max_connections(5)
            .connect(&settings.database_url)
            .await?;
        let http = reqwest::Client::builder()
            .timeout(crate::core::STORAGE_REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::unavailable())?;
        let redis = if settings.redis_url.is_empty() {
            None
        } else {
            Some(
                redis::Client::open(settings.redis_url.as_str())
                    .map_err(|_| Error::unavailable())?,
            )
        };
        Ok(Self {
            db,
            docs: documents::Documents::remote(settings.clone(), http.clone()),
            cache: cache::Cache::new(redis.clone()),
            rooms: rooms::Rooms::new(redis.clone()),
            transfers: transfers::Transfers::new(redis.clone()),
            files: files::Files::new(settings.clone())?,
            training_limits: training::FeedbackLimiter::new(redis),
            cortex: cortex::HttpCortex::client(settings.cortex_url, http.clone()),
            tasks_api: tasks_api::HttpTasksApi::client(
                settings.tasks_api_url,
                settings.tasks_api_app_key,
                http.clone(),
            ),
            allow_complex_ai_drafts: settings.allow_complex_ai_drafts,
            waitlist: waitlist::HttpWaitlist::from_settings(&settings.gateway_url),
            certifications: certifications::HttpCertifications::client(
                settings.certifications_url,
                settings.certifications_service_key,
                http.clone(),
            ),
            reports: reports::HttpReports::client(settings.reports_url, http.clone()),
            execution: match execution::PaddleCloudRuntime::try_new(
                settings.ort_dylib_path,
                settings.model_cache_dir,
            ) {
                Some(rt) => Arc::new(Arc::new(rt)),
                None => execution::none(),
            },
            http,
            github_release_api_url: std::env::var("GITHUB_RELEASE_API_URL").unwrap_or_else(|_| {
                "https://api.github.com/repos/wilsonborba/annotations/releases/latest".to_owned()
            }),
        })
    }
    pub async fn fixture() -> Self {
        sqlx::any::install_default_drivers();
        let db = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("PRAGMA foreign_keys=ON")
            .execute(&db)
            .await
            .unwrap();
        for migration in SQLITE_MIGRATIONS {
            sqlx::raw_sql(migration).execute(&db).await.unwrap();
        }
        Self {
            db,
            docs: documents::Documents::Memory(Arc::default()),
            cache: cache::Cache::fixture(),
            rooms: rooms::Rooms::fixture(),
            transfers: transfers::Transfers::fixture(),
            files: files::Files::fixture(),
            training_limits: training::FeedbackLimiter::fixture(),
            cortex: Arc::new(cortex::DisabledCortex),
            tasks_api: Arc::new(tasks_api::DisabledTasksApi),
            allow_complex_ai_drafts: false,
            waitlist: Arc::new(waitlist::DisabledWaitlist),
            certifications: Arc::new(certifications::DisabledCertifications),
            reports: Arc::new(reports::DisabledReports),
            execution: execution::none(),
            http: reqwest::Client::new(),
            github_release_api_url: String::new(),
        }
    }
    /// True when the relational store is PostgreSQL. SQLite stands in for it in tests;
    /// the few statements that need a PostgreSQL type (the search index) branch on this.
    pub fn postgres(&self) -> bool {
        self.db
            .connect_options()
            .database_url
            .scheme()
            .starts_with("postgres")
    }
    pub async fn ready(&self) -> Result<()> {
        sqlx::query("SELECT id FROM posts LIMIT 1")
            .fetch_optional(&self.db)
            .await?;
        self.docs.ready().await
    }
}
