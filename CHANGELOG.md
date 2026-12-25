# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.2] - 2026-12-25

### Changed

- **Dual licensing (`MIT OR Apache-2.0`)**: switched project licensing from MIT-only to `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`, updated `NOTICE`, `CONTRIBUTING.md`, `Cargo.toml`, and `pyproject.toml`) to combine MIT simplicity with Apache-2.0 explicit patent grants.
- **PyPI, crates.io & docs.rs package metadata**: added 15 Python search keywords, `Documentation`/`Benchmarks`/`Integrations` URLs, Python 3.9–3.13 & AI classifiers in `pyproject.toml`; updated `homepage`, `documentation`, `parsing` category in `Cargo.toml`; expanded crate-level `docs.rs` landing documentation in `src/lib.rs`.
- **Documentation & open-source benchmark proof (`docs/`, `benchmark/`)**: launched dedicated Python, Rust, vs-PyMuPDF4LLM, Integrations, and Open-Source Proof pages with JSON-LD Schema.org metadata, Bing IndexNow automation, committed 10-PDF MIT Upstage DP-Bench verification pack + CI workflow (`benchmark/verify_public_sample.py`), full 200-PDF raw CSVs, and Ai2 `olmOCR-bench` binary unit-test evaluator (`benchmark/eval_olmocr.py`).

## [0.5.1] - 2026-12-21

### Added

- **Agent & RAG framework integrations (`pdf4rag.integrations`)**: added dedicated zero-mandatory-dependency integrations for **LangGraph** (`get_pdf4rag_tools`, `make_pdf_ingest_node`, `make_citation_highlight_node`), **CrewAI** (`get_crewai_tools`, `Pdf4Rag*Tool`), **Haystack 2.x** (`Pdf4RagConverter`), **PydanticAI** (`get_pydantic_ai_tools`), **OpenAI Agents SDK** (`get_openai_agent_tools`), and **Google ADK** (`get_adk_tools`), with matching optional extras in `pyproject.toml`.
- **Vector DB payload helpers (`pdf4rag.integrations.vectordb`)**: added `to_chroma_records`, `to_qdrant_points`, and `to_pinecone_records` carrying flattened/native `highlights`, `page_sizes`, `heading_path`, and `parent_id`/`child_ids` traceability metadata.
- **CLI presets & page-filtered highlighting**: added `--chunk-preset <rag-default|citation-fine|long-context>` and `--highlight-pages <1,3|2-4>` to `pdf4rag`.
- **Quantified evaluation harness (`benchmark/eval_chunking.py`)**: reproducible scorecard across all 8 chunking strategies and pixel-level yellow highlight fidelity.

### Changed

- **CI reliability (`.github/workflows/ci-wheels.yml`)**: runs `rust-test` on Linux + Windows while `build-wheels` builds and tests both macOS ARM64 and Intel wheels, preventing hosted macOS runner queue saturation on tag releases.

## [0.5.0] - 2026-12-21

### Added

- **Configurable 8-strategy RAG chunking engine (`src/chunking.rs`)**: supports `structure`, `fixed`, `recursive`, `sentence`, `page`, `layout`, `parent_child`, and `semantic` strategies with selectable size units (`tokens`, `chars`, `words`, `sentences`, `pages`), overlap, minimum chunk size, atomic table/figure controls, heading-path breadcrumbs, and pluggable semantic embeddings (Python `embed_fn`, OpenAI-compatible `/v1/embeddings` with shared TLS client & retry/backoff, and offline pure-Rust TF-IDF lexical fallback with stopwords & sublinear TF).
- **Line-accurate PDF source traceability & yellow-highlight PNG renderer (`src/highlight.rs`)**: records parse-time `LineSpan` character offsets and `page_sizes` (`Vec<(f64, f64)>`), attaches `highlights` (`page`, top-down PDF `bbox`, normalized `[0, 1]` `bbox_norm`, `block_index`, `kind`) to every chunk, and renders on-demand multiply-blended yellow-highlighted page PNGs via `highlight_pdf`, `highlight_chunks` (single PDFium open per batch), `ParseResult.highlight_chunk(...)`, `ParseResult.highlight_chunks(...)`, CLI `--highlight-dir` / `--highlight-chunks` / `--highlight-dpi` / `--highlight-color` / `--highlight-crop-margin`, and MCP `highlight_chunk`.
- **MCP server (`pdf4rag-mcp` / `pip install "pdf4rag[mcp]"`)**: exposes `inspect_pdf`, `parse_pdf`, `chunk_pdf` (all 8 strategies + `highlights` + `page_sizes`), `highlight_chunk`, and `extract_tables` over stdio for Claude Desktop, Cursor, Windsurf, and MCP-compatible agents.
- **LangChain & LlamaIndex integrations (`pdf4rag.integrations`)**: added `Pdf4RagLoader` (`pip install "pdf4rag[langchain]"`) and `Pdf4RagReader` (`pip install "pdf4rag[llamaindex]"`) supporting `chunks`, `pages`, and `single` modes with configurable `chunk_strategy`, `chunk_size`, `size_unit`, `chunk_config`, `embed_fn`, `page_sizes`, and line-accurate `highlights` metadata.

### Changed

