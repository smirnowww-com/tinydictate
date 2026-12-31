#!/bin/bash
# Сборка TinyDictate.app на macOS (без сторонних упаковщиков).
# Запуск из корня проекта: ./scripts/build-mac-app.sh
set -euo pipefail

cd "$(dirname "$0")/.."

if command -v cargo >/dev/null 2>&1; then
  CARGO=cargo
elif [ -x "$HOME/.cargo/bin/cargo" ]; then
  CARGO="$HOME/.cargo/bin/cargo"
else
  echo "Ошибка: Rust/cargo не найден. Установите Rust: https://rustup.rs" >&2
  exit 1
fi

APP_NAME="TinyDictate"
APP_DIR="dist/${APP_NAME}.app"
BIN_NAME="tinydictate"

echo "Компилирую release-версию…"
"$CARGO" build --release --bin "$BIN_NAME"

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "target/release/${BIN_NAME}" "$APP_DIR/Contents/MacOS/${BIN_NAME}"
cp "src/assets/AppIcon.icns" "$APP_DIR/Contents/Resources/AppIcon.icns"
cp LICENSE "$APP_DIR/Contents/Resources/LICENSE"
cp THIRD-PARTY-NOTICES.txt "$APP_DIR/Contents/Resources/THIRD-PARTY-NOTICES.txt"

cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>${APP_NAME}</string>
  <key>CFBundleDisplayName</key><string>${APP_NAME}</string>
  <key>CFBundleIdentifier</key><string>com.tinydictate.app</string>
  <key>CFBundleVersion</key><string>1.0.0</string>
  <key>CFBundleShortVersionString</key><string>1.0.0</string>
  <key>CFBundleExecutable</key><string>${BIN_NAME}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>LSUIElement</key><true/>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>TinyDictate использует микрофон, чтобы превращать вашу речь в текст прямо на устройстве.</string>
  <key>NSCopyright</key><string>GPL-3.0-or-later. Uses tinyasr (GPL-3.0-or-later) and Silero VAD (MIT).</string>
</dict>
</plist>
EOF

# Локальная ad-hoc подпись: нужна, чтобы macOS стабильно привязывала разрешения
# микрофона и «Универсального доступа» к приложению.
if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$APP_DIR" 2>/dev/null || true
fi

echo ""
echo "Готово: $(pwd)/$APP_DIR"
echo "Запуск: откройте папку dist и дважды кликните TinyDictate.app (или: open \"$APP_DIR\")."
