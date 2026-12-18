# Benchmark Implementation State Checkpoint (Historical Snapshot)

> **Note:** Historical working notes from initial benchmark setup (`2026-12-18`).
> Current authoritative results live in the root `README.md`, and pinned package
> versions live in `benchmark/requirements-bench.txt`.

**Updated**: 2026-12-18  
**Host**: macOS `27.2.1` (`Darwin 27.2.0`, ARM64, 10 CPUs, 24 GiB RAM)  
**Workspace**: `<repo-root>`

---

## 1. Completed Work

### Rust Core (`src/`)
- **[MODIFY] `src/lib.rs`**:
  - Added `pdfium_lib_filename()` (`libpdfium.dylib` on macOS, `pdfium.dll` on Windows, `libpdfium.so` elsewhere) and updated `discover_pdfium_candidates()` and `resolve_pdfium_lib()` step 3 so `guttersnipe` auto-discovers `pypdfium2_raw/libpdfium.dylib` on macOS without requiring `PDFIUM_LIB_PATH`.
  - Added unit test `pdfium_lib_filename_matches_platform`.
  - **Verified**: `cargo test --release --lib` passed (`211 passed; 0 failed`), `cargo build --release --bin guttersnipe` succeeded, `cargo clippy --all-targets -- -D warnings` passed.
  - **Smoke-tested native CLI**: `VIRTUAL_ENV="$PWD/benchmark/.venv-bench" ./target/release/guttersnipe -i benchmark/datasets/tier_a/01_single_col_structure.pdf --output-dir /tmp/gs_smoke --no-llm` succeeded in `0.14s` with `0` layout failures.

### Benchmark Environment (`benchmark/.venv-bench/`)
- **[NEW] `benchmark/setup_env.sh`**:
  - Provisioned Python `3.12.13` venv at `benchmark/.venv-bench/` via `uv`.
  - Installed all Option A Python PDF competitors and benchmark tools: `pymupdf==2.2`, `pymupdf4llm==2.2`, `pdfplumber==0.11.10`, `pdfminer-six==20260107`, `pypdf==7.4.1`, `pdftext==0.7.1`, `pypdfium2==5.10.1`, `rapidfuzz==4.0.0`, `reportlab==5.1.3`, `pillow==13.0.0`, `beautifulsoup4==4.15.0`, `lxml==6.2.1`, `psutil==7.2.2`, `huggingface-hub==2.8.0`, `markdown-it-py==4.4.0`, `pytest==9.2.0`, `maturin==1.16.0`.
  - Replaced the Linux ELF in `python/guttersnipe/bin/guttersnipe` with the native macOS ARM64 `target/release/guttersnipe` binary.

### Corpus Generators
- **[NEW] `benchmark/generate_corpus.py`**:
  - Generated **Tier A** (`benchmark/datasets/tier_a/`): **10 synthetic PDFs (114 total pages)** + `manifest.json` + `*.ground_truth.json`:
    1. `01_single_col_structure.pdf` (2p) — H1/H2/H3 headings, bold body headings, paragraphs, bold run-ins
    2. `02_two_column_academic.pdf` (2p) — full-width title/abstract, 2-column body, mid-page bridging banner
    3. `03_three_column_newsletter.pdf` (1p) — 3 columns + running header/footer
    4. `04_ruled_tables.pdf` (2p) — ruled tables, escaped `|`, empty cells, multi-line wrapped cells
    5. `05_borderless_table.pdf` (1p) — whitespace-aligned borderless table
    6. `06_lists_nested.pdf` (1p) — nested bullets, hanging continuations, ordered list
    7. `07_hyphen_and_spacing.pdf` (1p) — soft-hyphen breaks, compound hyphens, tight no-space-glyph words
    8. `08_vector_and_raster_figures.pdf` (1p) — raster PNG chart, vector bar plot, bordered prose callout (>50 chars text veto test)
    9. `09_edge_cases.pdf` (3p) — blank page, 90°-rotated page, image-only scanned page
    10. `10_stress_100pages.pdf` (100p) — throughput & memory scaling stress document
- **[NEW] `benchmark/fetch_public_corpus.py`**:
  - Implemented Tier B on-demand downloader for `opendataloader-bench` and `allenai/olmOCR-bench`. Not yet executed.

