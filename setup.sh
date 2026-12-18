#!/usr/bin/env bash
#
# setup.sh — build the Rust PDF parser on a fresh server.
#
# Produces a self-contained ./target/release/guttersnipe (a known-good
# libpdfium.so is embedded, so no pip / external library / network is needed to
# run it on x86_64 Linux).
#
# Usage:
#   ./setup.sh                 # install toolchain if missing, build, smoke-test
#   ./setup.sh --no-embed      # smaller binary; relies on a system/pypdfium2 libpdfium.so
#   ./setup.sh --skip-toolchain# assume cargo/rustc already present
#
# Safe to re-run (idempotent).

set -euo pipefail

MIN_RUSTC_MINOR=88          # image 0.25 / libloading 0.9 need rustc >= 1.88
EMBED=1
SKIP_TOOLCHAIN=0

for arg in "$@"; do
  case "$arg" in
    --no-embed)        EMBED=0 ;;
    --skip-toolchain)  SKIP_TOOLCHAIN=1 ;;
    -h|--help)
      sed -n '3,16p' "$0"; exit 0 ;;
    *) echo "Unknown option: $arg" >&2; exit 2 ;;
  esac
done

# Run from the directory this script lives in (the project root).
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

log()  { printf '\033[1;32m[setup]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[warn]\033[0m %s\n'  "$*" >&2; }
die()  { printf '\033[1;31m[error]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Sanity: are we in the right place? --------------------------------
[ -f Cargo.toml ] || die "Cargo.toml not found. Run this script from the project root."
[ -d src ]        || die "src/ not found. The full project directory must be copied to this server."

# --- 1. Platform check (affects the embedded libpdfium.so) ----------------
OS="$(uname -s)"
ARCH="$(uname -m)"
log "Platform: $OS $ARCH"
if [ "$EMBED" -eq 1 ]; then
  if [ "$OS" != "Linux" ] || [ "$ARCH" != "x86_64" ]; then
    warn "Embedded libpdfium.so targets x86_64 Linux; this is $OS $ARCH."
    warn "Disabling embed. Install pypdfium2 (pip install pypdfium2) or set PDFIUM_LIB_PATH to run."
    EMBED=0
  elif [ ! -f vendor/libpdfium.so ]; then
    log "vendor/libpdfium.so missing; installing pypdfium2 via pip to source one..."
    PY="$(command -v python3 || command -v python || true)"
    if [ -z "$PY" ]; then
      warn "No python3/python found; cannot install pypdfium2. Building without embed."
      EMBED=0
    elif ! "$PY" -m pip install --quiet pypdfium2; then
      warn "pip install pypdfium2 failed. Building without embed."
      EMBED=0
    else
      SRC_SO="$("$PY" -c 'import pypdfium2_raw, os; print(os.path.join(os.path.dirname(pypdfium2_raw.__file__), "libpdfium.so"))' 2>/dev/null || true)"
      if [ -n "$SRC_SO" ] && [ -f "$SRC_SO" ]; then
        mkdir -p vendor
        ln -sf "$SRC_SO" vendor/libpdfium.so
        log "Linked vendor/libpdfium.so -> $SRC_SO"
      else
        warn "pypdfium2 installed but libpdfium.so not found; building without embed."
        EMBED=0
      fi
    fi
  fi
fi

# --- 2. C toolchain (needed to compile some native build deps) ------------
if ! command -v cc >/dev/null 2>&1 && ! command -v gcc >/dev/null 2>&1; then
  warn "No C compiler (cc/gcc) found. The build may fail."
  warn "Install one, e.g.:  sudo dnf install gcc   |   sudo apt-get install build-essential"
fi

# --- 3. Rust toolchain ----------------------------------------------------
ensure_cargo_on_path() {
  # rustup installs to ~/.cargo/bin; make sure it's usable in this shell.
  [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
  export PATH="$HOME/.cargo/bin:$PATH"
}

rustc_minor() { rustc --version 2>/dev/null | sed -E 's/^rustc 1\.([0-9]+).*/\1/'; }

if [ "$SKIP_TOOLCHAIN" -eq 0 ]; then
  ensure_cargo_on_path
  if ! command -v cargo >/dev/null 2>&1; then
    log "Rust not found. Installing via rustup (stable)..."
    if command -v curl >/dev/null 2>&1; then
      curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
    elif command -v wget >/dev/null 2>&1; then
      wget -qO- https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
    else
      die "Neither curl nor wget available to install rustup. Install Rust >=1.$MIN_RUSTC_MINOR manually."
    fi
    ensure_cargo_on_path
  fi

  command -v cargo >/dev/null 2>&1 || die "cargo still not on PATH after install."

  MINOR="$(rustc_minor)"
  if [ -n "$MINOR" ] && [ "$MINOR" -lt "$MIN_RUSTC_MINOR" ]; then
    log "rustc 1.$MINOR is older than required 1.$MIN_RUSTC_MINOR; updating stable..."
    rustup update stable
    rustup default stable
    ensure_cargo_on_path
  fi
else
  ensure_cargo_on_path
  command -v cargo >/dev/null 2>&1 || die "--skip-toolchain set but cargo is not on PATH."
fi

log "Using: $(rustc --version)"

# --- 4. Build -------------------------------------------------------------
if [ "$EMBED" -eq 1 ]; then
  log "Building release binary WITH embedded libpdfium.so (self-contained)..."
  cargo build --release
else
  log "Building release binary WITHOUT embed (needs a system/pypdfium2 libpdfium.so)..."
  cargo build --release --no-default-features
fi

BIN="$SCRIPT_DIR/target/release/guttersnipe"
[ -x "$BIN" ] || die "Build finished but $BIN is missing."
log "Built: $BIN ($(du -h "$BIN" | cut -f1))"

# --- 5. Smoke test --------------------------------------------------------
# Verify the binary can bind a libpdfium.so and open a PDF end-to-end.
# Pick the SMALLEST available PDF so the smoke test is fast on any server.
SMOKE_PDF=""
SMOKE_PDF="$(
  { ls -1 "$SCRIPT_DIR"/benchmark/public_corpus/*.pdf 2>/dev/null || true; } \
  | while read -r f; do [ -f "$f" ] && printf '%s\t%s\n' "$(stat -c '%s' "$f" 2>/dev/null || echo 0)" "$f"; done \
  | sort -n | head -1 | cut -f2-
)"

if [ -n "$SMOKE_PDF" ]; then
  log "Smoke test on: $(basename "$SMOKE_PDF")"
  TMP_OUT="$(mktemp -d)/smoke.md"
  # Local-only: PDF_NO_LLM=1 skips the LLM even if the environment configures one.
  if PDF_NO_LLM=1 "$BIN" -i "$SMOKE_PDF" -o "$TMP_OUT" -w 1 >/tmp/pdf_smoke.log 2>&1; then
    if [ -s "$TMP_OUT" ]; then
      log "Smoke test PASSED — produced $(wc -l < "$TMP_OUT") lines of Markdown."
    else
      warn "Binary ran but produced no output. See /tmp/pdf_smoke.log"
    fi
  else
    warn "Smoke test FAILED. Last lines of log:"
    tail -n 15 /tmp/pdf_smoke.log >&2
    warn "If it's a libpdfium bind error, set PDFIUM_LIB_PATH=/path/to/libpdfium.so"
  fi
else
  warn "No sample PDF found to smoke-test; skipping. Binary is built."
fi

# --- 6. Done --------------------------------------------------------------
cat <<EOF

$(log "Setup complete.")

Run it:
    $BIN -i /path/to/document.pdf

Common options:
    -o OUT.md         output path (default: <pdf_dir>/<stem>/<stem>.md)
    -w N              worker processes (default: all CPU cores)
    --base-url URL    OpenAI-compatible API base (or LLM_BASE_URL / OPENAI_BASE_URL)
    -k KEY            API key (or LLM_API_KEY / OPENAI_API_KEY)
    -m MODEL          vision model (or LLM_MODEL); the LLM runs scanned-page OCR
                      and figure summaries, and only when all three are set

Notes:
  * Pure digital PDFs run fully offline — no key needed.
  * libpdfium.so is resolved automatically$([ "$EMBED" -eq 1 ] && echo " (embedded fallback baked in)").
    Override anytime with:  PDFIUM_LIB_PATH=/path/to/libpdfium.so $BIN ...
EOF
