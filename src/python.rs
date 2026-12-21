//! PyO3 bindings exposing the full parse pipeline to Python as
//! `pdf4rag.parse(...)`. Mirrors `run_orchestrator` in `main.rs`,
//! reusing the same shared helpers so the CLI and the Python binding stay
//! behaviorally identical.
//!
//! Parallelism still uses worker subprocesses (PDFium is not thread-safe);
//! see `parser::worker_exe_path` for how the worker binary is located when
//! this module runs inside a Python process instead of the `pdf4rag` CLI.

use crate::chunking::{
    chunk_document, validate_embeddings, ChunkConfig, ChunkStrategy, DocumentChunk, Embedder,
    HighlightSpan, SizeUnit, DEFAULT_CHILD_OVERLAP, DEFAULT_CHILD_SIZE, DEFAULT_COLUMN_JUMP_PT,
    DEFAULT_MAX_CHUNK_TOKENS, DEFAULT_PARENT_OVERLAP, DEFAULT_PARENT_SIZE, DEFAULT_SPATIAL_GAP_PT,
};
use crate::error::Error;
use crate::geometry::normalize_bbox;
use crate::highlight::{
    highlight_chunks as render_highlight_chunks, highlight_pdf as render_highlight_pdf,
    parse_highlight_color, save_highlighted_pages, HighlightOptions, PdfSource,
    DEFAULT_HIGHLIGHT_DPI, DEFAULT_HIGHLIGHT_PADDING_PT,
};
use crate::llm::LlmConfig;
use crate::page::DocumentBlock;
use crate::parser::{
    self, parse_pdfs_batch, resolve_output_paths_with, BatchJob, ParseOptions, ParseOutcome,
    DEFAULT_LLM_CONCURRENCY, DEFAULT_RESOLUTION,
};
use pyo3::exceptions::{PyFileNotFoundError, PyIndexError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// Result of a `parse()` call: the rendered Markdown plus the same run
/// metrics the CLI prints in its end-of-run summary. All fields are
/// read-only from Python.
#[pyclass]
pub struct ParseResult {
    /// The assembled document.
    ///
    /// A `Py<PyString>` rather than a `String`: a `#[pyo3(get)] String` field is
    /// converted to a fresh Python `str` on **every** attribute read, so
    /// `result.markdown[:500]` -- exactly what the README shows -- copied the whole
    /// document to slice 500 bytes off it, and a loop touching it copied it each
    /// time round. This hands back the same object.
    #[pyo3(get)]
    pub markdown: Py<pyo3::types::PyString>,
    pages_raw: Vec<(String, String)>,
    pages_cache: Mutex<Option<Py<PyDict>>>,
    blocks_raw: Vec<DocumentBlock>,
    blocks_cache: Mutex<Option<Py<PyList>>>,
    page_sizes_raw: Vec<(f64, f64)>,
    source: Option<PdfSource>,
    #[pyo3(get)]
    pub output_md_path: String,
    #[pyo3(get)]
    pub output_dir: String,
    #[pyo3(get)]
    pub assets_dir: String,
    #[pyo3(get)]
    pub pages_scanned: usize,
    #[pyo3(get)]
    pub local_secs: f64,
    #[pyo3(get)]
    pub fallback_secs: f64,
    #[pyo3(get)]
    pub cache_hits: usize,
    #[pyo3(get)]
    pub cache_misses: usize,
    #[pyo3(get)]
    pub failures: usize,
    #[pyo3(get)]
    pub total_image_summaries: usize,
}

#[pymethods]
impl ParseResult {
    /// Per-page Markdown, `{"<stem>_page_<n>": text}`, built lazily on first access.
    #[getter]
    fn pages(&self, py: Python<'_>) -> PyResult<Py<PyDict>> {
        let mut guard = self
            .pages_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = guard.as_ref() {
            return Ok(cached.clone_ref(py));
        }
        let dict = PyDict::new(py);
        for (page_id, text) in &self.pages_raw {
            dict.set_item(page_id, text)?;
        }
        let unbound = dict.unbind();
        *guard = Some(unbound.clone_ref(py));
        Ok(unbound)
    }

    /// Structured elements (`heading`, `paragraph`, `list_item`, `table`, `figure`, `ocr`)
    /// with `[x0, top, x1, bottom]` bounding boxes, built lazily on first access.
    #[getter]
    fn blocks(&self, py: Python<'_>) -> PyResult<Py<PyList>> {
        let mut guard = self
            .blocks_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = guard.as_ref() {
            return Ok(cached.clone_ref(py));
        }
        let list = block_slice_to_py_list(py, &self.blocks_raw)?;
        let unbound = list.unbind();
        *guard = Some(unbound.clone_ref(py));
        Ok(unbound)
    }

    /// Per-page dimensions ``[(width, height), ...]`` in PDF points, indexed by ``page - 1``.
    #[getter]
    fn page_sizes(&self, py: Python<'_>) -> PyResult<Py<PyList>> {
        let mut items = Vec::with_capacity(self.page_sizes_raw.len());
        for &(w, h) in &self.page_sizes_raw {
            items.push((w, h));
        }
        Ok(PyList::new(py, items)?.unbind())
    }

    /// Group structured blocks into configurable RAG chunks with line-accurate
    /// PDF source traceability (`highlights` carrying `page`, `bbox`, `bbox_norm`).
    ///
    /// Legacy calls `result.chunks(max_tokens=384, overlap=0)` continue to work
    /// unchanged.
    #[pyo3(signature = (
        max_tokens=None,
        overlap=0,
        *,
        strategy="structure",
        chunk_size=None,
        size_unit="tokens",
        min_chunk_size=0,
        keep_tables_atomic=true,
        keep_figures_atomic=true,
        include_heading_path=true,
        prepend_heading_path=false,
        separators=None,
        pages_per_chunk=1,
        page_overlap=0,
        spatial_gap_pt=DEFAULT_SPATIAL_GAP_PT,
        column_jump_pt=DEFAULT_COLUMN_JUMP_PT,
        parent_size=DEFAULT_PARENT_SIZE,
        parent_overlap=DEFAULT_PARENT_OVERLAP,
        child_size=DEFAULT_CHILD_SIZE,
        child_overlap=DEFAULT_CHILD_OVERLAP,
        similarity_threshold=None,
        similarity_percentile=None,
        buffer_size=1,
        lexical_fallback=false,
        embedding_base_url=None,
        embedding_api_key=None,
        embedding_model=None,
        embed_fn=None
    ))]
    #[expect(
        clippy::too_many_arguments,
        reason = "one Python keyword argument per chunking option; the signature is the API"
    )]
    fn chunks(
        &self,
        py: Python<'_>,
        max_tokens: Option<usize>,
        overlap: usize,
        strategy: &str,
        chunk_size: Option<usize>,
        size_unit: &str,
        min_chunk_size: usize,
        keep_tables_atomic: bool,
        keep_figures_atomic: bool,
        include_heading_path: bool,
        prepend_heading_path: bool,
        separators: Option<Vec<String>>,
        pages_per_chunk: usize,
        page_overlap: usize,
        spatial_gap_pt: f64,
        column_jump_pt: f64,
        parent_size: usize,
        parent_overlap: usize,
        child_size: usize,
        child_overlap: usize,
        similarity_threshold: Option<f64>,
        similarity_percentile: Option<f64>,
        buffer_size: usize,
        lexical_fallback: bool,
        embedding_base_url: Option<String>,
        embedding_api_key: Option<String>,
        embedding_model: Option<String>,
        embed_fn: Option<Bound<'_, PyAny>>,
    ) -> PyResult<Py<PyList>> {
        let cfg = build_py_chunk_config(
            max_tokens,
            overlap,
            strategy,
            chunk_size,
            size_unit,
            min_chunk_size,
            keep_tables_atomic,
            keep_figures_atomic,
            include_heading_path,
            prepend_heading_path,
            separators,
            pages_per_chunk,
            page_overlap,
            spatial_gap_pt,
            column_jump_pt,
            parent_size,
            parent_overlap,
            child_size,
            child_overlap,
            similarity_threshold,
            similarity_percentile,
            buffer_size,
            lexical_fallback,
            embedding_base_url,
            embedding_api_key,
            embedding_model,
        )?;
        let chunks = run_chunks_with_optional_py_embedder(
            py,
            &self.blocks_raw,
            &self.page_sizes_raw,
            &cfg,
            embed_fn,
        )?;
        chunks_to_py_list(py, &chunks)
    }

    /// Render yellow-highlighted page PNGs for a chunk dict, chunk index, or
    /// explicit list of highlight span dicts.
    ///
    /// Returns ``dict[int, bytes]`` mapping 1-based page number to PNG bytes.
    #[pyo3(signature = (
        chunk,
        *,
        dpi=DEFAULT_HIGHLIGHT_DPI,
        color=None,
        border_color=None,
        padding_pt=DEFAULT_HIGHLIGHT_PADDING_PT,
        merge_adjacent_lines=false,
        crop_margin_pt=None,
        save_dir=None,
        prefix=None
    ))]
    #[expect(
        clippy::too_many_arguments,
        reason = "one Python keyword argument per highlight option; the signature is the API"
    )]
    fn highlight_chunk(
        &self,
        py: Python<'_>,
        chunk: &Bound<'_, PyAny>,
        dpi: u32,
        color: Option<&Bound<'_, PyAny>>,
        border_color: Option<&Bound<'_, PyAny>>,
        padding_pt: f64,
        merge_adjacent_lines: bool,
        crop_margin_pt: Option<f64>,
        save_dir: Option<PathBuf>,
        prefix: Option<String>,
    ) -> PyResult<Py<PyDict>> {
        let source = self.source.clone().ok_or_else(|| {
            PyValueError::new_err(
                "no PDF source attached to ParseResult; use pdf4rag.highlight_pdf instead",
            )
        })?;
        let opts = build_py_highlight_options(
            dpi,
            color,
            border_color,
            padding_pt,
            merge_adjacent_lines,
            crop_margin_pt,
        )?;
        let (spans, default_prefix) = if let Ok(idx) = chunk.extract::<usize>() {
            let cfg = ChunkConfig::default();
            let chunks = chunk_document(&self.blocks_raw, &self.page_sizes_raw, &cfg, None)?;
            let selected = chunks.get(idx).ok_or_else(|| {
                PyIndexError::new_err(format!(
                    "chunk index {idx} out of range (total chunks: {})",
                    chunks.len()
                ))
            })?;
            (selected.highlights.clone(), format!("chunk_{idx}"))
        } else {
            (
                extract_spans_from_py(chunk, &self.page_sizes_raw)?,
                "highlight".to_string(),
            )
        };
        let rendered = py.detach(|| render_highlight_pdf(&source, &spans, &opts))?;
        if let Some(dir) = &save_dir {
            let pfx = prefix.as_deref().unwrap_or(&default_prefix);
            save_highlighted_pages(&rendered, dir, pfx)?;
        }
        let dict = PyDict::new(py);
        for hp in rendered {
            dict.set_item(hp.page, PyBytes::new(py, &hp.png_bytes))?;
        }
        Ok(dict.unbind())
    }

    /// Render yellow-highlighted PNGs for multiple chunks from a **single**
    /// PDFium bind and document open.
    ///
    /// Returns ``list[dict[int, bytes]]`` aligned with ``chunks``.
    #[pyo3(signature = (
        chunks,
        *,
        dpi=DEFAULT_HIGHLIGHT_DPI,
        color=None,
        border_color=None,
        padding_pt=DEFAULT_HIGHLIGHT_PADDING_PT,
        merge_adjacent_lines=false,
        crop_margin_pt=None,
        save_dir=None,
        prefix=None
    ))]
    #[expect(
        clippy::too_many_arguments,
        reason = "matches highlight_chunk() keyword arguments for consistent Python API"
    )]
    fn highlight_chunks(
        &self,
        py: Python<'_>,
        chunks: &Bound<'_, PyList>,
        dpi: u32,
        color: Option<&Bound<'_, PyAny>>,
        border_color: Option<&Bound<'_, PyAny>>,
        padding_pt: f64,
        merge_adjacent_lines: bool,
        crop_margin_pt: Option<f64>,
        save_dir: Option<PathBuf>,
        prefix: Option<String>,
    ) -> PyResult<Py<PyList>> {
        let source = self.source.clone().ok_or_else(|| {
            PyValueError::new_err(
                "no PDF source attached to ParseResult; use pdf4rag.highlight_pdf instead",
            )
        })?;
        let opts = build_py_highlight_options(
            dpi,
            color,
            border_color,
            padding_pt,
            merge_adjacent_lines,
            crop_margin_pt,
        )?;
        let default_chunks = if chunks.iter().any(|c| c.extract::<usize>().is_ok()) {
            Some(chunk_document(
                &self.blocks_raw,
                &self.page_sizes_raw,
                &ChunkConfig::default(),
                None,
            )?)
        } else {
            None
        };
        let mut span_groups: Vec<Vec<HighlightSpan>> = Vec::with_capacity(chunks.len());
        for item in chunks.iter() {
            if let Ok(idx) = item.extract::<usize>() {
                let list = default_chunks.as_ref().expect("computed above");
                let selected = list.get(idx).ok_or_else(|| {
                    PyIndexError::new_err(format!(
                        "chunk index {idx} out of range (total chunks: {})",
                        list.len()
                    ))
                })?;
                span_groups.push(selected.highlights.clone());
            } else {
                span_groups.push(extract_spans_from_py(&item, &self.page_sizes_raw)?);
            }
        }
        let refs: Vec<&[HighlightSpan]> = span_groups.iter().map(Vec::as_slice).collect();
        let batch = py.detach(|| render_highlight_chunks(&source, &refs, &opts))?;
        let mut py_dicts = Vec::with_capacity(batch.len());
        for (idx, pages) in batch.into_iter().enumerate() {
            if let Some(dir) = &save_dir {
                let base = prefix.as_deref().unwrap_or("chunk");
                save_highlighted_pages(&pages, dir, &format!("{base}_{idx}"))?;
            }
            let dict = PyDict::new(py);
            for hp in pages {
                dict.set_item(hp.page, PyBytes::new(py, &hp.png_bytes))?;
            }
            py_dicts.push(dict);
        }
        Ok(PyList::new(py, py_dicts)?.unbind())
    }

    /// Serialize pages, page sizes, metrics, structured blocks, and RAG chunks to JSON.
    #[pyo3(signature = (
        max_tokens=None,
        overlap=0,
        *,
        strategy="structure",
        chunk_size=None,
        size_unit="tokens",
        min_chunk_size=0,
        keep_tables_atomic=true,
        keep_figures_atomic=true,
        include_heading_path=true,
        prepend_heading_path=false,
        separators=None,
        pages_per_chunk=1,
        page_overlap=0,
        spatial_gap_pt=DEFAULT_SPATIAL_GAP_PT,
        column_jump_pt=DEFAULT_COLUMN_JUMP_PT,
        parent_size=DEFAULT_PARENT_SIZE,
        parent_overlap=DEFAULT_PARENT_OVERLAP,
        child_size=DEFAULT_CHILD_SIZE,
        child_overlap=DEFAULT_CHILD_OVERLAP,
        similarity_threshold=None,
        similarity_percentile=None,
        buffer_size=1,
        lexical_fallback=false,
        embedding_base_url=None,
        embedding_api_key=None,
        embedding_model=None,
        embed_fn=None
    ))]
    #[expect(
        clippy::too_many_arguments,
        reason = "matches chunks() keyword arguments for consistent Python API"
    )]
    fn to_json(
        &self,
        py: Python<'_>,
        max_tokens: Option<usize>,
        overlap: usize,
        strategy: &str,
        chunk_size: Option<usize>,
        size_unit: &str,
        min_chunk_size: usize,
        keep_tables_atomic: bool,
        keep_figures_atomic: bool,
        include_heading_path: bool,
        prepend_heading_path: bool,
        separators: Option<Vec<String>>,
        pages_per_chunk: usize,
        page_overlap: usize,
        spatial_gap_pt: f64,
        column_jump_pt: f64,
        parent_size: usize,
        parent_overlap: usize,
        child_size: usize,
        child_overlap: usize,
        similarity_threshold: Option<f64>,
        similarity_percentile: Option<f64>,
        buffer_size: usize,
        lexical_fallback: bool,
        embedding_base_url: Option<String>,
        embedding_api_key: Option<String>,
        embedding_model: Option<String>,
        embed_fn: Option<Bound<'_, PyAny>>,
    ) -> PyResult<String> {
        #[derive(serde::Serialize)]
        struct PyMetricsExport {
            pages_scanned: usize,
            local_secs: f64,
            fallback_secs: f64,
            cache_hits: usize,
            cache_misses: usize,
            failures: usize,
            total_image_summaries: usize,
        }
        #[derive(serde::Serialize)]
        struct PyJsonExport<'a> {
            total_pages: usize,
            metrics: PyMetricsExport,
            page_sizes: &'a [(f64, f64)],
            pages: &'a [(String, String)],
            blocks: &'a [DocumentBlock],
            chunks: Vec<DocumentChunk>,
        }
        let cfg = build_py_chunk_config(
            max_tokens,
            overlap,
            strategy,
            chunk_size,
            size_unit,
            min_chunk_size,
            keep_tables_atomic,
            keep_figures_atomic,
            include_heading_path,
            prepend_heading_path,
            separators,
            pages_per_chunk,
            page_overlap,
            spatial_gap_pt,
            column_jump_pt,
            parent_size,
            parent_overlap,
            child_size,
            child_overlap,
            similarity_threshold,
            similarity_percentile,
            buffer_size,
            lexical_fallback,
            embedding_base_url,
            embedding_api_key,
            embedding_model,
        )?;
        let chunks = run_chunks_with_optional_py_embedder(
            py,
            &self.blocks_raw,
            &self.page_sizes_raw,
            &cfg,
            embed_fn,
        )?;
        let payload = PyJsonExport {
            total_pages: self.pages_raw.len(),
            metrics: PyMetricsExport {
                pages_scanned: self.pages_scanned,
                local_secs: self.local_secs,
                fallback_secs: self.fallback_secs,
                cache_hits: self.cache_hits,
                cache_misses: self.cache_misses,
                failures: self.failures,
                total_image_summaries: self.total_image_summaries,
            },
            page_sizes: &self.page_sizes_raw,
            pages: &self.pages_raw,
            blocks: &self.blocks_raw,
            chunks,
        };
        serde_json::to_string(&payload).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }
}

