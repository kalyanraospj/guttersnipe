# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-19

### Added

- **Booktabs 3-rule table recovery** (`tables::find_booktabs_tables`): detects
  2-row and multi-row academic/financial tables framed by ≥3 matching horizontal
  rules without vertical grid lines.
- **Zebra-striped table recovery** (`tables::filter_zebra_strips`): releases
  stacked, horizontally aligned 1-row ruled strips so `find_borderless_tables`
  unifies alternating shaded and unshaded rows into one table.
- **Spanning header sub-column splitting** in `try_build_borderless_table`:
  re-projects multi-fragment columns over data rows when a row-0 group header
  masks a sub-column gutter.
- **Empty spacer compaction** (`markdown::compact_spanned_table`): strips
  all-empty padding rows/columns from spanned tables and emits clean GFM
  Markdown when fake padding spans collapse.
- **`pdf::extract_chars_in_box` & `pdf::extract_chars_clipped`** (additive;
  `extract_chars` stays unchanged for backwards compatibility) plus
  `font_name_indicates_bold()` fallback for subset/TeX fonts reporting weight `0`
  or `500..600` (e.g., `Lato-Bold`, `CMBX12`).
- **Benchmark harness:** added `pdf-inspector==1.27.2`, real PDF page-count
  detection and HTML `<table>` ground-truth parsing in
  `benchmark/fetch_public_corpus.py`, deterministic `ground-truth/markdown/`
  lookup, and symmetric HTML `<table>` scoring in `benchmark/scoring.py`.

### Fixed

- **Giant-page CLI peak RSS spike** (`page::effective_render_scale`): caps
  full-page pre-render bitmap size to 16 MP (~64 MB RGBA), reducing peak RSS on
  200-PDF `opendataloader-bench` from `676.9 MB` to `175.5 MB` (−74.1%) while
  preserving full 300 DPI on normal Letter/A4 pages.
- **Off-page neighbor text bleed**: clips glyphs outside visible `CropBox`
  bounds (`±2 pt`) on upright pages and uses display-space `(0, 0, width, height)`
  on rotated pages (`90°`/`180°`/`270°`), cutting real-world WER from `23.0%` to
  `17.5%` (−23.9%).
- **Wrapped headings & false-positive subheadings** (`src/structure.rs`):
  rejects bare integers `>= 100` without a dot (e.g., `"2021 Edition"`) in
  `numbering_depth()`, refines section-number levels on merged heading runs, and
  adds caption and prose-sentence vetoes for `level >= 3` headings.
- **Broken hairline table cells** (`tables::extract_spanned_table`): recovers
  unmapped, uncovered `(r, c)` grid slots containing text on rows with hairline
  gaps.
- **Benchmark improvements (`opendataloader-bench`, 200 PDFs):** Table TEDS
  `50.6% → 71.2%` (+20.6 pp), Heading MHS `50.3% → 58.4%` (+8.1 pp; recall tied
  with `pdf-inspector` at `85.3%`), WER `23.0% → 17.5%` (−5.5 pp). Tier A
  Heading MHS `94.4% → 100.0%` and Bold Run-In `0.0% → 100.0%`.

## [0.1.2] - 2026-12-19

### Security

- Updated `Cargo.lock` transitive dependencies (`rustls`, `rustls-webpki`,
  `webpki-roots`, `quinn-proto`, `quinn-udp`, `tokio`, `chrono`, `url`,
  `serde_json`, `pin-project-lite`) to resolve 18 `RUSTSEC` advisories and
  replace the yanked `pin-project-lite v0.2.17` release.

### Fixed

- Granted `checks: write` permission to the `security-audit` CI job so
  `rustsec/audit-check` can report check-run annotations cleanly.

## [0.1.1] - 2026-12-19

### Added

- `SECURITY.md`, `CODE_OF_CONDUCT.md`, GitHub issue/PR templates, and
  `.github/dependabot.yml`.
- `tests/test_python_api.py` covering `parse()`, `parse_bytes()`, `parse_batch()`,
  `write_files=False`, exception types, and determinism using synthetic
  `reportlab` PDFs.
- Unit tests for `markdown::table_to_html` escaping/empty tables,
  `Coverage::project` inverted-span rejection, and `llm::generate_content`
  local HTTP round-trip.
- `benchmark/requirements-bench.txt` pinning exact benchmark competitor versions.
- CI checks for `--no-default-features`, `cargo package --no-verify`,
  MSRV `1.88`, `rustsec/audit-check`, `docker build`, top-level least-privilege
  `permissions`, `concurrency`, and `environment: pypi` gate.

### Changed

- Public Rust error contract unified: internal mixed-error helpers
  (`generate_content`, `call_vision_fallback`, `summarize_*`, `parse_page_local`)
  are now `pub(crate)`, and `run_persistent_worker_loop` /
  `run_batch_worker_loop` return `Result<(), Error>`.
- Persistent and batch worker protocols now use newline-delimited JSON commands
  with atomic chunk output writes (`temp + rename`) and batch ack-identity checks.
