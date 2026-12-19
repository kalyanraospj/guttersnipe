<div align="center">

<h1>guttersnipe</h1>

<p>
  <strong>Deterministic, layout-aware PDF → Markdown, JSON, and RAG-chunk parser in Rust &amp; Python.</strong><br />
  Built on PDFium. Zero ML dependencies. Zero <code>unsafe</code> Rust.
</p>

<p>
  <a href="https://github.com/kalyanraospj/guttersnipe/actions/workflows/ci-wheels.yml"><img src="https://github.com/kalyanraospj/guttersnipe/actions/workflows/ci-wheels.yml/badge.svg" alt="CI & Wheels" /></a>
  <a href="https://pypi.org/project/guttersnipe/"><img src="https://img.shields.io/pypi/v/guttersnipe.svg" alt="PyPI" /></a>
  <a href="https://crates.io/crates/guttersnipe"><img src="https://img.shields.io/crates/v/guttersnipe.svg" alt="crates.io" /></a>
  <a href="https://docs.rs/guttersnipe/latest/guttersnipe/"><img src="https://img.shields.io/docsrs/guttersnipe" alt="docs.rs" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue.svg" alt="License: MIT" /></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-1.88%2B-orange.svg" alt="Rust 1.88+" /></a>
  <a href="pyproject.toml"><img src="https://img.shields.io/badge/python-3.9%2B-3776ab.svg" alt="Python 3.9+" /></a>
</p>

<p>
  <a href="https://kalyanraospj.github.io/guttersnipe/"><strong>Docs</strong></a> ·
  <a href="https://kalyanraospj.github.io/guttersnipe/blog/"><strong>Engineering Blog</strong></a> ·
  <a href="#quick-start"><strong>Quick Start</strong></a> ·
  <a href="#benchmarks"><strong>Benchmarks</strong></a> ·
  <a href="#architecture"><strong>Architecture</strong></a> ·
  <a href="llms.txt"><strong><code>llms.txt</code></strong></a>
</p>

<br />

<table>
  <tr>
    <td align="center"><strong>0.543 s</strong><br /><sub>10,000-page PDF (<code>-w 4</code>)</sub></td>
    <td align="center"><strong>43.5 p/s</strong><br /><sub>200 real-world PDFs (<code>--plain</code>)</sub></td>
    <td align="center"><strong>44.6 MB</strong><br /><sub>Peak RSS on 200 real PDFs</sub></td>
    <td align="center"><strong>100%</strong><br /><sub>Byte-deterministic (<code>--no-llm</code>)</sub></td>
    <td align="center"><strong>0</strong><br /><sub><code>unsafe</code> blocks / ML deps</sub></td>
  </tr>
</table>

</div>

---

## Overview

`guttersnipe` turns raw PDF coordinates into structured, retrieval-ready output — **without** pulling gigabytes of PyTorch or ONNX weights. It ships the same compiled Rust core as a standalone **CLI**, a **Rust crate**, and prebuilt **Python (`pip`) wheels**.

- **Layout recovery:** recursive XY-cut multi-column reading order, non-zero `CropBox` & off-page glyph clipping, arbitrary-angle (`0°–360°`) rotated text.
- **Tables:** ruled (`lines`), **booktabs** (3-rule, no vertical lines), **zebra-striped**, and **borderless** tables — with empty spacer compaction, broken-hairline cell recovery, and semantic `colspan`/`rowspan` HTML & JSON output.
- **Structure:** font-size & font-weight/name heading hierarchy (`#`–`######`), wrapped multi-line heading merging, caption/prose false-positive vetoes, nested bullet/ordered lists, bold run-in emphasis, and soft-hyphen word rejoining.
- **RAG-ready output:** `--format json` and `result.chunks()` emit `[x0, top, x1, bottom]` bounding boxes, atomic tables, and propagated `heading_path` metadata, plus zero-disk `parse_bytes()`.
- **Optional Vision LLM fallback:** route only low-text/scanned pages or figure crops to any OpenAI-compatible endpoint (`OpenAI`, `Gemini`, `Ollama`, `vLLM`) with SHA-256 content-addressed caching.

---

## Quick Start

### Install

| Platform | Command |
|---|---|
| **Python** (`abi3`, Python ≥ 3.9) | `pip install guttersnipe` |
| **Rust CLI** (Rust ≥ 1.88) | `cargo install guttersnipe` |
| **Rust Library** | `cargo add guttersnipe` |
| **Docker** | `docker build -t guttersnipe .` |

