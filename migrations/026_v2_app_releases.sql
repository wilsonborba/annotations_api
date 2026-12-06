-- Schema-validated app release metadata (CouchDB document + relational catalog + FSM blob).
INSERT INTO schema_versions (name, version, status, is_default)
VALUES ('app_release', 1, 'published', 1)
ON CONFLICT (name, version) DO NOTHING;

INSERT INTO schema_fields (schema_name, schema_version, path, field_type, required)
VALUES
    ('app_release', 1, 'platform', 'string', 1),
    ('app_release', 1, 'version', 'string', 1),
    ('app_release', 1, 'filename', 'string', 1),
    ('app_release', 1, 'sha256', 'string', 1),
    ('app_release', 1, 'size_bytes', 'integer', 1),
    ('app_release', 1, 'fsm_key', 'string', 1),
    ('app_release', 1, 'version_code', 'integer', 0),
    ('app_release', 1, 'release_notes', 'string', 0),
    ('app_release', 1, 'channel', 'string', 0)
ON CONFLICT (schema_name, schema_version, path) DO NOTHING;

CREATE TABLE IF NOT EXISTS app_releases (
    release_id TEXT PRIMARY KEY CHECK (release_id <> ''),
    platform TEXT NOT NULL CHECK (platform IN ('android', 'linux-x64')),
    version TEXT NOT NULL CHECK (version <> ''),
    fsm_key TEXT NOT NULL CHECK (fsm_key <> ''),
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
    size_bytes BIGINT NOT NULL CHECK (size_bytes > 0),
    filename TEXT NOT NULL CHECK (filename <> ''),
    is_active BIGINT NOT NULL DEFAULT 0 CHECK (is_active IN (0, 1)),
    created_by TEXT,
    created_at BIGINT NOT NULL CHECK (created_at >= 0),
    updated_at BIGINT NOT NULL CHECK (updated_at >= 0),
    document_id TEXT NOT NULL UNIQUE CHECK (document_id <> ''),
    schema_name TEXT NOT NULL,
    schema_version BIGINT NOT NULL,
    UNIQUE (platform, version),
    FOREIGN KEY (schema_name, schema_version) REFERENCES schema_versions (name, version) ON DELETE RESTRICT
);

CREATE UNIQUE INDEX IF NOT EXISTS app_releases_single_active_idx
    ON app_releases (platform)
    WHERE is_active = 1;
