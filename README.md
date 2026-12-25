<div align="center">

<h1>pdf4rag</h1>

<p>
  <strong>Deterministic, layout-aware PDF → Markdown, JSON, and RAG-chunk parser in Rust &amp; Python.</strong><br />
  Built on PDFium. Zero ML dependencies. Zero <code>unsafe</code> Rust.
</p>

<p>
  <a href="https://github.com/kalyanraospj/pdf4rag/actions/workflows/ci-wheels.yml"><img src="https://github.com/kalyanraospj/pdf4rag/actions/workflows/ci-wheels.yml/badge.svg" alt="CI & Wheels" /></a>
  <a href="https://github.com/kalyanraospj/pdf4rag/actions/workflows/benchmark-verify.yml"><img src="https://github.com/kalyanraospj/pdf4rag/actions/workflows/benchmark-verify.yml/badge.svg" alt="DP-Bench Verified" /></a>
  <a href="https://pypi.org/project/pdf4rag/"><img src="https://img.shields.io/pypi/v/pdf4rag.svg" alt="PyPI" /></a>
  <a href="https://crates.io/crates/pdf4rag"><img src="https://img.shields.io/crates/v/pdf4rag.svg" alt="crates.io" /></a>
  <a href="https://docs.rs/pdf4rag/latest/pdf4rag/"><img src="https://img.shields.io/docsrs/pdf4rag" alt="docs.rs" /></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue.svg" alt="License: MIT OR Apache-2.0" /></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-1.88%2B-orange.svg" alt="Rust 1.88+" /></a>
  <a href="pyproject.toml"><img src="https://img.shields.io/badge/python-3.9%2B-3776ab.svg" alt="Python 3.9+" /></a>
</p>

<p>
  <a href="https://kalyanraospj.github.io/pdf4rag/"><strong>Docs</strong></a> ·
  <a href="https://kalyanraospj.github.io/pdf4rag/python/"><strong>Python Guide</strong></a> ·
  <a href="https://kalyanraospj.github.io/pdf4rag/vs-pymupdf4llm/"><strong>vs PyMuPDF4LLM</strong></a> ·
  <a href="https://kalyanraospj.github.io/pdf4rag/benchmarks/"><strong>Open-Source Proof (DP-Bench)</strong></a> ·
  <a href="https://kalyanraospj.github.io/pdf4rag/integrations/"><strong>MCP &amp; Agent SDKs</strong></a> ·
  <a href="https://kalyanraospj.github.io/pdf4rag/rust/"><strong>Rust Crate</strong></a> ·
  <a href="#benchmarks"><strong>Benchmarks</strong></a> ·
  <a href="llms.txt"><strong><code>llms.txt</code></strong></a>
</p>

<br />

<table>
  <tr>
    <td align="center"><strong>0.433 s / 1.255 s</strong><br /><sub>10k-page PDF (Rust <code>-w 4</code> / <code>-w 1</code>)</sub></td>
    <td align="center"><strong>177.4 / 177.2 p/s</strong><br /><sub>200 real PDFs (PyO3 <code>w=4</code> / <code>w=1</code>)</sub></td>
    <td align="center"><strong>93.0% / 86.7%</strong><br /><sub>Tier B Table TEDS / Heading MHS</sub></td>
    <td align="center"><strong>45.6 MB / 59.6 MB</strong><br /><sub>Peak RSS (Rust <code>--plain</code> / PyO3)</sub></td>
    <td align="center"><strong>100%</strong><br /><sub>Byte-deterministic (<code>--no-llm</code>)</sub></td>
  </tr>
</table>

</div>

---

## Overview

`pdf4rag` turns raw PDF coordinates into structured, retrieval-ready output — **without** pulling gigabytes of PyTorch or ONNX weights. It ships the same compiled Rust core as a standalone **CLI**, a **Rust crate**, and prebuilt **Python (`pip`) wheels**.