struct PyEmbedder<'py> {
    py: Python<'py>,
    func: Bound<'py, PyAny>,
}

impl Embedder for PyEmbedder<'_> {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error> {
        let py_texts = PyList::new(self.py, texts)
            .map_err(|e| Error::Embedding(format!("build input list: {e}")))?;
        let res = self
            .func
            .call1((py_texts,))
            .map_err(|e| Error::Embedding(format!("embed_fn raised: {e}")))?;
        let vecs: Vec<Vec<f32>> = res.extract().map_err(|e| {
            Error::Embedding(format!("embed_fn must return list[list[float]]: {e}"))
        })?;
        validate_embeddings(&vecs, texts.len())?;
        Ok(vecs)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "maps flat Python kwargs into ChunkConfig"
)]
fn build_py_chunk_config(
    max_tokens: Option<usize>,
    overlap: usize,
    strategy: &str,
    chunk_size: Option<usize>,
    size_unit: &str,
    min_chunk_size: usize,
    keep_tables_atomic: bool,
    keep_figures_atomic: bool,
    include_heading_path: bool,
    prepend_heading_path: bool,
    separators: Option<Vec<String>>,
    pages_per_chunk: usize,
    page_overlap: usize,
    spatial_gap_pt: f64,
    column_jump_pt: f64,
    parent_size: usize,
    parent_overlap: usize,
    child_size: usize,
    child_overlap: usize,
    similarity_threshold: Option<f64>,
    similarity_percentile: Option<f64>,
    buffer_size: usize,
    lexical_fallback: bool,
    embedding_base_url: Option<String>,
    embedding_api_key: Option<String>,
    embedding_model: Option<String>,
) -> PyResult<ChunkConfig> {
    let parsed_strategy = ChunkStrategy::from_str(strategy)?;
    let parsed_unit = SizeUnit::from_str(size_unit)?;
    let legacy_structure = chunk_size.is_none()
        && parsed_strategy == ChunkStrategy::Structure
        && parsed_unit == SizeUnit::Tokens;
    let effective_size = chunk_size
        .or(max_tokens)
        .unwrap_or(DEFAULT_MAX_CHUNK_TOKENS);
    let mut cfg = ChunkConfig {
        strategy: parsed_strategy,
        chunk_size: effective_size,
        size_unit: parsed_unit,
        chunk_overlap: if legacy_structure { 0 } else { overlap },
        min_chunk_size,
        keep_tables_atomic,
        keep_figures_atomic,
        include_heading_path,
        prepend_heading_path,
        overlap_blocks: legacy_structure.then_some(overlap),
        pages_per_chunk,
        page_overlap,
        spatial_gap_pt,
        column_jump_pt,
        parent_size,
        parent_overlap,
        child_size,
        child_overlap,
        similarity_threshold,
        similarity_percentile,
        buffer_size,
        lexical_fallback,
        embedding_base_url,
        embedding_api_key,
        embedding_model,
        ..ChunkConfig::default()
    };
    if let Some(seps) = separators {
        if !seps.is_empty() {
            cfg.separators = seps;
        }
    }
    cfg.validate()?;
    Ok(cfg)
}

