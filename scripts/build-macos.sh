#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${RUSTCLOUD_VERSION:-$(awk -F'"' '/^version =/{print $2; exit}' "$ROOT_DIR/Cargo.toml")}"
VERSION="${VERSION:-0.1.0}"
APP_NAME="RustCloud"
APP_DIR="$ROOT_DIR/dist/${APP_NAME}.app"
CONTENTS_DIR="$APP_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RES_DIR="$CONTENTS_DIR/Resources"
DMG_STAGING="$ROOT_DIR/dist/dmg_staging"
OUT_DMG="$ROOT_DIR/dist/${APP_NAME}-${VERSION}-macOS-universal.dmg"
OUT_ZIP="$ROOT_DIR/dist/${APP_NAME}-${VERSION}-macOS-universal.app.zip"

mkdir -p "$ROOT_DIR/dist"

SINGLE_ARCH=0
if [[ "${1:-}" == "--native" ]]; then
  SINGLE_ARCH=1
fi

echo "==> Running unit tests..."
if [[ -n "${CI:-}" ]]; then
  cargo test -- --skip resolves_and_decodes_real_soundcloud_stream
else
  cargo test
fi

rm -rf "$APP_DIR" "$DMG_STAGING" "$OUT_DMG" "$OUT_ZIP"
mkdir -p "$MACOS_DIR" "$RES_DIR" "$DMG_STAGING"

if [[ "$SINGLE_ARCH" -eq 1 ]]; then
  echo "==> Building native macOS release binary..."
  cargo build --release
  cp "$ROOT_DIR/target/release/rustcloud" "$MACOS_DIR/rustcloud"
  HOST_ARCH="$(uname -m)"
  if [[ "$HOST_ARCH" == "arm64" ]]; then
    OUT_DMG="$ROOT_DIR/dist/${APP_NAME}-${VERSION}-macOS-arm64.dmg"
    OUT_ZIP="$ROOT_DIR/dist/${APP_NAME}-${VERSION}-macOS-arm64.app.zip"
  else
    OUT_DMG="$ROOT_DIR/dist/${APP_NAME}-${VERSION}-macOS-x86_64.dmg"
    OUT_ZIP="$ROOT_DIR/dist/${APP_NAME}-${VERSION}-macOS-x86_64.app.zip"
  fi
else
  echo "==> Adding Apple targets (aarch64-apple-darwin & x86_64-apple-darwin)..."
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  echo "==> Building Apple Silicon (arm64)..."
  cargo build --release --target aarch64-apple-darwin
  echo "==> Building Intel (x86_64)..."
  cargo build --release --target x86_64-apple-darwin
  echo "==> Linking Universal Binary via lipo..."
  lipo -create \
    "$ROOT_DIR/target/aarch64-apple-darwin/release/rustcloud" \
    "$ROOT_DIR/target/x86_64-apple-darwin/release/rustcloud" \
    -output "$MACOS_DIR/rustcloud"
fi
chmod +x "$MACOS_DIR/rustcloud"

echo "==> Copying Info.plist..."
sed -E "s/<string>[0-9]+\.[0-9]+\.[0-9]+<\/string>/<string>${VERSION}<\/string>/g" "$ROOT_DIR/installer/macos/Info.plist" > "$CONTENTS_DIR/Info.plist"

if [[ -f "$ROOT_DIR/assets/icon_1024.png" ]]; then
  echo "==> Building AppIcon.icns..."
  ICONSET="$ROOT_DIR/dist/AppIcon.iconset"
  rm -rf "$ICONSET"
  mkdir -p "$ICONSET"
  for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$ROOT_DIR/assets/icon_1024.png" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
    sz2=$((sz * 2))
    sips -z "$sz2" "$sz2" "$ROOT_DIR/assets/icon_1024.png" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$RES_DIR/AppIcon.icns"
  rm -rf "$ICONSET"
fi

echo "==> Ad-hoc signing ${APP_NAME}.app..."
codesign --force --deep --sign - "$APP_DIR"

echo "==> Packaging DMG & ZIP..."
cp -R "$APP_DIR" "$DMG_STAGING/"
ln -s /Applications "$DMG_STAGING/Applications"
hdiutil create -volname "$APP_NAME" -srcfolder "$DMG_STAGING" -ov -format UDZO "$OUT_DMG" >/dev/null
rm -rf "$DMG_STAGING"

(cd "$ROOT_DIR/dist" && ditto -c -k --sequesterRsrc --keepParent "${APP_NAME}.app" "$(basename "$OUT_ZIP")")

echo "==> macOS package ready:"
ls -lh "$OUT_DMG" "$OUT_ZIP"
