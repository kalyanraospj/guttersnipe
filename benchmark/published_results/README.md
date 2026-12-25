# Published Raw Benchmark Evidence (200 Real-World PDFs — Upstage DP-Bench)

Every aggregate number cited in the root [`README.md`](../../README.md) and on the [documentation site](https://kalyanraospj.github.io/pdf4rag/benchmarks/) comes from the full 200-document **Upstage DP-Bench** (MIT) / **opendataloader-bench** (Apache-2.0) evaluation stored here as raw, per-document CSVs:

| File | Scope | Rows / Tests | Engines |
| --- | --- | ---: | --- |
| [`dp_bench_200pdfs_python.csv`](dp_bench_200pdfs_python.csv) | Upstage DP-Bench (MIT): Python (`pip`) vs. Python packages (200 real PDFs) | 2,600 rows | `pdf4rag` (PyO3 `w=4`/`w=1` & CLI), `pdf-inspector`, `PyMuPDF4LLM`, `pdfplumber`, `PyMuPDF`, `pdfminer.six`, `pypdf`, `pdftext`, `pypdfium2` |
| [`dp_bench_200pdfs_rust.csv`](dp_bench_200pdfs_rust.csv) | Upstage DP-Bench (MIT): Native Rust (`--release`) binaries (200 real PDFs) | 1,600 rows | `pdf4rag` (`-w 4`/`-w 1`, `--plain`/full), `pdf-inspector`, `pdf_oxide`, `pdf-extract`, `lopdf` |
| [`olmocr_bench_results.md`](olmocr_bench_results.md) / [`.json`](olmocr_bench_results.json) | Ai2 `olmOCR-bench` (ODC-BY-1.0): 120 real PDFs, 597 binary unit-test predicates | 597 tests | `pdf4rag` (PyO3 `w=1`), `PyMuPDF4LLM`, `pdf-inspector`, `pdfplumber` |

> **Provenance note:** `dp_bench_200pdfs_python.csv` was recorded on `2026-12-20` on Apple Silicon ARM64 (10 CPUs, Python `3.12.13`, 2 measured runs + 1 warmup per `(engine, doc)`, `--no-llm`); legacy pre-rebrand engine labels (`guttersnipe_*`) were normalized to `pdf4rag_*` without altering any metric values. `dp_bench_200pdfs_rust.csv` was recorded on `2026-12-21` on the same machine.

## Reproduce Everything Yourself

1. **Instant verification (0 downloads, 10 committed MIT DP-Bench PDFs):**
   ```bash
   python benchmark/verify_public_sample.py --compare
   ```
2. **Full 200-PDF reproduction:**
   ```bash
   ./benchmark/setup_env.sh
   benchmark/.venv-bench/bin/python benchmark/fetch_public_corpus.py --dataset opendataloader --limit 0
   benchmark/.venv-bench/bin/python benchmark/runner.py --tier b --runs 2 --warmup 1 --timeout 60
   ```
