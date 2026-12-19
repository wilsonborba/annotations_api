-- v2 app releases: allow macOS and iOS platform values alongside android and linux-x64.
-- SQLite cannot alter an inline CHECK constraint; tests/sqlite/032_v2_app_releases_apple_platforms.sql rebuilds the table.
ALTER TABLE app_releases DROP CONSTRAINT IF EXISTS app_releases_platform_check;
ALTER TABLE app_releases ADD CONSTRAINT app_releases_platform_check CHECK (platform IN ('android', 'linux-x64', 'macos', 'ios'));
