# Ai2 `olmOCR-bench` Unit-Test Evaluation (ODC-BY-1.0)

- **Dataset:** [`allenai/olmOCR-bench`](https://huggingface.co/datasets/allenai/olmOCR-bench) (ODC-BY-1.0) — **120 PDFs** (112 digital-text, 8 image-only scans), **597 binary unit tests**
- **Environment:** `Darwin arm64` | Python `3.12.13` | offline `--no-llm` mode
- **Methodology:** Evaluates Ai2's exact binary unit-test predicates (`order`, `table`, `present`, `absent`, `baseline`) per category, reporting both **Digital-PDF** and **All-PDF (incl. image-only scans)** pass rates transparently.

## Digital-Text PDFs Scorecard (Binary Unit-Test Pass Rate)

| Engine | License | Speed (p/s) | Multi-Column Order | Tables | Headers/Footers | Long Tiny Text | **Digital Overall** |
|---|---|---:|---:|---:|---:|---:|---:|
| **pdf4rag (PyO3, w=1)** | MIT | 152.5 | 60.4% | 65.2% | 30.3% | 79.8% | **62.7%** (343/547) |
| **pdf-inspector (PyO3)** | MIT | 368.6 | 50.9% | 54.3% | 48.5% | 15.2% | **39.9%** (218/547) |
| **PyMuPDF4LLM** | AGPL-3.0 | 2.7 | 64.2% | 61.6% | 35.4% | 36.5% | **49.2%** (269/547) |
| **pdfplumber** | MIT | 18.9 | 4.7% | 31.7% | 37.4% | 18.0% | **23.0%** (126/547) |

## All Downloaded PDFs Scorecard (Including Image-Only Scanned Pages, Offline `--no-llm`)

| Engine | License | Speed (p/s) | Multi-Column Order | Tables | Headers/Footers | Long Tiny Text | **All Overall** |
|---|---|---:|---:|---:|---:|---:|---:|
| **pdf4rag (PyO3, w=1)** | MIT | 152.5 | 55.7% | 58.5% | 30.0% | 71.4% | **57.5%** (343/597) |
| **pdf-inspector (PyO3)** | MIT | 368.6 | 47.0% | 48.6% | 48.0% | 13.6% | **36.5%** (218/597) |
| **PyMuPDF4LLM** | AGPL-3.0 | 2.7 | 59.1% | 55.2% | 35.0% | 32.7% | **45.1%** (269/597) |
| **pdfplumber** | MIT | 18.9 | 4.3% | 28.4% | 37.0% | 16.1% | **21.1%** (126/597) |

### Category Breakdown (Digital vs. Scanned PDFs in Sample)

| Category | Total PDFs | Digital PDFs | Scanned PDFs | Total Unit Tests | Digital Unit Tests |
|---|---:|---:|---:|---:|---:|
| `multi_column` | 30 | 28 | 2 | 115 | 106 |
| `table_tests` | 30 | 28 | 2 | 183 | 164 |
| `headers_footers` | 30 | 29 | 1 | 100 | 99 |
| `long_tiny_text` | 30 | 27 | 3 | 199 | 178 |
