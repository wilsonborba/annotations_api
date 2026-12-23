# Annotations API

Rust service for Asodya multilingual study notes and temporary browser sharing.
The external gateway prefix is `https://api.asodya.com/apps/annotations/v1`.
The trusted LAN service listens on `127.0.0.1:8111` by default. External permanent
writes, private JSON and schema management require the existing gateway admin
credential or an administrator session with CSRF. The service adds no LAN login.

## Storage and architecture

`lib/core` holds settings, `dal` contains adapters, `domain` owns validation and
business rules, and `presentation` exposes HTTP routes. PostgreSQL contains
normalised owners, channels, topics, languages, post metadata and schema fields.
There are no SQL JSON/JSONB/array columns. CouchDB stores article bodies only after
validation against an administrator-published schema. Published schema versions
are immutable. Redis caches public reads and holds temporary rooms, IP quotas and
retryable cleanup ownership. FSM stores bytes; it does not store article content.

A post belongs to one owner and can appear in multiple channels. Its translations
share a post ID; each available translation has a language, title, summary and
validated body. Interface language is independent of content language. Additional
language catalog entries are possible without a schema change. Normal accounts
cannot publish in this release. No frontend editor or administration UI exists.

## v2 note documents

The families `note-original`, `note-typed` and `instant-room` are registered as schema
versions through the admin schema routes (payloads in `tests/fixtures/document_schema/families/`).
`lib/domain/note_documents.rs` validates every nested item before a document write:
required fields, allowed kinds and variants, unique ids, finite numbers, page bounds,
group members, group cycles and managed file ids of the owner. Unknown kinds or fields
are rejected with a stable error code. A registry entry alone cannot add a version:
drafting a note family version without validator code is rejected. Limits are in
`lib/core` (`NOTE_LIMITS`). Canonical cases and the case format are in
`tests/fixtures/document_schema/`.

## Training feedback

Correction feedback of a completed transcription run (`POST /me/transcriptions/{run_id}/feedback`)
is validated against the published `training-feedback` schema (payload in the same
`families/` folder) and the bounds in `TRAINING_LIMITS` before it is stored. Stored
events are untrusted training input: `received`, or `flagged` for a second copy of an
earlier example of the run. Nothing sets `approved_for_training` automatically.
Examples stay until an administrator removes them; deleting a note keeps them.
The server command line is the only way out and the only removal:

    annotations-api training export [--include-flagged] > examples.jsonl
    annotations-api training remove --run <run_id> | --note <note_id> | --user-uuid-id <user_uuid_id>

## Setup and operations

1. Create the dedicated PostgreSQL database `asodya_annotations` and a least-privilege
   application role using the server's existing administrative process. Register an
   `annotations` FSM app/key and ensure its upload configuration permits documents.
2. Copy `.env.example` to canonical `.env` and set PostgreSQL, CouchDB, Redis and FSM
   credentials locally. Never copy them into Git, issue bodies or browser builds.
3. Run `scripts/migrate.sh --dry-run`, then `scripts/migrate.sh --yes`. These operations
   create schema and the dedicated `annotations_documents` CouchDB/index only.
   SQL migration files contain no application population. Rerunning is supported.
4. Run `scripts/install.sh` as the service user. It builds and restarts the systemd
   user service, without migrations or population. Check `/health` and `/ready`.
5. Explicitly publish optional labelled research examples with
   `python3 scripts/populate_demo.py --base-url http://127.0.0.1:8111 --yes`.
   For gateway calls, set `ANNOTATIONS_ADMIN_KEY` in the invoking environment.
   `--dry-run` resolves the embedded public Reports cards and writes nothing. Each chart
   caption states whether the card shows live data or sample data.
   Existing published article schemas are reused. Examples are not Wilson's own
   studies and contain no invented experimental measurements.

## API usage

The gateway's central `/docs` owns complete external documentation. Public reads:
`GET /catalog`, `/posts?q=&topic=&channel=&lang=&offset=`, `/posts/{slug}?lang=&channel=`,
`/links/preview?url=`, and `/media/{key}`. `POST /waitlist` accepts email/message and
returns a duplicate-safe registration result; it grants no publishing permission.

Administrative operations are `PUT /admin/catalog`, `POST /admin/schemas`,
`POST /admin/schemas/{name}/versions/{version}/publish`, `PUT /admin/posts/{id}`,
`POST /admin/posts/{id}/publish`, `GET /admin/posts/{id}`, and `POST /admin/images?owner_id=`
(multipart `file`). A default `article-body` schema can declare a required `blocks`
array. See `scripts/populate_demo.py` for an executable create/translate/publish
example. Backend defaults control typography; formatting parameters are optional.
Supported blocks: heading, paragraph, quote, list, image, link, source, YouTube,
external PDF, and an individual public Reports embed. Persistent PDFs remain links;
persistent image uploads use FSM. Private JSON is never placed in the public cache.

