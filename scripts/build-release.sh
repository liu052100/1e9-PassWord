#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="$PWD/target"
mkdir -p dist
npm ci --no-audit --no-fund
npm run build:extension
archive="$PWD/dist/browser-extension.zip"
(cd apps/browser-extension/dist && zip -q -FS -r "$archive" .)
unzip -p "$archive" manifest.json >/dev/null
cargo build --locked --release -p pw-cli
npm run tauri --workspace=apps/desktop -- build --bundles deb --config src-tauri/release-linux.json
version=$(node -p "require('./apps/desktop/src-tauri/tauri.conf.json').version")
deb="target/release/bundle/deb/1e9-PassWord_${version}_$(dpkg --print-architecture).deb"
dpkg-deb -c "$deb" > dist/deb-files.txt
for file in usr/bin/{pw,1e9-password-desktop} usr/share/1e9-password/browser-extension{.zip,/manifest.json} usr/share/polkit-1/actions/uno.1e9.pw.policy; do
  grep -F " $file" dist/deb-files.txt
done
cp -v "$deb" dist/
