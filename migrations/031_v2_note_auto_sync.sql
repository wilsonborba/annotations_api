-- Store cross-device per-note auto-sync preference without affecting content revision.
ALTER TABLE notes ADD COLUMN IF NOT EXISTS auto_sync_enabled INTEGER NOT NULL DEFAULT 0 CHECK (auto_sync_enabled IN (0, 1));
