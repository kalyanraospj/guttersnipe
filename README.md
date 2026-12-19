# guttersnipe

[![CI & Wheels](https://github.com/kalyanraospj/guttersnipe/actions/workflows/ci-wheels.yml/badge.svg)](https://github.com/kalyanraospj/guttersnipe/actions/workflows/ci-wheels.yml)
[![PyPI](https://img.shields.io/pypi/v/guttersnipe.svg)](https://pypi.org/project/guttersnipe/)
[![crates.io](https://img.shields.io/crates/v/guttersnipe.svg)](https://crates.io/crates/guttersnipe)
[![docs.rs](https://img.shields.io/docsrs/guttersnipe)](https://docs.rs/guttersnipe/latest/guttersnipe/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](Cargo.toml)
[![Python 3.9+](https://img.shields.io/badge/python-3.9%2B-3776ab.svg)](pyproject.toml)

A high-speed, layout-aware **PDF to Markdown, structured JSON, and RAG-chunk** parser written in Rust on top of PDFium — available as a self-contained CLI, a Rust crate, and a Python (`pip`) package.

`guttersnipe` recovers document structure instead of dumping raw text: multi-column reading order, arbitrary-angle rotated text (`0°–360°`), ruled and borderless tables (including `colspan`/`rowspan` HTML & JSON output), headings, nested lists, hyphen-rejoined paragraphs, cropped PNG figures, bounding boxes, and semantic RAG chunks — all **100% offline and byte-deterministic** by default, with optional OpenAI-compatible vision LLM fallback for scanned pages and figure summaries.

[Docs](https://kalyanraospj.github.io/guttersnipe/) · [`llms.txt`](llms.txt) · [Why `guttersnipe`?](#why-guttersnipe) · [Benchmarks](#benchmarks) · [Installation](#installation) · [Quick Start](#quick-start) · [CLI Reference](#cli-reference) · [Python API](#python-api) · [Vision LLM Fallback](#optional-vision-llm-fallback) · [Architecture](#architecture)

---

## Why `guttersnipe`?

Most PDF extractors force a trade-off between speed and structure:

- **Raw text extractors** (`pypdf`, `pypdfium2`, `PyMuPDF`, `pdfminer.six`) are fast, but drop headings, lists, and tables, and can corrupt multi-column or rotated pages.
- **ML/LLM layout pipelines** recover structure, but pull gigabytes of PyTorch/ONNX dependencies and crawl on large documents.
- **Pure-Python table parsers** (`pdfplumber`) struggle with borderless tables and spike memory on long documents (over **5 GB RSS** on 10,000 pages).

`guttersnipe` compiles to native machine code and runs locally with zero ML runtime overhead:

| Capability | `guttersnipe` | `PyMuPDF4LLM` | `pdfplumber` | `pypdf` / `PyMuPDF` / `pypdfium2` |
|---|:---:|:---:|:---:|:---:|
| Multi-column reading order (recursive XY-cut) | Yes | Yes | Partial | Raw stream |
| Arbitrary-angle rotated text (`0°–360°`) | Yes | Partial | No | Partial |
| Ruled tables (Markdown & `colspan`/`rowspan` HTML) | Yes | Yes | Yes | No |
| Borderless (whitespace-aligned) tables | Yes | Yes | No | No |
| Headings (`#`–`######`) & nested lists | Yes | Yes | No | No |
| Bounding-box JSON (`--format json`) & RAG chunks | Yes | Partial | No | No |
| Cropped figure PNGs + optional vision OCR/summaries | Yes | Images only | No | No |
| 10,000-page parse time (Apple M-series, `-w 4`) | **0.314 s** | Timeout (>300 s) | 47.39 s | 0.62–3.96 s |
| Offline & byte-for-byte deterministic (`--no-llm`) | **100%** | 75–88% | 100% | 100% |

---

## Benchmarks

All benchmarks are reproducible from this repository (`benchmark/runner.py`) on isolated subprocesses with `--no-llm` enabled.

> **Test environment**: `darwin` (Apple Silicon ARM64, 10 CPUs), Python `3.12.13`, 3 measured runs + 1 warmup per document (`1` measured run for the 10,000-page stress document). Competitors: `pymupdf4llm==2.3`, `pymupdf==2.3`, `pdfplumber==0.11.10`, `pdfminer-six==20260107`, `pypdf==7.4.1`, `pdftext==0.7.1`, `pypdfium2==5.15.2`.

### 1. Throughput & Memory Scaling (100 Pages vs. 10,000 Pages)

On a 10,000-page document (`11_stress_10000pages` with 10,000 headings and 3,333 tables), `guttersnipe -w 4` parses at **31,838.8 pages/s** in **0.314 s** — **150.9× faster** and using **32.4× less memory** than `pdfplumber`, while `PyMuPDF4LLM` times out past 300 s.

| Engine | 100p Wall (s) | 100p Pages/s | 100p Peak RSS (MB) | 10k Wall (s) | 10k Pages/s | 10k Peak RSS (MB) | 10k Status |
|---|---:|---:|---:|---:|---:|---:|---|
| **`guttersnipe` (CLI, `-w 4`)** | 0.045 | 2,242.3 | **18.4** | **0.314** | **31,838.8** | 157.5 | OK |
| **`guttersnipe` (CLI, `-w 4 --plain`)** | 0.046 | 2,154.0 | **18.4** | **0.322** | **31,106.2** | 161.9 | OK |
| **`guttersnipe` (Python PyO3, `workers=4`)** | 0.071 | 1,397.9 | 100.1 | **0.388** | **25,745.3** | 204.9 | OK |
| **`guttersnipe` (CLI, `-w 1`)** | **0.043** | **2,336.2** | **18.4** | 0.875 | 11,427.7 | **56.7** | OK |
| `pypdfium2` (raw text only) | 0.071 | 1,409.4 | 33.9 | 0.619 | 16,145.2 | 72.2 | OK |
| `PyMuPDF` (raw text only) | 0.100 | 1,005.4 | 55.6 | 3.131 | 3,193.6 | 79.1 | OK |
| `pypdf` (raw text only) | 0.105 | 948.5 | 38.7 | 3.962 | 2,524.0 | 123.3 | OK |
| `pdftext` (PDFium raw text) | 0.243 | 411.8 | 63.3 | 7.843 | 1,275.0 | 245.3 | OK |
| `pdfminer.six` (raw text) | 0.201 | 497.3 | 35.9 | 14.148 | 706.8 | 76.8 | OK |
| `pdfplumber` (text + lines tables) | 0.362 | 275.9 | 88.7 | 47.391 | 211.0 | 5,109.8 | OK |
| `PyMuPDF4LLM` (Markdown) | 4.261 | 23.5 | 414.8 | >300.0 | 0.0 | 494.7 | TIMEOUT |

> **Why `guttersnipe` beats raw `pypdfium2` at 10,000 pages:** `guttersnipe` splits contiguous page ranges across isolated worker subprocesses (`-w 4`), each opening the PDF once, so full Markdown + table + heading extraction finishes in roughly half the wall time of single-process raw `pypdfium2`.

### 2. Structural Fidelity, Tables & Rotated Text (Tier A Suite)

Tier A evaluates 12 deterministic PDFs covering multi-column academic & newsletter layouts, ruled tables (with escaped pipes and wrapped cells), borderless tables, nested lists, soft hyphens, tight spacing, figures, and a 45°-increment rotation sweep (`0°` through `315°`).

| Engine | Text Sim | 2-Col NID | 3-Col NID | Ruled TEDS | Borderless TEDS | Heading MHS | List F1 | Rotated 0°–315° (Char Sim / NID / MHS) | Deterministic |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`guttersnipe` (`-w 4` / PyO3)** | 98.9% | **100.0%** | **92.2%** | **100.0%** | **100.0%** | **94.4%** | **100.0%** | **100.0% / 100.0% / 100.0%** (0.021 s) | **100%** |
| `PyMuPDF4LLM` | 85.3% | 100.0% | 92.2% | 89.2% | 94.7% | 67.1% | 100.0% | 65.0% / 62.3% / 16.7% (0.840 s) | 75% |
| `pdfplumber` | 84.5% | 73.3% | 45.5% | 100.0% | 0.0% | N/A | N/A | 49.1% / 11.8% / N/A | 100% |
| `pypdf` | **99.0%** | 100.0% | 92.2% | N/A | N/A | N/A | N/A | 100.0% / 100.0% / N/A | 100% |
| `pdftext` | 96.4% | 100.0% | 92.2% | N/A | N/A | N/A | N/A | 93.8% / 91.8% / N/A | 100% |
| `pypdfium2` | 96.3% | 100.0% | 92.2% | N/A | N/A | N/A | N/A | 93.8% / 91.8% / N/A | 100% |
| `PyMuPDF` (raw) | 89.0% | 100.0% | 92.2% | N/A | N/A | N/A | N/A | 100.0% / 100.0% / N/A | 100% |
| `pdfminer.six` | 90.0% | 100.0% | 92.2% | N/A | N/A | N/A | N/A | 69.0% / 37.9% / N/A | 100% |

### 3. Multi-Domain Accuracy (`tier_domains`: Research, Financial, Medical, Retail)

Across 8 domain-specific documents (ML papers, biomedical studies, 10-Q filings, fund factsheets, discharge summaries, clinical trial reports, invoices, and merchandise reports):

| Engine | Pages/s (Wall) | Pages/s (In-Proc) | Peak RSS (MB) | Text Sim | NID Order | Ruled TEDS | Heading MHS | List F1 | Fig Acc | Deterministic |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`guttersnipe` (CLI, `-w 4 --plain`)** | **79.2** | 79.2 | **18.5** | 99.5% | 99.5% | **100.0%** | 97.4% | **100.0%** | N/A | **100%** |
| **`guttersnipe` (CLI, `-w 4`)** | 73.5 | 73.5 | 86.1 | 99.5% | 99.5% | **100.0%** | 97.4% | **100.0%** | **100.0%** | **100%** |
| **`guttersnipe` (Python PyO3, `workers=4`)** | 35.9 | **104.6** | 101.3 | 99.5% | 99.5% | **100.0%** | 97.4% | **100.0%** | **100.0%** | **100%** |
| `PyMuPDF4LLM` | 3.9 | 5.7 | 448.3 | 98.8% | 98.7% | 94.8% | **100.0%** | **100.0%** | **100.0%** | 88% |
| `pypdfium2` (raw) | 32.1 | 122.2 | 33.8 | **99.8%** | 99.7% | N/A | N/A | N/A | N/A | 100% |
| `pypdf` | 23.9 | **515.9** | 37.6 | **99.8%** | 99.7% | N/A | N/A | N/A | N/A | 100% |
| `pdfminer.six` | 23.9 | 251.9 | 36.3 | 84.5% | 77.4% | N/A | N/A | N/A | N/A | 100% |
| `pdfplumber` | 22.9 | 154.4 | 40.0 | 89.3% | 91.1% | 43.8% | N/A | N/A | N/A | 100% |
| `PyMuPDF` (raw) | 22.4 | 385.8 | 55.4 | **99.8%** | 99.7% | N/A | N/A | N/A | N/A | 100% |
| `pdftext` | 9.9 | 102.9 | 62.5 | **99.8%** | **99.8%** | N/A | N/A | N/A | N/A | 100% |

### Honest Caveats & Known Gaps

- **Synthetic figure & bold run-in cases in Tier A**: `guttersnipe` intentionally vetoes dense vector prose callouts (`>50` chars) so text boxes are not cropped as images, which causes it to miss a pure-vector bar chart in `08_vector_and_raster_figures` (`Fig Acc: 50.0%` vs `PyMuPDF4LLM` `100.0%` in Tier A; `100.0%` on `tier_domains`). `Bold Run-In` recall on Tier A's `01_single_col_structure` currently scores `0.0%` vs `100.0%` for `PyMuPDF4LLM`.
- **Scanned PDFs**: Without an LLM configured (`--no-llm`), scanned/image-only pages emit a placeholder rather than running local Tesseract OCR. Configure any OpenAI-compatible vision endpoint (`--base-url`, `--api-key`, `--model`) to enable scanned-page OCR fallback.

### Reproduce the Benchmarks

```bash
# 1. Provision isolated benchmark venv, install competitors, and build CLI + PyO3 wheel
./benchmark/setup_env.sh

# 2. Generate deterministic Tier A (12 PDFs, 10,122 pages) and Domain (8 PDFs) corpora
benchmark/.venv-bench/bin/python benchmark/generate_corpus.py
benchmark/.venv-bench/bin/python benchmark/generate_domain_corpus.py

# 3. Run the benchmark suites (writes summary.md, report.html, raw_metrics.json/csv)
benchmark/.venv-bench/bin/python benchmark/runner.py --tier a --runs 3 --large-runs 1 --large-timeout 300
benchmark/.venv-bench/bin/python benchmark/runner.py --tier domains --runs 3 --results-dir benchmark/results_domains
```

See [benchmark/README.md](benchmark/README.md) for Tier B public datasets (`opendataloader-bench`, `olmOCR-bench`).

---

## Installation

### Python (`pip`)

```bash
pip install guttersnipe
```

Published on [PyPI](https://pypi.org/project/guttersnipe/) with prebuilt `abi3` wheels (`Python >= 3.9`) bundling the worker binary for:
- **Linux `x86_64`** (`manylinux_2_28`, embeds `libpdfium.so` — zero runtime dependencies)
- **Linux `aarch64`** (`manylinux_2_28`, pulls `pypdfium2` automatically)
- **macOS `arm64` & `x86_64`** (pulls `pypdfium2` automatically)
- **Windows `x64`** (pulls `pypdfium2` automatically)

**Build & install the wheel locally from source:**

```bash
git clone https://github.com/kalyanraospj/guttersnipe.git
cd guttersnipe
./scripts/build_wheel.sh
pip install target/wheels/guttersnipe-*.whl
```

### Rust CLI & Library

Install directly from [crates.io](https://crates.io/crates/guttersnipe) (API docs on [docs.rs](https://docs.rs/guttersnipe/latest/guttersnipe/)):

```bash
cargo install guttersnipe   # CLI binary
cargo add guttersnipe       # library dependency
```

Or build from source (requires **Rust 1.88+** and a C compiler `cc`/`gcc`):

```bash
git clone https://github.com/kalyanraospj/guttersnipe.git
cd guttersnipe
cargo build --release
./target/release/guttersnipe -i paper.pdf --output-dir out/
```

Or use the idempotent setup script (installs Rust via `rustup` if missing, builds `--release`, and smoke-tests):

```bash
./setup.sh                   # full setup + embedded libpdfium.so (x86_64 Linux)
./setup.sh --skip-toolchain  # if cargo/rustc are already installed
./setup.sh --no-embed        # smaller binary using system or pypdfium2 libpdfium
```

> **Non-Linux `x86_64` CLI note:** The embedded `vendor/libpdfium.so` targets `x86_64` Linux. On macOS, Windows, or Linux ARM64, either install `pypdfium2` (`pip install pypdfium2`) in an active environment for auto-discovery or set `PDFIUM_LIB_PATH=/path/to/libpdfium.dylib` (`.dll` / `.so`).

### Docker

```bash
docker build -t guttersnipe .

# Run directly on mounted PDFs
docker run --rm -v /path/to/pdfs:/data guttersnipe \
    python3 -c "import guttersnipe; print(guttersnipe.parse('/data/input.pdf').markdown[:200])"

# Or extract the manylinux wheel
docker create --name gs_extract guttersnipe
docker cp gs_extract:/wheel/. ./dist
docker rm gs_extract
pip install ./dist/guttersnipe-*.whl
```

---

## Quick Start

### CLI

```bash
# Parse to Markdown + extracted PNG figures (writes out/paper.md & out/extracted_assets/)
guttersnipe -i paper.pdf --output-dir out/ --no-llm

# Fast plain mode (content only, skips page markers and figure rendering)
guttersnipe -i paper.pdf --plain --no-llm -w 4

# Structured JSON with bounding boxes, spanned table metadata, and RAG chunks
guttersnipe -i paper.pdf --output-dir out/ --format json --max-chunk-tokens 384 --chunk-overlap 1 --no-llm
```

### Python

```python
import json
import guttersnipe

# 1. File parse -> Markdown, per-page dict, blocks, and RAG chunks
result = guttersnipe.parse("paper.pdf", output_dir="out/", workers=4)
print(result.markdown)
print(f"Scanned pages: {result.pages_scanned}, failures: {result.failures}")

# Per-page Markdown keyed by "<stem>_page_<n>"
for page_id, page_md in result.pages.items():
    print(page_id, len(page_md))

# Structured elements with [x0, top, x1, bottom] bounding boxes
for blk in result.blocks:
    print(blk["page"], blk["kind"], blk["bbox"])

# Semantic RAG chunks (tables stay intact; section heading_path propagates)
chunks = result.chunks(max_tokens=384, overlap=0)
doc_json = json.loads(result.to_json(max_tokens=384))

# 2. Zero-disk in-memory byte buffer parse (for single-slice runs)
with open("paper.pdf", "rb") as f:
    mem = guttersnipe.parse_bytes(f.read(), name="paper.pdf", plain=True)

# 3. Persistent worker-pool batch parse across multiple documents
batch = guttersnipe.parse_batch(["a.pdf", "b.pdf"], workers=4, plain=True, write_files=False)
```

### Rust

```rust
use std::path::Path;
use guttersnipe::{parse_pdf, resolve_output_paths, ParseOptions};

fn main() -> Result<(), guttersnipe::Error> {
    let (pdf, _out_dir, assets_dir, md_path) =
        resolve_output_paths(Path::new("paper.pdf"), None, Some(Path::new("out/")))?;

    let opts = ParseOptions {
        num_workers: 4,
        image_summary: false,
        ..Default::default()
    };

    let outcome = parse_pdf(&pdf, &md_path, &assets_dir, &opts)?;
    let chunks = outcome.chunks(384, 0);
    println!("Extracted {} blocks into {} RAG chunks", outcome.blocks.len(), chunks.len());
    Ok(())
}
```

---

## CLI Reference

```text
guttersnipe -i <INPUT> [OPTIONS]
```

| Flag | Description | Default |
|---|---|---|
| `-i, --input <PATH>` | Path to the input PDF file (required) | — |
| `-o, --output <PATH>` | Exact path for the output Markdown/JSON file | `<output_dir>/<stem>.md` |
| `--output-dir <DIR>` | Directory for output file and `extracted_assets/` | `<input_dir>/<stem>/` |
| `-w, --num-workers <N>` | Concurrent worker subprocesses | CPU core count |
| `-r, --resolution <DPI>` | Render DPI for cropped figures and OCR fallback | `300` |
| `--format <markdown\|json>` | Output format (`markdown` or `json` with `blocks` + `chunks`) | `markdown` |
| `--max-chunk-tokens <N>` | Approximate token budget (`~4` chars/token) per RAG chunk | `384` |
| `--chunk-overlap <N>` | Trailing prose blocks carried over between adjacent RAG chunks | `0` |
| `--plain` | Emit document content only (no page markers or figure crops) | `false` |
| `--no-structure` | Emit flat text without `#` headings or paragraph grouping | `false` |
| `--no-llm` | Fully offline, deterministic mode (no OCR fallback or summaries) | `false` |
| `--no-image-summary` | Crop figures without calling the LLM for summaries | `false` |
| `--base-url <URL>` | OpenAI-compatible API base URL | `LLM_BASE_URL` / `OPENAI_BASE_URL` |
| `-k, --api-key <KEY>` | API key for the LLM endpoint | `LLM_API_KEY` / `OPENAI_API_KEY` |
| `-m, --model <MODEL>` | Vision model ID | `LLM_MODEL` |
| `--llm-concurrency <N>` | Total in-flight LLM requests across all workers | `8` |
| `--x-tolerance <PT>` | Flat word-gap tolerance in points (fallback when font size unavailable) | `3.0` |
| `--y-tolerance <PT>` | Inter-line vertical clustering tolerance in points | `3.0` |
| `--x-tolerance-ratio <R>` | Word-gap tolerance as a fraction of font size (`0` disables) | `0.15` |

---

## Python API

The package ships PEP 561 type stubs ([`python/guttersnipe/_guttersnipe.pyi`](python/guttersnipe/_guttersnipe.pyi)) and a `py.typed` marker for `mypy` and `pyright`.

### Entry Points

- `guttersnipe.parse(input, output=None, output_dir=None, workers=None, resolution=None, model=None, api_key=None, image_summary=True, llm_concurrency=None, base_url=None, plain=False, write_files=True, include_blocks=True) -> ParseResult`
- `guttersnipe.parse_bytes(data, name="document.pdf", ..., write_files=False, include_blocks=True) -> ParseResult`
- `guttersnipe.parse_batch(inputs, output_dir=None, ..., write_files=True, include_blocks=True) -> list[ParseResult]`

### `ParseResult` Attributes & Methods

- `markdown: str` — Assembled document Markdown.
- `pages: dict[str, str]` — Per-page Markdown keyed by `<stem>_page_<n>` in page order.
- `blocks: list[dict[str, Any]]` — Reading-order elements (`heading`, `paragraph`, `list_item`, `table`, `figure`, `ocr`) with `[x0, top, x1, bottom]` `bbox`, optional `level`, `ordered`, `table` (`num_rows`, `num_cols`, `rows`, `cells`, `has_spans`, `html`), and `image_path`.
- `chunks(max_tokens=384, overlap=0) -> list[dict[str, Any]]` — Semantic RAG chunks keeping tables atomic and propagating `heading_path`.
- `to_json(max_tokens=384, overlap=0) -> str` — Full JSON payload (`total_pages`, `metrics`, `pages`, `blocks`, `chunks`).
- `output_md_path`, `output_dir`, `assets_dir`: Output paths.
- `pages_scanned`, `local_secs`, `fallback_secs`, `cache_hits`, `cache_misses`, `failures`, `total_image_summaries`: Run metrics.

### Exceptions

- `FileNotFoundError`: Input path does not exist.
- `ValueError`: Input is not a regular file, or `resolution == 0` / `llm_concurrency == 0`.
- `RuntimeError`: Document-level failure (missing `libpdfium`, unreadable PDF, zero pages, unwritable output path, or worker launch failure). Individual page failures are recorded in `result.failures` and `result.pages` rather than raising.

---

## Optional Vision LLM Fallback

When configured, `guttersnipe` routes low-text/scanned pages to vision OCR and summarizes cropped figures using any OpenAI Chat Completions API (`POST {base_url}/chat/completions`). All three settings must resolve (explicit flag/kwarg overrides environment variables):

| Setting | CLI | Python kwarg | Environment |
|---|---|---|---|
| Base URL | `--base-url` | `base_url=` | `LLM_BASE_URL`, then `OPENAI_BASE_URL` |
| API key | `-k` / `--api-key` | `api_key=` | `LLM_API_KEY`, then `OPENAI_API_KEY` |
| Model | `-m` / `--model` | `model=` | `LLM_MODEL` |

```bash
# OpenAI
export LLM_BASE_URL=https://api.openai.com/v1 LLM_API_KEY=sk-... LLM_MODEL=gpt-4o-mini

# Gemini (OpenAI-compatible endpoint)
export LLM_BASE_URL=https://generativelanguage.googleapis.com/v1beta/openai LLM_API_KEY=AIza... LLM_MODEL=gemini-2.5-flash

# Local Ollama / vLLM (any dummy key works)
export LLM_BASE_URL=http://localhost:11434/v1 LLM_API_KEY=none LLM_MODEL=qwen2.5vl
```

- API keys are sent only in the `Authorization` header and scrubbed from error comments.
- Figure summaries are cached by SHA-256 content hash under `IMG_SUMMARY_CACHE_DIR` → `$XDG_CACHE_HOME/guttersnipe` → `~/.cache/guttersnipe` (falling back to temp dir).

---

## Architecture

### Pipeline

The pipeline runs in one direction (`src/`):

```text
pdf ──► text ──► layout ──┬─► structure ─► lists ─► inline ──┐
                          └─► tables ─────────► markdown ────┴─► page ─► parser
```

| Module | Responsibility |
|---|---|
| [`src/pdf.rs`](src/pdf.rs) | PDFium bindings, top-down character extraction, path classification, page rendering |
| [`src/text.rs`](src/text.rs) | Word-based text extraction (`pdfplumber`-style) over character bounding boxes |
| [`src/layout.rs`](src/layout.rs) | Recursive XY-cut reading order with band separators, tabular veto, and stream-order fallback |
| [`src/structure.rs`](src/structure.rs) | Heading depth and paragraph boundaries from font size, weight, vertical pitch, and indent |
| [`src/lists.rs`](src/lists.rs) | Bullet, PUA dingbat, and ordered list recovery with hanging-indent continuations |
| [`src/inline.rs`](src/inline.rs) | Bold emphasis, inline Markdown escaping, and soft-hyphen word rejoining |
| [`src/tables.rs`](src/tables.rs) | Ruled (`lines`-strategy) and borderless table detection, plus `rowspan`/`colspan` extraction |
| [`src/markdown.rs`](src/markdown.rs) | Aligned GFM Markdown tables and semantic `<table>` HTML rendering |
| [`src/page.rs`](src/page.rs) | Per-page assembly, orientation grouping (rotated text), figure cropping, scanned-page heuristic |
| [`src/parser.rs`](src/parser.rs) | Orchestrator, chunk planning, persistent/batch worker pools, JSON & RAG chunking |
| [`src/geometry.rs`](src/geometry.rs) | BBox math, union-find tile merging, overlap dedup, clustering, page chunking |
| [`src/llm.rs`](src/llm.rs) | OpenAI-compatible vision client and configuration resolution |
| [`src/summarizer.rs`](src/summarizer.rs) | Content-addressed SHA-256 cache for figure summaries |
| [`src/error.rs`](src/error.rs) | Public `guttersnipe::Error` type |
| [`src/python.rs`](src/python.rs) | PyO3 Python bindings (`parse`, `parse_bytes`, `parse_batch`, `ParseResult`) |
| [`src/main.rs`](src/main.rs) | `clap` CLI and hidden `--worker` / `--worker-persistent` / `--worker-batch` modes |

### Native `libpdfium` Resolution & Cargo Features

PDFium is bound dynamically at runtime (`pdfium-render`), never statically linked, and parallelism spawns worker subprocesses (`--worker`) because PDFium is not thread-safe. Resolution order:

1. `PDFIUM_LIB_PATH` environment variable (explicit path override).
2. Auto-discovery across active virtualenvs, conda prefixes, `~/.local`, and system Python `site-packages` (`pypdfium2_raw`), test-binding candidates and selecting the newest compatible build.
3. System shared-library search path (`libpdfium.so` / `libpdfium.dylib` / `pdfium.dll`).
4. Embedded `vendor/libpdfium.so` (PDFium build 7920, `x86_64` Linux) when compiled with the default `embed-pdfium` Cargo feature.

Cargo features:
- `embed-pdfium` (**default: on**): Bakes `vendor/libpdfium.so` into the binary for zero-setup Linux `x86_64` execution.
- `python` (off): Compiles the PyO3 extension module (enabled automatically by `maturin`).

---

## Releasing to PyPI (`pip`)

[`.github/workflows/ci-wheels.yml`](.github/workflows/ci-wheels.yml) builds and smoke-tests `abi3` wheels across Linux (`x86_64`, `aarch64`), macOS (`arm64`, `x86_64`), and Windows (`x64`), and publishes them to PyPI via OpenID Connect Trusted Publishing (`pypa/gh-action-pypi-publish@release/v1`) whenever a `v*` tag is pushed:

1. **Configure PyPI Trusted Publishing** on [pypi.org](https://pypi.org/manage/account/publishing/) (or TestPyPI):
   - **PyPI Project Name**: `guttersnipe`
   - **Owner**: `kalyanraospj`
   - **Repository name**: `guttersnipe`
   - **Workflow name**: `ci-wheels.yml`
2. **Tag and push a release matching `Cargo.toml` and `pyproject.toml` (e.g., `version = "0.1.2"`)**:
   ```bash
   git tag v0.1.2
   git push origin v0.1.2
   ```

For manual local publishing (requires a PyPI API token):

```bash
./scripts/build_wheel.sh target/wheels
pip install twine
twine upload target/wheels/guttersnipe-*.whl
```

---

## Testing & Contributing

```bash
# Rust checks
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo test --release --lib
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features

# Benchmark scoring tests
benchmark/.venv-bench/bin/pytest -v benchmark/test_scoring.py
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for development conventions, [CHANGELOG.md](CHANGELOG.md) for release notes, [LICENSE](LICENSE) (MIT), and [NOTICE](NOTICE) for third-party attributions (PDFium BSD-3-Clause, `pdfplumber` / `pdfminer.six` MIT algorithms).
