-- Historical job input IDs and Cortex cleanup IDs are an operational ledger,
-- not a requirement to retain input bytes. Active file_references keep their
-- existing files FK and continue to protect all live jobs/note attachments.
-- This repeatable PostgreSQL metadata change preserves every ledger row/column.
ALTER TABLE content_job_files DROP CONSTRAINT IF EXISTS content_job_files_file_id_fkey;

ALTER TABLE files ADD COLUMN IF NOT EXISTS temporary_input BIGINT NOT NULL DEFAULT 0 CHECK(temporary_input IN (0,1));
