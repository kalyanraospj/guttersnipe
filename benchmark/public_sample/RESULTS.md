# Open-Source Verification Results (10 MIT DP-Bench PDFs)

- **Dataset:** [pdf4rag Open-Source Public Verification Sample (DP-Bench MIT)](manifest.json) — sourced from [`upstage/dp-bench`](https://huggingface.co/datasets/upstage/dp-bench) (MIT) & [`opendataloader-bench`](https://github.com/opendataloader-project/opendataloader-bench) (Apache-2.0)
- **Environment:** `Darwin arm64` | Python `3.12.13` | 10 real-world PDFs (615.6 KB, SHA-256 verified)
- **Honesty note:** Includes `01030000000187.pdf` (complex table) and `01030000000110.pdf` (embedded raster-image table, where all offline non-OCR parsers score 0% TEDS).

## Summary Scorecard

| Engine | License | In-Proc p/s | Text Sim | NID Order | Table TEDS (Digital) | Table TEDS (All incl. Raster) | Heading MHS | Deterministic |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| **pdf4rag (PyO3, w=1)** | MIT | 492.2 | 96.0% | 92.7% | 96.4% | 85.7% | 93.3% | 100% |
| **pdf-inspector (PyO3)** | MIT | 438.4 | 94.2% | 92.1% | 84.3% | 74.9% | 81.9% | 100% |
| **PyMuPDF4LLM** | AGPL-3.0 | 5.7 | 94.9% | 91.7% | 78.4% | 69.7% | 86.0% | 100% |
| **pdfplumber** | MIT | 27.9 | 80.0% | 70.5% | 43.7% | 38.8% | N/A | 100% |

## Per-Document Breakdown (`pdf4rag` PyO3)

| Document | Category / Note | Time (ms) | Text Sim | NID | Table TEDS | Heading MHS | Determ. |
|---|---|---:|---:|---:|---:|---:|---:|
| `odl_01030000000053` | Ruled table + heading | 2.1 | 99.2% | 95.4% | 100.0% | 98.8% | 100% |
| `odl_01030000000127` | Multi-table page (3 tables) | 2.0 | 99.8% | 99.5% | 100.0% | — | 100% |
| `odl_01030000000197` | Borderless/booktabs table + heading | 1.6 | 99.0% | 90.9% | 100.0% | 100.0% | 100% |
| `odl_01030000000178` | Table + multi-level headings | 1.9 | 99.7% | 97.7% | 99.8% | 87.5% | 100% |
| `odl_01030000000089` | Complex structured table | 1.3 | 100.0% | 100.0% | 100.0% | — | 100% |
| `odl_01030000000180` | Table + heading hierarchy | 1.1 | 100.0% | 100.0% | 100.0% | 87.5% | 100% |
| `odl_01030000000165` | Dense structured table + heading | 3.5 | 87.9% | 86.5% | 100.0% | 100.0% | 100% |
| `odl_01030000000195` | Multi-section layout (4 headings) | 2.6 | 99.2% | 93.8% | — | 87.5% | 100% |
| `odl_01030000000187` | Hard case: complex table + 3 headings | 3.1 | 99.1% | 94.8% | 71.1% | 91.7% | 100% |
| `odl_01030000000110` | Offline limitation: rasterized image table | 1.3 | 75.7% | 68.5% | 0.0% | — | 100% |