fn run_chunks_with_optional_py_embedder(
    py: Python<'_>,
    blocks: &[DocumentBlock],
    page_sizes: &[(f64, f64)],
    cfg: &ChunkConfig,
    embed_fn: Option<Bound<'_, PyAny>>,
) -> PyResult<Vec<DocumentChunk>> {
    if let Some(func) = embed_fn {
        if !func.is_callable() {
            return Err(PyValueError::new_err("embed_fn must be callable"));
        }
        let emb = PyEmbedder { py, func };
        Ok(chunk_document(blocks, page_sizes, cfg, Some(&emb))?)
    } else {
        Ok(py.detach(|| chunk_document(blocks, page_sizes, cfg, None))?)
    }
}

fn chunks_to_py_list(py: Python<'_>, chunks: &[DocumentChunk]) -> PyResult<Py<PyList>> {
    let mut items = Vec::with_capacity(chunks.len());
    for c in chunks {
        let d = PyDict::new(py);
        d.set_item("index", c.index)?;
        d.set_item("id", &c.id)?;
        d.set_item("strategy", &c.strategy)?;
        if let Some(role) = &c.role {
            d.set_item("role", role)?;
        }
        if let Some(parent_id) = &c.parent_id {
            d.set_item("parent_id", parent_id)?;
        }
        if !c.child_ids.is_empty() {
            d.set_item("child_ids", &c.child_ids)?;
        }
        d.set_item("pages", c.pages)?;
        d.set_item("heading_path", &c.heading_path)?;
        d.set_item("text", &c.text)?;
        d.set_item("markdown", &c.markdown)?;
        d.set_item("approx_tokens", c.approx_tokens)?;
        d.set_item("blocks", block_slice_to_py_list(py, &c.blocks)?)?;
        let mut h_items = Vec::with_capacity(c.highlights.len());
        for h in &c.highlights {
            let hd = PyDict::new(py);
            hd.set_item("page", h.page)?;
            hd.set_item("bbox", h.bbox.to_vec())?;
            hd.set_item("bbox_norm", h.bbox_norm.to_vec())?;
            hd.set_item("block_index", h.block_index)?;
            hd.set_item("kind", &h.kind)?;
            h_items.push(hd);
        }
        d.set_item("highlights", PyList::new(py, h_items)?)?;
        items.push(d);
    }
    Ok(PyList::new(py, items)?.unbind())
}