- **Layout recovery:** recursive XY-cut multi-column reading order, non-zero `CropBox` & off-page glyph clipping, arbitrary-angle (`0°–360°`) rotated text.
- **Tables:** ruled (`lines`), **booktabs** (3-rule, no vertical lines), **zebra-striped**, and **borderless** tables — with empty spacer compaction, broken-hairline cell recovery, and semantic `colspan`/`rowspan` HTML & JSON output.
- **Structure:** font-size & font-weight/name heading hierarchy (`#`–`######`), wrapped multi-line heading merging, caption/prose false-positive vetoes, nested bullet/ordered lists, bold run-in emphasis, and soft-hyphen word rejoining.
- **Configurable RAG chunking & PDF source traceability:** 8 built-in strategies (`structure`, `fixed`, `recursive`, `sentence`, `page`, `layout`, `parent_child`, `semantic`), line-accurate `highlights` (`page`, `bbox`, normalized `bbox_norm`), on-demand yellow-highlighted page PNGs (`highlight_chunk` / `highlight_chunks` / `--highlight-dir`), and zero-disk `parse_bytes()`.
- **Optional Vision LLM fallback:** route only low-text/scanned pages or figure crops to any OpenAI-compatible endpoint (`OpenAI`, `Gemini`, `Ollama`, `vLLM`) with SHA-256 content-addressed caching.

---

## Quick Start

### Install

| Platform | Command |
|---|---|
| **Python** (`abi3`, Python ≥ 3.9) | `pip install pdf4rag` |
| **MCP Server / LangChain / LlamaIndex** | `pip install "pdf4rag[mcp]"` · `"pdf4rag[langchain]"` · `"pdf4rag[llamaindex]"` |
| **Rust CLI** (Rust ≥ 1.88) | `cargo install pdf4rag` |
| **Rust Library** | `cargo add pdf4rag` |
| **Docker** | `docker build -t pdf4rag .` |

Prebuilt wheels bundle the worker binary for **Linux `x86_64`** (embeds `libpdfium.so` — zero runtime deps), **Linux `aarch64`**, **macOS `arm64`/`x86_64`**, and **Windows `x64`** (auto-pulling `pypdfium2`). On non-`x86_64`-Linux CLI installs, install `pypdfium2` or set `PDFIUM_LIB_PATH`.

### Python

```python
import json
import pdf4rag

# File parse -> Markdown, per-page dict, bounding-box blocks, and RAG chunks
result = pdf4rag.parse("paper.pdf", output_dir="out/", workers=4)
print(result.markdown[:500])

chunks = result.chunks(strategy="sentence", chunk_size=3, size_unit="sentences")
pngs = result.highlight_chunk(chunks[0], dpi=150, save_dir="out/highlights")  # {page: png_bytes}
doc_json = json.loads(result.to_json(max_tokens=384))

# Zero-disk in-memory parse for APIs & serverless functions
with open("paper.pdf", "rb") as f:
    mem = pdf4rag.parse_bytes(f.read(), name="paper.pdf", plain=True)

# Batch parse with a shared persistent worker pool
batch = pdf4rag.parse_batch(["a.pdf", "b.pdf"], workers=4, plain=True, write_files=False)
```

### CLI & Rust

```bash
# Offline, deterministic Markdown + extracted PNG figures
pdf4rag -i paper.pdf --output-dir out/ --no-llm

# High-speed content-only mode (no page markers or figure rendering)
pdf4rag -i paper.pdf --plain --no-llm -w 4

# Structured JSON with bounding boxes, table HTML, and semantic RAG chunks
pdf4rag -i paper.pdf --output-dir out/ --format json --max-chunk-tokens 384 --no-llm
```

```rust
use std::path::Path;
use pdf4rag::{parse_pdf, resolve_output_paths, ParseOptions};

fn main() -> Result<(), pdf4rag::Error> {
    let (pdf, _out_dir, assets_dir, md_path) =
        resolve_output_paths(Path::new("paper.pdf"), None, Some(Path::new("out/")))?;
    let opts = ParseOptions { num_workers: 4, image_summary: false, ..Default::default() };
    let outcome = parse_pdf(&pdf, &md_path, &assets_dir, &opts)?;
    let chunks = outcome.chunks(384, 0);
    println!("Extracted {} blocks into {} chunks", outcome.blocks.len(), chunks.len());
    Ok(())
}
```

### MCP Server, LangChain & LlamaIndex

**MCP Server** (Claude Desktop, Cursor, Windsurf, Claude Code) — exposes `inspect_pdf`, `parse_pdf`, `chunk_pdf`, and `extract_tables`:

