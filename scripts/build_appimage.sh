#!/usr/bin/env bash
# Rebuild the AppImage: cargo release -> AppDir -> dist/Claude-Rust-0.1.0-x86_64.AppImage
set -euo pipefail
cd "$(dirname "$0")/.."

ROOT="$PWD"
TOOLS="${XDG_CACHE_HOME:-$HOME/.cache}/claude-rust-appimage"
APPDIR="$ROOT/build/appimage/ClaudeRust.AppDir"
SETTINGS_SRC="$ROOT/data/settings.json"
OUT="$ROOT/dist/Claude-Rust-0.1.0-x86_64.AppImage"
mkdir -p "$TOOLS" "$ROOT/dist"

PATH="$HOME/.cargo/bin:$PATH" cargo build --release

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/icons/hicolor/256x256/apps" "$APPDIR/usr/share/claude-rust"
cp target/release/claude-rust "$APPDIR/usr/bin/claude-rust"
if [ -f "$SETTINGS_SRC" ]; then cp "$SETTINGS_SRC" "$APPDIR/usr/share/claude-rust/settings.json"; else printf '{"auto_rotate":true,"carry_chat":true,"memory":true,"uncensored":true}\n' > "$APPDIR/usr/share/claude-rust/settings.json"; fi

if [ ! -f "$APPDIR/claude-rust.png" ]; then
  python3 - "$APPDIR" <<'PY'
import sys, math
from PIL import Image, ImageDraw
out = sys.argv[1]
img = Image.new('RGBA', (256, 256), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.rounded_rectangle([8, 8, 248, 248], radius=52, fill=(26, 25, 23, 255), outline=(217, 119, 87, 255), width=6)
cx, cy = 128, 122
for i in range(8):
    a = math.radians(i * 45)
    d.line([cx, cy, cx + math.cos(a) * 62, cy + math.sin(a) * 62], fill=(217, 119, 87, 255), width=10)
d.ellipse([cx - 22, cy - 22, cx + 22, cy + 22], fill=(217, 119, 87, 255))
img.save(out + '/claude-rust.png')
img.save(out + '/usr/share/icons/hicolor/256x256/apps/claude-rust.png')
PY
fi

cat > "$APPDIR/claude-rust.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Claude (Rust)
GenericName=Claude Desktop Client
Comment=Claude.ai desktop client with account pool, memory & uncensored operator mode
Exec=claude-rust
Icon=claude-rust
Terminal=false
Categories=Network;Development;
StartupWMClass=ClaudeRust
EOF
cp "$APPDIR/claude-rust.desktop" "$APPDIR/usr/share/applications/claude-rust.desktop"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export CLAUDE_RUST_DATA="${CLAUDE_RUST_DATA:-$HOME/.config/claude-rust}"
mkdir -p "$CLAUDE_RUST_DATA"
if [ ! -f "$CLAUDE_RUST_DATA/settings.json" ] && [ -f "$HERE/usr/share/claude-rust/settings.json" ]; then
  cp "$HERE/usr/share/claude-rust/settings.json" "$CLAUDE_RUST_DATA/settings.json"
fi
export WEBKIT_DISABLE_DMABUF_RENDERER="${WEBKIT_DISABLE_DMABUF_RENDERER:-1}"
if [ "${CR_GPU:-0}" != "1" ]; then
  export WEBKIT_DISABLE_COMPOSITING_MODE="${WEBKIT_DISABLE_COMPOSITING_MODE:-1}"
  export LIBGL_ALWAYS_SOFTWARE="${LIBGL_ALWAYS_SOFTWARE:-1}"
fi
export GDK_BACKEND="${GDK_BACKEND:-x11,wayland}"
exec "$HERE/usr/bin/claude-rust" "$@"
EOF
chmod +x "$APPDIR/AppRun"

# appimagetool + its bundled mksquashfs (PATH must include it, paths must be absolute)
if [ ! -x "$TOOLS/appimagetool" ]; then
  if [ ! -f "$TOOLS/appimagetool.AppImage" ]; then
    curl -sL --max-time 180 -o "$TOOLS/appimagetool.AppImage" \
      https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
    chmod +x "$TOOLS/appimagetool.AppImage"
  fi
  rm -rf "$TOOLS/extract" && mkdir -p "$TOOLS/extract"
  (cd "$TOOLS/extract" && "$TOOLS/appimagetool.AppImage" --appimage-extract >/dev/null 2>&1)
  cp -r "$TOOLS/extract/squashfs-root/." "$TOOLS/tool/"
  [ -x "$TOOLS/tool/AppRun" ] || cp "$TOOLS/extract/squashfs-root/AppRun" "$TOOLS/tool/AppRun"
  chmod +x "$TOOLS/tool/AppRun"
  ln -sf "$TOOLS/tool/AppRun" "$TOOLS/appimagetool"
fi

# Tulis ke file sementara lalu mv: aman bila AppImage lama sedang berjalan (ETXTBSY).
TMP_OUT="$OUT.tmp"
rm -f "$TMP_OUT"
PATH="$TOOLS/tool/usr/bin:$PATH" ARCH=x86_64 \
  "$TOOLS/tool/AppRun" --no-appstream "$APPDIR" "$TMP_OUT"
mv -f "$TMP_OUT" "$OUT"
chmod +x "$OUT"

# sanity: remove stale mounts/extracts left by failed runs
rm -rf "$ROOT/squashfs-root" 2>/dev/null || true
ls -la "$OUT"