fn parse_py_color(obj: &Bound<'_, PyAny>) -> PyResult<[u8; 4]> {
    if let Ok(s) = obj.extract::<String>() {
        return Ok(parse_highlight_color(&s)?);
    }
    if let Ok(seq) = obj.extract::<Vec<u8>>() {
        return match *seq.as_slice() {
            [r, g, b] => Ok([r, g, b, 96]),
            [r, g, b, a] => Ok([r, g, b, a]),
            _ => Err(PyValueError::new_err(
                "color sequence must have length 3 (R,G,B) or 4 (R,G,B,A)",
            )),
        };
    }
    Err(PyValueError::new_err(
        "color must be a hex/CSV string or a 3/4-element sequence of 0..=255 ints",
    ))
}

fn build_py_highlight_options(
    dpi: u32,
    color: Option<&Bound<'_, PyAny>>,
    border_color: Option<&Bound<'_, PyAny>>,
    padding_pt: f64,
    merge_adjacent_lines: bool,
    crop_margin_pt: Option<f64>,
) -> PyResult<HighlightOptions> {
    let mut opts = HighlightOptions {
        dpi,
        padding_pt,
        merge_adjacent_lines,
        crop_margin_pt,
        ..HighlightOptions::default()
    };
    if let Some(c) = color {
        opts.color = parse_py_color(c)?;
    }
    if let Some(bc) = border_color {
        opts.border_color = Some(parse_py_color(bc)?);
    }
    opts.validate()?;
    Ok(opts)
}

