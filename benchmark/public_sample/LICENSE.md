# Open-Source Dataset Attribution & Licenses

The 10 real-world PDFs and ground-truth Markdown/JSON files in `benchmark/public_sample/` are redistributed strictly for transparent, reproducible open-source benchmarking under their original permissive licenses:

1. **Upstage DP-Bench (PDF source corpus)**
   - **Source:** https://huggingface.co/datasets/upstage/dp-bench
   - **License:** MIT License
   - **Copyright:** Upstage AI

2. **opendataloader-bench (ground-truth Markdown annotations)**
   - **Source:** https://github.com/opendataloader-project/opendataloader-bench
   - **License:** Apache License 2.0 (see https://github.com/opendataloader-project/opendataloader-bench/blob/main/LICENSE)

## Why This Sample Is Committed

Full 200-PDF corpora are large (~173 MB) and are fetched on demand via `benchmark/fetch_public_corpus.py`. This curated 10-document (~616 KB) subset from the same MIT-licensed `upstage/dp-bench` dataset is committed directly in-repo so anyone — and GitHub Actions CI — can verify `pdf4rag` in seconds with zero external downloads:

- **8 representative real-world documents:** ruled tables, multi-table pages, booktabs/borderless tables, and multi-section heading hierarchies.
- **2 honest edge/failure cases included intentionally:**
  - `01030000000187.pdf` — complex table layout where deterministic parsers score ~71% TEDS.
  - `01030000000110.pdf` — embedded raster-image table where all offline non-OCR parsers score 0% TEDS unless an optional Vision LLM endpoint is configured.

Run locally with:

```bash
python benchmark/verify_public_sample.py --check
```
