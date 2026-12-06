-- v2 transcription runs: allow cloud execution progress and failure stages alongside lifecycle stages.
-- SQLite cannot alter an inline CHECK constraint; tests/sqlite/027_v2_transcription_run_stages.sql rebuilds the table.
ALTER TABLE transcription_run_events DROP CONSTRAINT IF EXISTS transcription_run_events_stage_check;
ALTER TABLE transcription_run_events DROP CONSTRAINT IF EXISTS transcription_run_events_stage_values;
ALTER TABLE transcription_run_events ADD CONSTRAINT transcription_run_events_stage_values CHECK(stage IN ('registered','preparing','recognizing','result_received','failed','cancelled'));
