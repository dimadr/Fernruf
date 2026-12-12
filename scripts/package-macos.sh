#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/src-tauri/target}"
VERSION=$(node -p "require('$ROOT/src-tauri/tauri.conf.json').version")
case "$(uname -m)" in
  arm64) ARCH=aarch64 ;;
  x86_64) ARCH=x86_64 ;;
  *) ARCH=$(uname -m) ;;
esac
APP="$TARGET_DIR/release/bundle/macos/Fernruf.app"
DMG_DIR="$TARGET_DIR/release/bundle/dmg"
DMG="$DMG_DIR/Fernruf_${VERSION}_${ARCH}.dmg"
IDENTITY="${APPLE_SIGNING_IDENTITY:--}"

if [[ ! -d "$APP" ]]; then
  echo "APP not found: $APP" >&2
  echo "Run: npm run tauri build -- --bundles app" >&2
  exit 1
fi

node "$ROOT/scripts/app-receipt.mjs" "$APP"

STAGE=$(mktemp -d "${TMPDIR:-/tmp}/fernruf-dmg.XXXXXX")
MOUNT=""
cleanup() {
  if [[ -n "$MOUNT" ]]; then
    hdiutil detach "$MOUNT" >/dev/null 2>&1 || true
  fi
  rm -rf "$STAGE"
}
trap cleanup EXIT

ditto "$APP" "$STAGE/Fernruf.app"
node "$ROOT/scripts/app-receipt.mjs" "$STAGE/Fernruf.app" "$APP.receipt"
codesign --force --deep --sign "$IDENTITY" "$STAGE/Fernruf.app"
codesign --verify --deep --strict --verbose=2 "$STAGE/Fernruf.app"
ln -s /Applications "$STAGE/Applications"
mkdir -p "$DMG_DIR"
hdiutil create -volname Fernruf -srcfolder "$STAGE" -ov -format UDZO "$DMG"
hdiutil verify "$DMG"

MOUNT=$(hdiutil attach -readonly -nobrowse "$DMG" | tail -1 | awk '{print $3}')
codesign --verify --deep --strict --verbose=2 "$MOUNT/Fernruf.app"

echo "APP: $APP"
echo "DMG: $DMG"
