# Temporary note questions

The installed owner explicitly selects a current view, enters a question and consents before a private PDF snapshot and chosen resources leave the device. This flow uses existing `/me/content_jobs`; it does not sync/publish a note or enable Cortex memory/web. Local note and representation/revision identity remain in the owner-scoped local job ledger. A private reviewed answer is distinct from source editing.

The adapter consumes Cortex temporary SSE. Only `stage=accept,status=started` with BOTH valid session/output UUIDs establishes acceptance; bare stage/HTTP200 never does. IDs are committed before answer collection. Only public token events enter the answer; thinking/tool events never do. A known interrupted execution is read using authenticated owner+app `GET /temporary/chats/{sid}/outputs/{oid}?app_id=annotations`; no repeated model start. A server restart fails unaccepted jobs truthfully rather than reexecuting ambiguous requests.

Terminal completed/partial output is written as a content-addressed immutable `content-job-draft` document before scoped `DELETE /temporary/chats/{sid}?app_id=annotations` and per-created-copy `DELETE /temporary/files/{fid}?app_id=annotations`. Repeat404 is absence. Failed cleanup retains its explicit pending state and original Cortex TTL fallback; this does not claim immediate deletion. `PATCH /chats/{sid}/outputs/{oid}` uses status=cancelled;409 reads the existing terminal output. Permanent history/file deletion is never used. Terminal job prompt text is cleared. Existing published schemas and v1 defaults are unchanged.

Runtime requires legitimate `CORTEX_URL` configuration. Production proof must include public ownership, same-job retry, private durable draft, actual selected view/resources and observed cleanup; unit tests alone are not shipping evidence.

## Processing input copies (API2.7 / installed client2.6)

A note question opts its newly reserved `purpose=content_job` files into
`temporary: true`. Existing purposes and default false are unchanged. This is a
private operational file flag, not a registered document format change.
Terminal completion/cancellation/failure removes unreferenced flagged input copies
after the durable answer/failure projection. Abandoned unreferenced copies expire
after one hour through the existing managed-file cleanup queue. Active
`file_references` still protect jobs, notes, publications and original resources.

Migration029 preserves the historical job-input/Cortex-cleanup ID ledger while
removing its requirement that input bytes remain forever. PostgreSQL changes are
repeatable metadata operations; every ledger row is retained. The files reference
FK and published document schemas/defaults are unchanged.

`DELETE /me/content_jobs/{job_id}/inputs` is owner-scoped and terminal-only. It also
allows explicit cleanup of known legacy question copies (`content_job`), while
Attachment/Transcription files and any still-referenced input are preserved. The
private answer draft and job idempotency ledger remain. New clients clean known
legacy2.5 note-question inputs on opening that request, keep the saved answer on a
lost cleanup acknowledgement, and offer a cleanup-only retry. Generic legacy
extraction uploads are not bulk reclassified or removed.

Logical unavailability is immediate after file release; physical FSM cleanup uses
the existing durable bounded retry queue. Provider failure is not evidence of
physical deletion. Cortex scoped cleanup and its original-TTL fallback remain
separate; production receipts report actual status/byte checks rather than an
inferred blanket cleanup claim.