```json
{
  "mcpServers": {
    "pdf4rag": {
      "command": "uvx",
      "args": ["--from", "pdf4rag[mcp]", "pdf4rag-mcp"]
    }
  }
}
```

**LangChain, LangGraph, LlamaIndex, Haystack, CrewAI, PydanticAI, OpenAI Agents SDK, Google ADK & Vector DBs** (all 8 chunking strategies + line-accurate `highlights` + yellow-highlight PNGs):

```python
# LangChain: pip install "pdf4rag[langchain]"
from pdf4rag.integrations.langchain import Pdf4RagLoader
docs = Pdf4RagLoader("paper.pdf", chunk_strategy="parent_child", chunk_size=384).load()

# LangGraph: pip install "pdf4rag[langgraph]"
from pdf4rag.integrations.langgraph import get_pdf4rag_tools, make_pdf_ingest_node, make_citation_highlight_node
tools = get_pdf4rag_tools()                    # ToolNode-ready (inspect/parse/chunk/highlight/tables)
ingest_node = make_pdf_ingest_node(chunk_strategy="sentence", chunk_size=3, size_unit="sentences")
cite_node = make_citation_highlight_node(dpi=150)

# LlamaIndex / Haystack / CrewAI / PydanticAI / OpenAI Agents / Google ADK
from pdf4rag.integrations.llamaindex import Pdf4RagReader
from pdf4rag.integrations.haystack import Pdf4RagConverter
from pdf4rag.integrations.crewai import get_crewai_tools
from pdf4rag.integrations.pydantic_ai import get_pydantic_ai_tools
from pdf4rag.integrations.openai_agents import get_openai_agent_tools
from pdf4rag.integrations.adk import get_adk_tools

# Zero-dependency Vector DB payload formatters (Chroma / Qdrant / Pinecone)
from pdf4rag.integrations.vectordb import to_chroma_records, to_qdrant_points, to_pinecone_records
```

---

## Comparison

| Capability | `pdf4rag` | `pdf-inspector` | `PyMuPDF4LLM` | `pdfplumber` | Raw (`pypdf` / `PyMuPDF` / `pypdfium2`) |
|---|:---:|:---:|:---:|:---:|:---:|
| License | **MIT / Apache-2.0** | MIT | AGPL-3.0 | MIT | BSD / AGPL / Apache |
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

> **Auditable Open-Source Proof:**
> - **Upstage DP-Bench (MIT):** A 10-PDF SHA-256-verified subset is committed in [`benchmark/public_sample/`](benchmark/public_sample/) ([RESULTS.md](benchmark/public_sample/RESULTS.md) · `python benchmark/verify_public_sample.py --compare`), and all **200-PDF raw per-document CSVs** for Python & Rust live in [`benchmark/published_results/`](benchmark/published_results/).
> - **Ai2 `olmOCR-bench` (ODC-BY-1.0):** Evaluated across 120 real PDFs / 597 binary unit tests via [`benchmark/eval_olmocr.py`](benchmark/eval_olmocr.py) — `pdf4rag` leads digital PDFs at **62.7%** (152.5 p/s) vs. `PyMuPDF4LLM` **49.2%** (2.7 p/s), `pdf-inspector` **39.9%**, and `pdfplumber` **23.0%** ([full results](benchmark/published_results/olmocr_bench_results.md)).

Every number below is produced by [`benchmark/runner.py`](benchmark/runner.py) in isolated subprocesses with `--no-llm`. To keep comparisons strictly apples-to-apples, **Python (`pip`) packages are compared only against `pdf4rag` Python (PyO3)** and **native Rust crates are compared only against `pdf4rag` Rust (CLI)** — showing both **1-worker (`w=1` / `-w 1`)** single-core parity and **4-worker (`w=4` / `-w 4`)** scaling.

