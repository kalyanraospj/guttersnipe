#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BENCH_DIR="$ROOT_DIR/benchmark"
VENV_DIR="$BENCH_DIR/.venv-bench"

echo "[*] Repo root: $ROOT_DIR"

if ! command -v uv >/dev/null 2>&1; then
    echo "[!] uv not found; falling back to python3 -m venv + pip"
    python3 -m venv "$VENV_DIR"
    "$VENV_DIR/bin/pip" install --upgrade pip
    INSTALL_CMD=("$VENV_DIR/bin/pip" install)
else
    uv venv "$VENV_DIR" --python 3.12 --clear || uv venv "$VENV_DIR" --clear
    INSTALL_CMD=(uv pip install --python "$VENV_DIR/bin/python")
fi

echo "[*] Installing competitor Python PDF libraries and benchmark dependencies..."
"${INSTALL_CMD[@]}" \
    "pymupdf>=1.24" \
    "pymupdf4llm>=0.0.17" \
    "pdfplumber>=0.11" \
    "pdfminer.six>=20231228" \
    "pypdf>=5.0" \
    "pdftext>=0.4" \
    "pypdfium2>=4.30" \
    "rapidfuzz>=3.9" \
    "reportlab>=4.2" \
    "pillow>=10.0" \
    "beautifulsoup4>=4.12" \
    "lxml>=5.0" \
    "psutil>=6.0" \
    "huggingface_hub>=0.24" \
    "markdown-it-py>=3.0" \
    "pytest>=8.0" \
    "maturin>=1.0,<2.0"

echo "[*] Building guttersnipe release CLI binary..."
(cd "$ROOT_DIR" && cargo build --release --bin guttersnipe)

echo "[*] Bundling worker binary and building guttersnipe Python wheel..."
(
    cd "$ROOT_DIR"
    PYTHON_EXE="$VENV_DIR/bin/python" PATH="$VENV_DIR/bin:$PATH" bash "$ROOT_DIR/scripts/build_wheel.sh" "$ROOT_DIR/target/wheels"
)

WHEEL_PATH="$(ls -1 "$ROOT_DIR/target/wheels"/guttersnipe-*.whl | head -n 1)"
"${INSTALL_CMD[@]}" --force-reinstall "$WHEEL_PATH"

echo "[*] Verifying guttersnipe CLI + Python bindings inside $VENV_DIR..."
"$ROOT_DIR/target/release/guttersnipe" --help >/dev/null
"$VENV_DIR/bin/python" -c "import guttersnipe, pymupdf, pymupdf4llm, pdfplumber, pdfminer, pypdf, pdftext, pypdfium2; print('All benchmark imports OK; guttersnipe:', guttersnipe.__file__)"

echo "[*] Benchmark environment ready: $VENV_DIR"
