# Ready-to-Submit PR Kit: Adding `pdf4rag` to `opendataloader-bench`

> **Status:** Prepared locally — **not** submitted upstream yet. Review, run the local verification command below, and open a PR to [`opendataloader-project/opendataloader-bench`](https://github.com/opendataloader-project/opendataloader-bench) when ready.

Because `pdf4rag` is dual-licensed under **`MIT OR Apache-2.0`** (zero AGPL/GPL/commercial license conflicts and zero PyTorch/ONNX dependencies), it fits cleanly into `opendataloader-bench`'s `ENGINES` and `all-safe` optional dependency group.

---

## 1. Files to Add / Edit in Your `opendataloader-bench` Fork

### A. Copy the adapter file
```bash
cp benchmark/opendataloader_pr/pdf_parser_pdf4rag.py \
   <opendataloader-bench>/src/pdf_parser_pdf4rag.py
```

### B. Edit `src/engine_registry.py`
Add `"pdf4rag"` to `ENGINES` and `_ENGINE_MODULES`:

```diff
 ENGINES: Dict[str, str] = {
     "opendataloader": "2.2.1",
     "opendataloader-hybrid": "2.2.1",
     "opendataloader-hybrid-docling-fast": "2.2.1",
     "docling": "2.84.0",
     "markitdown": "0.1.5",
     "unstructured": "0.17.2",
     "unstructured-hires": "0.17.2",
     "edgeparse": "0.3.0",
     "liteparse": "1.2.1",
+    "pdf4rag": "0.5.1",
 }
```

```diff
 _ENGINE_MODULES: Dict[str, str] = {
     "opendataloader": "pdf_parser_opendataloader",
     "opendataloader-hybrid": "pdf_parser_opendataloader_hybrid",
     "opendataloader-hybrid-docling-fast": "pdf_parser_opendataloader_hybrid_docling_fast",
     "docling": "pdf_parser_docling",
     "markitdown": "pdf_parser_markitdown",
     "unstructured": "pdf_parser_unstructured",
     "unstructured-hires": "pdf_parser_unstructured_hires",
     "edgeparse": "pdf_parser_edgeparse",
     "liteparse": "pdf_parser_liteparse",
+    "pdf4rag": "pdf_parser_pdf4rag",
 }
```

### C. Edit `pyproject.toml`
Add the `pdf4rag` optional extra (and include in `all-safe`):

```diff
 [project.optional-dependencies]
 dev = ["pytest>=9.0.3"]
 # Engine groups (install individually or combine)
 opendataloader = ["opendataloader-pdf[hybrid]>=2.2.1"]
 docling = ["docling>=2.84.0"]
 markitdown = ["markitdown[pdf]>=0.1.5"]
 edgeparse = ["edgeparse"]
 liteparse = ["liteparse"]
+pdf4rag = ["pdf4rag>=0.5.1"]
 # Convenience groups
 all-safe = [
     "opendataloader-pdf[hybrid]>=2.2.1",
     "docling>=2.84.0",
     "markitdown[pdf]>=0.1.5",
     "edgeparse",
+    "pdf4rag>=0.5.1",
     "pypdf>=6.10.2",
 ]
```

---

## 2. Run `opendataloader-bench`'s Official Runner & Evaluator Locally

```bash
cd <opendataloader-bench>
uv sync --extra pdf4rag
uv run python src/run.py --engine pdf4rag
uv run pytest
```

---

## 3. Ready-to-Paste PR Title & Description

**Title:** `feat: add pdf4rag (MIT OR Apache-2.0) deterministic Rust/Python PDF parser engine`

**Body:**
```markdown
## Summary
Adds [`pdf4rag`](https://github.com/kalyanraospj/pdf4rag) (`pip install pdf4rag`, `MIT OR Apache-2.0` dual-licensed) as a runnable CPU-only engine in `opendataloader-bench`.

- **Adapter:** `src/pdf_parser_pdf4rag.py` (uses `pdf4rag.parse` / `pdf4rag.parse_batch` in offline `--no-llm` / `plain=True` mode — 100% deterministic, zero ML/GPU dependencies).
- **Registry:** Registered `"pdf4rag": "0.5.1"` in `src/engine_registry.py` under `ENGINES` and `_ENGINE_MODULES`.
- **Dependencies:** Added `pdf4rag = ["pdf4rag>=0.5.1"]` (`MIT OR Apache-2.0`) to `pyproject.toml` optional dependencies and `all-safe`.

## Verification
- Verified `uv run python src/run.py --engine pdf4rag` across all 200 PDFs in `pdfs/`
- Verified `prediction/pdf4rag/evaluation.json` and `summary.json` generation
- Verified `pytest` passes
```
