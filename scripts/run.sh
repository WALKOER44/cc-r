#!/usr/bin/env bash
# Launch Claude Desktop (Rust/GTK/WebKit).
# Default: software compositing (low CPU, smooth on all GPUs/VM).
# Set CR_GPU=1 to force the GPU compositing path.
set -euo pipefail
cd "$(dirname "$0")/.."

export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-1}"
export DISPLAY="${DISPLAY:-:0}"

export WEBKIT_DISABLE_DMABUF_RENDERER="${WEBKIT_DISABLE_DMABUF_RENDERER:-1}"
if [ "${CR_GPU:-0}" = "1" ]; then
  unset WEBKIT_DISABLE_COMPOSITING_MODE || true
  unset LIBGL_ALWAYS_SOFTWARE || true
else
  export WEBKIT_DISABLE_COMPOSITING_MODE="${WEBKIT_DISABLE_COMPOSITING_MODE:-1}"
  export LIBGL_ALWAYS_SOFTWARE="${LIBGL_ALWAYS_SOFTWARE:-1}"
fi

BIN="./target/release/claude-rust"
if [ ! -x "$BIN" ]; then
  PATH="$HOME/.cargo/bin:$PATH" cargo build --release
fi

exec "$BIN" "$@"