Every `/admin` route also checks the central access level in `X-Access-Level`
(administrator is `1`); other callers get 403 `admin_required`. The gateway sets this
header; a trusted LAN caller sends it itself. `/admin/notes`, `/admin/projects` and
`/admin/files` manage notes, projects and files of any owner with the same rules as
the owner routes. Only their create bodies name an existing `owner_id`.

Catalog owners may carry a `url`. Each public article returns one `author` with
`id`, `name` and `url`; publication channels are separate from the author.

Temporary rooms use `PUT /instant/{code}`, `GET /instant/{code}`,
`POST /instant/{code}/items` and multipart `POST /instant/{code}/files?size={bytes}`.
Edits of existing items require the current revision; conflicts return 409.
Files are read only through `/instant/{code}/files/{id}` while the room is live.
`DELETE /instant/{code}/items/{id}` removes an item added by mistake; for files it also
deletes the stored bytes and releases the uploader's allowance. Removal never extends the room.
The fixed lifetime is 900 seconds from creation. Limits are 50,000,000 bytes per
file and 50,000,000 active uploaded bytes per uploader IP across rooms. Quota
reservations are atomic and cleanup retries until FSM deletion succeeds. IP quota
is released after cleanup; a storage outage can delay release. Public JSON and
file responses use `no-store`; permanent media is excluded from temporary cleanup.
Only a loopback gateway can supply the backend's forwarded client IP. Anyone who
knows a room code can read/edit it during its lifetime; it is a temporary exchange,
not private document storage. Choose a code that others cannot casually guess.

## Isolated verification

`cargo fmt --check`, `cargo test`, and `cargo clippy --all-targets -- -D warnings`.
Tests use SQLite plus isolated memory adapters for CouchDB/Redis/FSM, not production.
`cargo run --example browser_fixture` starts a debug-only fixture on localhost:18111
without reading `.env`. Populate it with the explicit demo command above, changing
the base URL to `http://127.0.0.1:18111`. The fixture is ephemeral and must not be
installed or exposed as a production service. Real storage provisioning and live
acceptance are tracked separately in issues #12 and #13.


## Backend live logs

`core/logs` provides debug, info, warning and error functions and formats each event
as `<RFC3339 timestamp> <LEVEL> <app> <module> <message>`. Debug is development-only;
info, warning and error are always enabled. Credentials are redacted before the same
line is written to stderr (journald) and the bounded in-process broadcast stream.
No local log files are created. Request logs omit queries, headers and bodies.

LAN operators use `GET /logs/stream` (SSE, no backend authentication). Keep the
service on its existing private listener. Public clients use the gateway's admin-only
`/apps/annotations/v1/logs/stream`. Slow consumers receive a `gap` event instead of
unbounded buffering; there is no replay or persistence in this service.

Only api_for_apps records streams in appdb. Its deliberate safety locks stop one
recording after 30 minutes and purge saved rows older than 15 days. This backend
never connects to appdb or changes its schema.

Set `DEVELOPMENT_MODE=true` only in a development environment to enable debug logs.

New Instant clients may send `x-room-expires-at` with the expiry timestamp from
the room response on reads, edits and file operations. A mismatch returns410
without adopting or writing into a replacement generation. The guard is checked
inside room reads and CAS retries; the timestamp is an operation precondition,
not a new persisted document field. Explicit room creation omits the guard.


Private note saves accept optional root `provenance`, outside every immutable
Original/Typed document schema. Its `origin` and `last_content_edit` values are
saved device records: `{ "at_ms": 1796119200000, "platform": "linux",
"actor_id": "<authenticated-owner>" }`. Actor IDs must match the authenticated
owner; names are never accepted from the request. A missing actor stays unknown.
The gateway-authenticated profile supplies a display-name snapshot when available.

Origin is accepted only on initial cloud creation and stays immutable. Legacy
rows are never backfilled from upload time. Last content edit changes only when
a representation's canonical content hash changes. Metadata-only or identical
content uploads retain both records. An older writer changing content without
recorded edit metadata clears the previous edit claim rather than misattributing
it. History and note pointers commit inside the same revision CAS transaction;
idempotency includes supplied provenance. Private summaries/readers expose this
history; `created_at` and `updated_at` retain their existing meaning as cloud
receipt/save times. A cloud copy is not proof that every device is synchronized.
Migration028 adds a private cascading metadata table without changing documents,
publications, schema defaults, or file references. Deploy this API before enabling
clients that send the optional field; no client should silently discard local
history when an older API refuses it.

### Voice transcription

`POST /transcriptions/voice` accepts up to 20,000,000 bytes of raw WAV audio
with `Content-Type: audio/wav` and a signed-in Annotations session. It returns
`data.text` and `data.segments` in the standard response envelope. Each segment
contains Whisper's `start_ms`, `end_ms` and `text`. This operation creates no note, attachment, or Cortex memory record. Configure
the existing `CORTEX_URL` with a Cortex API that implements
`POST /voice/transcriptions`; the internal request uses the verified user's ID
and the `annotations` scope. Ordinary audio attachments continue to use `/files`.