> **Environment:** `darwin` (Apple Silicon ARM64, 10 CPUs), Python `3.12.13`, 2 measured runs + 1 warmup per document (1 measured run on `11_stress_10000pages` for competitors, 300 s Python / 120 s Rust timeout).
> - **Pinned Python competitors (`benchmark/requirements-bench.txt`):** `pdf-inspector==1.27.2`, `pymupdf4llm==2.3`, `pymupdf==2.3`, `pdfplumber==0.11.10`, `pdfminer.six==20260107`, `pypdf==7.4.1`, `pdftext==0.7.1`, `pypdfium2==5.15.2`.
> - **Pinned Rust competitors (`benchmark/rust_competitors/Cargo.toml`):** `pdf_oxide==0.3.78`, `pdf-inspector==1.27.2`, `pdf-extract==0.12.1`, `lopdf==0.48.0`.

---

### 1. Python Benchmarks (`pip`) — `pdf4rag` (PyO3 `w=1` & `w=4`) vs. Python Packages

#### 1a. Real-World Public Corpus — Tier B: `opendataloader-bench` (200 PDFs)

200 real-world PDFs (**42 table PDFs / 54 HTML tables**, **108 heading PDFs / 197 headings**). Even on a **single core (`w=1`)**, `pdf4rag` PyO3 is **77× faster in-process** than `PyMuPDF4LLM` (`177.2` vs `2.3 p/s`) and **1.9× faster** than `pdf-inspector` (`94.2 p/s`) while leading every quality metric.

| Python Engine | Wall p/s | In-Proc p/s | Peak RSS | Text Sim | NID | WER ↓ | Table TEDS | Heading MHS | Determ. |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`pdf4rag` (PyO3, `w=4`)** | **24.5** | **177.4** | 59.7 MB | **94.6%** | **92.6%** | **11.4%** | **93.0%** | **86.7%** | **100%** |
| **`pdf4rag` (PyO3, `w=1`)** | **24.5** | 177.2 | 59.6 MB | **94.6%** | **92.6%** | **11.4%** | **93.0%** | **86.7%** | **100%** |
| `pdf-inspector` (PyO3) | 12.7 | 94.2 | 171.3 MB | 92.7% | 90.4% | 14.9% | 77.8% | 70.7% | **100%** |
| `PyMuPDF4LLM` | 1.5 | 2.3 | 409.3 MB | 93.6% | 91.5% | 13.7% | 76.8% | 84.5% | 40% |
| `pdfplumber` | 6.6 | 19.4 | 229.0 MB | 87.7% | 81.6% | 26.8% | 42.5% | N/A | **100%** |
| `pypdfium2` (raw) | 14.9 | **196.8** | 53.1 MB | 90.6% | 88.4% | 20.8% | N/A | N/A | **100%** |
| `pypdf` (raw) | 9.1 | 66.2 | 120.5 MB | 90.4% | 88.1% | 22.0% | N/A | N/A | **100%** |
| `PyMuPDF` (raw) | 8.8 | 92.7 | 56.8 MB | 91.4% | 89.4% | 17.0% | N/A | N/A | **100%** |
| `pdfminer.six` (raw) | 8.1 | 28.8 | **44.9 MB** | 90.6% | 87.9% | 22.2% | N/A | N/A | **100%** |
| `pdftext` (raw PDFium) | 5.3 | 94.5 | 78.8 MB | 90.6% | 88.2% | 21.2% | N/A | N/A | **100%** |

> **Table & heading breakdown:** On Tier B's 42 table PDFs, `pdf4rag` achieves **93.0% Table TEDS**, **86.8% Cell F1** (vs. `PyMuPDF4LLM` `46.1%`), and **95.2% Table Recall** (`40/42` tables — the only 2 missed tables are embedded raster images).

#### 1b. Large-Scale Throughput — 10,000-Page Stress PDF (`11_stress_10000pages`, Python)

10,000 headings and 3,333 tables in a single PDF. Single-core `pdf4rag` PyO3 (`w=1`) finishes in **1.309 s** (**2.7× faster** than `pdf-inspector`, **28.3× faster** than `pdfplumber` with **46.6× less RAM**); with `w=4` it finishes in **0.472 s** (**21,191 p/s**), while `PyMuPDF4LLM` times out past 300 s.

