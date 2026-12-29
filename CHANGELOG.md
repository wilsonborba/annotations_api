## [2.15.0] - 2026-12-29

### 🚀 Features

- *(tasks)* Add deterministic multi-stage AI extraction and closed-catalog semantic linking (#60)

### 🐛 Bug Fixes

- *(downloads)* Serve macOS DMG installer from GitHub fallback when FSM is inactive
- *(tasks)* Pass model_id to cortex-t0 and supply current ICT date for AI task drafts
- *(downloads)* Add legacy filename Content-Disposition and If-Range validation
- *(tasks)* Match owner UUIDs without hyphen sensitivity to prevent duplicate Annotations workspaces

### ⚙️ Miscellaneous Tasks

- *(gitflow)* Back-merge v2.14.0 into development
- *(gitflow)* Back-merge v2.14.0 into feature/main
## [2.14.0] - 2026-12-26

### Features

- *(tasks)* Migrate task cards to tasks_api, support public task cards, and add cortex-t0 AI drafts ([`666033e`](https://github.com/wilsonborba/annotations_api/commit/666033ee4b16088eb8f5e2413f32760412f6a8f4))

### Bug Fixes

- *(tasks)* Wrap ai-extract and draft routes in option 2 envelopes ([`abcaab3`](https://github.com/wilsonborba/annotations_api/commit/abcaab34dd3c0471faed7e141a1dd62edd2bcb81))

## 2.13.0

- Serve the verified macOS drag-to-Applications disk image beside the existing ZIP downloads.

## 2.12.0

- Add transient voice transcription through Cortex Whisper and retain editable timed captions with note audio attachments.

## 2.11.0

- Add `build.rs` reading `ANNOTATIONS_DEPLOYED_AT` (with pure `std::time::SystemTime` ICT UTC+07:00 ISO-8601 fallback) and emitting `cargo:rustc-env=ANNOTATIONS_DEPLOYED_AT` and `cargo:rerun-if-env-changed=ANNOTATIONS_DEPLOYED_AT`.
- Add public `GET /version` endpoint in `lib/presentation/mod.rs` following Rule 29 (`message.code = "version_retrieved"`, `data.app_id = "annotations"`, `data.version`, `data.deployed_at`) with no database query. Keep `/health` unchanged.
- Register `GET /version` as public in `tests/gateway_routes.rs` and add unit test coverage.

## 2.10.0

- Add migration `032_v2_app_releases_apple_platforms.sql` (and SQLite parity `tests/sqlite/032_v2_app_releases_apple_platforms.sql`) widening `app_releases.platform` CHECK to `('android', 'linux-x64', 'macos', 'ios')`.
- Extend `ReleasePlatform`, domain validation, and public/admin download routes to unify `android`, `linux-x64`, `macos` (`/downloads/macos`, `/downloads/macos/development.zip`), and `ios` (`/downloads/ios`, `/downloads/ios/manual.ipa`).
- Update `github_assets()` to match all 4 asset patterns dynamically, prefer non-prerelease releases while falling back to prereleases only when no stable release has an asset for a platform, enforce trusted GitHub and `*.githubusercontent.com` redirect targets, include `source` (`"fsm"` or `"github"`) in availability metadata, and preserve `HEAD` `Content-Length`, `Range`, `ETag`, and `Content-Disposition`.

## 2.9.0

- Breaking: remove the `/me/` prefix from all 32 owner route patterns across notes, reports destination, projects, files, model downloads, transcriptions, content jobs, tasks, and instant room manager (`/` root paths).
- Breaking: move the 5 colliding public discovery routes under `/public/` (`GET /public/notes`, `GET /public/notes/{note_id}`, `GET /public/authors/{author_id}`, `GET /public/authors/{author_id}/projects`, `GET /public/projects/{project_id}`).
- Update upstream Reports API client paths in `lib/dal/reports.rs` (`/items/{id}`, `/projects/{project}/items`) and update gateway route access tests and all affected integration tests.

## 2.8.1

- Add idempotent migration `031_v2_note_auto_sync.sql` (`notes.auto_sync_enabled`, default `0`) to persist cross-device per-note auto-sync preference.
- Expose `auto_sync_enabled` on `GET /me/notes`, `GET /me/notes/{note_id}`, `POST /me/notes` (optional boolean input defaulting to `false`), `PUT /me/notes/{note_id}`, and `PATCH /me/notes/{note_id}`, and add `PATCH /me/notes/{note_id}/auto-sync` to toggle the flag without `If-Match` or incrementing `revision` or `updated_at`.
- Verify clean `DELETE /me/notes/{note_id}` cascade behavior across auto-sync, provenance, tags, projects, publications, files, save operations, and revisions.

## 2.8.0

- Expand `/me/tasks` workflow statuses to four canonical values (`open`, `in_progress`, `completed`, `cancelled`, plus input alias `canceled`), with idempotent migration `030_v2_task_container_states.sql` and automatic lazy state backfill for existing owner containers.
- Send `order_by=-created_at` to Plane Slim, honor `next_page_results` on cursor pagination, sort returned tasks most-recent-first, omit absent `created_at`/`updated_at` fields cleanly, and paginate filtered search (`q`) and `status` queries across Plane pages with deterministic `f:<offset>` cursors.

## 2.7.5

- Allow optional validated `column_widths` (48 to 800) and `row_heights` (22 to 400) maps on `csv_table` items across `note-original`, `note-typed`, and `instant-room` documents (up to 512 entries, canonical non-negative integer keys up to 100000).

## 2.7.4

- Allow `PUT /me/notes/{id}` to accept optional `"metadata"` (`title` and `tags`) in the same atomic save transaction, while preserving existing title and tags when `"metadata"` is omitted.
- Make `migrations/028_v2_note_provenance.sql` idempotent (`CREATE TABLE IF NOT EXISTS`), update the gateway route inventory test with existing session routes, and clean up formatting and Clippy lints.

## 2.7.3

- Allow `PUT /me/notes/{id}` to accept a caller-owned completed `transcription_run_id` created while an Original note was local-only before first sync (`source_revision_id` and `source_note_id` both empty), while keeping `422 transcription_source_mismatch` when bound to another note.

## 2.7.2

- Preserve structured Cortex error numbers and safe user messages from both non-2xx HTTP responses and pre-Accept SSE error events.
- Map Cortex `1014` to `input_rejected`, `1201` to `input_too_large`, and `429` or `1010` to `cortex_busy`, keeping `cortex_unavailable` for `5xx` and transport errors instead of reporting every start failure as `"Cortex start failed"`.

## 2.6.3

- Protect the active Android APK from administrative deletion. Serialize activation of an existing release against deletion with a PostgreSQL target-row lock, condition inactive deletion atomically, and roll back missing-target activation. Linux deletion behavior is preserved.

## 2.6.2

- Let administrative release uploads await bounded storage recovery for up to600seconds. Ordinary note/file upload bounds and cleanup remain unchanged.

## 2.6.1

- Permit explicitly selected UTF-8 CSV resources for temporary content jobs, preserving the original MIME/filename and existing owner checks. Cortex already supports text/csv extraction.

## 2.6.0

- Correct temporary Cortex SSE acceptance, durable execution recovery, cancellation and owner/app-scoped cleanup for explicit note questions. Save private drafts through immutable content-addressed Couch writes and clear terminal prompt text.

## 2.5.1 - 2026-12-10

- Add opt-in immutable training-feedback v2 reviewed recognition language and independent translation metadata. Preserve v1 defaults, original run/model/source provenance, immutable retry intent, and received-versus-approved training gates.
- Retain the live filtered Original3/Typed2 formats and mixed-client protection delivered in2.5.0; new note and feedback formats remain opt-in.

## 2.4.2 - 2026-12-10

- Accept an optional x-room-expires-at transport guard for Instant reads, edits and file operations. Bind the request store to that generation inside every read and CAS retry, including a replacement between read and atomic commit.
- Return room_expired for stale generations so a device clock behind the server cannot insert an old draft into a replacement room. Requests without the header retain compatibility; persisted room and document schemas are unchanged.
- Validate stale polling, item/room edits, malformed headers and the replacement/CAS race alongside the existing lifecycle and ownership regressions.

## 2.4.1 - 2026-12-10

- Bind an Instant room generation to its optional authenticated creator, keeping manager identity out of public room payloads. Add an owner-checked manager metadata route for existing visitor telemetry reads.
- Anonymous rooms remain open without login and cannot be claimed by knowing a code; replacements receive a new creator identity and live rooms remain protected from overwrite. No visitor collection or note schema change.

## 2.4.0 - 2026-12-10

- Support opt-in note-original v2 standalone tables with strict typed-cell and rich-text validation. Keep v1 immutable and default; v2 publication requires make_default=false.
- Reject content saves and operations that omit or downgrade an existing newer representation version, preserving revision conflict checks and metadata-only compatibility.
- Cover mixed-client v1/v2 persistence, opaque roundtrips and malformed table data. No document bulk migration.

## 2.3.2 - 2026-12-10

- Resolve a dedicated Annotations destination for ordinary chart creators and enforce the gateway-verified administrator distinction at the Notes boundary.
- Force the Annotations source identity, retain existing request digests/retry keys, and forward verified admin authority to Reports without trusting request-body roles.
- Regress received-versus-approved training intake and old invalid stroke envelopes without changing immutable feedback or note-v1 schemas.

## [2.3.1] - 2026-12-09

### 🐛 Bug Fixes

- *(instant)* An expired room code takes a new room: `PUT /instant/{code}` after the expiry creates a new room with its own 15-minute lifetime and none of the old content. A live room is still never overwritten (409). Before, a code stayed blocked for ever after its first room, so names such as `test` showed "expired" on every try (annotations#84)

## [2.3.0] - 2026-12-09

### 🐛 Bug Fixes

- *(training)* `training export` writes the owner as `provenance.user_uuid_id`, and `training remove` takes `--user-uuid-id` instead of `--account`. The value is the gateway `x-uuid`; the `owner_id` column does not change (#47)

## [2.2.2] - 2026-12-08

### 🐛 Bug Fixes

- *(files)* Stream FSM downloads without a limit for the whole body. A download fails only when FSM sends no byte for 30 s; before, every download that took more than 30 s stopped (#46)
- *(files)* Wait for large FSM uploads: 90 s plus 1 s per MiB, because FSM answers after its Google Drive upload. Deletes and album lists keep the 30 s limit (#46)
- *(cleanup)* Keep cleanup ownership of an uncertain upload for one upload limit after expiry (#46)

## [2.2.0] - 2026-12-08

### Features
- Proxy GitHub Releases metadata and APK/Linux binaries through `/downloads/android` and `/downloads/android/apk` whenever FSM storage is empty or unavailable, keeping downloads on the Asodya domain.

## [2.1.2] - 2026-12-07

### 🐛 Bug Fixes

- *(documents)* Send `Accept: application/json` on CouchDB requests so documents with `body.json.gz` attachments decode as JSON instead of `multipart/related` (#42)

## [2.1.1] - 2026-12-07

### 🐛 Bug Fixes

- *(transcriptions)* Allow `preparing`, `recognizing` and `failed` stages in `transcription_run_events` (`027_v2_transcription_run_stages.sql`) (#42)

## [2.1.0] - 2026-12-07

### 🚀 Features

- *(transcriptions)* Implement `PaddleCloudRuntime` (`ort` dynamic ONNX Runtime, stroke/shape rasterization, bounded workers, per-account concurrency limits, stage events and cooperative cancellation) (#42)

## [2.0.0] - 2026-12-06

### 🚀 Features

- *(logs)* Add journald logger and trusted LAN stream
- *(storage)* Add v2 relational schema for notes, publication, sync, projects, tags and files (#18)
- *(schemas)* Add note document v2 families and nested item validation (#19)
- *(domain)* Validate editor placement rules with shared rule fixtures (#20)
- *(domain)* Save note revisions with crash-safe reconciliation (#21)
- *(notes)* Add the owner working-copy API with manual sync, conflicts and account binding (#22)
- *(notes)* Publish Original, Typed or both as independent public snapshots (#23)
- *(projects)* Add owner projects, note memberships and the public project projection (#24)
- *(discovery)* Add public note search, author-balanced shuffled browsing, authors and projects (#25)
- *(files)* Add managed file references with FSM deduplication and safe last-reference cleanup (#27)
- *(admin)* Add administrative note, project and file operations with the central access level (#26)
- *(instant)* Add validated atomic v2 room editing (#29)
- *(instant)* Merge atomic v2 room editing (#29)
- *(instant)* Add verified two-stage temporary uploads (#30)
- *(instant)* Merge two-stage temporary uploads (#30)
- *(models)* Register releases and serve signed-in manifests (#31)
- *(models)* Merge release registry and signed-in manifests (#31)
- *(models)* Add account-bound model downloads with resumable range reads (#32)
- *(models)* Merge account-bound model downloads (#32)
- *(transcriptions)* Add server-owned runs, stage events and local result submission (#33)
- *(transcriptions)* Merge server-owned transcription runs and stage events (#33)
- *(training)* Store correction feedback as validated, untrusted training input (#34)
- *(training)* Merge validated correction feedback and admin export and removal (#34)
- *(notes)* Link a handwritten study note to its published typed source post (#41)
- *(content-jobs)* Add durable optional Cortex processing jobs (#35)
- *(tasks)* Add owner task card routes through per-user Plane Slim containers (#36)
- *(annotations_api#37)* Add created-for-note Reports reference accounting, reuse preview, and retryable cascade deletion
- *(#35)* Add server-side Notes to Certifications prepared study handoff
- *(notes)* Complete H3 prepared certification handoff
- *(notes)* Collect grouped original text and verify full H3 prepared handoff
- *(notes)* Carry prepared generation config and guard non-text original extraction
- *(notes)* Verify mixed original text subset extraction and non-default config handoff
- *(notes)* Attach canonical external_ref origin to prepared study sources
- *(notes)* Integrate backend validation and cleanup ownership
- *(downloads)* Add schema-validated dynamic release CRUD and FSM storage

### 🐛 Bug Fixes

- *(schemas)* Store stroke samples as integer columns (#19)
- *(domain)* Let ink-only groups overlap like free ink (#20)
- *(files)* Stage uploads in the configurable UPLOAD_STAGING_DIR (#27)
- *(links)* Harden public page preview fetching (#28)
- *(links)* Merge bounded public link previews (#28)
- *(models)* Stop rollback toggling and keep metrics out of manifests (#31)
- *(domain)* Check the invisible placement grid for structured blocks (#20)
- *(instant)* Accept CSV table and PDF preview cards in rooms (#29)
- *(files)* Accept any file type as a file card and serve unverified types as attachment (#27)
- *(models)* Mark rolled-back releases as withdrawn and add models withdraw CLI (#31)
- *(training)* Add review/approve/flag CLI, approved-only default export, and per-account Redis limits (#34)
- *(content-jobs)* Resume unfinished jobs on startup and store validated drafts in CouchDB (#35)
- *(discovery)* Sync x-display-name header and return author_name on public notes, authors, and projects (#25)
- *(tasks)* Use 10-hex Plane project identifier with collision retry (#36)
- *(schemas)* Hold at least 30 dense handwritten pages in one note (#19)
- Persist explicit Reports card identity
- *(#37)* Enforce server creation provenance, owner-scoped warnings, and explicit reuse confirm
- *(#37)* Add server creation receipts, 200 idempotent replay, and canonical owner metadata
- *(#37)* Mint opaque server creation receipts and enforce request_digest conflict
- *(reports)* Merge explicit note card identity (#43)
- *(reports)* Serialize note creation and deletion outcomes
- *(reports)* Integrate reviewed note creation and deletion handling (#37)
- *(#35)* Persist synchronous temporary Cortex 201 results without polling history
- Guard content job cancellation during Cortex start
- *(notes)* Align prepared selection PDF page cap and text-only passages with Cortex
- Scope Reports cleanup retry to recorded deletions

### 💼 Other

- Back-merge v1.1.0 into feature/main
- Add Annotations API log stream (#17)
- Add v2 relational schema (#18)
- Add note document v2 schema and nested validation (#19)
- Store stroke samples as integer columns (#19)
- Validate editor placement rules with shared rule fixtures (#20)
- Let ink-only groups overlap like free ink (#20)
- Add crash-safe note revision saves (#21)
- Add the owner working-copy notes API (#22)
- Publish Original, Typed or both as independent public snapshots (#23)
- Add owner projects, note memberships and the public project projection (#24)
- Add public note search, author-balanced shuffled browsing, authors and projects (#25)
- Add managed file references with FSM deduplication and safe last-reference cleanup (#27)
- Stage uploads in the configurable UPLOAD_STAGING_DIR (#27)
- Add administrative note, project and file operations with the central access level (#26)
- Check the invisible placement grid for structured blocks (#20)
- Accept CSV table and PDF preview cards in Instant rooms (#29)
- Accept any file type as a file card and serve unverified types as attachment (#27)
- Mark rolled-back releases as withdrawn and add models withdraw (#31)
- Add training review step, approved-only export, and per-account limits (#34)
- Link handwritten study notes to published typed source posts (#41)
- Add durable optional Cortex processing jobs (#35)
- Resume unfinished content jobs on startup and store drafts in CouchDB (#35)
- Sync gateway display name and return author_name on public responses (#25)
- Add owner task card routes through Plane Slim adapter (#36)
- Verify v2 gateway route access classes (#38)
- Fix Plane project identifier length and collision retry (#36)
- Forward author waitlist to central gateway and drop local table (#16)
- *(schemas)* Compact stroke samples and higher note limits (#19)
- *(schemas)* Compact samples in all fixtures and tests (#19)
- Hold at least 30 dense handwritten pages in one note (#19)
- Review preserved synchronous results and cancellation admission
- Review note-owned prepared certification handoff

### 🚜 Refactor

- *(waitlist)* Forward signups to central gateway waitlist and drop local table (#16)

### 📚 Documentation

- *(changelog)* Record backend logging changes
- *(changelog)* Record v2 relational schema
- *(changelog)* Record note document v2 schema
- *(changelog)* Record compact stroke encoding
- *(changelog)* Record editor placement rules
- *(changelog)* Record ink-only group rule
- *(changelog)* Record crash-safe note saves
- *(changelog)* Record the owner notes API
- *(changelog)* Record note publication
- *(changelog)* Record owner projects
- *(changelog)* Record public discovery
- *(changelog)* Record managed files
- *(changelog)* Record upload staging folder
- *(changelog)* Record administrative operations
- *(changelog)* Record Reports card identity fix (#43)
- *(changelog)* Record reviewed Reports cleanup integration (#37)
- *(changelog)* Record reviewed synchronous jobs and prepared note handoff
- *(changelog)* Record backend validation and cleanup ownership

### 🧪 Testing

- *(gateway)* Verify v2 route access classes and cutover exclusions (#38)
- *(reports)* Cover lost create response, digest 409, and concurrent duplicates (#37)
- *(#39)* Add v2 backend end-to-end system flow integration test
- Complete V2 integration and ownership coverage
## [1.1.0] - 2026-10-26

### 🚀 Features

- Remove Instant Share items added by mistake (#14)
- Merge Instant Share item removal (#14)
- Cite researched sources and embed public Reports charts in demo content (#11)
- Merge researched demo content with Reports embeds (#11)
- Return one linked author per article (#15)
- Merge linked article author (#15)

### 💼 Other

- Promote release/v1.0.0 to development
- Promote feature/main to development for v1.1.0
- Promote v1.1.0

### ⚙️ Miscellaneous Tasks

- *(release)* V1.1.0
## [1.0.0] - 2026-10-26

### 🚀 Features

- Add relational storage and isolated service foundation (#2)
- Merge storage foundation (#2)
- Validate document bodies against published schema versions (#3)
- Merge content guardrails (#3)
- Publish owned multilingual articles through validated APIs (#4)
- Merge multilingual publishing (#4)
- Scope read caches by locale and invalidation epoch (#5)
- Merge read caching (#5)
- Add provider previews and scoped article images (#6)
- Merge article media integration (#6)
- Register informational waitlist requests idempotently (#7)
- Merge public waitlist (#7)
- Add expiring rooms and conflict-aware shared items (#8)
- Merge temporary room state (#8)
- Stream scoped temporary files with atomic per-IP reservations (#9)
- Merge temporary file transfers (#9)
- Retain cleanup ownership until temporary files are deleted (#10)
- Merge expiring file cleanup (#10)
- Add API-driven researched demonstration content (#11)
- Merge explicit demonstration population (#11)
- Merge backend integration verification (#13)

### 🧪 Testing

- Verify storage recovery, private caching and streamed transfers (#13)

### ⚙️ Miscellaneous Tasks

- Initialise repository root
- Add project baseline and ignore local context (#1)
- Merge repository bootstrap (#1)
- Separate explicit schema migrations from service installation (#12)
- Merge explicit operations scripts (#12)
- *(release)* Document Annotations API v1.0.0
