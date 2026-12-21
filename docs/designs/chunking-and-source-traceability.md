# Design: Configurable Chunking & Line-Accurate PDF Source Traceability

- **Status**: Approved (Brainstorming Complete)
- **Date**: 2026-12-21
- **Project**: `pdf4rag`
- **Architecture**: Approach A — Unified Rust `chunking` + `highlight` modules with parse-time `LineSpan` anchoring

---

## 1. Understanding Summary

- **What is being built**: A built-in, configurable chunking engine supporting 8 strategies (`structure`, `fixed`, `recursive`, `sentence`, `page`, `layout`, `parent_child`, `semantic`) paired with line-accurate PDF source traceability — exposing both structured page/coordinate metadata and on-demand yellow-highlighted page PNG rendering across all `pdf4rag` surfaces (Rust library, CLI, Python API, LangChain/LlamaIndex integrations, and MCP server).
- **Why it exists**: RAG pipelines require different chunking strategies depending on document layout and retrieval design (e.g., parent-child retrieval, layout-aware columns/tables, semantic similarity breaks), and users/evaluators need verifiable visual proof showing exactly where each retrieved chunk came from on the original PDF page.
- **Who it is for**: Developers and AI/RAG engineers using `pdf4rag` via Rust, CLI, Python, LangChain, LlamaIndex, or MCP-compatible agents.
- **Key constraints**:
  - Single source of truth in Rust (`src/chunking.rs`, `src/highlight.rs`) preserving `unsafe_code = "deny"`.
  - Zero mandatory ML runtime dependencies; offline/local by default.
  - Line-accurate highlight granularity so sub-paragraph chunks highlight only their constituent lines.
  - On-demand PNG rendering (`150 DPI` default, configurable `36..=600`) rather than eager rendering during `parse()`.
  - Memory-safe on large PDFs (1,000–16,000+ pages).
  - 100% backwards-compatible with existing `result.chunks(max_tokens=384, overlap=0)`, `--max-chunk-tokens`, `--chunk-overlap`, JSON output, and existing LangChain/LlamaIndex/MCP callers.
- **Explicit non-goals**:
  - No annotated `.pdf` file export (writing native PDF highlight annotations back into a PDF).
  - No interactive HTML/web traceability viewer UI.
  - No word/character-level bounding boxes (line-level precision is the target).
  - No bundled or auto-downloaded neural embedding models inside `pdf4rag`.

---

## 2. Assumptions & Non-Functional Requirements

### Assumptions

1. **Token counting**: Default token estimation remains `pdf4rag`'s zero-dependency heuristic (`~4 chars/token`), extended with selectable `size_unit` (`tokens`, `chars`, `words`, `sentences`, `pages`). No mandatory `tiktoken` dependency.
2. **Coordinate systems exposed**: Every chunk highlight span reports `page` (1-based), `bbox` in top-down PDF points `[x0, top, x1, bottom]` (matching existing `DocumentBlock.bbox`), and `bbox_norm` normalized and clamped to `[0.0, 1.0]` relative to that page's `(width, height)`, plus `page_sizes: Vec<(f64, f64)>` on the document result.
3. **Yellow highlight styling**: Default highlight is multiply-blended translucent yellow (`#FFE600`, ~38% opacity / `RGBA(255, 230, 0, 96)`) so dark underlying text remains sharp and legible, with optional color/opacity override and padding.
4. **Source PDF availability for PNG rendering**: Rendering highlighted page PNGs requires access to the original PDF, tracked via `PdfSource` (`Path(PathBuf)` from `parse()` or `Bytes(Arc<[u8]>)` from `parse_bytes()`), or explicitly passed to a standalone highlight helper if the original file moved.
5. **Multi-page chunks**: Highlighting a chunk that spans multiple pages (e.g., pages 3–4) returns one highlighted PNG per covered page (e.g., `{3: png_bytes, 4: png_bytes}` or `<prefix>_chunk_<idx>_page_<n>.png`), with optional `crop_margin_pt` context cropping.
6. **Parent-child representation**: `parent_child` outputs both parent and child chunks in the chunk list/payload (with `id`, `role: "parent" | "child"`, `parent_id`, and `child_ids`) so callers can index children and retrieve parents while tracing either back to PDF highlights.

### Non-Functional Requirements