| Python Engine | Wall (s) | Pages/s | Peak RSS (MB) | Char Sim | Chunk Order | Table TEDS | Heading MHS | Status |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| **`pdf4rag` (PyO3, `w=4`)** | **0.472** | **21,191.4** | 212.3 | **100.0%** | **100.0%** | **100.0%** | 75.0%\* | OK |
| **`pdf4rag` (PyO3, `w=1`)** | 1.309 | 7,638.5 | 115.5 | **100.0%** | **100.0%** | **100.0%** | 75.0%\* | OK |
| `pypdfium2` (raw) | 0.639 | 15,640.1 | **72.4** | 99.6% | 100.0% | N/A | N/A | OK |
| `PyMuPDF` (raw) | 2.705 | 3,696.7 | 78.9 | 99.6% | 100.0% | N/A | N/A | OK |
| `pdf-inspector` (PyO3) | 3.503 | 2,854.2 | 233.2 | 64.3% | 59.2% | 100.0% | 75.0% | OK |
| `pypdf` (raw) | 4.267 | 2,343.6 | 116.1 | 99.6% | 100.0% | N/A | N/A | OK |
| `pdftext` (raw PDFium) | 8.296 | 1,205.5 | 243.3 | 99.6% | 100.0% | N/A | N/A | OK |
| `pdfminer.six` (raw) | 15.054 | 664.3 | 76.9 | 95.2% | 100.0% | N/A | N/A | OK |
| `pdfplumber` | 37.014 | 270.2 | 5,381.7 | 84.9% | 100.0% | 100.0% | N/A | OK |
| `PyMuPDF4LLM` | >300.0 | 0.0 | 494.0 | — | — | — | — | TIMEOUT |

---

### 2. Rust Benchmarks (`cargo`) — `pdf4rag` (CLI `-w 1` & `-w 4`) vs. Native Rust Crates

#### 2a. Real-World Public Corpus — Tier B: `opendataloader-bench` (200 PDFs, Native Rust)

All engines compiled as native `--release` Rust binaries (`benchmark/rust_competitors/`). In `--plain` mode, `pdf4rag` matches `pdf-inspector` wall speed (`58.9–59.6` vs `59.2 p/s`) at **3.4× lower peak RSS** (`45.6` vs `155.3 MB`) while beating `pdf-inspector` by **+15.2 pp Table TEDS / +16.0 pp Heading MHS** and beating `pdf_oxide` by **+78.2 pp Table TEDS / +57.3 pp Heading MHS**.

| Rust Engine | Wall p/s | Peak RSS | Text Sim | NID | WER ↓ | Table TEDS | Heading MHS | Determ. |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| **`pdf4rag` (CLI, `-w 4 --plain`)** | 59.6 | 45.7 MB | **94.6%** | **92.6%** | **11.4%** | **93.0%** | **86.7%** | **100%** |
| **`pdf4rag` (CLI, `-w 1 --plain`)** | 58.9 | 45.6 MB | **94.6%** | **92.6%** | **11.4%** | **93.0%** | **86.7%** | **100%** |
| **`pdf4rag` (CLI, `-w 4`)** | 38.2 | 210.6 MB | **94.6%** | **92.6%** | **11.4%** | **93.0%** | **86.7%** | **100%** |
| **`pdf4rag` (CLI, `-w 1`)** | 38.1 | 210.6 MB | **94.6%** | **92.6%** | **11.4%** | **93.0%** | **86.7%** | **100%** |
| `pdf-inspector` `1.27.2` (Markdown) | 59.2 | 155.3 MB | 92.7% | 90.4% | 14.9% | 77.8% | 70.7% | **100%** |
| `pdf_oxide` `0.3.78` (Markdown) | 63.5 | **38.2 MB** | 90.2% | 87.9% | 20.2% | 14.8% | 29.4% | **100%** |
| `pdf-extract` `0.12.1` (raw text) | 65.2 | 150.1 MB | 90.7% | 88.3% | 21.1% | N/A | N/A | **100%** |
| `lopdf` `0.48.0` (raw text) | **65.3** | 154.4 MB | 89.6% | 74.8% | 36.1% | N/A | N/A | **100%** |

#### 2b. Large-Scale Throughput — 10,000-Page Stress PDF (`11_stress_10000pages`, Native Rust)