fn extract_spans_from_py(
    obj: &Bound<'_, PyAny>,
    page_sizes: &[(f64, f64)],
) -> PyResult<Vec<HighlightSpan>> {
    let list_any = if let Ok(dict) = obj.cast::<PyDict>() {
        if let Some(hs) = dict.get_item("highlights")? {
            hs
        } else if let Some(blks) = dict.get_item("blocks")? {
            blks
        } else {
            return Err(PyValueError::new_err(
                "chunk dict must contain a 'highlights' or 'blocks' list",
            ));
        }
    } else {
        obj.clone()
    };
    let list = list_any.cast::<PyList>().map_err(|_| {
        PyValueError::new_err("highlights must be a chunk dict, chunk index, or list of span dicts")
    })?;
    let mut out = Vec::with_capacity(list.len());
    for item in list.iter() {
        let d = item
            .cast::<PyDict>()
            .map_err(|_| PyValueError::new_err("each highlight span must be a dict"))?;
        let page: usize = d
            .get_item("page")?
            .ok_or_else(|| PyValueError::new_err("highlight span missing 'page'"))?
            .extract()?;
        let bbox_vec: Vec<f64> = d
            .get_item("bbox")?
            .ok_or_else(|| PyValueError::new_err("highlight span missing 'bbox'"))?
            .extract()?;
        if bbox_vec.len() != 4 {
            return Err(PyValueError::new_err(
                "highlight span 'bbox' must have 4 floats [x0, top, x1, bottom]",
            ));
        }
        let bbox = [bbox_vec[0], bbox_vec[1], bbox_vec[2], bbox_vec[3]];
        let bbox_norm = if let Some(bn) = d.get_item("bbox_norm")? {
            let v: Vec<f64> = bn.extract()?;
            if v.len() == 4 {
                [v[0], v[1], v[2], v[3]]
            } else {
                let (pw, ph) = if page > 0 {
                    page_sizes.get(page - 1).copied().unwrap_or((0.0, 0.0))
                } else {
                    (0.0, 0.0)
                };
                normalize_bbox(bbox, pw, ph)
            }
        } else {
            let (pw, ph) = if page > 0 {
                page_sizes.get(page - 1).copied().unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            };
            normalize_bbox(bbox, pw, ph)
        };
        let block_index: usize = d.get_item("block_index")?.map_or(Ok(0), |v| v.extract())?;
        let kind: String = d
            .get_item("kind")?
            .map_or(Ok(String::new()), |v| v.extract())?;
        out.push(HighlightSpan {
            page,
            bbox,
            bbox_norm,
            block_index,
            kind,
        });
    }
    Ok(out)
}