- **Performance**: Deterministic chunking strategies execute in Rust in milliseconds over already-extracted blocks/lines (no re-parsing). Highlighted page PNGs render on-demand via PDFium (`150 DPI` default, configurable up to `300+` / `600 DPI`).
- **Scale**: Memory-safe on 1,000–16,000+ page PDFs. `LineSpan` metadata is compact (~48 bytes/line), and page bitmaps are rendered one page at a time on demand and never cached unboundedly in RAM.
- **Security & Privacy**: Fully local/offline by default — zero network calls unless the user explicitly configures an OpenAI-compatible `/embeddings` endpoint or Python `embed_fn`. Preserves `unsafe_code = "deny"` in Rust and validates/clamps coordinates, DPI, color inputs, and output file paths (preventing path traversal).
- **Reliability & Compatibility**: 100% backwards-compatible with existing `chunk_blocks` / `result.chunks(max_tokens=384, overlap=0)` / `--max-chunk-tokens` / `--chunk-overlap` and additive JSON fields. Failed or scanned pages degrade gracefully to page-level bbox fallbacks.
- **Maintenance**: Single Rust core owns all chunking algorithms, coordinate normalization, and PNG highlight compositing. CLI, Python, LangChain/LlamaIndex, and MCP remain thin wrappers (aside from Python's `embed_fn` callback adapter for `semantic`).

---

## 3. Decision Log

| ID | Decision | Alternatives Considered | Rationale |
| --- | --- | --- | --- |
| D1 | **Traceability outputs**: Highlighted page PNGs + coordinates/metadata | Annotated `.pdf` export; interactive HTML/web viewer; coordinates-only | Delivers lightweight, directly embeddable visual verification for RAG UIs and evals without native PDF annotation-writing complexity or maintaining a viewer UI. |
| D2 | **Chunking strategies (8)**: `structure`, `fixed`, `recursive`, `sentence`, `page`, `layout`, `parent_child`, `semantic` | Minimal set (`structure`, `fixed`, `page`); deterministic-only suite (5 strategies) | Covers the full range of modern RAG retrieval patterns, including layout-sensitive PDFs, hierarchical parent-child retrieval, and embedding-based semantic splitting. |
| D3 | **`semantic` embedding backends**: Pluggable Python `embed_fn` + OpenAI-compatible `/v1/embeddings` API in Rust + pure-Rust TF-IDF cosine fallback | Local lexical only; OpenAI-compatible API only; bundled local neural ONNX model | Matches `pdf4rag`'s existing OpenAI-compatible LLM design, keeps Python users flexible (SentenceTransformers, OpenAI, Ollama, etc.), works offline with zero extra dependencies, and avoids shipping heavy neural weights. |
| D4 | **Highlight granularity**: Line-accurate `LineSpan` anchored at parse time | Word/character-exact boxes; block-level bbox only | Prevents over-highlighting entire paragraphs when chunks split mid-block, while avoiding the larger memory footprint of per-word/char boxes (~48 bytes/line). |
| D5 | **Architecture**: Approach A — unified Rust `src/chunking.rs` + `src/highlight.rs` with thin wrappers on all 5 surfaces (Rust, CLI, Python, LangChain/LlamaIndex, MCP) | Hybrid Rust/Python split; untouched `DocumentBlock` + post-hoc text matching | `structure.rs` already holds the exact `&lines[b.start..=b.end]` slice at block-creation time. Anchoring there eliminates fuzzy-match bugs on repeated text/hyphenation and guarantees identical behavior across every surface with one codebase to maintain. |
| D6 | **Rendering strategy**: On-demand PDFium page render with multiply-blended yellow overlay at `150 DPI` default | Eager rendering of every page during `parse()`; standard alpha-over yellow fill | Preserves `parse()` speed and bounded RAM on 10k+ page documents, while multiply blending keeps black text crisp instead of washed out. |

---

## 4. Final Design

### 4.1 Architecture & Data Model

Add two cohesive Rust modules and minimal additive extensions to existing structs:

- **New modules**:
  - `src/chunking.rs` — all 8 strategies, `ChunkConfig`, `ChunkStrategy`, `SizeUnit`, `Embedder` trait (plus OpenAI-compatible HTTP embedder and pure-Rust TF-IDF fallback), and line-span highlight resolution.
  - `src/highlight.rs` — on-demand PDFium page rendering, pixel coordinate conversion, multiply-blended yellow highlight compositing, optional cropping, and PNG encoding/writing.
- **Parse-time geometry anchoring (`src/structure.rs`, `src/page.rs`, `src/parser.rs`)**:
  - `PageResult` gains `page_width: f64` and `page_height: f64` (already known in `PageGeometry`).
  - `ParseOutcome` / `ParseResult` and JSON output aggregate these into `page_sizes: Vec<(f64, f64)>` (1-indexed by page: page `p` maps to `page_sizes[p - 1]`).
  - `LineSpan`:
    ```rust
    pub struct LineSpan {
        pub bbox: [f64; 4],   // top-down PDF points [x0, top, x1, bottom]
        pub char_start: usize, // offset into block.text
        pub char_end: usize,   // exclusive offset into block.text
    }
    ```
  - `DocumentBlock` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub lines: Vec<LineSpan>`, populated in `structure::lines_to_blocks_with_styles` from `&lines[b.start..=b.end]` while joining lines (preserving exact offsets even across hyphen rejoining). Non-prose blocks (`table`, `figure`, `ocr`) leave `lines` empty and trace via their block `bbox`.
- **Unified `DocumentChunk` & Traceability Metadata**:
  - Existing fields preserved unchanged: `index`, `pages`, `heading_path`, `text`, `markdown`, `approx_tokens`, `blocks`.
  - Additive fields:
    - `id: String` (e.g., `"chunk_0"`, `"parent_0"`, `"child_0_2"`)
    - `strategy: String` (e.g., `"structure"`, `"parent_child"`, `"semantic"`)
    - `#[serde(skip_serializing_if = "Option::is_none")] role: Option<String>` (`"parent"` or `"child"` for `parent_child`)
    - `#[serde(skip_serializing_if = "Option::is_none")] parent_id: Option<String>`
    - `#[serde(default, skip_serializing_if = "Vec::is_empty")] child_ids: Vec<String>`
    - `highlights: Vec<HighlightSpan>`
  - `HighlightSpan`:
    ```rust
    pub struct HighlightSpan {
        pub page: usize,         // 1-based page number
        pub bbox: [f64; 4],      // top-down PDF points [x0, top, x1, bottom]
        pub bbox_norm: [f64; 4], // clamped [0.0..=1.0] relative to page size
        pub block_index: usize,  // index into document blocks
        pub kind: String,        // source block kind (e.g. "paragraph", "table")
    }
    ```
- **Source reference for on-demand rendering**:
  - `PdfSource`: `Path(PathBuf)` (set by `parse()`) or `Bytes(Arc<[u8]>)` (set by `parse_bytes()`).
  - Stored on `ParseOutcome` / `ParseResult` without opening PDFium until a highlight render is requested.

---

### 4.2 Chunking Engine (`src/chunking.rs`)

Single entry point:

```rust
pub fn chunk_document(
    blocks: &[DocumentBlock],
    page_sizes: &[(f64, f64)],
    config: &ChunkConfig,
    embedder: Option<&dyn Embedder>,
) -> Result<Vec<DocumentChunk>, Error>
```

Existing `chunk_blocks(blocks, max_tokens, overlap)` delegates directly to `ChunkStrategy::Structure`.

#### Shared Parameters (`ChunkConfig`)

| Field | Default | Description |
| --- | --- | --- |
| `strategy` | `Structure` | `Structure`, `Fixed`, `Recursive`, `Sentence`, `Page`, `Layout`, `ParentChild`, or `Semantic`. |
| `chunk_size` | `384` | Target chunk size in `size_unit`. |
| `size_unit` | `Tokens` | `Tokens` (`~4 chars/token`), `Chars`, `Words`, `Sentences`, or `Pages`. |
| `chunk_overlap` | `0` | Overlap in `size_unit` (or trailing prose blocks for legacy compatibility). |
| `min_chunk_size` | `0` | Merge undersized trailing fragments into neighboring chunks when safe. |
| `keep_tables_atomic` | `true` | Never split a table block across chunks when `true`. |
| `keep_figures_atomic` | `true` | Never split a figure block across chunks when `true`. |
| `include_heading_path` | `true` | Populate `heading_path` metadata from active heading stack. |
| `prepend_heading_path` | `false` | Optionally prepend the active heading breadcrumb to chunk text/markdown. |

#### Strategy Behavior & Strategy-Specific Parameters

1. **`structure`**: Heading/block-aware greedy packing (preserving current behavior), upgraded to optionally sub-split oversized prose paragraphs using `LineSpan`s while keeping tables/figures intact.
2. **`fixed`**: Sliding window of exact `chunk_size` / `chunk_overlap` over a linear block-anchored text stream; each slice maps `(block_index, char_start..char_end)` back to intersecting `LineSpan`s.
3. **`recursive`**: Hierarchical splitting with configurable `separators` (default `["\n## ", "\n### ", "\n\n", "\n", ". ", " "]`), preserving atomic tables/figures and line-span provenance.
4. **`sentence`**: Deterministic rule-based sentence splitter (handling common abbreviations such as `Dr.`, `Fig.`, `et al.`, and decimal numbers), grouping complete sentences up to `chunk_size` with `chunk_overlap`.
5. **`page`**: Groups blocks by `pages_per_chunk` (default `1`) and `page_overlap` (default `0`).
6. **`layout`**: Respects spatial PDF geometry — splits on column transitions (`x0` jump), vertical section gaps (`spatial_gap_pt`, default `24.0`), and heading boundaries, and keeps tables/figures paired with adjacent captions.
7. **`parent_child`**: Two-pass hierarchical chunker with `parent_size` / `parent_overlap` (default `1024` / `128`, structure/layout-aware) and `child_size` / `child_overlap` (default `256` / `32`, sentence/recursive). Emits linked `parent` and `child` chunks, each with independent line-accurate `highlights`.
8. **`semantic`**: Splits the document into atomic units (sentences + atomic tables/figures), builds sliding context windows (`buffer_size`, default `1`), embeds units via `Embedder`, and introduces splits where adjacent cosine similarity falls below `similarity_threshold` (default `0.75`, or percentile cutoff e.g. p25), bounded by `min_chunk_size` and `chunk_size`.
   - **Embedder resolution**: Explicit Python `embed_fn` -> explicit OpenAI-compatible `/v1/embeddings` config (`base_url`, `api_key`, `embedding_model` via existing `reqwest`) -> pure-Rust TF-IDF cosine fallback (only when no embedder is configured or `lexical_fallback = true`).

---

### 4.3 Yellow-Highlight PNG Renderer (`src/highlight.rs`) & Surface APIs

#### Renderer (`HighlightOptions` -> `Vec<HighlightedPage>`)

- Opens the source PDF via PDFium on demand (`PdfSource::Path` or `PdfSource::Bytes`), loads only the requested page(s), and renders each page to an `RgbaImage` at `dpi` (default `150`, validated `36..=600`).
- Converts each `HighlightSpan.bbox` (`[x0, top, x1, bottom]` in top-down PDF points) to pixel coordinates via `scale = dpi / 72.0`, expands by `padding_pt` (default `1.5pt`), and clamps to image dimensions.
- Composites yellow highlights with **multiply-blended tinting** (default color `#FFE600`, opacity `0.38` / `RGBA(255, 230, 0, 96)`) so dark text remains crisp and readable.
- Optional settings:
  - `border_rgba: Option<[u8; 4]>` for outline strokes.
  - `merge_adjacent_lines: bool` (default `false` to retain clean per-line highlighter bars).
  - `crop_margin_pt: Option<f64>` (default `None` = full page; when set, crops around highlighted spans with surrounding context).
- Returns `Vec<HighlightedPage { page, width, height, png_bytes }>` or writes `<prefix>_chunk_<idx>_page_<n>.png` into a validated output directory.

#### Surface APIs

- **Rust library**:
  - `outcome.chunks_with(&ChunkConfig, Option<&dyn Embedder>) -> Result<Vec<DocumentChunk>, Error>`
  - `outcome.highlight_chunk(&chunk, &HighlightOptions) -> Result<Vec<HighlightedPage>, Error>`
  - `highlight_pdf(&PdfSource, &[HighlightSpan], &HighlightOptions) -> Result<Vec<HighlightedPage>, Error>`
- **CLI (`src/main.rs`)**:
  - Chunking: `--chunk-strategy <structure|fixed|recursive|sentence|page|layout|parent-child|semantic>`, `--chunk-size`, `--chunk-size-unit`, `--chunk-overlap`, `--min-chunk-size`, `--separators`, `--pages-per-chunk`, `--parent-size`, `--child-size`, `--similarity-threshold`, `--embedding-model`, `--keep-tables-atomic` (existing `--max-chunk-tokens` and `--chunk-overlap` remain supported).
  - Highlighting: `--highlight-dir <DIR>`, `--highlight-chunks <all|0,2,5>`, `--highlight-dpi <150>`, `--highlight-color <RGBA/hex>`.
- **Python (`src/python.rs`, `python/pdf4rag/_pdf4rag.pyi`)**:
  - `result.chunks(strategy="structure", chunk_size=384, size_unit="tokens", overlap=0, ..., embed_fn=None, max_tokens=None)` (accepts legacy positional/keyword `max_tokens` for backwards compatibility).
  - `result.highlight_chunk(chunk_or_index, dpi=150, color=(255, 230, 0, 96), padding_pt=1.5, crop_margin_pt=None, save_dir=None) -> dict[int, bytes]`.
  - `pdf4rag.highlight_pdf(path_or_bytes, highlights, ...) -> dict[int, bytes]`.
- **LangChain & LlamaIndex (`python/pdf4rag/integrations/`)**:
  - Forward `chunk_strategy`, `chunk_size`, `size_unit`, `overlap`, `chunk_config`, and `embed_fn` to `res.chunks(...)`.
  - Populate `Document.metadata` with `chunk_id`, `strategy`, `role`, `parent_id`, `child_ids`, `page_sizes`, and `highlights` (both `bbox` and `bbox_norm`), keeping existing metadata keys intact.
- **MCP (`python/pdf4rag/mcp_server.py`)**:
  - Extend `chunk_pdf` with strategy/size/parameter arguments and include `highlights` + `page_sizes` in its JSON response.
  - Add `highlight_chunk` tool returning base64 PNG(s) (or writing to a requested safe output path).

---

### 4.4 Error Handling, Edge Cases & Testing Strategy

#### Validation & Error Handling

- Invalid configuration returns `Error::InvalidOption` (mapped to `ValueError` in Python, non-zero exit in CLI):
  - `chunk_size == 0`
  - `chunk_overlap >= chunk_size`
  - `parent_size <= child_size` (for `parent_child`)
  - `pages_per_chunk == 0`
  - `similarity_threshold` outside `(0.0, 1.0]`
  - `dpi` outside `36..=600`
  - Invalid hex/RGBA highlight color
- **Embeddings failures**: When the user explicitly configures an `/embeddings` endpoint or `embed_fn`, transport errors, API errors, or mismatched vector lengths/dimensions fail explicitly rather than silently falling back. The pure-Rust TF-IDF lexical fallback runs only when no embedder is configured or `lexical_fallback = true`.
- **Missing source PDF**: If the source PDF path was moved or deleted between `parse()` and `highlight_chunk()`, return `Error::Input` (`FileNotFoundError` in Python). Callers can pass the new path to standalone `highlight_pdf(new_path, chunk["highlights"])`.

#### Edge Cases & Scale Safeguards

- **Multi-column & rotated text**: `LineSpan`s capture exact per-line PDF coordinates, preventing yellow highlights from bridging across column gutters.
- **Hyphenation & rejoined words**: `inline::join_lines` records character offsets per line accounting for stripped hyphens/joins so `char_start..char_end` stays aligned with `block.text`.
- **Oversized tables/figures & scanned/OCR pages**: Atomic tables/figures exceeding `chunk_size` emit as single intact chunks (or split by row when `keep_tables_atomic = false`). OCR/failed pages fall back to page-level `bbox = [0, 0, width, height]` and `bbox_norm = [0, 0, 1, 1]`.
- **Large PDFs (10k+ pages)**: `LineSpan` adds ~48 bytes/line. Highlight rendering opens PDFium lazily per call and renders only the requested page(s) one at a time, dropping bitmaps immediately after PNG encoding.
- **Path safety**: `--highlight-dir` and `save_dir` sanitize filenames and prevent path traversal outside the requested directory.

#### Testing Strategy

1. **Rust unit tests (PDFium-free)**:
   - All 8 chunking strategies, all `size_unit` values, overlap behavior, `min_chunk_size` merging, and atomic table/figure preservation.
   - `LineSpan` offset alignment (including hyphenated wrapped lines and multi-column layouts).
   - `bbox_norm` computation and `[0.0, 1.0]` clamping.
   - Multiply-blend highlight pixel math and `crop_margin_pt` bounds clamping.
   - Validation error cases for `ChunkConfig` and `HighlightOptions`.
   - TF-IDF cosine fallback determinism and mocked HTTP `/embeddings` error propagation.
2. **Rust & Python integration tests**:
   - Parse real PDF fixtures -> chunk across strategies -> assert `highlights` cover valid pages and normalized `[0, 1]` coordinates.
   - Render yellow-highlighted PNGs -> assert valid non-empty PNG output, yellow-tinted pixels inside highlight rectangles, and untouched pixels outside.
   - Multi-page chunk highlighting and `parse_bytes()` in-memory highlight rendering.
3. **Surface parity tests**:
   - CLI `--format json` with strategy flags + `--highlight-dir` output verification.
   - PyO3 `result.chunks(...)` (legacy `max_tokens` + new kwargs + custom `embed_fn`), `result.highlight_chunk(...)`, and `pdf4rag.highlight_pdf(...)`.
   - LangChain and LlamaIndex loader metadata assertions.
   - MCP `chunk_pdf` and `highlight_chunk` tool tests.
