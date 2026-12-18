# guttersnipe

A layout-aware **PDF → Markdown** parser in Rust, usable as a CLI, a Rust library,
or a Python package.

It recovers structure rather than dumping text: **reading order** on multi-column
pages (plus rotated text at any angle), **ruled & borderless tables** (with
`colspan`/`rowspan` HTML/JSON output when merged cells appear), **headings, lists
and paragraphs** from line geometry, **structured bounding-box blocks + RAG chunks**
(`--format json` / `result.blocks` / `result.chunks()`), and **figures** cropped to PNG.
Optionally it will OCR scanned pages and caption figures with any OpenAI-compatible
vision model — but nothing about the default path touches the network.

```bash
git clone https://github.com/kalyanraospj/guttersnipe && cd guttersnipe
cargo build --release
./target/release/guttersnipe -i paper.pdf --output-dir out/
```

```python
import guttersnipe
result = guttersnipe.parse("paper.pdf", output_dir="out/", workers=4)
print(result.markdown)
```

The default build is **self-contained**: a known-good `libpdfium.so` is embedded in
the binary, so there is no system package to install and no network needed after
the clone.

## Why PDFium, and what is reimplemented

Rust has no pdfminer equivalent, so this targets **PDFium** through the
[`pdfium-render`](https://docs.rs/pdfium-render) crate — the same engine pdfplumber
uses for rasterization. Two components are close reimplementations of pdfplumber's
algorithms, read from its source (see `NOTICE`):

- **Text extraction** — pdfplumber's default word-based `extract_text`
  (`src/text.rs`), operating on PDFium per-character boxes.
- **Table detection** — pdfplumber's "lines" strategy end-to-end
  (`src/tables.rs`): edges → snap → join → intersections → cells → tables.

Two components have no counterpart in the Python tools and are original:

- **Reading order** (`src/layout.rs`) — a recursive XY-cut over text fragments,
  tables and figures. Walking a page as full-width horizontal slices, which is what
  the tools this was measured against do, cannot express a column: on a two-column
  page the lines interleave. See [Reading order](#reading-order).
- **Structure** (`src/structure.rs`, `lists.rs`, `inline.rs`) — headings,
  paragraphs, list items and bold run-ins, recovered from font size, weight and
  position.

## Module layout

The pipeline runs in one direction. `src/` is flat and the modules are listed in
pipeline order, not alphabetically.

| Module | Responsibility |
|---|---|
| `pdf.rs` | PDFium → top-down primitives; pdfminer-style path classification |
| `text.rs` | word-based `extract_text` over chars |
| `layout.rs` | reading order: recursive XY-cut over text fragments, tables and figures |
| `structure.rs` | headings and paragraphs from line geometry |
| `lists.rs` | bullet / ordered list recovery from marker glyphs and indent |
| `inline.rs` | bold emphasis, and the line join that rejoins hyphen-broken words |
| `tables.rs` | lines-strategy table detection + cell text |
| `markdown.rs` | aligned Markdown table rendering |
| `page.rs` | per-page assembly from the layout tree, figure crop, scanned heuristic |
| `parser.rs` | orchestration: chunk plan, worker subprocesses, stitch |
| `geometry.rs` | bbox math, tile-merge (union-find), overlap dedup, clustering, chunk plan |
| `llm.rs` | OpenAI-compatible LLM client, its config, vision OCR fallback |
| `summarizer.rs` | figure summaries + sha256 content-addressed cache |
| `error.rs` | `guttersnipe::Error`, what the entry points return when a whole run fails |
| `main.rs` | clap CLI + hidden `--worker` mode |

`docs/DESIGN.md` is a from-scratch reproduction specification: contract, algorithm,
then the measurements behind every threshold.

## Reading order

`layout.rs` decides what order a page's content is read in, by recursively cutting
the region its content occupies:

1. **Vertical cut.** The items are projected onto the x-axis as a coverage profile,
   and the smallest number of crossing items — the *budget* — is found for which
   some interior stripe at least a gutter wide is covered by no more than that
   many. Budget zero is a clean gutter, and the columns follow. A higher budget
   means a few items span the columns: a title, a full-width caption, a running
   head. Those become **band separators**, so the region splits into the part above
   them, the separators, and the part below — each read in turn, each recursing.
2. **Horizontal cut** at the widest whitespace gap, when a region shows
   side-by-side structure that no single vertical cut resolves (a two-column body
   above a three-column table).
3. **Stream order** for a region geometry cannot cut at all — staggered or
   overlapping layouts. PDFium's native char order passes 66% of olmOCR-bench's
   multi-column reading-order tests against 10% for sorting by position, so it is
   much the better answer wherever the geometry is ambiguous.

The units are **fragments**, not lines: clustering chars by `top` merges a
two-column page's columns into single lines before anything can analyse them.
A fragment breaks at every gap that stands out against its row's own word spacing,
and a second pass splits fragments at gutters that hold across the whole page —
needed because a document that emits no space glyphs can separate words by gaps
wider than a real gutter, which no single row can tell apart.

Every threshold is relative to the region's own median line height or font size,
so nothing is tied to a page size, a font size, or a particular document.

## Parallelism

PDFium is **not thread-safe**, so parallelism uses **worker subprocesses**, not
threads: the orchestrator plans contiguous page ranges and spawns
`guttersnipe --worker` children, each binding its own PDFium instance and opening
the PDF once. Sequential (`-w 1`) runs in-process.

This is also why the Python wheel bundles the CLI binary — see
[Python bindings](#python-bindings).

## Native library (`libpdfium.so`)

`pdfium-render` binds a native `libpdfium.so` at runtime. The parser resolves one
automatically, in this order:

1. **`PDFIUM_LIB_PATH`** env var — used verbatim (explicit override).
2. **Auto-discovery** — scans `pypdfium2_raw/libpdfium.so` across the machine's
   Python environments (active venv/conda, `~/anaconda3` + `envs/*`, miniconda,
   `~/.local`, `/usr`), test-binds each, and picks the newest build that loads
   (older PDFium builds lack symbols pdfium-render 0.8 needs and are skipped).
3. **System loader** — a `libpdfium.so` on `LD_LIBRARY_PATH` / ldconfig.
4. **Embedded library** — with the default `embed-pdfium` feature, a known-good
   `libpdfium.so` (`vendor/libpdfium.so`, PDFium build 7920, x86_64 Linux) is
   baked into the binary and extracted to `~/.cache/guttersnipe/` on first
   use. This makes the binary **fully self-contained**: no `pip`, no external
   file, no network.

Build options:

```bash
cargo build --release                        # default: self-contained (~19 MB binary)
cargo build --release --no-default-features   # smaller; relies on a discovered/system libpdfium.so
```

The embedded library is x86_64 Linux only (the vendored ELF's target). On other
platforms, `pip install pypdfium2` or set `PDFIUM_LIB_PATH`. See
`vendor/README.md` for the library's provenance, checksum and update procedure.

## Cargo features

| Feature | Default | What it does |
|---|---|---|
| `embed-pdfium` | **on** | Bake `vendor/libpdfium.so` into the binary, so it runs with no external setup |
| `python` | off | Build the PyO3 extension. Enabled by maturin, not by hand |

## Building

```bash
git clone https://github.com/kalyanraospj/guttersnipe && cd guttersnipe
cargo build --release
cargo test --release
```

Or use the setup script, which installs the Rust toolchain if it is missing,
builds, and smoke-tests the result:

```bash
./setup.sh                  # install toolchain if needed, build, verify
./setup.sh --skip-toolchain # if cargo/rustc are already present
./setup.sh --no-embed       # smaller binary; relies on a system/pypdfium2 libpdfium.so
```

Needs a C compiler (`gcc`/`cc`) and, for the embedded library, x86_64 Linux with
glibc ≥ 2.34. Nothing else, and no network after the clone.

## Usage

```bash
cargo build --release
./target/release/guttersnipe -i input.pdf [-o out.md] [--output-dir DIR] [-w WORKERS] [-r DPI] [--format markdown|json] [--max-chunk-tokens 384] [--chunk-overlap 0] [--plain] [--no-llm]
```

Pass `--format json` to emit structured JSON containing per-page Markdown, element
bounding boxes (`blocks`), `colspan`/`rowspan` table metadata, and semantic RAG
chunks (`chunks`, keeping tables intact and propagating section headings).

No LLM at all is fine: the parse is local, and only figure summaries and
scanned-page OCR are skipped.

### LLM configuration

Figure summaries and scanned-page OCR go to any server that implements the OpenAI
Chat Completions API (`POST {base_url}/chat/completions`, bearer auth, image
parts as `data:` URIs). Three settings, each resolved independently, first match
wins:

| Setting | CLI | Python | Environment |
|---|---|---|---|
| Base URL | `--base-url` | `base_url=` | `LLM_BASE_URL`, then `OPENAI_BASE_URL` |
| API key | `-k` / `--api-key` | `api_key=` | `LLM_API_KEY`, then `OPENAI_API_KEY` |
| Model | `-m` / `--model` | `model=` | `LLM_MODEL` |

There are no defaults: the LLM is used only when all three resolve. If some are
set and others are not, a warning names the missing ones and the run stays
local. Pick a vision-capable model.

```bash
# OpenAI
export LLM_BASE_URL=https://api.openai.com/v1 LLM_API_KEY=sk-... LLM_MODEL=gpt-4o-mini
# Gemini, through its OpenAI-compatible endpoint
export LLM_BASE_URL=https://generativelanguage.googleapis.com/v1beta/openai LLM_API_KEY=AIza... LLM_MODEL=gemini-2.5-flash
# A local server (Ollama, vLLM, ...). It ignores the key, but one must be set.
export LLM_BASE_URL=http://localhost:11434/v1 LLM_API_KEY=none LLM_MODEL=qwen2.5vl
```

The configured key is sent only in the `Authorization` header, and it is scrubbed
from any error text that ends up in the Markdown.

Output lands in `<input_dir>/<stem>/<stem>.md` with figures in
`extracted_assets/`.

`--output-dir DIR` puts the Markdown *and* `DIR/extracted_assets/` somewhere
else — use it instead of `-o` when the input directory isn't writable, since
figure links are relative (`extracted_assets/...`) and only resolve while the
Markdown sits next to its assets.

Pass `--no-image-summary` to skip LLM figure/image summarization (figures
are still cropped and saved, just not sent to the LLM for a summary). The
scanned-page OCR fallback still runs when needed.

Pass `--plain` to emit document content only: no `<!-- PAGE_ID -->` markers, no
figure placeholder links or summary comments, no blank-page marker. Figures are
not cropped at all, which also skips the page render they need, so plain mode is
faster as well as quieter. Genuine failure comments are still emitted. Reach for
it when a consumer wants prose and tables and nothing else — a RAG index, or a
diff against another extractor.

Pass `--no-llm` to switch the LLM off entirely, even when one is configured: no
figure summaries and no scanned-page OCR fallback. This is the
offline, fully-local mode — no network at any point, so the output is
byte-for-byte reproducible. It reaches the worker subprocesses through
`PDF_NO_LLM=1`, the same way the tolerance flags do.

Two tuning knobs worth knowing about:

- `--llm-concurrency N` (default 8) — LLM requests in flight across the whole
  document, split between concurrently running worker processes. `1` is fully
  serial. This is what collapses scanned documents from minutes to seconds.
- `--x-tolerance`, `--y-tolerance`, `--x-tolerance-ratio` — word/line gap
  tolerances in points, the last as a fraction of font size (default 0.15;
  `0` disables it and falls back to the flat `--x-tolerance`). Also readable as
  `PDF_X_TOLERANCE` / `PDF_Y_TOLERANCE` / `PDF_X_TOLERANCE_RATIO`, which is how
  they reach worker subprocesses.

## Python bindings

A native PyO3 extension exposes the same pipeline as the CLI — local PDFium
parsing, LLM OCR fallback, figure summarization — as an importable Python
package, built with [maturin](https://www.maturin.rs/). The wheel ships type stubs
and a `py.typed` marker, so `mypy` and `pyright` see the full API.

The one-line wheel build:

```bash
./scripts/build_wheel.sh
pip install target/wheels/guttersnipe-*.whl
```

That exists because of a wrinkle worth knowing: worker-process parallelism (PDFium
is not thread-safe) needs the CLI binary bundled *inside* the wheel, since inside a
Python process `current_exe()` is the interpreter. So the binary has to be built and
copied into the package before the extension is built. By hand:

```bash
pip install maturin
cargo build --release --bin guttersnipe
mkdir -p python/guttersnipe/bin
cp target/release/guttersnipe python/guttersnipe/bin/
maturin develop --release                # or: maturin build --release && pip install dist/*.whl
```

```python
import guttersnipe

result = guttersnipe.parse("input.pdf", output_dir="/tmp/out", workers=4)
# LLM settings are read from the environment unless passed explicitly:
#   guttersnipe.parse("input.pdf", base_url="https://api.openai.com/v1",
#                     api_key="sk-...", model="gpt-4o-mini")
print(result.markdown)          # full parsed Markdown
print(result.output_dir)        # /tmp/out (holds <stem>.md + extracted_assets/)
print(result.pages_scanned)     # Metrics fields as read-only attributes

# Per-page text, keyed by page id, in page order
for page_id, text in result.pages.items():
    print(page_id, len(text))    # e.g. "input_page_1" 1843

# Structured blocks with [x0, top, x1, bottom] bboxes & semantic RAG chunks
for blk in result.blocks:
    print(blk["page"], blk["kind"], blk["bbox"])
chunks = result.chunks(max_tokens=384, overlap=0)
json_str = result.to_json(max_tokens=384)

# In-memory bytes parsing (no temp PDF written on single-slice runs)
with open("input.pdf", "rb") as f:
    mem_res = guttersnipe.parse_bytes(f.read(), name="input.pdf", plain=True)

# Multi-document batch reusing PDFium / persistent worker pool
batch = guttersnipe.parse_batch(["a.pdf", "b.pdf"], workers=4, plain=True, write_files=False)
```

`result.pages` is a `dict[str, str]`: keys are the same `<stem>_page_<n>` ids as
the `<!-- PAGE_ID: -->` markers in the Markdown, values are that page's Markdown
without the marker. Every page is present — a page that failed holds the same
`<!-- Failed to parse page n: ... -->` comment the file holds.

A page that fails does not raise: it is counted in `result.failures`. `parse`
raises only when the document as a whole cannot be parsed — `FileNotFoundError`
for a missing input, `ValueError` for a non-file input or `resolution=0` /
`llm_concurrency=0`, and `RuntimeError` for everything else (no working libpdfium,
an unreadable PDF, an output location that cannot be written).

Kwargs mirror the CLI flags (`-i/-o/-w/-r/-m/-k`, `--output-dir` ↔ `output_dir=`,
`--no-image-summary` ↔ `image_summary=False`, `--plain` ↔ `plain=True`,
`write_files=False`, `include_blocks=True`).

### Building the wheel on another server

Two ways to get a working wheel on a different machine, without copying a
pre-built one across (which only works if that machine matches the build
host's Python version and glibc):

**From source, directly on the target server** — builds the worker binary,
bundles it, and creates an `abi3` wheel:
```bash
./scripts/build_wheel.sh                     # -> target/wheels/guttersnipe-*.whl
pip install target/wheels/guttersnipe-*.whl
```

**With Docker** — no Rust toolchain needed on the target server at all. The
build runs inside the official manylinux-based `maturin` image, so the
resulting wheel (`manylinux_2_17`) runs on far older glibc than a native
build would target:
```bash
docker build -t guttersnipe .

# Run it directly (output goes next to the input PDF unless output_dir= is passed):
docker run --rm -v /path/to/pdfs:/data guttersnipe \
    python3 -c "import guttersnipe; print(guttersnipe.parse('/data/input.pdf').markdown[:200])"

# Or just extract the wheel to install elsewhere:
docker create --name rpp_extract guttersnipe
docker cp rpp_extract:/wheel/. ./dist
docker rm rpp_extract
pip install ./dist/guttersnipe-*.whl
```

## Benchmark

Every harness here runs on public data and is reproducible from a fresh clone.
Results land in `benchmark/results/`, which is gitignored — the numbers worth
quoting are in `docs/COMPARISON.md`.

`benchmark/run_public_benchmark.py` runs this parser over 20 public PDFs in
`benchmark/public_corpus/` — arXiv papers, Wikipedia exports, financial
letters, government/legal reports, and a fully-scanned 1980s patent — to check
generalization beyond the clinical/regulatory domain the parser was tuned on.
Reports latency and pages/sec. See `benchmark/results/public_report.md`.

`benchmark/run_parser_comparison.py` is the **cross-parser** benchmark: it
scores this parser against the PDF extractors people actually reach for —
PyMuPDF, PyMuPDF4LLM, pdfplumber, pdfminer.six, pypdf, pdftext and unstructured
— on public data with real ground truth. The corpus is
[olmOCR-bench](https://huggingface.co/datasets/allenai/olmOCR-bench) (~1400
single-page PDFs with per-page assertions covering text presence/absence,
reading order, table cell relationships and math), and accuracy comes from
olmOCR-bench's **own** scorer (`olmocr.bench.benchmark`, installed into
`benchmark/.venv-olmocr`), so the numbers are comparable to its published
leaderboard rather than to a scorer written here. Two configurations of this
parser appear in the table: `rust` (`--no-llm`, the like-for-like row, since no
competitor does OCR) and `rust_ocr` (Gemini scanned-page fallback on, run only
on the scanned categories and labelled as a capability comparison).

```bash
python3 benchmark/run_parser_comparison.py                              # everything
python3 benchmark/run_parser_comparison.py --categories tables --limit 20 --no-ocr-run
python3 benchmark/run_parser_comparison.py --runs 3                     # timing pass
```

The dataset (~330 MB) downloads on first run into `benchmark/datasets/`; set
`HF_TOKEN` to avoid Hugging Face's anonymous rate limit, which otherwise makes
the fetch retry its way through. `--categories`, `--limit` and `--engines` keep
iteration cheap. See `benchmark/results/parser_comparison.md`.

`benchmark/run_opendataloader_comparison.py` is the **second dataset**:
[opendataloader-bench](https://github.com/opendataloader-project/opendataloader-bench),
200 single-page PDFs with clean Markdown ground truth. It scores three things
olmOCR-bench cannot — **NID** reading order as an edit distance over the whole
text, **TEDS** table structure as a tree edit distance over the table DOM, and
**MHS** heading hierarchy, which is the only measurement anywhere of what
`structure.rs` recovers. Accuracy comes from that project's own `src/evaluator.py`,
so the scores sit alongside its published 12-engine leaderboard, and predictions
land in `prediction/ours-<engine>/` so its committed results stay untouched.

```bash
python3 benchmark/run_opendataloader_comparison.py                    # 200 docs, 8 engines
python3 benchmark/run_opendataloader_comparison.py --engines rust,rust_raw   # what --plain buys
```

Venvs are built on demand, because none of these dependency sets can share this
machine's environment: `benchmark/.venv-olmocr` (~0.9 GB, the olmOCR scorer plus
the Chromium that renders its math tests), `benchmark/.venv-odl` (~39 MB, the
opendataloader evaluator's four real dependencies — deliberately not its base
group, which pulls easyocr and so torch) and `benchmark/.venv-unstructured`
(~5.8 GB — `unstructured[pdf]` drags in torch/layoutparser even for the
pdfminer-backed `fast` strategy). On a tight disk, drop that last row with
`--engines pymupdf,pymupdf4llm,pdfplumber,pdfminer,pypdf,pdftext,rust`.

## Fidelity, and where this parser is weak

Accuracy is scored by other people's scorers, on other people's data, so the
numbers are comparable to published leaderboards rather than to a metric invented
here. `docs/COMPARISON.md` has the full tables against seven Python extractors.

The short version, and read the second half of it:

- **Tables are the strong axis.** On olmOCR-bench's table category this parser beats
  every alternative tested but one.
- **Reading order is the weak axis.** `pdftext` scores higher on the same PDFium
  engine, so this is a algorithmic gap, not an engine limitation. It is named here
  rather than buried because a project that publishes its own worst axis next to the
  measurement is easier to trust than one that reports a single aggregate.

Two properties make regressions detectable at all:

- `--no-llm` makes a run **fully local and byte-for-byte reproducible** — no
  network at any point. Every benchmark and every test uses it.
- LLM output is non-deterministic even at temperature 0.1, so figure summaries
  and scanned-page OCR are scored on structural presence, never exact text. The
  content-addressed cache (`summarizer.rs`) keeps repeat runs stable and cheap.

## Contributing

`CONTRIBUTING.md` has the setup, the pre-PR checklist that CI mirrors, and the
conventions that will get a patch sent back — chiefly: no confidential identifier
from the private tuning corpus, no PDF outside `benchmark/public_corpus/`, and
never delete the comment recording what a threshold was measured against.

## License

MIT — see `LICENSE`.

`NOTICE` covers the third-party material: the vendored PDFium binary
(BSD-3-Clause), the pdfplumber and pdfminer.six algorithms this reimplements
(MIT), and the provenance of the public benchmark corpus.