Prebuilt wheels bundle the worker binary for **Linux `x86_64`** (embeds `libpdfium.so` — zero runtime deps), **Linux `aarch64`**, **macOS `arm64`/`x86_64`**, and **Windows `x64`** (auto-pulling `pypdfium2`). On non-`x86_64`-Linux CLI installs, install `pypdfium2` or set `PDFIUM_LIB_PATH`.

### Python

```python
import json
import guttersnipe

# File parse -> Markdown, per-page dict, bounding-box blocks, and RAG chunks
result = guttersnipe.parse("paper.pdf", output_dir="out/", workers=4)
print(result.markdown[:500])

chunks = result.chunks(max_tokens=384, overlap=0)
doc_json = json.loads(result.to_json(max_tokens=384))

# Zero-disk in-memory parse for APIs & serverless functions
with open("paper.pdf", "rb") as f:
    mem = guttersnipe.parse_bytes(f.read(), name="paper.pdf", plain=True)

# Batch parse with a shared persistent worker pool
batch = guttersnipe.parse_batch(["a.pdf", "b.pdf"], workers=4, plain=True, write_files=False)
```

### CLI & Rust

```bash
# Offline, deterministic Markdown + extracted PNG figures
guttersnipe -i paper.pdf --output-dir out/ --no-llm

# High-speed content-only mode (no page markers or figure rendering)
guttersnipe -i paper.pdf --plain --no-llm -w 4

# Structured JSON with bounding boxes, table HTML, and semantic RAG chunks
guttersnipe -i paper.pdf --output-dir out/ --format json --max-chunk-tokens 384 --no-llm
```

```rust
use std::path::Path;
use guttersnipe::{parse_pdf, resolve_output_paths, ParseOptions};

fn main() -> Result<(), guttersnipe::Error> {
    let (pdf, _out_dir, assets_dir, md_path) =
        resolve_output_paths(Path::new("paper.pdf"), None, Some(Path::new("out/")))?;
    let opts = ParseOptions { num_workers: 4, image_summary: false, ..Default::default() };
    let outcome = parse_pdf(&pdf, &md_path, &assets_dir, &opts)?;
    let chunks = outcome.chunks(384, 0);
    println!("Extracted {} blocks into {} chunks", outcome.blocks.len(), chunks.len());
    Ok(())
}
```

---

## Comparison

| Capability | `guttersnipe` | `pdf-inspector` | `PyMuPDF4LLM` | `pdfplumber` | Raw (`pypdf` / `PyMuPDF` / `pypdfium2`) |
|---|:---:|:---:|:---:|:---:|:---:|
| Multi-column reading order | XY-cut | Yes | Yes | Partial | Raw stream |
| Rotated text (`0°–360°`) | **100%** | Partial | Partial | No | Partial |
| Ruled, booktabs & zebra tables | Yes | Yes | Yes | Ruled only | No |
| Borderless whitespace tables | Yes | Yes | Yes | No | No |
| Headings & nested lists | Yes | Yes | Yes | No | No |
| BBox JSON & atomic RAG chunks | Yes | No | Partial | No | No |
| Zero-disk `parse_bytes()` | Yes | Yes | Partial | Stream | Stream |
| Optional vision OCR / summaries | Yes | Yes | No | No | No |
| Deterministic (`--no-llm`) | **100%** | **100%** | 40–88% | **100%** | **100%** |

---

## Benchmarks

Every number below is produced by [`benchmark/runner.py`](benchmark/runner.py) in isolated subprocesses with `--no-llm` on **13 engine configurations**.

> **Environment:** `darwin` (Apple Silicon ARM64, 10 CPUs), Python `3.12.13`, 2 measured runs + 1 warmup per document (1 run for the 10,000-page stress PDF). Pinned competitors (`benchmark/requirements-bench.txt`): `pdf-inspector==1.27.2`, `pymupdf4llm==2.3`, `pymupdf==2.3`, `pdfplumber==0.11.10`, `pdfminer.six==20260107`, `pypdf==7.4.1`, `pdftext==0.7.1`, `pypdfium2==5.15.2`.

### 1. Real-World Public Corpus — Tier B: `opendataloader-bench` (200 PDFs)