On a single core (`-w 1`), `pdf4rag` is **2.3× faster** than native `pdf-inspector` (`1.255 s` vs `2.858 s`) at **3.5× lower RSS** (`63.6` vs `222.9 MB`), **19.3× faster** than `pdf_oxide` (`24.228 s`), and faster than raw `pdf-extract` (`1.643 s`). With `-w 4`, `pdf4rag` drops to **0.433 s** (**23,074.8 p/s** — **6.6× faster** than `pdf-inspector` and **56.0× faster** than `pdf_oxide`).

| Rust Engine | Wall (s) | Pages/s | Peak RSS (MB) | Char Sim | Chunk Order | Table TEDS | Heading MHS | Status |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| **`pdf4rag` (CLI, `-w 4`)** | **0.433** | **23,074.8** | 170.7 | **100.0%** | **100.0%** | **100.0%** | 75.0%\* | OK |
| **`pdf4rag` (CLI, `-w 4 --plain`)** | 0.434 | 23,027.1 | 169.5 | **100.0%** | **100.0%** | **100.0%** | 75.0%\* | OK |
| **`pdf4rag` (CLI, `-w 1 --plain`)** | 1.247 | 8,018.0 | **63.3** | **100.0%** | **100.0%** | **100.0%** | 75.0%\* | OK |
| **`pdf4rag` (CLI, `-w 1`)** | 1.255 | 7,969.9 | 63.6 | **100.0%** | **100.0%** | **100.0%** | 75.0%\* | OK |
| `pdf-inspector` `1.27.2` (Markdown) | 2.858 | 3,498.3 | 222.9 | 64.3% | 59.2% | **100.0%** | 75.0% | OK |
| `pdf_oxide` `0.3.78` (Markdown) | 24.228 | 412.8 | 115.9 | **100.0%** | **100.0%** | **100.0%** | **100.0%** | OK |
| `pdf-extract` `0.12.1` (raw text) | 1.643 | 6,088.2 | 71.4 | 99.6% | **100.0%** | N/A | N/A | OK |
| `lopdf` `0.48.0` (raw text) | 0.171 | 58,573.9 | 88.3 | 99.6% | **100.0%** | N/A | N/A | OK |

<sub>\*All 10,000 chapter headings match 100% by text; document-wide relative heading normalization maps the document's single heading tier to `#` (H1) while the synthetic GT expects `##` (H2). Note: `lopdf` dumps raw unformatted content-stream text with no layout, heading, or table recovery (`36.1%` WER on real-world PDFs).</sub>

---

### 3. Structural & Multi-Domain Accuracy (Tier A & Domains)

| Suite / Engine | Lang | Text Sim | 2-Col NID | 3-Col NID | Ruled TEDS | Borderless | MHS | List F1 | Bold Run-In | 0°–315° | Determ. |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **Tier A** · `pdf4rag` (`w=1` / `w=4`) | Rust / Py | **99.1%** | **100.0%** | **92.2%** | **100.0%** | **100.0%** | **83.8%** | **100.0%** | **100.0%** | **100.0%** | **100%** |
| **Tier A** · `PyMuPDF4LLM` | Python | 85.3% | **100.0%** | **92.2%** | 89.2% | 94.7% | 67.1% | **100.0%** | **100.0%** | 65.0% | 75% |
| **Tier A** · `pdfplumber` | Python | 84.5% | 73.3% | 45.5% | **100.0%** | 0.0% | N/A | N/A | N/A | 49.1% | **100%** |
| **Tier A** · `pdf-inspector` | Rust / Py | 70.3% | 64.0% | 45.5% | 80.5% | **100.0%** | 55.5% | 60.0% | **100.0%** | 84.2% | **100%** |
| **Tier A** · `pdf_oxide` | Rust | 87.1% | 98.8% | **92.2%** | 0.0% | 0.0% | 68.2% | 80.0% | **100.0%** | 87.6% | **100%** |
| **Domains** · `pdf4rag` (`w=1` / `w=4`) | Rust / Py | **100.0%** | — | — | **100.0%** | — | **100.0%** | **100.0%** | — | — | **100%** |
| **Domains** · `PyMuPDF4LLM` | Python | 98.8% | — | — | 94.8% | — | **100.0%** | **100.0%** | — | — | 88% |
| **Domains** · `pdf-inspector` | Rust / Py | 89.5% | — | — | 83.8% | — | 76.7% | 91.1% | — | — | **100%** |
| **Domains** · `pdf_oxide` | Rust | 86.7% | — | — | 37.2% | — | 74.6% | 97.7% | — | — | **100%** |

