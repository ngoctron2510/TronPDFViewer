#!/usr/bin/env bash
set -euo pipefail

# Build a single standalone Linux x86_64 ELF binary for Tron PDF Viewer v1.5 (Pure Rust)
# with libpdfium.so compressed & embedded inside (identical to the single-file Windows .exe).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

echo "=== 1. Checking Linux build prerequisites ==="
if ! command -v cargo >/dev/null 2>&1; then
    echo "Rust/Cargo not found. Install via: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
    exit 1
fi

if command -v apt-get >/dev/null 2>&1; then
    MISSING_PKGS=()
    for pkg in build-essential pkg-config libgtk-3-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev libfontconfig1-dev; do
        dpkg -s "$pkg" >/dev/null 2>&1 || MISSING_PKGS+=("$pkg")
    done
    if [ "${#MISSING_PKGS[@]}" -gt 0 ]; then
        echo "Installing missing apt dev packages: ${MISSING_PKGS[*]}"
        sudo apt-get update && sudo apt-get install -y "${MISSING_PKGS[@]}"
    fi
fi

echo "=== 2. Ensuring Linux x64 libpdfium.so is present in libs/ ==="
mkdir -p libs dist
if [ ! -f "libs/libpdfium.so" ]; then
    echo "Downloading pdfium-linux-x64.tgz from bblanchon/pdfium-binaries..."
    TMP_TGZ="$(mktemp /tmp/pdfium-linux-x64.XXXXXX.tgz)"
    TMP_DIR="$(mktemp -d /tmp/pdfium-extract.XXXXXX)"
    curl -fL "https://github.com/bblanchon/pdfium-binaries/releases/latest/download/pdfium-linux-x64.tgz" -o "$TMP_TGZ"
    tar -xzf "$TMP_TGZ" -C "$TMP_DIR"
    cp "$TMP_DIR/lib/libpdfium.so" "libs/libpdfium.so"
    rm -rf "$TMP_TGZ" "$TMP_DIR"
    echo "Saved libs/libpdfium.so ($(du -h libs/libpdfium.so | cut -f1))"
fi

echo "=== 3. Building standalone Linux x86_64 ELF (release) ==="
cargo build --release

OUT_BIN="dist/tron-pdf-viewer-v1.5-linux-x86_64"
cp -f "target/release/tron-pdf-viewer" "$OUT_BIN"
chmod +x "$OUT_BIN"

echo "=== 4. Cleaning Cargo target/ directory ==="
cargo clean

echo "=== DONE ==="
file "$OUT_BIN" || true
ls -lh "$OUT_BIN"
