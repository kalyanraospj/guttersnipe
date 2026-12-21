#!/usr/bin/env bash
set -euo pipefail

# Build a self-contained abi3 Python wheel (`pdf4rag`) with the release
# worker binary bundled inside `python/pdf4rag/bin/`.
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$ROOT_DIR/target/wheels}"
PYTHON_EXE="${PYTHON_EXE:-python3}"

cd "$ROOT_DIR"

echo "[*] Building release worker binary..."
cargo build --release --bin pdf4rag

mkdir -p "$ROOT_DIR/python/pdf4rag/bin"
if [[ -f "$ROOT_DIR/target/release/pdf4rag.exe" ]]; then
    cp "$ROOT_DIR/target/release/pdf4rag.exe" "$ROOT_DIR/python/pdf4rag/bin/pdf4rag.exe"
else
    cp "$ROOT_DIR/target/release/pdf4rag" "$ROOT_DIR/python/pdf4rag/bin/pdf4rag"
    chmod +x "$ROOT_DIR/python/pdf4rag/bin/pdf4rag"
fi

# On macOS 27+, Apple's ld64 can place LC_SYMTAB.stroff at 4 mod 8 when
# nindirectsyms is odd, which dyld rejects ("mis-aligned LINKEDIT string pool").
# When rustup's ld64.lld and a compatible MacOSX26 SDK are present, link with lld.
if [[ "$(uname -s)" == "Darwin" ]]; then
    SYSROOT="$(rustc --print sysroot)"
    HOST_TRIPLE="$(rustc -vV | awk '/^host:/ {print $2}')"
    LLD_BIN="$SYSROOT/lib/rustlib/$HOST_TRIPLE/bin/gcc-ld/ld64.lld"
    SDK26="$(ls -d /Library/Developer/CommandLineTools/SDKs/MacOSX26*.sdk 2>/dev/null | head -n 1 || true)"
    if [[ -x "$LLD_BIN" && -n "$SDK26" ]]; then
        echo "[*] Using rust-lld ($LLD_BIN) with $SDK26 for macOS dyld alignment..."
        export SDKROOT="$SDK26"
        export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-fuse-ld=$LLD_BIN -C link-arg=-Wl,-syslibroot,$SDK26"
    fi
fi

export PYO3_PYTHON="${PYO3_PYTHON:-$PYTHON_EXE}"
rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR"
maturin build --release --interpreter "$PYTHON_EXE" --out "$OUT_DIR"
echo "[*] Wheel ready in $OUT_DIR"
