#!/usr/bin/env bash
set -euo pipefail

# Named volumes are created root-owned.
sudo chown -R "$(id -u):$(id -g)" /usr/local/cargo/registry src-tauri/target 2>/dev/null || true

# tauri::generate_context! embeds the frontend at compile time; an empty dist is
# enough for cargo check/test (same stub as CI). `vite build` overwrites it.
mkdir -p dist
[ -e dist/index.html ] || echo '<!doctype html>' > dist/index.html

npm ci