- **Performance optimizations**: skipped redundant `ch.font_name()` FFI calls on whitespace/non-alphanumeric glyphs, zero-alloc `classify_path`, sweep-line `edges_to_intersections`, `x0` sweep-pruned `merge_nearby_boxes` / `cluster_bboxes`, union-bbox highlight mask + 256-entry multiply LUT + `PdfRenderConfig::clip` on cropped highlights + fast PNG encoding + single-open batch `highlight_chunks` (3.16×–4.48× faster batch highlight rendering; 1.43× faster 100-page single-worker parse).
- **Accuracy improvements**: guarded `split_sentences_ranges` against single-letter author initials (`M.`, `R.`, `K.`) and dotted acronyms (`U.S.`, `Ph.D.`), paired headings with their body in `semantic`, added interior tiny-chunk merging, and added horizontal-gutter column detection plus table-caption-above pairing in `layout`.

## [0.4.0] - 2026-12-21

### Changed

- **Renamed project from `guttersnipe` to `pdf4rag`** across the Rust crate/CLI, Python PyO3 package (`import pdf4rag`, `PDF4RAG_WORKER_BIN`), Docker image, benchmark harness, and documentation.

## [0.3.0] - 2026-12-20

### Added

- **Document-wide relative heading hierarchy (`structure::normalize_heading_tiers`, `parser::normalize_document_headings`)**: carries lightweight heading style metadata from worker subprocesses and normalizes heading tiers document-wide in `O(H)` across `markdown`, `pages`, and `DocumentBlock`s (preserving public `DocumentBlock` JSON/PyO3 schema and skipping LLM figure-summary headings). Lifts real-world Tier B (`opendataloader-bench`) Heading MHS from `58.4%` to **`86.7%`** (`+28.3 pp`, surpassing `PyMuPDF4LLM`'s `84.5%`) and Domains MHS to **`100.0%`**.
- **Open-frame interior-grid & shaded-header 2-rule tables (`src/tables.rs`)**: detects interior-grid-only slide tables with virtual outer frame synthesis (`find_open_frame_tables`, `extend_table_headers_above_selected`, `extend_unclosed_footers`), filled-header + bottom-rule booktabs tables, and vertically adjacent striped table-band merging (`merge_vertical_table_bands` with column snapping). Lifts Tier B Table TEDS from `71.2%` to **`93.0%`** (`+21.8 pp`), Cell F1 to **`86.8%`**, and Table Recall to **`95.2%`** (`40/42` tables).
- **Glyph & inline primitives (`src/pdf.rs`, `src/text.rs`, `src/inline.rs`)**: baseline-anchored vertical box normalization (`normalize_upright_vbounds`) for inflated/collapsed font descriptors, uniform-gap tracked letter-spacing de-tracking (`detrack_spaced_words`), stream-order tie-breaking for degenerate TOC dot leaders, non-alphanumeric math-symbol bold veto (`emphasized_from`), and 3-way compound-hyphen line-break joining (`non-\nprednisone` → `non-prednisone`).
- **Path paint style metadata (`pdf::PathStyle`)**: tracks stroke/fill colors and visibility from PDFium paths to distinguish real borders from invisible clips and backgrounds.

### Fixed

- **Figure ownership & `-w 4` vs `--plain` layout parity (`src/page.rs`)**: moved rotated text grouping before figure ownership with `≥ 60%` majority-containment checks (fixing clipped rotated axis labels and edge-touching prose words), isolated page/table backdrop figures (`≥ 60%` clipped page area or `≥ 70%` table enclosure while preserving text-free scans), prevented staggered raster merges from trapping corner text, and achieved `0` layout/accuracy diffs between `-w 1`, `-w 4`, and `--plain` across all 220 benchmark PDFs.
- **Multi-column XY-cut & post-table global gutters (`src/layout.rs`, `src/text.rs`, `src/page.rs`)**: split fragments across all clear crossed gutters in one pass on post-table prose-only fragments, upgraded `try_layout_transition_y_cut` for separator-bearing bands, peeled macro margin-band headers/footers before X-cuts, fixed justified-prose row-fill measurement in `looks_tabular`, and enforced text-only `line_height` + vertically disjoint sub-row ordering in `emit_leaf`.
- **False `colspan` splits, borderless headers & 1-row strip vetoes (`src/tables.rs`, `src/page.rs`)**: splits merged header background fills along internal column gutters (`find_colspan_internal_splits`) while keeping genuine spanning headers intact, collapses shifted-header phantom columns with rebuilt continuation bounds, attaches tight-spaced headers and 2-row borderless tables, and vetoes standalone unmerged 1-row strips (`table_row_count < 2` / post-collapse `num_rows < 2`) back to prose.
- **Prose-only `BodyStyle` & all-level heading vetoes (`src/structure.rs`, `src/page.rs`)**: computes `BodyStyle` from non-table prose fragments (eliminating multi-page heading drift), enforces caption/lowercase/prose/math-equation vetoes across all heading levels, vetoes margin-band running headers and TOC-dense blocks (while ignoring 4-digit years), prevents merging consecutive headings of materially different font sizes, and recovers standalone chapter/numbered all-caps section headings.
- **Benchmarks & tests**: expanded Rust unit test suite to **311 tests** (`0` failures, `0` clippy warnings); `guttersnipe` now leads every Markdown competitor on Tier B (`54.6 p/s --plain`, `44.8 MB` RSS, `94.6%` Text Sim, `92.6%` NID, `11.4%` WER, `93.0%` TEDS, `86.7%` MHS, `100%` deterministic), hits **`100.0%` across all metrics on all 8 Domains**, and parses `11_stress_10000pages` in **`0.431 s` (`23,182.5 p/s`)**.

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