200 real-world PDFs including **42 table-bearing PDFs (54 HTML tables)** and **108 heading-bearing PDFs (197 headings)**, scored uniformly by `benchmark/scoring.py` against `ground-truth/markdown/` (both GFM pipe and HTML `<table>` outputs parsed symmetrically).

| Engine | Wall p/s | In-Proc p/s | Peak RSS | Text Sim | NID | WER ↓ | Table TEDS | Heading MHS | Determ. |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`guttersnipe` (CLI, `-w 4 --plain`)** | **43.5** | 43.5 | **44.6 MB** | 91.8% | 89.5% | 17.5% | 71.2% | 58.4% | **100%** |
| **`guttersnipe` (CLI, `-w 4`)** | 31.0 | 31.0 | 175.5 MB | 91.8% | 89.5% | 17.5% | 71.2% | 58.4% | **100%** |
| **`guttersnipe` (PyO3, `w=4`)** | 20.6 | **168.6** | 58.3 MB | 91.8% | 89.5% | 17.5% | 71.2% | 58.4% | **100%** |
| `pdf-inspector` (Rust/PyO3) | 18.2 | 134.1 | 170.6 MB | 92.7% | 90.4% | 14.9% | **77.8%** | 70.7% | **100%** |
| `PyMuPDF4LLM` | 2.3 | 3.3 | 408.2 MB | **93.6%** | **91.5%** | **13.7%** | 76.8% | **84.5%** | 40% |
| `pypdfium2` (raw) | 19.2 | **238.4** | 54.0 MB | 90.6% | 88.4% | 20.8% | N/A | N/A | 100% |
| `pypdf` | 12.1 | 91.6 | 120.4 MB | 90.4% | 88.1% | 22.0% | N/A | N/A | 100% |
| `PyMuPDF` (raw) | 12.0 | 125.6 | 57.0 MB | 91.4% | 89.4% | 17.0% | N/A | N/A | 100% |
| `pdfminer.six` | 11.0 | 40.6 | 45.0 MB | 90.6% | 87.9% | 22.2% | N/A | N/A | 100% |
| `pdfplumber` | 9.3 | 27.2 | 229.1 MB | 87.7% | 81.6% | 26.8% | 42.5% | N/A | 100% |
| `pdftext` (PDFium) | 7.2 | 114.6 | 78.3 MB | 90.6% | 88.2% | 21.2% | N/A | N/A | 100% |

> **Heading note:** On `opendataloader-bench`, all 197 ground-truth headings are labeled H1 (`#`). Level-agnostic heading recall ties `pdf-inspector` at **`168/197 = 85.3%`**; `guttersnipe` intentionally preserves multi-level hierarchy (`###` for body-size bold subheadings) rather than flattening all headings to `#`.

### 2. Large-Scale Throughput — 10,000-Page Stress PDF (`11_stress_10000pages`)

10,000 headings and 3,333 tables in a single PDF. `guttersnipe -w 4` finishes in **0.543 s** — **5.9× faster** than `pdf-inspector` (3.187 s) and **61.3× faster** with **31.3× lower peak RSS** than `pdfplumber` (33.285 s, 5.1 GB), while `PyMuPDF4LLM` times out past 300 s.

| Engine | Wall (s) | Pages/s | Peak RSS (MB) | Char Sim | Chunk Order | Table TEDS | Heading MHS | Status |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| **`guttersnipe` (CLI, `-w 4`)** | **0.543** | **18,414.8** | 163.6 | **100.0%** | **100.0%** | **100.0%** | **100.0%** | OK |
| **`guttersnipe` (CLI, `-w 4 --plain`)** | 0.580 | 17,253.5 | 165.4 | **100.0%** | **100.0%** | **100.0%** | **100.0%** | OK |
| **`guttersnipe` (PyO3, `w=4`)** | 0.656 | 15,240.8 | 208.8 | **100.0%** | **100.0%** | **100.0%** | **100.0%** | OK |
| **`guttersnipe` (CLI, `-w 1`)** | 1.470 | 6,803.9 | **59.9** | **100.0%** | **100.0%** | **100.0%** | **100.0%** | OK |
| `pypdfium2` (raw) | 0.594 | 16,849.1 | 72.6 | 99.6% | 100.0% | N/A | N/A | OK |
| `PyMuPDF` (raw) | 2.492 | 4,012.4 | 79.0 | 99.6% | 100.0% | N/A | N/A | OK |
| `pdf-inspector` (Rust/PyO3) | 3.187 | 3,137.4 | 232.7 | 64.3% | 59.2% | 100.0% | 75.0% | OK |
| `pypdf` (raw) | 3.775 | 2,648.7 | 116.1 | 99.6% | 100.0% | N/A | N/A | OK |
| `pdftext` (PDFium) | 7.320 | 1,366.2 | 243.4 | 99.6% | 100.0% | N/A | N/A | OK |
| `pdfminer.six` | 13.268 | 753.7 | 76.9 | 95.2% | 100.0% | N/A | N/A | OK |
| `pdfplumber` | 33.285 | 300.4 | 5,119.6 | 84.9% | 100.0% | 100.0% | N/A | OK |
| `PyMuPDF4LLM` | >300.0 | 0.0 | 466.8 | — | — | — | — | TIMEOUT |