fn block_to_py_dict<'py>(py: Python<'py>, b: &DocumentBlock) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("page", b.page)?;
    d.set_item("kind", &b.kind)?;
    d.set_item("bbox", b.bbox.to_vec())?;
    d.set_item("text", &b.text)?;
    d.set_item("markdown", &b.markdown)?;
    if let Some(level) = b.level {
        d.set_item("level", level)?;
    }
    if let Some(ordered) = b.ordered {
        d.set_item("ordered", ordered)?;
    }
    if let Some(tbl) = &b.table {
        let td = PyDict::new(py);
        td.set_item("num_rows", tbl.num_rows)?;
        td.set_item("num_cols", tbl.num_cols)?;
        td.set_item("rows", &tbl.rows)?;
        let mut cell_dicts = Vec::with_capacity(tbl.cells.len());
        for c in &tbl.cells {
            let cd = PyDict::new(py);
            cd.set_item("row", c.row)?;
            cd.set_item("col", c.col)?;
            cd.set_item("rowspan", c.rowspan)?;
            cd.set_item("colspan", c.colspan)?;
            cd.set_item("text", &c.text)?;
            cell_dicts.push(cd);
        }
        td.set_item("cells", PyList::new(py, cell_dicts)?)?;
        td.set_item("has_spans", tbl.has_spans)?;
        td.set_item("html", &tbl.html)?;
        d.set_item("table", td)?;
    }
    if let Some(image_path) = &b.image_path {
        d.set_item("image_path", image_path)?;
    }
    if !b.lines.is_empty() {
        let mut line_dicts = Vec::with_capacity(b.lines.len());
        for ls in &b.lines {
            let ld = PyDict::new(py);
            ld.set_item("bbox", ls.bbox.to_vec())?;
            ld.set_item("char_start", ls.char_start)?;
            ld.set_item("char_end", ls.char_end)?;
            line_dicts.push(ld);
        }
        d.set_item("lines", PyList::new(py, line_dicts)?)?;
    }
    Ok(d)
}

fn block_slice_to_py_list<'py>(
    py: Python<'py>,
    blocks: &[DocumentBlock],
) -> PyResult<Bound<'py, PyList>> {
    let mut items = Vec::with_capacity(blocks.len());
    for b in blocks {
        items.push(block_to_py_dict(py, b)?);
    }
    PyList::new(py, items)
}

fn build_py_result(
    py: Python<'_>,
    outcome: ParseOutcome,
    output_md_path: &std::path::Path,
    output_dir: &std::path::Path,
    assets_dir: &std::path::Path,
) -> ParseResult {
    let markdown = pyo3::types::PyString::new(py, &outcome.markdown).unbind();
    let metrics = outcome.metrics;
    ParseResult {
        markdown,
        pages_raw: outcome.pages,
        pages_cache: Mutex::new(None),
        blocks_raw: outcome.blocks,
        blocks_cache: Mutex::new(None),
        page_sizes_raw: outcome.page_sizes,
        source: outcome.source,
        output_md_path: output_md_path.display().to_string(),
        output_dir: output_dir.display().to_string(),
        assets_dir: assets_dir.display().to_string(),
        pages_scanned: metrics.pages_scanned,
        local_secs: metrics.local_secs,
        fallback_secs: metrics.fallback_secs,
        cache_hits: metrics.cache_hits,
        cache_misses: metrics.cache_misses,
        failures: metrics.failures,
        total_image_summaries: metrics.total_image_summaries,
    }
}

