# `guttersnipe` Multi-Dimensional Benchmark

Compares `guttersnipe` (Rust CLI `-w 1`, `-w 4`, `--plain`, and PyO3 Python bindings `guttersnipe_py` (`w=4`) and `guttersnipe_py_w1` (`w=1`)) against core open-source Python PDF parsers (`pdf-inspector`, `pymupdf4llm`, `pymupdf`, `pdfplumber`, `pdfminer.six`, `pypdf`, `pdftext`, `pypdfium2`) across **7 dimensions**:

1. **D1 Speed & Throughput** (`wall_median_s`, `parse_median_s`, `pages/s`, `MB/s`, 100-page & 10,000-page scaling)
2. **D2 Resource Footprint** (process-tree Peak RSS MB including worker subprocesses, CPU user+sys time)
3. **D3 Text Fidelity** (character similarity, token F1, WER, hyphenation & tight-spacing accuracy)
4. **D4 Reading Order** (word-level NID, pairwise chunk order on 2-column & 3-column layouts)
5. **D5 Table Extraction** (TEDS tree edit distance & cell-adjacency F1, separating ruled vs. borderless tables)
6. **D6 Structure & Markdown** (MHS heading hierarchy, bullet/ordered list F1, bold run-in recall)
7. **D7 Visual Assets & Robustness** (figure extraction count, vector callout text-veto, rotated/blank/scanned pages, byte determinism)

## Usage

```bash
# 1. Provision isolated venv with pinned benchmark deps, build native CLI + PyO3 wheel
./benchmark/setup_env.sh

# 2. Generate Tier A deterministic ground-truth corpus (12 PDFs, 10,122 pages)
benchmark/.venv-bench/bin/python benchmark/generate_corpus.py

# 3. Generate Domain corpus (8 PDFs across research, financial, medical, retail)
benchmark/.venv-bench/bin/python benchmark/generate_domain_corpus.py

# 4. (Optional) Fetch Tier B real-world public corpus (opendataloader-bench / olmOCR-bench)
benchmark/.venv-bench/bin/python benchmark/fetch_public_corpus.py --dataset opendataloader --limit 20

# 5. Run scorer unit tests
benchmark/.venv-bench/bin/pytest -v benchmark/test_scoring.py

# 6. Run benchmarks (write to custom dir with --results-dir)
benchmark/.venv-bench/bin/python benchmark/runner.py --tier a --runs 3 --large-runs 1 --large-timeout 300 --results-dir benchmark/results_tier_a
benchmark/.venv-bench/bin/python benchmark/runner.py --tier domains --runs 3 --results-dir benchmark/results_domains
```

Results are written to `summary.md`, `report.html`, `raw_metrics.json`, and `raw_metrics.csv` inside the target results directory (default: `benchmark/results/`).
