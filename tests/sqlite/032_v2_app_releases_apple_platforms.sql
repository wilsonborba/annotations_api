-- v2 app releases: allow macOS and iOS platform values alongside android and linux-x64.
-- SQLite equivalent of migrations/032_v2_app_releases_apple_platforms.sql. Rebuilds app_releases to widen its CHECK.
PRAGMA foreign_keys=OFF;
DROP TABLE IF EXISTS app_releases_next;
CREATE TABLE app_releases_next (
    release_id TEXT PRIMARY KEY CHECK (release_id <> ''),
    platform TEXT NOT NULL CHECK (platform IN ('android', 'linux-x64', 'macos', 'ios')),
    version TEXT NOT NULL CHECK (version <> ''),
    fsm_key TEXT NOT NULL CHECK (fsm_key <> ''),
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
    size_bytes INTEGER NOT NULL CHECK (size_bytes > 0),
    filename TEXT NOT NULL CHECK (filename <> ''),
    is_active INTEGER NOT NULL DEFAULT 0 CHECK (is_active IN (0, 1)),
    created_by TEXT,
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    updated_at INTEGER NOT NULL CHECK (updated_at >= 0),
    document_id TEXT NOT NULL UNIQUE CHECK (document_id <> ''),
    schema_name TEXT NOT NULL,
    schema_version INTEGER NOT NULL,
    UNIQUE (platform, version),
    FOREIGN KEY (schema_name, schema_version) REFERENCES schema_versions (name, version) ON DELETE RESTRICT
);
INSERT INTO app_releases_next (
    release_id, platform, version, fsm_key, sha256, size_bytes, filename,
    is_active, created_by, created_at, updated_at, document_id, schema_name, schema_version
)
SELECT
    release_id, platform, version, fsm_key, sha256, size_bytes, filename,
    is_active, created_by, created_at, updated_at, document_id, schema_name, schema_version
FROM app_releases;
DROP TABLE app_releases;
ALTER TABLE app_releases_next RENAME TO app_releases;
CREATE UNIQUE INDEX IF NOT EXISTS app_releases_single_active_idx
    ON app_releases (platform)
    WHERE is_active = 1;
PRAGMA foreign_keys=ON;
