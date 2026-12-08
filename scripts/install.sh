#!/usr/bin/env bash
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SERVICE_USER="${ANNOTATIONS_SERVICE_USER:-${SUDO_USER:-$(stat -c '%U' "$ROOT_DIR")}}"
SERVICE_GROUP="$(id -gn "$SERVICE_USER")"
UNIT_PATH="/etc/systemd/system/annotations-api.service"

[[ -f "$ROOT_DIR/.env" ]] || { echo 'Create the canonical .env before installation.' >&2; exit 2; }
[[ "$(id -u)" -eq 0 ]] || { echo "Run this installer with sudo (it installs $UNIT_PATH)." >&2; exit 1; }

sudo -u "$SERVICE_USER" cargo build --manifest-path "$ROOT_DIR/Cargo.toml" --release --locked

cat > "$UNIT_PATH" <<UNIT
[Unit]
Description=Asodya Annotations API
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=$SERVICE_USER
Group=$SERVICE_GROUP
WorkingDirectory=$ROOT_DIR
ExecStart=$ROOT_DIR/target/release/annotations-api
Environment=RUST_LOG=info
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
UNIT
chmod 0644 "$UNIT_PATH"

systemctl daemon-reload
systemctl enable annotations-api.service
systemctl restart annotations-api.service
systemctl is-active annotations-api.service