### 3. Structural & Multi-Domain Accuracy (Tier A & Domains)

| Suite / Engine | Text Sim | 2-Col NID | 3-Col NID | Ruled TEDS | Borderless | MHS | List F1 | Bold Run-In | 0°–315° | Determ. |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **Tier A** · `guttersnipe` (`-w 4` / PyO3) | **98.9%** | **100.0%** | **92.2%** | **100.0%** | **100.0%** | **100.0%** | **100.0%** | **100.0%** | **100.0%** | **100%** |
| **Tier A** · `pdf-inspector` | 70.2% | 64.0% | 45.5% | 80.5% | **100.0%** | 55.5% | 60.0% | **100.0%** | 84.2% | **100%** |
| **Tier A** · `PyMuPDF4LLM` | 85.3% | **100.0%** | **92.2%** | 89.2% | 94.7% | 67.1% | **100.0%** | **100.0%** | 65.0% | 75% |
| **Tier A** · `pdfplumber` | 84.5% | 73.3% | 45.5% | **100.0%** | 0.0% | N/A | N/A | N/A | 49.1% | **100%** |
| **Domains** · `guttersnipe` (`-w 4` / `--plain`) | **99.5%** | — | — | **100.0%** | — | 98.5% | **100.0%** | — | — | **100%** |
| **Domains** · `pdf-inspector` | 89.4% | — | — | 83.8% | — | 76.7% | 91.1% | — | — | **100%** |
| **Domains** · `PyMuPDF4LLM` | 98.8% | — | — | 94.8% | — | **100.0%** | **100.0%** | — | — | 88% |

### Honest Trade-Offs & Known Gaps

- **Real-world `opendataloader-bench` (Tier B):** `pdf-inspector` and `PyMuPDF4LLM` still edge ahead on Table TEDS (`77.8%` / `76.8%` vs `71.2%`), WER (`14.9%` / `13.7%` vs `17.5%`), and Heading MHS (`70.7%` / `84.5%` vs `58.4%`; recall ties `pdf-inspector` at `85.3%`).
- **Pure-vector charts with heavy text:** Our callout veto skips cropping text boxes as images, missing a pure-vector bar chart in Tier A's `08_vector_and_raster_figures` (`Fig Acc: 50.0%` vs `100.0%` on `tier_domains`).
- **Scanned PDFs offline:** No built-in Tesseract OCR. Image-only pages emit a placeholder unless you configure an OpenAI-compatible Vision LLM endpoint.

<details>
<summary><strong>Reproduce the benchmarks locally</strong></summary>

```bash
# 1. Provision isolated venv, install pinned competitors, build CLI + PyO3 wheel
./benchmark/setup_env.sh

# 2. Generate Tier A (12 PDFs, 10,122 pages) and Domain (8 PDFs) corpora
benchmark/.venv-bench/bin/python benchmark/generate_corpus.py
benchmark/.venv-bench/bin/python benchmark/generate_domain_corpus.py

# 3. (Optional) Fetch Tier B public corpus (200 real-world PDFs)
benchmark/.venv-bench/bin/python benchmark/fetch_public_corpus.py --dataset opendataloader --limit 0

# 4. Run benchmarks (writes summary.md, report.html, raw_metrics.json/csv)
benchmark/.venv-bench/bin/python benchmark/runner.py --tier a --runs 2 --warmup 1 --large-runs 1 --large-timeout 300 --results-dir benchmark/results_tier_a
benchmark/.venv-bench/bin/python benchmark/runner.py --tier domains --runs 2 --warmup 1 --results-dir benchmark/results_domains
benchmark/.venv-bench/bin/python benchmark/runner.py --tier b --runs 2 --warmup 1 --timeout 60 --results-dir benchmark/results_tier_b
```