### Adapters, Scorer, Runner, Reporter & Tests
- **[NEW] `benchmark/adapters.py`**: Uniform isolated adapters for `guttersnipe_w1`, `guttersnipe_w4`, `guttersnipe_plain`, `guttersnipe_py`, `pymupdf4llm`, `pymupdf`, `pdfplumber`, `pdfminer`, `pypdf`, `pdftext`, and `pypdfium2`.
- **[NEW] `benchmark/scoring.py`**: Scores D3–D7 (`char_sim`, `token_f1`, `wer`, `hyphen_acc`, `nid`, `chunk_order`, `teds`, `cell_f1`, `table_recall`, `mhs`, `list_f1`, `bold_runin_recall`, `figure_count_acc`, `callout_preserved`, `rotated_ok`).
- **[NEW] `benchmark/runner.py`**: Isolated subprocess execution with warmup + repeated runs, `os.wait4` CPU/rusage + `psutil` process-tree Peak RSS sampling, and SHA-256 determinism verification. Sets `VIRTUAL_ENV` to `benchmark/.venv-bench` so `guttersnipe` locates `libpdfium.dylib` even in sandboxed runs.
- **[MODIFY] `benchmark/runner.py`**: Fixed `VIRTUAL_ENV` auto-detection to use `Path(os.path.abspath(python_exe)).parent.parent` instead of `.resolve()`, and added `--large-runs`, `--large-warmup`, and `--large-timeout` for `>=1000p` documents.
- **[MODIFY] `benchmark/generate_corpus.py` & `benchmark/scoring.py`**: Added `11_stress_10000pages.pdf` (10,000 pages, full ground truth across all pages, 10,000 headings, 3,333 tables) and added `O(N)` block/exact-index scoring in `scoring.py` (`8/8` pytest tests passing).
- **[NEW] `benchmark/html_report.py` & `benchmark/results/`**: Completed Tier A benchmark (`--runs 3 --large-runs 1 --large-timeout 600`) across 11 PDFs (`10,114` total pages) × 10 engines — **110/110 jobs passed (`0` failures)**; emitted `summary.md`, `report.html`, `raw_metrics.json`, and `raw_metrics.csv`.
- **[NEW] `benchmark/report.py`**: Emits `benchmark/results/summary.md`, `raw_metrics.json`, and `raw_metrics.csv`.
- **[NEW] `benchmark/test_scoring.py`**: **Verified** (`7 passed` via `benchmark/.venv-bench/bin/pytest -v benchmark/test_scoring.py`).
- **[NEW] `benchmark/README.md`**: Usage guide for setup, corpus generation, testing, and execution.

---

## 2. Resolved Blocker: `guttersnipe_py` (PyO3 `.so`) on macOS `27.2.1`

- **Fixed** via `scripts/build_wheel.sh` (links `guttersnipe` `abi3-py39` wheel with rustup's `ld64.lld` against `MacOSX26*.sdk` when present on Darwin, resolving `dyld`'s `mis-aligned LINKEDIT string pool` rejection).
- **Verified**: `guttersnipe-0.1.0-cp39-abi3-macosx_11_0_arm64.whl` imports cleanly, auto-resolves `PDFIUM_LIB_PATH` from `pypdfium2_raw`, bundles `bin/guttersnipe`, and passes all 12 Tier A benchmark documents (`132/132` total records, `0` failures across all 11 engines).

---

## 3. Next Steps to Resume

1. **Completed**: Full Tier A benchmark executed across all **11** engines (`guttersnipe_w1`, `guttersnipe_w4`, `guttersnipe_plain`, `guttersnipe_py`, plus all 7 Python competitors) on all 12 PDFs (`10,122` total pages) — `132/132` passed. See `benchmark/results/summary.md` and `benchmark/results/report.html`.
2. **(Optional) Fetch & run Tier B real-world public corpus**:
   ```bash
   benchmark/.venv-bench/bin/python benchmark/fetch_public_corpus.py --dataset opendataloader --limit 20
   benchmark/.venv-bench/bin/python benchmark/runner.py --tier all --engines guttersnipe_w1,guttersnipe_w4,guttersnipe_plain,pymupdf4llm,pymupdf,pdfplumber,pdfminer,pypdf,pdftext,pypdfium2 --runs 2
   ```
3. **Current status**: Tier A (`12` PDFs, `10,122` pages) and `tier_domains` (`8` PDFs) completed across all **12** engines (including `guttersnipe_py_w1`). `borderless_table` and `list_f1` now score **100.0%**; remaining Tier A gaps (`fig_acc` 50.0% vector chart veto and `bold_runin` 0.0%) are documented in root `README.md`.
