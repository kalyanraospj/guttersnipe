//! PyO3 bindings exposing the full parse pipeline to Python as
//! `guttersnipe.parse(...)`. Mirrors `run_orchestrator` in `main.rs`,
//! reusing the same shared helpers so the CLI and the Python binding stay
//! behaviorally identical.
//!
//! Parallelism still uses worker subprocesses (PDFium is not thread-safe);
//! see `parser::worker_exe_path` for how the worker binary is located when
//! this module runs inside a Python process instead of the `guttersnipe` CLI.

use crate::error::Error;
use crate::llm::LlmConfig;
use crate::page::DocumentBlock;
use crate::parser::{
    self, chunk_blocks, parse_pdfs_batch, resolve_output_paths_with, BatchJob, ParseOptions,
    ParseOutcome, DEFAULT_LLM_CONCURRENCY, DEFAULT_MAX_CHUNK_TOKENS, DEFAULT_RESOLUTION,
};
use pyo3::exceptions::{PyFileNotFoundError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::path::PathBuf;
use std::sync::Mutex;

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

    /// Group structured blocks into semantic RAG chunks bounded by `max_tokens` (~4 chars/token).
    #[pyo3(signature = (max_tokens=DEFAULT_MAX_CHUNK_TOKENS, overlap=0))]
    fn chunks(&self, py: Python<'_>, max_tokens: usize, overlap: usize) -> PyResult<Py<PyList>> {
        let chunks = chunk_blocks(&self.blocks_raw, max_tokens, overlap);
        let mut items = Vec::with_capacity(chunks.len());
        for c in &chunks {
            let d = PyDict::new(py);
            d.set_item("index", c.index)?;
            d.set_item("pages", c.pages)?;
            d.set_item("heading_path", &c.heading_path)?;
            d.set_item("text", &c.text)?;
            d.set_item("markdown", &c.markdown)?;
            d.set_item("approx_tokens", c.approx_tokens)?;
            d.set_item("blocks", block_slice_to_py_list(py, &c.blocks)?)?;
            items.push(d);
        }
        Ok(PyList::new(py, items)?.unbind())
    }

    /// Serialize pages, metrics, structured blocks, and RAG chunks to JSON.
    #[pyo3(signature = (max_tokens=DEFAULT_MAX_CHUNK_TOKENS, overlap=0))]
    fn to_json(&self, max_tokens: usize, overlap: usize) -> PyResult<String> {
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
            pages: &'a [(String, String)],
            blocks: &'a [DocumentBlock],
            chunks: Vec<crate::parser::DocumentChunk>,
        }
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
            pages: &self.pages_raw,
            blocks: &self.blocks_raw,
            chunks: chunk_blocks(&self.blocks_raw, max_tokens, overlap),
        };
        serde_json::to_string(&payload).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }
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

/// Parse a PDF into Markdown, matching the `guttersnipe` CLI's behavior and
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

#[pymodule]
#[pyo3(name = "_guttersnipe")]
fn guttersnipe_native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<ParseResult>()?;
    m.add_function(wrap_pyfunction!(parse, m)?)?;
    m.add_function(wrap_pyfunction!(parse_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(parse_batch, m)?)?;
    Ok(())
}