See [benchmark/README.md](benchmark/README.md) for details.
</details>

---

## Architecture

One-way Rust pipeline (`src/`):

```text
pdf ──► text ──► layout ──┬─► structure ─► lists ─► inline ──┐
                          └─► tables ─────────► markdown ────┴─► page ─► parser
```

- **Safety by design:** `#![deny(unsafe_code)]` crate-wide, strict clippy & rustdoc checks in CI, `Form XObject` recursion capped at 32 levels, full-page pre-render bitmap capped at 16 MP, atomic chunk writes (`temp + rename`), and automatic secret redaction.
- **Process isolation:** PDFium is not thread-safe, so parallelism spawns isolated worker subprocesses (`--worker`, `--worker-persistent`, `--worker-batch`) over newline-delimited JSON with strict ack checks.
- **`libpdfium` resolution order:** `PDFIUM_LIB_PATH` → auto-discovered `pypdfium2_raw` → system library path → embedded `vendor/libpdfium.so` (`x86_64` Linux, `embed-pdfium` feature, on by default).

<details>
<summary><strong>Module map (<code>src/</code>)</strong></summary>

| Module | Responsibility |
|---|---|
| [`src/pdf.rs`](src/pdf.rs) | PDFium bindings, `CropBox`-clipped char extraction, font-name bold fallback, path classification |
| [`src/text.rs`](src/text.rs) | Font-relative word extraction (`pdfplumber`-style) over character boxes |
| [`src/layout.rs`](src/layout.rs) | Recursive XY-cut reading order with band separators and stream-order fallback |
| [`src/structure.rs`](src/structure.rs) | Heading depth, merged wrapped headings, caption/prose vetoes, paragraph breaks |
| [`src/lists.rs`](src/lists.rs) | Bullet, PUA dingbat, and ordered list recovery with hanging continuations |
| [`src/inline.rs`](src/inline.rs) | Bold emphasis, Markdown escaping, and soft-hyphen rejoining |
| [`src/tables.rs`](src/tables.rs) | Ruled, booktabs (3-rule), zebra-strip, and borderless tables with `rowspan`/`colspan` |
| [`src/markdown.rs`](src/markdown.rs) | Spacer-compacted GFM Markdown tables and semantic `<table>` HTML rendering |
| [`src/page.rs`](src/page.rs) | Per-page assembly, rotated-text handling, bounded figure rendering, scanned heuristic |
| [`src/parser.rs`](src/parser.rs) | Orchestrator, chunk planning, worker pools, JSON & RAG chunking |
| [`src/geometry.rs`](src/geometry.rs) | BBox math, union-find tile merging, overlap dedup, clustering |
| [`src/llm.rs`](src/llm.rs) | OpenAI-compatible vision client, redirect policy, credential redaction |
| [`src/summarizer.rs`](src/summarizer.rs) | SHA-256 content-addressed cache for figure summaries |
| [`src/python.rs`](src/python.rs) | PyO3 bindings (`parse`, `parse_bytes`, `parse_batch`, `ParseResult`) |
| [`src/error.rs`](src/error.rs) | Public `guttersnipe::Error` type |
| [`src/main.rs`](src/main.rs) | `clap` CLI and hidden worker modes |

</details>

---

## Reference

<details>
<summary><strong>CLI flags</strong></summary>

```text
guttersnipe -i <INPUT> [OPTIONS]
```