*(Tier A CLI also scores **100.0% Hyphen/Spacing Acc** and **100.0% Fig Acc**; Domains score **100.0% across all 8 financial, medical, research, and retail PDFs** on every metric including NID, Chunk Order, TEDS, Cell F1, Heading MHS, List F1, and Hyphen Acc.)*

### Honest Trade-Offs & Known Gaps

- **Document-wide relative heading normalization vs. single-tier `##` synthetic GT:** Mapping each document's topmost heading tier to `#` eliminates multi-page level drift (`Domains MHS: 100.0%`) and lifts real-world Tier B MHS to `86.7%`, while shifting single-tier synthetic Tier A PDFs whose GT expects `##` (`Tier A MHS: 83.8%`, still `+16.7 pp` ahead of `PyMuPDF4LLM`).
- **Scanned, raster-table, and vector-outlined PDFs offline:** No built-in Tesseract OCR. Image-only pages, rasterized tables (e.g. `opendataloader-bench` `#110`/`#122`), and vector-outlined posters (`#141`) emit placeholders unless you configure an OpenAI-compatible Vision LLM endpoint.
- **Peak RSS with full figure rendering vs. `--plain`:** Full figure extraction (`-w 4`) peaks at `209.4 MB` on high-resolution vector posters in Tier B (vs. `44.8 MB` in `--plain` mode, still ~2× lower than `PyMuPDF4LLM`'s `409.3 MB`).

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
| [`src/error.rs`](src/error.rs) | Public `pdf4rag::Error` type |
| [`src/main.rs`](src/main.rs) | `clap` CLI and hidden worker modes |

</details>

---

## Reference

<details>
<summary><strong>CLI flags</strong></summary>

```text
pdf4rag -i <INPUT> [OPTIONS]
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

PEP 561 typed ([`python/pdf4rag/_pdf4rag.pyi`](python/pdf4rag/_pdf4rag.pyi), `py.typed`):

- `parse(input, output=None, output_dir=None, workers=None, resolution=None, model=None, api_key=None, image_summary=True, llm_concurrency=None, base_url=None, plain=False, write_files=True, include_blocks=True) -> ParseResult`
- `parse_bytes(data, name="document.pdf", ..., write_files=False, include_blocks=True) -> ParseResult`
- `parse_batch(inputs, output_dir=None, ..., write_files=True, include_blocks=True) -> list[ParseResult]`
- `ParseResult`: `markdown`, `pages`, `page_sizes`, `blocks`, `chunks(strategy="structure", chunk_size=384, ...)`, `highlight_chunk(chunk, dpi=150, ...)`, `highlight_chunks(chunks, dpi=150, ...)`, `to_json(...)`, `output_md_path`, `output_dir`, `assets_dir`, `pages_scanned`, `local_secs`, `fallback_secs`, `cache_hits`, `cache_misses`, `failures`, `total_image_summaries`.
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

Figure summaries cache by SHA-256 hash under `IMG_SUMMARY_CACHE_DIR` → `$XDG_CACHE_HOME/pdf4rag` → `~/.cache/pdf4rag`.

</details>

<details>
<summary><strong>Build from source, Docker &amp; releasing</strong></summary>

```bash
# Build Rust CLI
cargo build --release

# Build Python wheel locally
./scripts/build_wheel.sh && pip install target/wheels/pdf4rag-*.whl

# Idempotent setup script
./setup.sh --skip-toolchain   # or --no-embed

# Docker
docker build -t pdf4rag .
docker run --rm -v /path/to/pdfs:/data pdf4rag \
    python3 -c "import pdf4rag; print(pdf4rag.parse('/data/input.pdf').markdown[:200])"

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

Dual-licensed under either of [MIT License](LICENSE-MIT) or [Apache License, Version 2.0](LICENSE-APACHE), at your option. Third-party attributions (PDFium BSD-3-Clause, `pdfplumber` / `pdfminer.six` MIT algorithms) are listed in [NOTICE](NOTICE).