/// Parse a PDF into Markdown, matching the `pdf4rag` CLI's behavior and
/// defaults (`-i/-o/-w/-r/-m/-k`, `--base-url`, `--output-dir`,
/// `--no-image-summary`, `--plain`).
#[pyfunction]
#[pyo3(signature = (input, output=None, output_dir=None, workers=None, resolution=None, model=None, api_key=None, image_summary=true, llm_concurrency=None, base_url=None, plain=false, write_files=true, include_blocks=true))]
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per Python keyword argument; the signature is the API"
)]
fn parse(
    py: Python<'_>,
    input: PathBuf,
    output: Option<PathBuf>,
    output_dir: Option<PathBuf>,
    workers: Option<usize>,
    resolution: Option<u32>,
    model: Option<String>,
    api_key: Option<String>,
    image_summary: bool,
    llm_concurrency: Option<usize>,
    base_url: Option<String>,
    plain: bool,
    write_files: bool,
    include_blocks: bool,
) -> PyResult<ParseResult> {
    let (input_path, output_dir, assets_dir, output_md_path) = resolve_output_paths_with(
        &input,
        output.as_deref(),
        output_dir.as_deref(),
        write_files && !plain,
    )?;

    let resolution = resolution.unwrap_or(DEFAULT_RESOLUTION);
    let num_workers = workers.unwrap_or_else(num_cpus::get).max(1);
    let llm_concurrency = llm_concurrency.unwrap_or(DEFAULT_LLM_CONCURRENCY);

    // Release the GIL for the parse itself: it can run for a long time and
    // spawns/polls worker subprocesses, so other Python threads shouldn't be
    // blocked on it.
    let outcome = py.detach(|| {
        let opts = ParseOptions {
            resolution,
            llm: LlmConfig::resolve(base_url, api_key, model),
            num_workers,
            image_summary,
            llm_concurrency,
            plain,
            write_files,
            include_blocks,
        };
        parser::parse_pdf(&input_path, &output_md_path, &assets_dir, &opts)
    })?;

    Ok(build_py_result(
        py,
        outcome,
        &output_md_path,
        &output_dir,
        &assets_dir,
    ))
}

/// Parse an in-memory PDF byte buffer into Markdown, structured blocks, and RAG chunks.
#[pyfunction]
#[pyo3(signature = (data, name="document.pdf", output=None, output_dir=None, workers=None, resolution=None, model=None, api_key=None, image_summary=true, llm_concurrency=None, base_url=None, plain=false, write_files=false, include_blocks=true))]
#[expect(
    clippy::too_many_arguments,
    reason = "matches parse() keyword arguments for consistent Python API"
)]
fn parse_bytes(
    py: Python<'_>,
    data: Vec<u8>,
    name: &str,
    output: Option<PathBuf>,
    output_dir: Option<PathBuf>,
    workers: Option<usize>,
    resolution: Option<u32>,
    model: Option<String>,
    api_key: Option<String>,
    image_summary: bool,
    llm_concurrency: Option<usize>,
    base_url: Option<String>,
    plain: bool,
    write_files: bool,
    include_blocks: bool,
) -> PyResult<ParseResult> {
    let resolution = resolution.unwrap_or(DEFAULT_RESOLUTION);
    let num_workers = workers.unwrap_or_else(num_cpus::get).max(1);
    let llm_concurrency = llm_concurrency.unwrap_or(DEFAULT_LLM_CONCURRENCY);

    let stem = PathBuf::from(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document")
        .to_string();
    let out_dir = output_dir.unwrap_or_else(|| PathBuf::from("."));
    let assets_dir = out_dir.join("extracted_assets");
    let output_md_path = output.unwrap_or_else(|| out_dir.join(format!("{stem}.md")));

    let outcome = py.detach(|| {
        let opts = ParseOptions {
            resolution,
            llm: LlmConfig::resolve(base_url, api_key, model),
            num_workers,
            image_summary,
            llm_concurrency,
            plain,
            write_files,
            include_blocks,
        };
        parser::parse_pdf_bytes(&data, name, &output_md_path, &assets_dir, &opts)
    })?;

    Ok(build_py_result(
        py,
        outcome,
        &output_md_path,
        &out_dir,
        &assets_dir,
    ))
}

/// Parse multiple PDFs in one batch, reusing a single PDFium binding (when
/// `workers=1`) or a single persistent worker subprocess pool (when `workers>1`).
#[pyfunction]
#[pyo3(signature = (inputs, output_dir=None, workers=None, resolution=None, model=None, api_key=None, image_summary=true, llm_concurrency=None, base_url=None, plain=false, write_files=true, include_blocks=true))]
#[expect(
    clippy::too_many_arguments,
    reason = "matches parse() keyword arguments for consistent Python API"
)]
fn parse_batch(
    py: Python<'_>,
    inputs: Vec<PathBuf>,
    output_dir: Option<PathBuf>,
    workers: Option<usize>,
    resolution: Option<u32>,
    model: Option<String>,
    api_key: Option<String>,
    image_summary: bool,
    llm_concurrency: Option<usize>,
    base_url: Option<String>,
    plain: bool,
    write_files: bool,
    include_blocks: bool,
) -> PyResult<Vec<ParseResult>> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let resolution = resolution.unwrap_or(DEFAULT_RESOLUTION);
    let num_workers = workers.unwrap_or_else(num_cpus::get).max(1);
    let llm_concurrency = llm_concurrency.unwrap_or(DEFAULT_LLM_CONCURRENCY);

    // Validate every input before creating any output directories so a bad path
    // later in the batch does not leave partial empty directories behind.
    let mut resolved = Vec::with_capacity(inputs.len());
    for (idx, inp) in inputs.iter().enumerate() {
        let per_doc_out_dir = output_dir.as_ref().map(|d| {
            let stem = inp.file_stem().and_then(|s| s.to_str()).unwrap_or("doc");
            d.join(format!("{idx}_{stem}"))
        });
        resolved.push(resolve_output_paths_with(
            inp,
            None,
            per_doc_out_dir.as_deref(),
            false,
        )?);
    }
    if write_files && !plain {
        for (_, out_dir, assets_dir, _) in &resolved {
            std::fs::create_dir_all(out_dir)
                .map_err(crate::Error::io("cannot create output directory", out_dir))?;
            std::fs::create_dir_all(assets_dir).map_err(crate::Error::io(
                "cannot create assets directory",
                assets_dir,
            ))?;
        }
    }

    let outcomes = py.detach(|| {
        let opts = ParseOptions {
            resolution,
            llm: LlmConfig::resolve(base_url, api_key, model),
            num_workers,
            image_summary,
            llm_concurrency,
            plain,
            write_files,
            include_blocks,
        };
        let jobs: Vec<BatchJob<'_>> = resolved
            .iter()
            .map(|(pdf_path, _, assets_dir, md_path)| BatchJob {
                pdf_path,
                output_md_path: md_path,
                assets_dir,
            })
            .collect();
        parse_pdfs_batch(&jobs, &opts)
    });

    let mut out = Vec::with_capacity(outcomes.len());
    for (outcome_res, (_, out_dir, assets_dir, md_path)) in outcomes.into_iter().zip(resolved) {
        let outcome = outcome_res?;
        out.push(build_py_result(
            py,
            outcome,
            &md_path,
            &out_dir,
            &assets_dir,
        ));
    }
    Ok(out)
}

