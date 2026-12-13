-- Operational private history; historical origins are deliberately not backfilled.
CREATE TABLE IF NOT EXISTS note_provenance (
 note_id TEXT PRIMARY KEY REFERENCES notes(note_id) ON DELETE CASCADE,
 origin TEXT,
 last_content_edit TEXT
);
