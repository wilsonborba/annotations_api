-- v2 transcription runs: allow cloud execution progress and failure stages alongside lifecycle stages.
-- SQLite equivalent of migrations/027_v2_transcription_run_stages.sql. Rebuilds transcription_run_events to widen its CHECK.
PRAGMA foreign_keys=OFF;
DROP TABLE IF EXISTS transcription_run_events_next;
CREATE TABLE transcription_run_events_next (
 run_id TEXT NOT NULL REFERENCES transcription_runs(run_id) ON DELETE CASCADE,
 seq BIGINT NOT NULL CHECK(seq > 0),
 stage TEXT NOT NULL CHECK(stage IN ('registered','preparing','recognizing','result_received','failed','cancelled')),
 created_at BIGINT NOT NULL CHECK(created_at >= 0),
 PRIMARY KEY(run_id,seq)
);
INSERT INTO transcription_run_events_next(run_id,seq,stage,created_at)
 SELECT run_id,seq,stage,created_at FROM transcription_run_events;
DROP TABLE transcription_run_events;
ALTER TABLE transcription_run_events_next RENAME TO transcription_run_events;
PRAGMA foreign_keys=ON;