/// `err` and every error in its `source()` chain, joined by `": "` — what
/// `anyhow` prints for `{:#}`, for the places that only get one string.
fn chain_message(err: &dyn std::error::Error) -> String {
    let mut msg = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        msg.push_str(": ");
        msg.push_str(&cause.to_string());
        source = cause.source();
    }
    msg
}

/// The Python exception for each [`Error`]: the builtin a Python caller would
/// expect where one fits, `RuntimeError` otherwise. The message carries the whole
/// cause chain, since Python sees only this one string.
impl From<Error> for PyErr {
    fn from(err: Error) -> Self {
        let msg = chain_message(&err);
        match &err {
            Error::Input { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
                PyFileNotFoundError::new_err(msg)
            }
            Error::InvalidOption(_) | Error::NotAFile(_) => PyValueError::new_err(msg),
            _ => PyRuntimeError::new_err(msg),
        }
    }
}

/// Render yellow-highlighted PNG pages for a PDF file path or raw bytes.
///
/// ``highlights`` may be a chunk dict (from ``result.chunks()``) or a list of
/// span dicts containing ``page`` (1-based) and ``bbox`` (top-down PDF points).
#[pyfunction]
#[pyo3(signature = (
    source,
    highlights,
    *,
    dpi=DEFAULT_HIGHLIGHT_DPI,
    color=None,
    border_color=None,
    padding_pt=DEFAULT_HIGHLIGHT_PADDING_PT,
    merge_adjacent_lines=false,
    crop_margin_pt=None,
    save_dir=None,
    prefix=None
))]
#[expect(
    clippy::too_many_arguments,
    reason = "matches highlight_chunk() keyword arguments for consistent Python API"
)]
fn highlight_pdf(
    py: Python<'_>,
    source: &Bound<'_, PyAny>,
    highlights: &Bound<'_, PyAny>,
    dpi: u32,
    color: Option<&Bound<'_, PyAny>>,
    border_color: Option<&Bound<'_, PyAny>>,
    padding_pt: f64,
    merge_adjacent_lines: bool,
    crop_margin_pt: Option<f64>,
    save_dir: Option<PathBuf>,
    prefix: Option<String>,
) -> PyResult<Py<PyDict>> {
    let pdf_source = if let Ok(bytes) = source.extract::<Vec<u8>>() {
        PdfSource::Bytes(Arc::from(bytes))
    } else if let Ok(path) = source.extract::<PathBuf>() {
        PdfSource::Path(path)
    } else {
        return Err(PyValueError::new_err(
            "source must be a PDF file path (str/PathLike) or raw PDF bytes",
        ));
    };
    let opts = build_py_highlight_options(
        dpi,
        color,
        border_color,
        padding_pt,
        merge_adjacent_lines,
        crop_margin_pt,
    )?;
    let spans = extract_spans_from_py(highlights, &[])?;
    let rendered = py.detach(|| render_highlight_pdf(&pdf_source, &spans, &opts))?;
    if let Some(dir) = &save_dir {
        let pfx = prefix.as_deref().unwrap_or("highlight");
        save_highlighted_pages(&rendered, dir, pfx)?;
    }
    let dict = PyDict::new(py);
    for hp in rendered {
        dict.set_item(hp.page, PyBytes::new(py, &hp.png_bytes))?;
    }
    Ok(dict.unbind())
}

#[pymodule]
#[pyo3(name = "_pdf4rag")]
fn pdf4rag_native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<ParseResult>()?;
    m.add_function(wrap_pyfunction!(parse, m)?)?;
    m.add_function(wrap_pyfunction!(parse_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(parse_batch, m)?)?;
    m.add_function(wrap_pyfunction!(highlight_pdf, m)?)?;
    Ok(())
}