| Flag | Description | Default |
|---|---|---|
| `-i, --input <PATH>` | Input PDF path (required) | — |
| `-o, --output <PATH>` | Exact output Markdown/JSON path | `<output_dir>/<stem>.md` |
| `--output-dir <DIR>` | Directory for output file & `extracted_assets/` | `<input_dir>/<stem>/` |
| `-w, --num-workers <N>` | Concurrent worker subprocesses | CPU cores |
| `-r, --resolution <DPI>` | Render DPI for figure crops & OCR (capped at 16 MP bitmap) | `300` |
| `--format <markdown\|json>` | Output format (`blocks` + `chunks` in `json`) | `markdown` |
| `--max-chunk-tokens <N>` | Approx token budget (`~4` chars/token) per chunk | `384` |
| `--chunk-overlap <N>` | Trailing prose blocks carried across chunks | `0` |
| `--plain` | Content only (no page markers or figure crops) | `false` |
| `--no-structure` | Flat text without headings or paragraph grouping | `false` |
| `--no-llm` | Fully offline, deterministic mode | `false` |
| `--no-image-summary` | Crop figures without calling LLM | `false` |
| `--base-url <URL>` | OpenAI-compatible API base URL | `LLM_BASE_URL` / `OPENAI_BASE_URL` |
| `-k, --api-key <KEY>` | API key (prefer env vars) | `LLM_API_KEY` / `OPENAI_API_KEY` |
| `-m, --model <MODEL>` | Vision model ID | `LLM_MODEL` |
| `--llm-concurrency <N>` | Max in-flight LLM requests across workers | `8` |
| `--x-tolerance <PT>` | Flat word-gap tolerance fallback | `3.0` |
| `--y-tolerance <PT>` | Inter-line vertical clustering tolerance | `3.0` |
| `--x-tolerance-ratio <R>` | Font-relative word-gap tolerance (`0` disables) | `0.15` |

</details>

<details>
<summary><strong>Python API &amp; Vision LLM fallback</strong></summary>

PEP 561 typed ([`python/guttersnipe/_guttersnipe.pyi`](python/guttersnipe/_guttersnipe.pyi), `py.typed`):

- `parse(input, output=None, output_dir=None, workers=None, resolution=None, model=None, api_key=None, image_summary=True, llm_concurrency=None, base_url=None, plain=False, write_files=True, include_blocks=True) -> ParseResult`
- `parse_bytes(data, name="document.pdf", ..., write_files=False, include_blocks=True) -> ParseResult`
- `parse_batch(inputs, output_dir=None, ..., write_files=True, include_blocks=True) -> list[ParseResult]`
- `ParseResult`: `markdown`, `pages`, `blocks`, `chunks(max_tokens=384, overlap=0)`, `to_json(max_tokens=384, overlap=0)`, `output_md_path`, `output_dir`, `assets_dir`, `pages_scanned`, `local_secs`, `fallback_secs`, `cache_hits`, `cache_misses`, `failures`, `total_image_summaries`.
- Exceptions: `FileNotFoundError`, `ValueError`, `RuntimeError`.

**Vision LLM endpoints** (`POST {base_url}/chat/completions`, all 3 vars required):

```bash
# OpenAI
export LLM_BASE_URL=https://api.openai.com/v1 LLM_API_KEY=sk-... LLM_MODEL=gpt-4o-mini

# Gemini (OpenAI-compatible)
export LLM_BASE_URL=https://generativelanguage.googleapis.com/v1beta/openai LLM_API_KEY=AIza... LLM_MODEL=gemini-2.5-flash

# Local Ollama / vLLM
export LLM_BASE_URL=http://localhost:11434/v1 LLM_API_KEY=none LLM_MODEL=qwen2.5vl
```

Figure summaries cache by SHA-256 hash under `IMG_SUMMARY_CACHE_DIR` → `$XDG_CACHE_HOME/guttersnipe` → `~/.cache/guttersnipe`.

</details>

<details>
<summary><strong>Build from source, Docker &amp; releasing</strong></summary>

```bash
# Build Rust CLI
cargo build --release

# Build Python wheel locally
./scripts/build_wheel.sh && pip install target/wheels/guttersnipe-*.whl

# Idempotent setup script
./setup.sh --skip-toolchain   # or --no-embed

# Docker
docker build -t guttersnipe .
docker run --rm -v /path/to/pdfs:/data guttersnipe \
    python3 -c "import guttersnipe; print(guttersnipe.parse('/data/input.pdf').markdown[:200])"

# Tests & checks
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test --release --lib
benchmark/.venv-bench/bin/pytest -v tests/test_python_api.py benchmark/test_scoring.py
```

Pushing a `v*` tag triggers [`.github/workflows/ci-wheels.yml`](.github/workflows/ci-wheels.yml) to build, test, and publish `abi3` wheels to PyPI via Trusted Publishing (`pypa/gh-action-pypi-publish@release/v1`).

</details>

---

## Contributing & License

Contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), [SECURITY.md](SECURITY.md), and [CHANGELOG.md](CHANGELOG.md).

Licensed under the [MIT License](LICENSE). Third-party attributions (PDFium BSD-3-Clause, `pdfplumber` / `pdfminer.six` MIT algorithms) are listed in [NOTICE](NOTICE).
