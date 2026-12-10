-- Job input IDs are a historical operational ledger, not a retention reference.
-- Active use remains protected by file_references (whose files FK is unchanged).
-- Preserve every ledger row and Cortex cleanup ID; allow explicit transient bytes
-- to be purged after terminal completion without deleting the private draft.
CREATE TABLE content_job_files_without_retention_fk (
 job_id TEXT NOT NULL REFERENCES content_jobs(job_id) ON DELETE CASCADE,
 file_id TEXT NOT NULL,
 cortex_file_id TEXT,
 position BIGINT NOT NULL CHECK(position >= 0),
 PRIMARY KEY(job_id,file_id)
);
INSERT INTO content_job_files_without_retention_fk(job_id,file_id,cortex_file_id,position)
 SELECT job_id,file_id,cortex_file_id,position FROM content_job_files;
DROP TABLE content_job_files;
ALTER TABLE content_job_files_without_retention_fk RENAME TO content_job_files;

ALTER TABLE files ADD COLUMN temporary_input BIGINT NOT NULL DEFAULT 0 CHECK(temporary_input IN (0,1));