- `Cargo.toml` excludes unrelated Python/Docker/CI/script scaffolding from
  published crates.io archives.
- `NOTICE` restores upstream MIT copyright lines for `pdfplumber` and
  `pdfminer.six` and accurately describes on-demand Tier B benchmark fetching.
- Benchmark PDF generators pass `invariant=1` to `reportlab` for deterministic
  byte-identical PDFs; `benchmark/runner.py` persists `timed_out` and terminates
  process groups via `os.killpg` on timeout.
- `python::parse_batch` validates all inputs before creating output directories
  and preserves original `Error` variants in `parse_pdfs_batch`.
- `process_uid()` falls back to `id -u` on non-Linux Unix targets;
  `extract_embedded_pdfium` uses platform extension naming.
- Updated `CONTRIBUTING.md`, `vendor/README.md`, `benchmark/README.md`,
  `benchmark/BENCHMARK_STATE.md`, `pyproject.toml`, `requirements-dev.txt`,
  `Dockerfile`, `setup.sh`, and `.gitignore` to remove stale references.

### Fixed

- `parse_page_local` now honors `write_files=false` (CLI `--format json` and
  Python `parse_bytes(..., write_files=False)` no longer create
  `extracted_assets/` or write PNGs to disk).
- `pdf::walk_objects` enforces `MAX_FORM_DEPTH = 32` to guard against stack
  overflows on deeply nested or cyclic Form XObjects.
- `geometry::Coverage::project` skips inverted spans (`b <= a`) so malformed
  boxes cannot produce negative coverage counts.
- `benchmark/fetch_public_corpus.py` validates remote JSONL `pdf` paths stay
  inside `bench_data/pdfs` (path traversal fix).
- `benchmark/html_report.py` HTML-escapes dynamic strings injected into DOM/SVG
  markup (stored XSS fix) and escapes `<` inside embedded JSON data blocks.
- `benchmark/report.py` checks `timed_out` directly so timed-out runs report
  `TIMEOUT` instead of `FAIL`, and labels combined scorecard TEDS as `Table TEDS`.
- `llm.rs` restricts redirects to 3 same-origin hops (scheme, host, port),
  bypasses HTTP proxies for loopback URLs (`reqwest::Url::parse`), scrubs
  `Bearer` and `sk-` tokens in `redact()`, and deduplicates `fig.counter`
  placeholders once via `replacen(..., 1)`.
- `markdown.rs` grows `<thead>` `header_rows` to a fixpoint for nested rowspans.
- `page.rs` counts actual table cell text (not HTML/Markdown markup) for the
  scanned-page heuristic regardless of `include_blocks`, and filters rotated
  chars against both ruled and borderless table boxes.
- `tables.rs` replaces the O(n³) `remaining.remove(i)` loop in
  `cells_to_tables` with an `alive: Vec<bool>` mask, warns on cell collisions
  in `extract_spanned_table`, and reuses `text::extract_text` in `cell_text_of`.

## [0.1.0] - 2026-12-18

Initial public release of `guttersnipe`: a high-speed, layout-aware PDF to
Markdown, structured JSON, and RAG-chunk parser built in Rust on PDFium, with
CLI and PyO3 Python (`abi3-py39`) bindings.

### Added

- Core Rust pipeline (`pdf` → `text` → `layout` → `structure`/`lists`/`inline`
  and `tables`/`markdown` → `page` → `parser`) with zero `unsafe` code
  (`unsafe_code = "deny"`).
- Multi-column recursive XY-cut reading order, arbitrary-angle rotated text
  (`0°–360°`), ruled and borderless table extraction with `colspan`/`rowspan`
  HTML & JSON output, heading/list/paragraph recovery, and soft-hyphen rejoining.
- Structured JSON extraction (`--format json`, `DocumentBlock`, `TableBlockData`)
  and semantic RAG chunking (`chunk_blocks`, `--max-chunk-tokens`,
  `--chunk-overlap`).
- In-memory byte buffer API (`parse_pdf_bytes` / `guttersnipe.parse_bytes`) and
  persistent worker-pool batch parsing (`parse_pdfs_batch` /
  `guttersnipe.parse_batch`).
- Optional provider-neutral OpenAI-compatible Vision LLM fallback for
  scanned-page OCR and SHA-256 content-addressed figure summarization.
- Cross-platform `libpdfium` auto-discovery (`PDFIUM_LIB_PATH`, `pypdfium2_raw`,
  system search path, and embedded `vendor/libpdfium.so` build 7920 on Linux
  `x86_64`).
- PEP 561 type stubs (`py.typed`, `_guttersnipe.pyi`), `MIT` license, `NOTICE`,
  `Dockerfile`, `scripts/build_wheel.sh`, `setup.sh`, and multi-OS PyPI wheel
  release workflow (`.github/workflows/ci-wheels.yml`).
- Multi-dimensional benchmark suite (`benchmark/`) covering synthetic Tier A
  (12 PDFs, 10,122 pages), Domain suite (8 PDFs), and optional Tier B public
  datasets.
