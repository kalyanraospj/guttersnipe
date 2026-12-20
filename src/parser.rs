//! Document orchestration, ported from `parse_pdf` + the range/page workers in
//! pdf_parser.py. Parallelism uses **worker subprocesses** (not threads) because
//! PDFium is not thread-safe: each worker process binds its own PDFium instance
//! and parses one contiguous page range opened once — the same O(pages) design
//! as the Python `process_page_range_worker` under `ProcessPoolExecutor`.
//!
//! The orchestrator (`parse_pdf`) plans chunks (`geometry::plan_chunks`), spawns
//! `self --worker` children (or runs in-process when `num_workers <= 1`),
//! collects per-page JSON results, stitches them with `\n\n---\n\n`, and writes
//! the Markdown with `<!-- PAGE_ID: {stem}_page_{n} -->` markers.

use crate::error::Error;
use crate::geometry::plan_chunks;
use crate::llm::{call_vision_fallback, BBoxNorm, LlmConfig};
use crate::page::{
    is_scanned_candidate, parse_page_local, DocumentBlock, PageOptions, PageResult, PendingSummary,
};
use anyhow::{Context, Result};
use image::DynamicImage;
use pdfium_render::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

/// Default render resolution for figure crops, in DPI. The CLI's `-r`, the
/// Python `resolution=` and [`ParseOptions::default`] all start here.
pub const DEFAULT_RESOLUTION: u32 = 300;

/// Default document-wide budget of LLM requests in flight.
pub const DEFAULT_LLM_CONCURRENCY: usize = 8;

/// Default approximate token budget per semantic chunk (~4 chars/token).
pub const DEFAULT_MAX_CHUNK_TOKENS: usize = 384;

/// Options for a full-document parse.
///
/// Build one with struct-update syntax over [`Default`], so a field added later
/// is not a breaking change:
///
/// ```
/// let opts = guttersnipe::ParseOptions { resolution: 150, ..Default::default() };
/// assert!(opts.validate().is_ok());
/// ```
#[derive(Debug, Clone)]
pub struct ParseOptions {
    /// Render resolution in DPI, for figure crops and for page images sent to OCR.
    pub resolution: u32,
    /// LLM endpoint for the OCR fallback and figure summaries. `None` parses
    /// locally only; see [`LlmConfig::resolve`].
    pub llm: Option<LlmConfig>,
    /// Worker subprocesses run at once. A document too small to split is parsed in-process.
    pub num_workers: usize,
    /// Whether to summarize extracted figures/images via the LLM. When false,
    /// figures are still cropped and saved, but no summarization call is made.
    pub image_summary: bool,
    /// Total LLM requests allowed in flight across the whole document. The
    /// budget is split between concurrently running worker subprocesses.
    pub llm_concurrency: usize,
    /// Emit document content only (skip page markers and figure crops).
    pub plain: bool,
    /// Write output Markdown file and prepare output directories on disk.
    /// Set to `false` for in-memory Python extraction (`result.markdown`).
    pub write_files: bool,
    /// Collect structured [`DocumentBlock`] metadata (for JSON output, `blocks`, and RAG chunking).
    pub include_blocks: bool,
}

/// The same defaults the CLI and the Python binding apply.
///
/// Having one authoritative source matters twice: the three call sites used to
/// each spell them out, and without `Default` every new field is a breaking
/// change for library callers, who can now write
/// `ParseOptions { resolution: 150, ..Default::default() }`.
impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            resolution: DEFAULT_RESOLUTION,
            llm: None,
            num_workers: num_cpus::get().max(1),
            image_summary: true,
            llm_concurrency: DEFAULT_LLM_CONCURRENCY,
            plain: false,
            write_files: true,
            include_blocks: true,
        }
    }
}

impl ParseOptions {
    /// Reject values that would otherwise produce nonsense downstream rather than
    /// an error. [`parse_pdf`] calls this first, so the CLI and the Python binding
    /// share one check.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidOption`] when `resolution` or `llm_concurrency` is zero.
    pub fn validate(&self) -> Result<(), Error> {
        if self.resolution == 0 {
            return Err(Error::InvalidOption(
                "resolution must be at least 1 DPI".to_string(),
            ));
        }
        if self.llm_concurrency == 0 {
            return Err(Error::InvalidOption(
                "llm_concurrency must be at least 1".to_string(),
            ));
        }
        Ok(())
    }
}

/// Canonicalize `input`, validate it's a file, and compute the standard
/// output layout: `<input_dir>/<stem>/` (or `output_dir` when given), its
/// `extracted_assets/` subdir, and the final Markdown path
/// (`<output_dir>/<stem>.md` unless `output` is given). Creates `output_dir`
/// and `assets_dir`. Shared by the CLI orchestrator (`main.rs`) and the PyO3
/// `parse()` entry point (`python.rs`) so both stay identical in behavior.
///
/// `output_dir` moves the Markdown *and* the assets together on purpose: figure
/// links are written as the relative path `extracted_assets/<file>`, so they only
/// resolve while the two sit side by side. `output` still overrides just the
/// Markdown path, for callers that accept that and want an exact filename.
///
/// Returns `(input_path, output_dir, assets_dir, output_md_path)`.
///
/// # Errors
///
/// [`Error::Input`] when `input` cannot be resolved (the source says why: absent,
/// unreadable, ...), [`Error::NotAFile`] when it is not a regular file, and
/// [`Error::Io`] when an output directory cannot be created.
pub fn resolve_output_paths(
    input: &Path,
    output: Option<&Path>,
    output_dir: Option<&Path>,
) -> Result<(PathBuf, PathBuf, PathBuf, PathBuf), Error> {
    resolve_output_paths_with(input, output, output_dir, true)
}

/// Resolve input/output paths, optionally deferring directory creation when
/// `create_dirs` is `false` (in-memory parses).
pub fn resolve_output_paths_with(
    input: &Path,
    output: Option<&Path>,
    output_dir: Option<&Path>,
    create_dirs: bool,
) -> Result<(PathBuf, PathBuf, PathBuf, PathBuf), Error> {
    // The cause is kept: permission denied used to be reported as "does not exist".
    let input_path = std::fs::canonicalize(input).map_err(|source| Error::Input {
        path: input.to_path_buf(),
        source,
    })?;
    if !input_path.is_file() {
        return Err(Error::NotAFile(input_path));
    }
    let stem = doc_stem(&input_path);
    let output_dir = match output_dir {
        Some(d) => d.to_path_buf(),
        None => input_path.parent().unwrap_or(Path::new(".")).join(stem),
    };
    let assets_dir = output_dir.join("extracted_assets");
    if create_dirs {
        std::fs::create_dir_all(&output_dir)
            .map_err(Error::io("cannot create output directory", &output_dir))?;
        std::fs::create_dir_all(&assets_dir)
            .map_err(Error::io("cannot create assets directory", &assets_dir))?;
    }
    let output_md_path = match output {
        Some(o) => o.to_path_buf(),
        None => output_dir.join(format!("{stem}.md")),
    };
    Ok((input_path, output_dir, assets_dir, output_md_path))
}

/// The document's name as it appears in output paths and page ids: the file stem,
/// or `doc` when it has none or it is not UTF-8.
fn doc_stem(pdf_path: &Path) -> &str {
    pdf_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("doc")
}

/// A network-bound job handed from the PDFium producer thread to an LLM worker.
enum Job {
    /// Summarize one already-cropped figure. `key` is sha256 of `bytes`.
    Figure {
        key: String,
        bytes: Vec<u8>,
        mime: &'static str,
    },
    /// OCR a whole page whose local parse looked scanned.
    Fallback {
        /// Index of the page's draft, where the outcome is applied.
        draft_idx: usize,
        page_num: usize,
        page_img: DynamicImage,
        page_w: f64,
        page_h: f64,
    },
}

/// How one page's OCR fallback ended. Two failure kinds, because they read
/// differently next to a local parse: the page could not be prepared at all, or
/// the model was asked and did not deliver.
#[derive(Debug)]
enum FallbackOutcome {
    /// The model transcribed the page: its Markdown, and the figures it summarized.
    Transcribed(String, usize),
    /// The model was asked and failed: transport, API error, or an unusable answer.
    LlmFailed(String),
    /// The page could not be rendered or encoded for the model.
    PrepFailed(String),
}

/// A finished job, applied back onto the drafts by key — never positionally, so
/// completion order cannot affect the output.
enum Done {
    Figure {
        key: String,
        text: String,
    },
    Fallback {
        draft_idx: usize,
        outcome: FallbackOutcome,
        secs: f64,
    },
}

/// A page result that is complete except for in-flight network work.
struct Draft {
    result: PageResult,
    /// Local markdown, still holding `\x00SUMMARY_..\x00` placeholder tokens.
    markdown: String,
    /// Token -> replacement text, for tokens already resolved.
    tokens: HashMap<String, String>,
    /// A page OCR job was dispatched (or immediately failed) for this page.
    awaiting_fallback: bool,
    /// Local-parse error to report if the OCR fallback also fails.
    fallback_fatal: Option<String>,
    /// The OCR outcome once it lands, with its request seconds.
    fallback: Option<(FallbackOutcome, f64)>,
    /// Whether this run requested structured blocks on OCR replacement.
    include_blocks: bool,
}

impl Draft {
    fn new(result: PageResult, markdown: String) -> Self {
        Draft {
            result,
            markdown,
            tokens: HashMap::new(),
            awaiting_fallback: false,
            fallback_fatal: None,
            fallback: None,
            include_blocks: false,
        }
    }
}

/// Process a contiguous, inclusive 1-based page range from a SINGLE PDFium open.
/// Returns per-page results in page order. This is the unit a worker subprocess
/// runs (and also the in-process sequential unit). Never panics on a single bad
/// page — that page becomes a failure result.
///
/// PDFium is not thread-safe, so this thread makes every PDFium call and acts as
/// a **producer**: it parses pages, resolves figure summaries straight from the
/// disk cache, and hands the network-bound remainder (uncached figure summaries,
/// scanned-page OCR) to `llm_concurrency` scoped threads over a bounded channel.
/// Local parsing therefore overlaps LLM latency rather than stalling on it,
/// and channel backpressure caps how much pending work is live at once.
///
/// `opts.llm_concurrency` is this call's own request budget: a worker
/// subprocess passes its share of the document-wide budget, not the total.
/// `opts.num_workers` is not consulted.
pub fn process_page_range(
    pdf_path: &Path,
    start: usize,
    end: usize,
    assets_dir: &Path,
    opts: &ParseOptions,
) -> Vec<PageResult> {
    let bindings = match Pdfium::bind_to_library(crate::pdfium_lib_path()) {
        Ok(b) => b,
        Err(e) => {
            return (start..=end)
                .map(|p| PageResult::failure(p, format!("bind libpdfium: {e:?}")))
                .collect()
        }
    };
    let pdfium = Pdfium::new(bindings);
    let doc = match pdfium.load_pdf_from_file(pdf_path, None) {
        Ok(d) => d,
        Err(e) => {
            return (start..=end)
                .map(|p| PageResult::failure(p, format!("open pdf: {e:?}")))
                .collect()
        }
    };
    process_loaded_range(&doc, pdf_path, start, end, assets_dir, opts)
}

fn process_loaded_range(
    doc: &PdfDocument<'_>,
    pdf_path: &Path,
    start: usize,
    end: usize,
    assets_dir: &Path,
    opts: &ParseOptions,
) -> Vec<PageResult> {
    let llm = opts.llm.as_ref();
    let pages = doc.pages();
    let total = pages.len() as usize;
    // Asked once per document, not per page: see `PageOptions::has_form_data`.
    let has_form_data = doc.form().is_some();

    let stem = doc_stem(pdf_path);

    // ponytail: a queued Fallback job owns a full-page RGBA render (~33 MB at
    // 300 DPI), so peak extra memory is ~2 x concurrency x that (~0.5 GB at 8).
    // It scales with resolution^2 — drop the channel capacity, or PNG-encode on
    // the producer, if that bites above -r 400.
    let concurrency = opts.llm_concurrency.max(1);
    let (done_tx, done_rx) = mpsc::channel::<Done>();

    let mut drafts: Vec<Draft> = Vec::with_capacity(end.saturating_sub(start) + 1);
    // sha256 -> every (draft index, token) waiting on that summary. Only this
    // thread touches it, so the memo needs no lock: a figure repeated across
    // pages costs one call, fanned out to all its tokens after the join.
    let mut fanout: HashMap<String, Vec<(usize, String)>> = HashMap::new();

    std::thread::scope(|scope| {
        let (job_tx, job_rx) = mpsc::sync_channel::<Job>(concurrency);
        // The workers hold the only handles to the receiver. Were it owned out
        // here, workers that all died would leave `send` below blocked on a full
        // queue forever -- and the parent process waits on this one with no
        // timeout. With it gone, `send` fails and the parse finishes.
        let job_rx = Arc::new(Mutex::new(job_rx));
        // Workers exist only to make network calls; without an LLM there are none,
        // and nothing below sends a job either.
        if let Some(llm) = llm {
            for _ in 0..concurrency {
                let job_rx = Arc::clone(&job_rx);
                let done_tx = done_tx.clone();
                scope.spawn(move || loop {
                    // Hold the lock only to take a job, never across the call.
                    let next = job_rx
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .recv();
                    let Ok(job) = next else { return };
                    if done_tx
                        .send(run_job(job, llm, assets_dir, opts.image_summary))
                        .is_err()
                    {
                        return;
                    }
                });
            }
        }
        drop(job_rx);
        // The workers hold clones; this original must go or the drain below hangs.
        drop(done_tx);

        let page_opts = PageOptions {
            resolution: opts.resolution,
            assets_dir,
            pdf_stem: stem,
            has_form_data,
            plain: opts.plain,
            include_blocks: opts.include_blocks,
            write_files: opts.write_files,
        };

        for page_num in start..=end {
            let draft_idx = drafts.len();
            if page_num < 1 || page_num > total {
                drafts.push(Draft::new(
                    PageResult::failure(
                        page_num,
                        format!("Page number {page_num} exceeds actual document range."),
                    ),
                    String::new(),
                ));
                continue;
            }
            // PDFium indexes pages as u16; say so instead of wrapping silently.
            let Ok(page_index) = u16::try_from(page_num - 1) else {
                drafts.push(Draft::new(
                    PageResult::failure(
                        page_num,
                        format!("Page {page_num} exceeds PDFium's 65535-page addressing limit."),
                    ),
                    String::new(),
                ));
                continue;
            };
            // The timer starts BEFORE `pages.get`, which is `FPDF_LoadPage` and
            // parses the page's content stream -- real per-page work that used to
            // sit outside the metric. Measured on the 1508-page corpus doc D
            // (a regulatory summary-tables volume): the worker
            // took 9.37s of wall clock while `local_secs` reported 4.3s, so the
            // reported 2.8 ms/page was under half the true cost, and that is the
            // number the benchmark's CPU-speedup column is built on.
            //
            // `FPDF_ClosePage` (the `page` drop at the end of this iteration) is
            // still outside it: `page` is needed by the OCR-fallback branches
            // below, so it cannot be dropped before the measurement is recorded.
            let t_local = Instant::now();
            let page = match pages.get(page_index) {
                Ok(p) => p,
                Err(e) => {
                    drafts.push(Draft::new(
                        PageResult::failure(page_num, format!("get page: {e:?}")),
                        String::new(),
                    ));
                    continue;
                }
            };

            let local = parse_page_local(&page, page_num, &page_opts);
            let mut result = PageResult {
                page_num,
                elapsed_local: t_local.elapsed().as_secs_f64(),
                ..PageResult::default()
            };

            let mut local = match local {
                Ok(l) => l,
                Err(e) => {
                    // Local engine exception -> LLM page fallback if one is configured.
                    if llm.is_none() {
                        result.error = Some(format!(
                            "Local engine exception: {e} (Configure an LLM (--base-url/-k/-m or LLM_BASE_URL/LLM_API_KEY/LLM_MODEL) to activate automated recovery)."
                        ));
                        drafts.push(Draft::new(result, String::new()));
                        continue;
                    }
                    let (page_w, page_h) = (page.width().value as f64, page.height().value as f64);
                    match render_page_image(&page, opts.resolution) {
                        Ok(page_img) => {
                            result.used_fallback = true;
                            let mut draft = Draft::new(result, String::new());
                            draft.awaiting_fallback = true;
                            draft.fallback_fatal = Some(e.to_string());
                            draft.include_blocks = opts.include_blocks;
                            drafts.push(draft);
                            let _ = job_tx.send(Job::Fallback {
                                draft_idx,
                                page_num,
                                page_img,
                                page_w,
                                page_h,
                            });
                        }
                        Err(re) => {
                            result.error = Some(format!(
                                "Local engine exception: {e}. LLM recovery exception: {re}"
                            ));
                            drafts.push(Draft::new(result, String::new()));
                        }
                    }
                    continue;
                }
            };

            result.image_summaries_count = local.image_count;
            let scanned = llm.is_some() && is_scanned_candidate(&local);
            let tokens: HashMap<String, String> = if scanned {
                // OCR replaces this page's Markdown wholesale, so summarizing its
                // figures would be a paid call whose result is thrown away.
                local
                    .pending_summaries
                    .iter()
                    .map(|pending| {
                        (
                            pending.token.clone(),
                            "<!-- Image summarization skipped: page routed to OCR fallback -->"
                                .to_string(),
                        )
                    })
                    .collect()
            } else {
                dispatch_summaries(
                    &local.pending_summaries,
                    draft_idx,
                    opts,
                    &mut result,
                    &mut fanout,
                    &job_tx,
                )
            };

            if scanned {
                result.used_fallback = true;
                let (page_w, page_h) = (page.width().value as f64, page.height().value as f64);
                let mut draft = Draft::new(result, std::mem::take(&mut local.markdown));
                draft.tokens = tokens;
                draft.awaiting_fallback = true;
                draft.include_blocks = opts.include_blocks;
                // The figure walk already rendered this page; reuse that bitmap.
                let rendered = match local.page_bitmap.take() {
                    Some(bitmap) => Ok(bitmap),
                    None => render_page_image(&page, opts.resolution),
                };
                match rendered {
                    Ok(page_img) => {
                        drafts.push(draft);
                        let _ = job_tx.send(Job::Fallback {
                            draft_idx,
                            page_num,
                            page_img,
                            page_w,
                            page_h,
                        });
                    }
                    Err(e) => {
                        draft.fallback = Some((FallbackOutcome::PrepFailed(e.to_string()), 0.0));
                        drafts.push(draft);
                    }
                }
                continue;
            }

            result.blocks = std::mem::take(&mut local.blocks);
            result.heading_styles = std::mem::take(&mut local.heading_styles);
            let mut draft = Draft::new(result, std::mem::take(&mut local.markdown));
            draft.tokens = tokens;
            draft.include_blocks = opts.include_blocks;
            drafts.push(draft);
        }

        // Signals the workers to finish once the queue drains.
        drop(job_tx);
    });

    for done in done_rx {
        match done {
            Done::Figure { key, text } => {
                if let Some(waiting) = fanout.get(&key) {
                    for (idx, token) in waiting {
                        drafts[*idx].tokens.insert(token.clone(), text.clone());
                    }
                }
            }
            Done::Fallback {
                draft_idx,
                outcome,
                secs,
            } => drafts[draft_idx].fallback = Some((outcome, secs)),
        }
    }
    // A worker that died without answering would otherwise leave a raw NUL
    // placeholder in the Markdown.
    for waiting in fanout.values() {
        for (idx, token) in waiting {
            drafts[*idx]
                .tokens
                .entry(token.clone())
                .or_insert_with(|| "<!-- Image summarization produced no result -->".to_string());
        }
    }

    drafts.into_iter().map(finalize).collect()
}

/// Run one network-bound job. Called on an LLM worker thread, so it must not
/// touch PDFium.
fn run_job(job: Job, llm: &LlmConfig, assets_dir: &Path, image_summary: bool) -> Done {
    match job {
        Job::Figure { key, bytes, mime } => {
            let text = match crate::summarizer::summarize_bytes_cached(&key, &bytes, mime, llm) {
                Ok((summary, _)) => summary,
                Err(e) => format!("<!-- Image summarization failed: {e} -->"),
            };
            Done::Figure { key, text }
        }
        Job::Fallback {
            draft_idx,
            page_num,
            page_img,
            page_w,
            page_h,
        } => {
            let started = Instant::now();
            let outcome = page_fallback_from_image(
                &page_img,
                page_num,
                assets_dir,
                llm,
                page_w,
                page_h,
                image_summary,
            );
            Done::Fallback {
                draft_idx,
                outcome,
                secs: started.elapsed().as_secs_f64(),
            }
        }
    }
}

/// Resolve a locally parsed page's figure-summary tokens: disabled, skipped for
/// want of an LLM, served from the disk cache, or queued as an LLM job. Returns
/// the tokens resolved now. A queued figure is recorded in `fanout` instead, and
/// only its first occurrence is sent -- identical bytes already in flight join
/// that request.
fn dispatch_summaries(
    pending: &[PendingSummary],
    draft_idx: usize,
    opts: &ParseOptions,
    result: &mut PageResult,
    fanout: &mut HashMap<String, Vec<(usize, String)>>,
    job_tx: &mpsc::SyncSender<Job>,
) -> HashMap<String, String> {
    let mut tokens = HashMap::new();
    for pending in pending {
        let token = pending.token.clone();
        if !opts.image_summary {
            tokens.insert(token, "<!-- Image summarization disabled -->".to_string());
            continue;
        }
        let Some(llm) = opts.llm.as_ref() else {
            tokens.insert(
                token,
                "<!-- Image summarization skipped: no LLM configured -->".to_string(),
            );
            continue;
        };
        let bytes = match std::fs::read(&pending.image_path) {
            Ok(b) => b,
            Err(e) => {
                tokens.insert(
                    token,
                    format!(
                        "<!-- Image summarization failed: reading image {}: {e} -->",
                        pending.image_path.display()
                    ),
                );
                continue;
            }
        };
        let cache_key = crate::summarizer::cache_key(&bytes, &llm.model);
        if let Some(cached) = crate::summarizer::lookup_cached(&cache_key, &bytes) {
            tokens.insert(token, cached);
            result.summary_cache_hits += 1;
            continue;
        }
        let waiting = fanout.entry(cache_key.clone()).or_default();
        let first = waiting.is_empty();
        waiting.push((draft_idx, token));
        if first {
            result.summary_cache_misses += 1;
            let mime = crate::summarizer::guess_mime(&pending.image_path);
            let _ = job_tx.send(Job::Figure {
                key: cache_key,
                bytes,
                mime,
            });
        } else {
            // Identical bytes already in flight: one call, many tokens.
            result.summary_cache_hits += 1;
        }
    }
    tokens
}

/// Resolve a draft into its final [`PageResult`], applying the OCR-fallback
/// precedence rules and substituting every summary token.
fn finalize(draft: Draft) -> PageResult {
    let Draft {
        mut result,
        markdown,
        tokens,
        awaiting_fallback,
        fallback_fatal,
        fallback,
        include_blocks,
    } = draft;

    if awaiting_fallback {
        let local_page = || fill_tokens(&markdown, &tokens);
        if let Some((_, secs)) = &fallback {
            result.fallback_secs = *secs;
        }
        match (fallback.map(|(outcome, _)| outcome), fallback_fatal) {
            (Some(FallbackOutcome::Transcribed(ocr_md, count)), _) => {
                result.markdown = ocr_md.clone();
                if include_blocks && !ocr_md.trim().is_empty() {
                    result.blocks = vec![DocumentBlock {
                        page: result.page_num,
                        kind: "ocr".to_string(),
                        bbox: [0.0, 0.0, 0.0, 0.0],
                        text: ocr_md.clone(),
                        markdown: ocr_md,
                        level: None,
                        ordered: None,
                        table: None,
                        image_path: None,
                    }];
                }
                result.image_summaries_count = count;
                result.success = true;
            }
            // Neither the local parse nor the recovery produced a page: a failure,
            // whichever way the recovery failed.
            (
                Some(FallbackOutcome::PrepFailed(e) | FallbackOutcome::LlmFailed(e)),
                Some(local_err),
            ) => {
                result.error = Some(format!(
                    "Local engine exception: {local_err}. LLM recovery exception: {e}"
                ));
            }
            (Some(FallbackOutcome::PrepFailed(e)), None) => {
                result.markdown = format!(
                    "{}\n\n<!-- LLM OCR fallback exception: {e} -->",
                    local_page()
                );
                result.success = true;
            }
            (Some(FallbackOutcome::LlmFailed(e)), None) => {
                result.markdown = format!(
                    "{}\n\n<!-- LLM OCR fallback attempted but failed: {e} -->",
                    local_page()
                );
                result.success = true;
            }
            (None, Some(local_err)) => {
                result.error = Some(format!(
                    "Local engine exception: {local_err}. LLM recovery produced no result."
                ));
            }
            (None, None) => {
                result.markdown = format!(
                    "{}\n\n<!-- LLM OCR fallback produced no result -->",
                    local_page()
                );
                result.success = true;
            }
        }
        return result;
    }

    let (filled, summary_spans) = fill_tokens_with_spans(&markdown, &tokens);
    result.markdown = filled;
    result.summary_spans = summary_spans;
    if !tokens.is_empty() {
        for block in &mut result.blocks {
            if block.markdown.contains("\x00SUMMARY_") {
                block.markdown = fill_tokens(&block.markdown, &tokens);
                if block.kind == "figure" && block.text.is_empty() {
                    if let Some((_, tail)) = block.markdown.split_once(")\n\n") {
                        let trimmed = tail.trim();
                        if !trimmed.starts_with("<!--") && !trimmed.is_empty() {
                            block.text = trimmed.to_string();
                        }
                    }
                }
            }
        }
    }
    result.success = result.error.is_none();
    result
}

/// Substitute every `\x00SUMMARY_..\x00` placeholder in a single pass — the
/// per-token `String::replace` this replaces recopied the whole page per figure.
///
/// Unknown tokens and stray NULs are emitted verbatim: PDFium-extracted text can
/// contain a NUL, so splitting on it would desynchronize the scan.
fn fill_tokens(md: &str, map: &HashMap<String, String>) -> String {
    fill_tokens_with_spans(md, map).0
}

/// Same as [`fill_tokens`], also returning byte ranges `[start, end)` for any
/// substituted summary that contains Markdown heading openers (`#`), so
/// document-wide heading normalization skips LLM figure summaries verbatim.
fn fill_tokens_with_spans(
    md: &str,
    map: &HashMap<String, String>,
) -> (String, Vec<(usize, usize)>) {
    const OPEN: &str = "\x00SUMMARY_";
    if !md.contains(OPEN) {
        return (md.to_string(), Vec::new());
    }
    let mut out = String::with_capacity(md.len());
    let mut spans = Vec::new();
    let mut rest = md;
    while let Some(pos) = rest.find(OPEN) {
        out.push_str(&rest[..pos]);
        let body = &rest[pos + OPEN.len()..];
        let Some(close) = body.find('\x00') else {
            // Unterminated token: nothing left to substitute.
            rest = &rest[pos..];
            break;
        };
        let token = &rest[pos..pos + OPEN.len() + close + 1];
        match map.get(token) {
            Some(text) => {
                if text.starts_with('#') || text.contains("\n#") {
                    let start = out.len();
                    out.push_str(text);
                    spans.push((start, out.len()));
                } else {
                    out.push_str(text);
                }
            }
            None => out.push_str(token),
        }
        rest = &body[close + 1..];
    }
    out.push_str(rest);
    (out, spans)
}

/// Render a whole page to an image at `resolution` DPI. PDFium-bound, so this
/// only ever runs on the producer thread.
fn render_page_image(page: &PdfPage, resolution: u32) -> Result<DynamicImage> {
    let scale = resolution as f32 / crate::pdf::PDF_POINTS_PER_INCH as f32;
    let cfg = PdfRenderConfig::new().scale_page_by_factor(scale);
    let bitmap = page
        .render_with_config(&cfg)
        .map_err(|e| anyhow::anyhow!("render page: {e:?}"))?;
    Ok(bitmap.as_image())
}

/// Run the LLM vision OCR fallback over an already-rendered page image,
/// cropping each figure the LLM reports out of that same image.
///
/// Deliberately PDFium-free so it can run on an LLM worker thread: the PNG
/// encode (0.6–2 s for a 300 DPI page) happens here rather than serializing on
/// the producer.
fn page_fallback_from_image(
    page_img: &DynamicImage,
    page_num: usize,
    assets_dir: &Path,
    llm: &LlmConfig,
    page_width: f64,
    page_height: f64,
    image_summary: bool,
) -> FallbackOutcome {
    use image::ImageEncoder;
    // Encode full page PNG for the LLM.
    let mut png_bytes: Vec<u8> = Vec::new();
    let rgba = page_img.to_rgba8();
    if let Err(e) = image::codecs::png::PngEncoder::new(&mut png_bytes).write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        image::ExtendedColorType::Rgba8,
    ) {
        return FallbackOutcome::PrepFailed(format!("encode page png: {e}"));
    }
    drop(rgba);

    let img_w = page_img.width();
    let img_h = page_img.height();

    let crop_and_save = |norm: BBoxNorm, out: &Path| -> Result<()> {
        // Convert normalized coords to pixel crop of the rendered page.
        let x0 = (norm.left.clamp(0.0, 1.0) * img_w as f64).round() as u32;
        let y0 = (norm.top.clamp(0.0, 1.0) * img_h as f64).round() as u32;
        let x1 = (norm.right.clamp(0.0, 1.0) * img_w as f64).round() as u32;
        let y1 = (norm.bottom.clamp(0.0, 1.0) * img_h as f64).round() as u32;
        let cx = x0.min(img_w.saturating_sub(1));
        let cy = y0.min(img_h.saturating_sub(1));
        let cw = x1.saturating_sub(x0).max(1).min(img_w - cx);
        let ch = y1.saturating_sub(y0).max(1).min(img_h - cy);
        let cropped = page_img.crop_imm(cx, cy, cw, ch);
        cropped.save(out).context("save cropped figure")?;
        Ok(())
    };

    match call_vision_fallback(
        &png_bytes,
        page_num,
        assets_dir,
        llm,
        page_width,
        page_height,
        image_summary,
        crop_and_save,
    ) {
        Ok(fb) => FallbackOutcome::Transcribed(fb.markdown, fb.summaries_count),
        Err(e) => FallbackOutcome::LlmFailed(e),
    }
}

/// Rollup metrics for the end-of-run summary (mirrors the Python metrics dict).
#[derive(Debug, Default, serde::Serialize)]
#[non_exhaustive]
pub struct Metrics {
    /// Pages routed to the LLM OCR fallback.
    pub pages_scanned: usize,
    /// Summed seconds of local parsing, across all workers.
    pub local_secs: f64,
    /// Summed request-seconds of OCR; exceeds wall time when requests overlap.
    pub fallback_secs: f64,
    /// Figure summaries served without an LLM call.
    pub cache_hits: usize,
    /// Figure summaries that needed an LLM call.
    pub cache_misses: usize,
    /// Pages that failed; `0` is a clean run.
    pub failures: usize,
    /// Figure summaries on pages that parsed.
    pub total_image_summaries: usize,
}

/// A RAG-ready semantic chunk assembled from reading-order [`DocumentBlock`]s.
///
/// Chunks keep tables intact, respect section heading boundaries, propagate the
/// active `heading_path`, and optionally overlap trailing prose blocks across
/// adjacent chunks.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DocumentChunk {
    /// 0-based sequential chunk index.
    pub index: usize,
    /// Inclusive 1-based page range `(start_page, end_page)` covered by this chunk.
    pub pages: (usize, usize),
    /// Active heading hierarchy leading into this chunk.
    pub heading_path: Vec<String>,
    /// Plain searchable text joined from constituent blocks.
    pub text: String,
    /// Markdown rendering joined from constituent blocks.
    pub markdown: String,
    /// Approximate token count (`markdown.chars().count().div_ceil(4)`).
    pub approx_tokens: usize,
    /// Constituent [`DocumentBlock`]s belonging to this chunk.
    pub blocks: Vec<DocumentBlock>,
}

/// Structured JSON document export (`--format json` / Python `result.to_json()`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct JsonDocumentOutput<'a> {
    /// Total pages in the document.
    pub total_pages: usize,
    /// Aggregated parse metrics.
    pub metrics: &'a Metrics,
    /// Page identifiers and Markdown bodies `(page_id, markdown)`.
    pub pages: &'a [(String, String)],
    /// All structured elements in reading order (`heading`, `paragraph`, `list_item`, `table`, `figure`, `ocr`).
    pub blocks: &'a [DocumentBlock],
    /// Semantic RAG chunks derived from `blocks`.
    pub chunks: Vec<DocumentChunk>,
}

/// Group reading-order [`DocumentBlock`]s into semantic RAG chunks bounded by
/// `max_tokens` (~4 chars/token) with optional `overlap_blocks` carry-over.
/// Tables are never split across chunk boundaries.
pub fn chunk_blocks(
    blocks: &[DocumentBlock],
    max_tokens: usize,
    overlap_blocks: usize,
) -> Vec<DocumentChunk> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let max_chars = max_tokens.max(16).saturating_mul(4);
    let mut chunks: Vec<DocumentChunk> = Vec::new();
    let mut heading_stack: Vec<(usize, String)> = Vec::new();
    let mut cur_blocks: Vec<DocumentBlock> = Vec::new();
    let mut cur_heading_path: Vec<String> = Vec::new();
    let mut cur_chars = 0usize;

    let flush = |chunks: &mut Vec<DocumentChunk>,
                 cur_blocks: &mut Vec<DocumentBlock>,
                 heading_path: &[String]| {
        if cur_blocks.is_empty() {
            return;
        }
        let start_page = cur_blocks.iter().map(|b| b.page).min().unwrap_or(1);
        let end_page = cur_blocks
            .iter()
            .map(|b| b.page)
            .max()
            .unwrap_or(start_page);
        let markdown = cur_blocks
            .iter()
            .map(|b| b.markdown.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let text = cur_blocks
            .iter()
            .map(|b| b.text.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let approx_tokens = markdown.chars().count().div_ceil(4);
        chunks.push(DocumentChunk {
            index: chunks.len(),
            pages: (start_page, end_page),
            heading_path: heading_path.to_vec(),
            text,
            markdown,
            approx_tokens,
            blocks: std::mem::take(cur_blocks),
        });
    };

    for b in blocks {
        let b_chars = b.markdown.chars().count().max(b.text.chars().count());
        if b.kind == "heading" {
            if cur_blocks.iter().any(|x| x.kind != "heading") {
                flush(&mut chunks, &mut cur_blocks, &cur_heading_path);
                cur_chars = 0;
            }
            let lvl = b.level.unwrap_or(1);
            while heading_stack.last().is_some_and(|(l, _)| *l >= lvl) {
                heading_stack.pop();
            }
            heading_stack.push((lvl, b.text.clone()));
            if cur_blocks.is_empty() {
                cur_heading_path = heading_stack.iter().map(|(_, t)| t.clone()).collect();
            }
            cur_chars += b_chars + 2;
            cur_blocks.push(b.clone());
            continue;
        }

        let has_body = cur_blocks.iter().any(|x| x.kind != "heading");
        if !cur_blocks.is_empty() && has_body && cur_chars + b_chars > max_chars {
            let mut overlap: Vec<DocumentBlock> = Vec::new();
            if overlap_blocks > 0 {
                let mut ov_chars = 0usize;
                for prev in cur_blocks.iter().rev() {
                    if overlap.len() >= overlap_blocks {
                        break;
                    }
                    if prev.kind == "table" || prev.kind == "heading" {
                        break;
                    }
                    let pc = prev.markdown.chars().count().max(prev.text.chars().count());
                    if ov_chars + pc > max_chars / 2 {
                        break;
                    }
                    ov_chars += pc + 2;
                    overlap.push(prev.clone());
                }
                overlap.reverse();
            }
            flush(&mut chunks, &mut cur_blocks, &cur_heading_path);
            cur_heading_path = heading_stack.iter().map(|(_, t)| t.clone()).collect();
            cur_chars = overlap
                .iter()
                .map(|x| x.markdown.chars().count().max(x.text.chars().count()) + 2)
                .sum();
            cur_blocks = overlap;
        }

        if cur_blocks.is_empty() {
            cur_heading_path = heading_stack.iter().map(|(_, t)| t.clone()).collect();
        }
        cur_chars += b_chars + 2;
        cur_blocks.push(b.clone());
    }

    flush(&mut chunks, &mut cur_blocks, &cur_heading_path);
    chunks
}

/// Everything a completed parse hands back.
///
/// `markdown` is the assembled document, returned rather than dropped: the PyO3
/// binding used to read the file back off disk to get it, which for the 16.6k-page
/// corpus document is a multi-hundred-megabyte read -- performed with the GIL held
/// -- of a string this function had just built and thrown away.
#[derive(Debug)]
#[non_exhaustive]
pub struct ParseOutcome {
    /// The run's rollup.
    pub metrics: Metrics,
    /// Every page's final Markdown as `(page_id, markdown)`, in page order.
    pub pages: Vec<(String, String)>,
    /// The assembled document, exactly as written to the output file.
    pub markdown: String,
    /// Structured elements extracted in reading order across all pages.
    pub blocks: Vec<DocumentBlock>,
}

impl ParseOutcome {
    /// Build semantic RAG chunks from [`Self::blocks`].
    pub fn chunks(&self, max_tokens: usize, overlap_blocks: usize) -> Vec<DocumentChunk> {
        chunk_blocks(&self.blocks, max_tokens, overlap_blocks)
    }

    /// Serialize the full document payload (metrics, pages, blocks, and RAG chunks) as JSON.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Json`] if serialization fails.
    pub fn to_json(&self, max_tokens: usize, overlap_blocks: usize) -> Result<String, Error> {
        let payload = JsonDocumentOutput {
            total_pages: self.pages.len(),
            metrics: &self.metrics,
            pages: &self.pages,
            blocks: &self.blocks,
            chunks: self.chunks(max_tokens, overlap_blocks),
        };
        serde_json::to_string(&payload).map_err(|e| Error::Json(e.to_string()))
    }
}

/// Parse an in-memory PDF byte buffer, keeping single-slice parses completely zero-disk.
///
/// When multiple worker subprocesses are planned (`chunks.len() > 1`), the buffer
/// is written once to a private `ScratchDir` so child `--worker` processes can
/// open it safely.
///
/// # Errors
///
/// Same failure modes as [`parse_pdf`].
pub fn parse_pdf_bytes(
    bytes: &[u8],
    doc_name: &str,
    output_md_path: &Path,
    assets_dir: &Path,
    opts: &ParseOptions,
) -> Result<ParseOutcome, Error> {
    opts.validate()?;
    let start_time = Instant::now();
    let effective_plain = opts.plain || crate::page::plain_output();
    let doc_path = Path::new(doc_name);

    let bindings = Pdfium::bind_to_library(crate::pdfium_lib_path())
        .map_err(|e| Error::Pdfium(format!("bind libpdfium: {e:?}")))?;
    let pdfium = Pdfium::new(bindings);
    let doc = pdfium
        .load_pdf_from_byte_slice(bytes, None)
        .map_err(|e| Error::Pdfium(format!("open pdf bytes: {e:?}")))?;
    let total_pages = doc.pages().len() as usize;
    if total_pages == 0 {
        return Err(Error::EmptyDocument(doc_path.to_path_buf()));
    }

    if opts.write_files && !effective_plain {
        std::fs::create_dir_all(assets_dir)
            .map_err(Error::io("cannot create assets directory", assets_dir))?;
    }

    let chunks = plan_chunks(total_pages, opts.num_workers);
    let mut collected = Collector::default();
    let procs = chunks.len().min(opts.num_workers).max(1);
    let share = opts.llm_concurrency.div_ceil(procs).max(2);

    if let [(start, end)] = chunks[..] {
        for r in process_loaded_range(&doc, doc_path, start, end, assets_dir, opts) {
            collected.absorb(r);
        }
    } else {
        drop(doc);
        drop(pdfium);
        let scratch = ScratchDir::create()?;
        let file_name = doc_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("document.pdf");
        let tmp_pdf = scratch.path().join(file_name);
        std::fs::write(&tmp_pdf, bytes).map_err(Error::io("cannot stage pdf bytes", &tmp_pdf))?;
        run_workers_parallel(
            &tmp_pdf,
            assets_dir,
            opts,
            &chunks,
            share,
            &mut collected,
            total_pages,
        )?;
    }

    finalize_outcome(
        collected,
        total_pages,
        doc_path,
        output_md_path,
        assets_dir,
        effective_plain,
        opts,
        start_time,
    )
}

/// Full document parse. Coordinates workers, stitches output, writes Markdown.
///
/// Returns the rollup metrics plus every page's final Markdown as
/// `(page_id, markdown)` in page order — `page_id` being the same
/// `{stem}_page_{n}` written into the `<!-- PAGE_ID: -->` markers. Pages that
/// failed (or were lost with their worker) carry the same comment body the
/// Markdown file holds, so the list always covers 1..=total_pages.
///
/// # Errors
///
/// Only for what stops the whole document — see [`Error`]: options out of
/// range, no working libpdfium or an unopenable PDF, zero pages, an assets
/// directory or output file that cannot be written, or worker processes that
/// cannot be started. A page that fails is reported inside the result instead.
pub fn parse_pdf(
    pdf_path: &Path,
    output_md_path: &Path,
    assets_dir: &Path,
    opts: &ParseOptions,
) -> Result<ParseOutcome, Error> {
    opts.validate()?;
    eprintln!("[*] Accessing document: {}", pdf_path.display());
    let start_time = Instant::now();
    let effective_plain = opts.plain || crate::page::plain_output();

    // Open once: count pages, and keep `doc` alive so single-slice parses do
    // not bind libpdfium or load the PDF a second time.
    let bindings = Pdfium::bind_to_library(crate::pdfium_lib_path())
        .map_err(|e| Error::Pdfium(format!("bind libpdfium: {e:?}")))?;
    let pdfium = Pdfium::new(bindings);
    let doc = pdfium
        .load_pdf_from_file(pdf_path, None)
        .map_err(|e| Error::Pdfium(format!("open pdf: {e:?}")))?;
    let total_pages = doc.pages().len() as usize;
    if total_pages == 0 {
        return Err(Error::EmptyDocument(pdf_path.to_path_buf()));
    }

    eprintln!("[*] Layout analysis scheduled for {total_pages} pages...");
    eprintln!("[*] Visual asset directory: {}", assets_dir.display());
    if opts.write_files && !effective_plain {
        std::fs::create_dir_all(assets_dir)
            .map_err(Error::io("cannot create assets directory", assets_dir))?;
    }

    let chunks = plan_chunks(total_pages, opts.num_workers);
    eprintln!(
        "[*] Parallel workers: {} over {} page slice(s)",
        opts.num_workers,
        chunks.len()
    );
    let mut collected = Collector::default();

    let procs = chunks.len().min(opts.num_workers).max(1);
    let share = opts.llm_concurrency.div_ceil(procs).max(2);

    // One chunk means there is nothing to parallelize, so stay in-process with
    // the already-opened document.
    if let [(start, end)] = chunks[..] {
        eprintln!("[*] Single slice planned. Rendering in-process...");
        for r in process_loaded_range(&doc, pdf_path, start, end, assets_dir, opts) {
            collected.absorb(r);
        }
        eprintln!(
            "\rParsing pages completed: {}/{}...",
            collected.results.len(),
            total_pages
        );
    } else {
        // Drop the in-process handle before spawning worker subprocesses.
        drop(doc);
        drop(pdfium);
        eprintln!("[*] Submitting parallel slices to worker subprocesses...");
        run_workers_parallel(
            pdf_path,
            assets_dir,
            opts,
            &chunks,
            share,
            &mut collected,
            total_pages,
        )?;
    }

    finalize_outcome(
        collected,
        total_pages,
        pdf_path,
        output_md_path,
        assets_dir,
        effective_plain,
        opts,
        start_time,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal outcome assembler passing explicit run context"
)]
fn finalize_outcome(
    collected: Collector,
    total_pages: usize,
    doc_path: &Path,
    output_md_path: &Path,
    assets_dir: &Path,
    effective_plain: bool,
    opts: &ParseOptions,
    start_time: Instant,
) -> Result<ParseOutcome, Error> {
    eprintln!("[*] Stitching parsed streams...");
    let Collector { results, metrics } = collected;
    let (final_output, pages, blocks) =
        stitch(results, total_pages, doc_stem(doc_path), effective_plain);
    if opts.write_files {
        if let Some(parent) = output_md_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(Error::io("cannot create output directory", parent))?;
            }
        }
        std::fs::write(output_md_path, &final_output)
            .map_err(Error::io("cannot write markdown output", output_md_path))?;
    }

    let elapsed = start_time.elapsed().as_secs_f64();
    print_summary(
        doc_path,
        output_md_path,
        assets_dir,
        total_pages,
        &metrics,
        elapsed,
    );

    Ok(ParseOutcome {
        metrics,
        pages,
        markdown: final_output,
        blocks,
    })
}

/// Separator between pages in the stitched document.
const PAGE_SEPARATOR: &str = "\n\n---\n\n";

/// Replace the leading `#{1,6} ` prefix of a single Markdown heading line if
/// it matches `expected_raw` hashes, returning `None` otherwise.
fn rewrite_heading_line(line: &str, expected_raw: u8, new_level: u8) -> Option<String> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 || hashes != expected_raw as usize {
        return None;
    }
    let rest = line.get(hashes..)?;
    if !rest.starts_with(' ') {
        return None;
    }
    let mut out = String::with_capacity(new_level as usize + rest.len());
    for _ in 0..new_level {
        out.push('#');
    }
    out.push_str(rest);
    Some(out)
}

/// True if `line` begins with `expected_raw` `#` characters followed by `' '`.
fn is_heading_line_of_level(line: &str, expected_raw: u8) -> bool {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    hashes > 0
        && hashes <= 6
        && hashes == expected_raw as usize
        && line.get(hashes..).is_some_and(|rest| rest.starts_with(' '))
}

/// Rewrite Markdown heading prefixes in a single linear `O(L + S)` pass,
/// matching each heading line in order against `(raw_level, new_level)` while
/// skipping lines inside sorted, non-overlapping `summary_spans` (LLM-injected
/// figure summaries).
fn rewrite_markdown_headings(
    md: &str,
    levels: &[(u8, u8)],
    summary_spans: &[(usize, usize)],
) -> String {
    let mut out = String::with_capacity(md.len());
    let mut cursor = 0usize;
    let mut span_idx = 0usize;
    let mut byte_offset = 0usize;
    let mut first = true;
    for line in md.split('\n') {
        if !first {
            out.push('\n');
        }
        first = false;
        let line_start = byte_offset;
        byte_offset += line.len() + 1;
        while span_idx < summary_spans.len() && summary_spans[span_idx].1 <= line_start {
            span_idx += 1;
        }
        let in_summary = summary_spans
            .get(span_idx)
            .is_some_and(|&(s, e)| s <= line_start && line_start < e);
        if !in_summary {
            if let Some(&(raw_lvl, new_lvl)) = levels.get(cursor) {
                if raw_lvl == new_lvl {
                    if is_heading_line_of_level(line, raw_lvl) {
                        cursor += 1;
                    }
                } else if let Some(rewritten) = rewrite_heading_line(line, raw_lvl, new_lvl) {
                    out.push_str(&rewritten);
                    cursor += 1;
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    out
}

/// Normalize heading levels document-wide across all successful pages in
/// `O(H)` time before stitching. Rewrites `PageResult::markdown`,
/// `DocumentBlock::level` / `DocumentBlock::markdown`, and
/// `HeadingStyleMeta::raw_level` synchronously so `markdown`, `pages`, `blocks`,
/// and `chunks()` (`heading_path`) stay 100% consistent across `-w 1`, `-w 4`,
/// `--plain`, `parse_pdf`, `parse_pdf_bytes`, and `parse_pdfs_batch`.
pub(crate) fn normalize_document_headings(
    results: &mut HashMap<usize, PageResult>,
    total_pages: usize,
) {
    let mut all_styles = Vec::new();
    for idx in 1..=total_pages {
        if let Some(r) = results.get(&idx) {
            if r.success && !r.heading_styles.is_empty() {
                all_styles.extend_from_slice(&r.heading_styles);
            }
        }
    }
    if all_styles.is_empty() {
        return;
    }
    let new_levels = crate::structure::normalize_heading_tiers(&all_styles);
    let any_changed = all_styles
        .iter()
        .zip(&new_levels)
        .any(|(s, &nl)| s.raw_level != nl);
    if !any_changed {
        return;
    }

    let mut offset = 0usize;
    for idx in 1..=total_pages {
        let Some(r) = results.get_mut(&idx) else {
            continue;
        };
        if !r.success || r.heading_styles.is_empty() {
            continue;
        }
        let count = r.heading_styles.len();
        let page_new = &new_levels[offset..offset + count];
        offset += count;

        let page_changed = r
            .heading_styles
            .iter()
            .zip(page_new)
            .any(|(s, &nl)| s.raw_level != nl);
        if !page_changed {
            continue;
        }

        let pairs: Vec<(u8, u8)> = r
            .heading_styles
            .iter()
            .zip(page_new)
            .map(|(s, &nl)| (s.raw_level, nl))
            .collect();
        r.markdown = rewrite_markdown_headings(&r.markdown, &pairs, &r.summary_spans);
        r.summary_spans.clear();

        let mut blk_cursor = 0usize;
        for b in &mut r.blocks {
            if b.kind != "heading" {
                continue;
            }
            if let Some(&(raw_lvl, new_lvl)) = pairs.get(blk_cursor) {
                if b.level.is_none_or(|l| l == raw_lvl as usize) {
                    if raw_lvl == new_lvl {
                        blk_cursor += 1;
                        continue;
                    }
                    if let Some(rewritten) = rewrite_heading_line(&b.markdown, raw_lvl, new_lvl) {
                        b.markdown = rewritten;
                        b.level = Some(new_lvl as usize);
                        blk_cursor += 1;
                    }
                }
            }
        }

        for (s, &nl) in r.heading_styles.iter_mut().zip(page_new) {
            s.raw_level = nl;
        }
    }
}

/// Assemble the document in page order. Returns the file text and every page's
/// `(page_id, markdown)`; a page that failed, or never came back from its worker,
/// becomes a comment saying so in both.
///
/// One pre-sized buffer, and each page body is *moved* into `pages` after being
/// copied once into the file text. The earlier `format!` per page plus
/// `Vec::join` copied the whole document twice more, which on a 16k-page input
/// is hundreds of megabytes of transient allocation.
fn stitch(
    mut results: HashMap<usize, PageResult>,
    total_pages: usize,
    stem: &str,
    plain: bool,
) -> (String, Vec<(String, String)>, Vec<DocumentBlock>) {
    normalize_document_headings(&mut results, total_pages);
    // Bodies, plus a separator and a PAGE_ID marker's worth per page.
    let capacity = results.values().map(|r| r.markdown.len()).sum::<usize>()
        + total_pages * (PAGE_SEPARATOR.len() + stem.len() + 32);
    let mut out = String::with_capacity(capacity);
    let mut pages: Vec<(String, String)> = Vec::with_capacity(total_pages);
    let mut blocks: Vec<DocumentBlock> = Vec::new();
    for idx in 1..=total_pages {
        let page_id = format!("{stem}_page_{idx}");
        let (body, ok) = match results.remove(&idx) {
            Some(r) if r.success => {
                blocks.extend(r.blocks);
                (r.markdown, true)
            }
            Some(r) => (
                format!(
                    "<!-- Failed to parse page {idx}: {} -->",
                    r.error.unwrap_or_default()
                ),
                false,
            ),
            None => (
                format!(
                    "<!-- Page {idx} omitted from build sequence due to complete worker loss -->"
                ),
                false,
            ),
        };
        if idx > 1 {
            out.push_str(PAGE_SEPARATOR);
        }
        // The PAGE_ID marker goes in the file only — for the returned pages the
        // key already carries it, so the text stays marker-free.
        if ok && !plain {
            out.push_str("<!-- PAGE_ID: ");
            out.push_str(&page_id);
            out.push_str(" -->\n\n");
        }
        out.push_str(&body);
        pages.push((page_id, body));
    }
    (out, pages, blocks)
}

/// Every page result gathered so far, keyed by page number, and their rollup.
#[derive(Default)]
struct Collector {
    results: HashMap<usize, PageResult>,
    metrics: Metrics,
}

impl Collector {
    fn absorb(&mut self, r: PageResult) {
        let m = &mut self.metrics;
        m.local_secs += r.elapsed_local;
        m.fallback_secs += r.fallback_secs;
        m.cache_hits += r.summary_cache_hits;
        m.cache_misses += r.summary_cache_misses;
        if r.used_fallback {
            m.pages_scanned += 1;
        }
        if r.success {
            m.total_image_summaries += r.image_summaries_count;
        } else {
            m.failures += 1;
            eprintln!(
                "\n[Warning] Task failure on page {}: {}",
                r.page_num,
                r.error.as_deref().unwrap_or("no error recorded")
            );
        }
        self.results.insert(r.page_num, r);
    }

    /// Record every page of `chunk` as failed for the same reason.
    fn fail_chunk(&mut self, (start, end): (usize, usize), reason: &str) {
        for p in start..=end {
            self.absorb(PageResult::failure(p, reason));
        }
    }
}

/// Resolve the executable to re-exec as a `--worker` subprocess. Checks
/// `GUTTERSNIPE_WORKER_BIN` first — set by the Python package's
/// `__init__.py` to the bundled `guttersnipe` binary when this crate is loaded
/// as a PyO3 extension inside a `python`/`python3` process, where
/// `current_exe()` would otherwise (incorrectly) resolve to the interpreter —
/// then falls back to `std::env::current_exe()` for the plain-CLI case, where
/// the running process already IS `guttersnipe`.
fn worker_exe_path() -> Result<PathBuf, Error> {
    if let Ok(p) = std::env::var("GUTTERSNIPE_WORKER_BIN") {
        if !p.is_empty() {
            return Ok(PathBuf::from(p));
        }
    }
    std::env::current_exe().map_err(|source| Error::Worker {
        what: "locating the worker binary".to_string(),
        source,
    })
}

/// Spawn worker subprocesses, at most `num_workers` at a time, one per chunk.
/// `llm_share` is each child's slice of the document-wide request budget.
fn run_workers_parallel(
    pdf_path: &Path,
    assets_dir: &Path,
    opts: &ParseOptions,
    chunks: &[(usize, usize)],
    llm_share: usize,
    collected: &mut Collector,
    total_pages: usize,
) -> Result<(), Error> {
    use std::collections::VecDeque;
    use std::io::{BufRead, BufReader};

    let exe = worker_exe_path()?;
    let mut queue: VecDeque<(usize, usize)> = chunks.iter().copied().collect();
    let pool_size = opts.num_workers.max(1).min(queue.len());

    // Declared before `pool`, so it is dropped after it: the workers are gone
    // before the directory they write into is removed.
    let scratch = ScratchDir::create()?;
    let out_path = |chunk: (usize, usize)| {
        scratch
            .path()
            .join(format!("pages_{}_{}.json", chunk.0, chunk.1))
    };

    // Spawn each child ONCE and feed it ranges, instead of spawning one child per
    // chunk. A chunk used to cost a process spawn plus a fresh open of the whole
    // document: measured at 0.11 s on the 1508-page corpus doc D, against ~0.10 s of
    // useful work in a 16-page chunk, so the reopen cost more than the parse. With
    // `CHUNKS_PER_WORKER = 8` that capped scaling at 6.2x on 16 cores (1w 9.66 s,
    // 8w 1.59 s, 16w 1.57 s). Now the open is paid once per worker, and the fine
    // grained chunking that keeps workers evenly fed costs nothing extra.
    let mut pool: Vec<PooledWorker> = Vec::with_capacity(pool_size);
    let (done_tx, done_rx) = mpsc::channel::<(usize, Option<(usize, usize)>)>();
    for slot in 0..pool_size {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--worker")
            .arg("--worker-persistent")
            .arg("--input")
            .arg(pdf_path)
            .arg("--assets-dir")
            .arg(assets_dir)
            .arg("--resolution")
            .arg(opts.resolution.to_string())
            .arg("--llm-concurrency")
            .arg(llm_share.to_string())
            // The parent already paid for library discovery (a scan of every
            // Python site-packages plus a test dlopen per candidate). Children
            // honour this verbatim instead of repeating it.
            .env("PDFIUM_LIB_PATH", crate::pdfium_lib_path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        if !opts.image_summary {
            cmd.arg("--no-image-summary");
        }
        if opts.include_blocks {
            cmd.arg("--emit-blocks");
        }
        if !opts.write_files {
            cmd.arg("--no-write-files");
        }
        if opts.plain || crate::page::plain_output() {
            cmd.env("PDF_PLAIN", "1");
        }
        // The child resolves exactly what the parent resolved: the full config
        // when there is one, else an explicit off, so an inherited `OPENAI_*` or
        // a half-set `LLM_*` can never switch the LLM on in a child alone.
        match &opts.llm {
            Some(llm) => {
                cmd.env("LLM_BASE_URL", &llm.base_url)
                    .env("LLM_API_KEY", &llm.api_key)
                    .env("LLM_MODEL", &llm.model);
            }
            None => {
                cmd.env("PDF_NO_LLM", "1");
            }
        }
        let mut child = cmd.spawn().map_err(|source| Error::Worker {
            what: format!("starting {}", exe.display()),
            source,
        })?;
        // Both are `Stdio::piped()` above, so neither can be missing.
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            unreachable!("worker stdin and stdout are piped");
        };
        // A reader thread per child, so the parent blocks on "whichever worker
        // finishes first" rather than polling every 2 ms.
        let tx = done_tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let _ = tx.send((slot, parse_done_line(&line)));
            }
            // EOF: the child exited. `None` also covers a crash mid-chunk.
            let _ = tx.send((slot, None));
        });
        pool.push(PooledWorker {
            child,
            stdin: Some(stdin),
            in_flight: None,
            alive: true,
        });
    }
    drop(done_tx);

    // Hand every worker its first chunk.
    for worker in pool.iter_mut() {
        assign_next(worker, &mut queue, &out_path);
    }

    let mut outstanding = pool.iter().filter(|w| w.in_flight.is_some()).count();
    while outstanding > 0 {
        let Ok((slot, finished)) = done_rx.recv() else {
            break;
        };
        match finished {
            Some(chunk) => {
                // The worker names the chunk it finished; reject mismatches and
                // spurious acks rather than absorbing output for the wrong range.
                let Some(expected) = pool[slot].in_flight.take() else {
                    eprintln!("\n[Warning] worker {slot} sent spurious ack {chunk:?}; ignoring");
                    continue;
                };
                if expected != chunk {
                    eprintln!(
                        "\n[Warning] worker {slot} reported {chunk:?} while assigned {expected:?}; failing assigned chunk"
                    );
                    collected.fail_chunk(
                        expected,
                        &format!("worker {slot} ack mismatch: reported {chunk:?}"),
                    );
                } else {
                    // Still running: it answered, so there is no exit status to report.
                    collect_worker_output(&out_path(expected), expected, collected, None);
                }
                outstanding -= 1;
                eprint!(
                    "\rParsing pages completed: {}/{}...",
                    collected.results.len(),
                    total_pages
                );
                assign_next(&mut pool[slot], &mut queue, &out_path);
                if pool[slot].in_flight.is_some() {
                    outstanding += 1;
                }
            }
            None => {
                // The child is gone. Fail whatever it was holding, with the exit
                // status, and stop feeding it; the rest of the queue goes to the
                // survivors.
                pool[slot].alive = false;
                pool[slot].stdin = None;
                if let Some(chunk) = pool[slot].in_flight.take() {
                    let status = pool[slot].child.wait().ok();
                    collect_worker_output(&out_path(chunk), chunk, collected, status);
                    outstanding -= 1;
                }
                // Redistribute to any live worker that is idle.
                for worker in pool.iter_mut() {
                    if worker.alive && worker.in_flight.is_none() {
                        assign_next(worker, &mut queue, &out_path);
                        if worker.in_flight.is_some() {
                            outstanding += 1;
                        }
                    }
                }
            }
        }
    }

    // Anything left unassigned means every worker died.
    while let Some(chunk) = queue.pop_front() {
        collected.fail_chunk(chunk, "no worker survived to parse this page");
    }

    eprintln!();
    Ok(())
}

/// A fresh directory only this user can enter, holding one parse's worker
/// results, removed with its contents on drop.
///
/// One per `parse_pdf` call. Keying the worker output on pid + page range alone
/// collided whenever a single process ran two parses at once -- which is exactly
/// what the PyO3 binding invites, since it releases the GIL, and two documents
/// almost always plan an overlapping chunk range. Each parse then read the
/// other's pages, and `collect_worker_output` deleted the file underneath it.
///
/// Private, because the results used to sit at predictable names directly in the
/// shared temp dir, written with `fs::write`, which follows symlinks: another local
/// user could plant a link there to have a worker overwrite any file this user can
/// write, or plant the JSON the parent then reads back as page content. That is the
/// threat `extract_embedded_pdfium` already guards against. A directory made by
/// this process with mode 0700 leaves nobody else a way in; `DirBuilder::create`
/// is not recursive, so it fails rather than reuse a path someone else made first.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn create() -> Result<Self, Error> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        let mut attempt = 0;
        loop {
            // Clock noise makes the name hard to pre-empt; retrying on a clash
            // makes pre-empting it useless.
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            let path = std::env::temp_dir().join(format!(
                "guttersnipe-{}-{}-{nanos}",
                std::process::id(),
                SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            match builder.create(&path) {
                Ok(()) => return Ok(ScratchDir(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 16 => {
                    attempt += 1;
                }
                Err(source) => {
                    return Err(Error::Io {
                        what: "cannot create worker scratch directory",
                        path,
                        source,
                    })
                }
            }
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// One child in the persistent pool.
///
/// Dropping this kills the child: `std::process::Child` does not, so any early
/// return from the orchestrator (a spawn failure, a `?`, a panic) used to leave
/// workers running with their temp files behind.
struct PooledWorker {
    child: std::process::Child,
    /// `None` once the child is finished with or dead. Closing it is what tells a
    /// healthy child to exit.
    stdin: Option<std::process::ChildStdin>,
    in_flight: Option<(usize, usize)>,
    alive: bool,
}

impl Drop for PooledWorker {
    fn drop(&mut self) {
        self.stdin = None;
        if self.alive {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// Send the next queued chunk to `worker`, or close its stdin when the queue is
/// empty so it exits cleanly.
fn assign_next(
    worker: &mut PooledWorker,
    queue: &mut std::collections::VecDeque<(usize, usize)>,
    out_path: &dyn Fn((usize, usize)) -> PathBuf,
) {
    use std::io::Write;
    if !worker.alive {
        return;
    }
    let Some(chunk) = queue.pop_front() else {
        worker.stdin = None; // EOF: the child's read loop ends and it exits 0.
        return;
    };
    let cmd = PersistentWorkerCmd {
        start: chunk.0,
        end: chunk.1,
        out: out_path(chunk),
    };
    let Ok(mut line) = serde_json::to_string(&cmd) else {
        queue.push_front(chunk);
        worker.alive = false;
        worker.stdin = None;
        return;
    };
    line.push('\n');
    let ok = worker.stdin.as_mut().is_some_and(|s| {
        s.write_all(line.as_bytes())
            .and_then(|()| s.flush())
            .is_ok()
    });
    if ok {
        worker.in_flight = Some(chunk);
    } else {
        // Write failed: the child is gone. Put the chunk back for a survivor.
        queue.push_front(chunk);
        worker.alive = false;
        worker.stdin = None;
    }
}

/// Parse a worker's completion line (`OK start:end`) back into its chunk.
fn parse_done_line(line: &str) -> Option<(usize, usize)> {
    let range = line.strip_prefix("OK ")?;
    let (a, b) = range.trim().split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// How a worker process ended, for the failure message.
///
/// The exit status used to be discarded, so a panicking worker, an OOM kill, an
/// EACCES on the bundled binary and a genuinely absent file all collapsed into
/// the same `worker output missing: No such file or directory` — with nothing
/// naming the real cause.
fn describe_exit(status: std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return format!("killed by signal {sig}");
        }
    }
    match status.code() {
        Some(0) => "exited 0".to_string(),
        Some(c) => format!("exited {c}"),
        None => "terminated abnormally".to_string(),
    }
}

/// Absorb a finished chunk's JSON results, or fail every page of it with the
/// reason the output could not be read. `status` is the worker's exit status
/// when it has died, `None` while it is still alive.
fn collect_worker_output(
    out: &Path,
    chunk: (usize, usize),
    collected: &mut Collector,
    status: Option<std::process::ExitStatus>,
) {
    // Describing a live worker as "exited 0" hid the difference between a worker
    // that crashed and one that acknowledged a chunk it never wrote.
    let how = || status.map_or_else(|| "reported done".to_string(), describe_exit);
    let data = match std::fs::read_to_string(out) {
        Ok(d) => d,
        Err(e) => {
            let reason = format!(
                "worker for pages {}-{} {}, no output: {e}",
                chunk.0,
                chunk.1,
                how()
            );
            collected.fail_chunk(chunk, &reason);
            return;
        }
    };
    std::fs::remove_file(out).ok();
    match serde_json::from_str::<Vec<PageResult>>(&data) {
        Ok(results) => results.into_iter().for_each(|r| collected.absorb(r)),
        Err(e) => {
            let reason = format!(
                "worker for pages {}-{} {}, unreadable output: {e}",
                chunk.0,
                chunk.1,
                how()
            );
            collected.fail_chunk(chunk, &reason);
        }
    }
}

fn print_summary(
    pdf_path: &Path,
    output_md_path: &Path,
    assets_dir: &Path,
    total_pages: usize,
    metrics: &Metrics,
    elapsed: f64,
) {
    let scanned = metrics.pages_scanned;
    let scanned_pct = if total_pages > 0 {
        scanned as f64 / total_pages as f64 * 100.0
    } else {
        0.0
    };
    let total_summaries = metrics.cache_hits + metrics.cache_misses;
    let hit_rate = if total_summaries > 0 {
        metrics.cache_hits as f64 / total_summaries as f64 * 100.0
    } else {
        0.0
    };
    eprintln!("\n{}", "=".repeat(50));
    // Not unconditionally "Success": a run where every page came back a
    // `<!-- Failed to parse page n -->` comment printed the same banner as a clean
    // one, and exited 0 with it.
    if metrics.failures == 0 {
        eprintln!("Success: Document processing flow concluded!");
    } else if metrics.failures >= total_pages {
        eprintln!("FAILED: every one of the {total_pages} pages failed to parse.");
    } else {
        eprintln!(
            "PARTIAL: document processed with {} of {total_pages} pages failed.",
            metrics.failures
        );
    }
    eprintln!("  - Input PDF:      {}", pdf_path.display());
    eprintln!("  - Saved Markdown:  {}", output_md_path.display());
    eprintln!("  - Asset Directory: {}", assets_dir.display());
    eprintln!(
        "  - Pages Parsing:   {total_pages} processed with {} layout failures.",
        metrics.failures
    );
    eprintln!(
        "  - Summarized Images (summarize_image called): {}",
        metrics.total_image_summaries
    );
    eprintln!("  - Elapsed Time:    {elapsed:.2} seconds");
    eprintln!("  {}", "-".repeat(46));
    eprintln!("  Latency breakdown (summed worker-seconds):");
    eprintln!("    - Scanned pages (LLM fallback): {scanned}/{total_pages} ({scanned_pct:.2}%)");
    let per_page = if total_pages > 0 {
        format!(
            " ({:.1} ms/page)",
            metrics.local_secs / total_pages as f64 * 1000.0
        )
    } else {
        String::new()
    };
    eprintln!(
        "    - Local pdfium parse:  {:.1}s{per_page}",
        metrics.local_secs
    );
    let per_scanned = if scanned > 0 {
        format!(
            " ({:.1} s/scanned page)",
            metrics.fallback_secs / scanned as f64
        )
    } else {
        String::new()
    };
    // Summed request-seconds, not wall time: OCR calls now overlap each other
    // and the local parse, so this legitimately exceeds the elapsed time above.
    eprintln!(
        "    - LLM page fallback:  {:.1} request-s{per_scanned}",
        metrics.fallback_secs
    );
    let hr = if total_summaries > 0 {
        format!(" ({hit_rate:.0}% hit rate)")
    } else {
        String::new()
    };
    eprintln!(
        "    - Figure-summary cache:  {} hits / {} misses{hr}",
        metrics.cache_hits, metrics.cache_misses
    );
    eprintln!("{}", "=".repeat(50));
}

#[cfg(test)]
#[path = "parser_tests.rs"]
mod tests;

/// Target paths for one document in [`parse_pdfs_batch`].
pub struct BatchJob<'a> {
    /// Input PDF path (canonicalized).
    pub pdf_path: &'a Path,
    /// Output Markdown path (written when `opts.write_files` is true).
    pub output_md_path: &'a Path,
    /// Visual assets directory.
    pub assets_dir: &'a Path,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistentWorkerCmd {
    start: usize,
    end: usize,
    out: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct BatchWorkerCmd {
    job_idx: usize,
    start: usize,
    end: usize,
    pdf_path: PathBuf,
    assets_dir: PathBuf,
    out_path: PathBuf,
}

fn write_json_atomic(path: &Path, json: &str) -> Result<(), Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp_name = format!(
        ".{}.{}.{}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("chunk"),
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let tmp = path.with_file_name(tmp_name);
    std::fs::write(&tmp, json).map_err(Error::io("cannot write worker temp output", &tmp))?;
    std::fs::rename(&tmp, path).map_err(|source| {
        let _ = std::fs::remove_file(&tmp);
        Error::Io {
            what: "cannot commit worker output",
            path: path.to_path_buf(),
            source,
        }
    })
}

fn worker_io_err(what: impl Into<String>, source: std::io::Error) -> Error {
    Error::Worker {
        what: what.into(),
        source,
    }
}

fn worker_msg_err(what: impl Into<String>) -> Error {
    Error::Worker {
        what: what.into(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid worker protocol"),
    }
}

/// Persistent single-document worker loop: binds `Pdfium` and loads `pdf_path`
/// once, then serves newline-delimited JSON commands (`start`, `end`, `out`)
/// from stdin.
///
/// # Errors
///
/// Returns an error if `libpdfium` cannot bind, `pdf_path` cannot open, or
/// writing a chunk JSON / ack fails.
pub fn run_persistent_worker_loop(
    pdf_path: &Path,
    assets_dir: &Path,
    opts: &ParseOptions,
) -> Result<(), Error> {
    use std::io::{BufRead, Write};

    let bindings = Pdfium::bind_to_library(crate::pdfium_lib_path())
        .map_err(|e| Error::Pdfium(format!("bind libpdfium: {e:?}")))?;
    let pdfium = Pdfium::new(bindings);
    let doc = pdfium
        .load_pdf_from_file(pdf_path, None)
        .map_err(|e| Error::Pdfium(format!("open pdf: {e:?}")))?;

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| worker_io_err("reading worker command", e))?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let cmd: PersistentWorkerCmd = serde_json::from_str(line)
            .map_err(|e| worker_msg_err(format!("malformed worker command: {e}")))?;
        validate_worker_range(cmd.start, cmd.end)?;
        let results = process_loaded_range(&doc, pdf_path, cmd.start, cmd.end, assets_dir, opts);
        let json = serde_json::to_string(&results)
            .map_err(|e| Error::Json(format!("serializing worker results: {e}")))?;
        write_json_atomic(&cmd.out, &json)?;
        writeln!(stdout, "OK {}:{}", cmd.start, cmd.end)
            .map_err(|e| worker_io_err("acking worker chunk", e))?;
        stdout
            .flush()
            .map_err(|e| worker_io_err("flushing worker ack", e))?;
    }
    Ok(())
}

/// Persistent multi-document batch worker loop: binds `Pdfium` once for the
/// process lifetime, caches the most recently opened `PdfDocument`, and serves
/// newline-delimited JSON commands from stdin.
///
/// # Errors
///
/// Returns an error if `libpdfium` cannot bind or stdin/stdout I/O fails.
pub fn run_batch_worker_loop(opts: &ParseOptions) -> Result<(), Error> {
    use std::io::{BufRead, Write};

    let bindings = Pdfium::bind_to_library(crate::pdfium_lib_path())
        .map_err(|e| Error::Pdfium(format!("bind libpdfium: {e:?}")))?;
    let pdfium = Pdfium::new(bindings);
    let mut cached: Option<(PathBuf, PdfDocument<'_>)> = None;

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| worker_io_err("reading batch worker command", e))?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let cmd: BatchWorkerCmd = serde_json::from_str(line)
            .map_err(|e| worker_msg_err(format!("malformed batch worker command: {e}")))?;
        validate_worker_range(cmd.start, cmd.end)?;

        let need_open = cached
            .as_ref()
            .is_none_or(|(cached_path, _)| cached_path != &cmd.pdf_path);
        if need_open {
            // Drop the prior document before loading the next.
            drop(cached.take());
            let doc = pdfium
                .load_pdf_from_file(&cmd.pdf_path, None)
                .map_err(|e| Error::Pdfium(format!("open pdf: {e:?}")))?;
            cached = Some((cmd.pdf_path.clone(), doc));
        }
        let Some((_, doc)) = cached.as_ref() else {
            unreachable!("cached just populated");
        };
        let results = process_loaded_range(
            doc,
            &cmd.pdf_path,
            cmd.start,
            cmd.end,
            &cmd.assets_dir,
            opts,
        );
        let json = serde_json::to_string(&results)
            .map_err(|e| Error::Json(format!("serializing batch worker results: {e}")))?;
        write_json_atomic(&cmd.out_path, &json)?;
        writeln!(stdout, "OK {}:{}:{}", cmd.job_idx, cmd.start, cmd.end)
            .map_err(|e| worker_io_err("acking batch worker chunk", e))?;
        stdout
            .flush()
            .map_err(|e| worker_io_err("flushing batch worker ack", e))?;
    }
    Ok(())
}

fn validate_worker_range(start: usize, end: usize) -> Result<(), Error> {
    if start == 0 || end < start {
        return Err(worker_msg_err(format!("invalid range {start}:{end}")));
    }
    Ok(())
}

struct BatchChunk {
    job_idx: usize,
    start: usize,
    end: usize,
}

struct BatchWorker {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    in_flight: Option<BatchChunk>,
    alive: bool,
}

impl Drop for BatchWorker {
    fn drop(&mut self) {
        self.stdin = None;
        if self.alive {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// Parse multiple PDFs while sharing a single PDFium binding (when single-worker)
/// or a single persistent pool of `--worker-batch` subprocesses (when multi-worker).
pub fn parse_pdfs_batch(
    jobs: &[BatchJob<'_>],
    opts: &ParseOptions,
) -> Vec<Result<ParseOutcome, Error>> {
    if jobs.is_empty() {
        return Vec::new();
    }
    if let Err(e) = opts.validate() {
        return jobs
            .iter()
            .map(|_| Err(Error::InvalidOption(e.to_string())))
            .collect();
    }
    if jobs.len() == 1 {
        return vec![parse_pdf(
            jobs[0].pdf_path,
            jobs[0].output_md_path,
            jobs[0].assets_dir,
            opts,
        )];
    }

    let bindings = match Pdfium::bind_to_library(crate::pdfium_lib_path()) {
        Ok(b) => b,
        Err(e) => {
            let msg = format!("bind libpdfium: {e:?}");
            return jobs
                .iter()
                .map(|_| Err(Error::Pdfium(msg.clone())))
                .collect();
        }
    };
    let pdfium = Pdfium::new(bindings);
    let effective_plain = opts.plain || crate::page::plain_output();

    // Inspect page counts once using a single PDFium binding. If single-worker,
    // parse each PDF right away using the same already-open PdfDocument.
    if opts.num_workers <= 1 {
        return jobs
            .iter()
            .map(|job| {
                let t0 = Instant::now();
                let doc = pdfium
                    .load_pdf_from_file(job.pdf_path, None)
                    .map_err(|e| Error::Pdfium(format!("open pdf: {e:?}")))?;
                let total_pages = doc.pages().len() as usize;
                if total_pages == 0 {
                    return Err(Error::EmptyDocument(job.pdf_path.to_path_buf()));
                }
                if opts.write_files && !effective_plain {
                    std::fs::create_dir_all(job.assets_dir)
                        .map_err(Error::io("cannot create assets directory", job.assets_dir))?;
                }
                let mut collected = Collector::default();
                for r in
                    process_loaded_range(&doc, job.pdf_path, 1, total_pages, job.assets_dir, opts)
                {
                    collected.absorb(r);
                }
                finalize_batch_job(
                    job,
                    total_pages,
                    collected,
                    t0.elapsed().as_secs_f64(),
                    opts,
                    effective_plain,
                )
            })
            .collect();
    }

    // Plan chunks across every valid PDF.
    let mut job_states: Vec<Option<(usize, Instant, Collector)>> = Vec::with_capacity(jobs.len());
    let mut outcomes: Vec<Option<Result<ParseOutcome, Error>>> =
        (0..jobs.len()).map(|_| None).collect();
    let mut queue = std::collections::VecDeque::<BatchChunk>::new();

    for (job_idx, job) in jobs.iter().enumerate() {
        let t0 = Instant::now();
        let doc = match pdfium.load_pdf_from_file(job.pdf_path, None) {
            Ok(d) => d,
            Err(e) => {
                outcomes[job_idx] = Some(Err(Error::Pdfium(format!("open pdf: {e:?}"))));
                job_states.push(None);
                continue;
            }
        };
        let total_pages = doc.pages().len() as usize;
        if total_pages == 0 {
            outcomes[job_idx] = Some(Err(Error::EmptyDocument(job.pdf_path.to_path_buf())));
            job_states.push(None);
            continue;
        }
        if opts.write_files && !effective_plain {
            if let Err(e) = std::fs::create_dir_all(job.assets_dir)
                .map_err(Error::io("cannot create assets directory", job.assets_dir))
            {
                outcomes[job_idx] = Some(Err(e));
                job_states.push(None);
                continue;
            }
        }
        let chunks = plan_chunks(total_pages, opts.num_workers);
        for (start, end) in chunks {
            queue.push_back(BatchChunk {
                job_idx,
                start,
                end,
            });
        }
        job_states.push(Some((total_pages, t0, Collector::default())));
    }
    drop(pdfium);

    if queue.is_empty() {
        return outcomes
            .into_iter()
            .map(|o| o.unwrap_or_else(|| Err(Error::EmptyDocument(PathBuf::new()))))
            .collect();
    }

    if let Err(e) = run_batch_workers_pool(jobs, opts, &mut queue, &mut job_states) {
        let detail = e.to_string();
        let mut first = Some(e);
        for (job_idx, state) in job_states.into_iter().enumerate() {
            if state.is_some() {
                let err = first.take().unwrap_or_else(|| Error::Worker {
                    what: format!("batch pool failed: {detail}"),
                    source: std::io::Error::other(detail.clone()),
                });
                outcomes[job_idx] = Some(Err(err));
            }
        }
        return outcomes
            .into_iter()
            .enumerate()
            .map(|(i, o)| {
                o.unwrap_or_else(|| Err(Error::EmptyDocument(jobs[i].pdf_path.to_path_buf())))
            })
            .collect();
    }

    for (job_idx, state) in job_states.into_iter().enumerate() {
        if let Some((total_pages, t0, collected)) = state {
            outcomes[job_idx] = Some(finalize_batch_job(
                &jobs[job_idx],
                total_pages,
                collected,
                t0.elapsed().as_secs_f64(),
                opts,
                effective_plain,
            ));
        }
    }

    outcomes
        .into_iter()
        .enumerate()
        .map(|(i, o)| {
            o.unwrap_or_else(|| Err(Error::EmptyDocument(jobs[i].pdf_path.to_path_buf())))
        })
        .collect()
}

fn finalize_batch_job(
    job: &BatchJob<'_>,
    total_pages: usize,
    collected: Collector,
    elapsed: f64,
    opts: &ParseOptions,
    effective_plain: bool,
) -> Result<ParseOutcome, Error> {
    let Collector { results, metrics } = collected;
    let (final_output, pages, blocks) = stitch(
        results,
        total_pages,
        doc_stem(job.pdf_path),
        effective_plain,
    );
    if opts.write_files {
        if let Some(parent) = job.output_md_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(Error::io("cannot create output directory", parent))?;
            }
        }
        std::fs::write(job.output_md_path, &final_output).map_err(Error::io(
            "cannot write markdown output",
            job.output_md_path,
        ))?;
    }
    print_summary(
        job.pdf_path,
        job.output_md_path,
        job.assets_dir,
        total_pages,
        &metrics,
        elapsed,
    );
    Ok(ParseOutcome {
        metrics,
        pages,
        markdown: final_output,
        blocks,
    })
}

fn run_batch_workers_pool(
    jobs: &[BatchJob<'_>],
    opts: &ParseOptions,
    queue: &mut std::collections::VecDeque<BatchChunk>,
    job_states: &mut [Option<(usize, Instant, Collector)>],
) -> Result<(), Error> {
    use std::io::{BufRead, BufReader, Write};

    let exe = worker_exe_path()?;
    let pool_size = opts.num_workers.max(1).min(queue.len());
    let share = opts.llm_concurrency.div_ceil(pool_size).max(2);
    let scratch = ScratchDir::create()?;
    let mut seq = 0usize;
    let mut next_out_path = |chunk: &BatchChunk| {
        seq += 1;
        scratch.path().join(format!(
            "batch_{}_{}_{}_{}.json",
            chunk.job_idx, chunk.start, chunk.end, seq
        ))
    };

    let (done_tx, done_rx) = mpsc::channel::<(usize, Option<(usize, usize, usize)>)>();
    let mut pool: Vec<(BatchWorker, PathBuf)> = Vec::with_capacity(pool_size);

    for slot in 0..pool_size {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--worker")
            .arg("--worker-batch")
            .arg("--input")
            .arg(jobs[0].pdf_path)
            .arg("--resolution")
            .arg(opts.resolution.to_string())
            .arg("--llm-concurrency")
            .arg(share.to_string())
            .env("PDFIUM_LIB_PATH", crate::pdfium_lib_path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        if !opts.image_summary {
            cmd.arg("--no-image-summary");
        }
        if opts.include_blocks {
            cmd.arg("--emit-blocks");
        }
        if !opts.write_files {
            cmd.arg("--no-write-files");
        }
        if opts.plain || crate::page::plain_output() {
            cmd.env("PDF_PLAIN", "1");
        }
        match &opts.llm {
            Some(llm) => {
                cmd.env("LLM_BASE_URL", &llm.base_url)
                    .env("LLM_API_KEY", &llm.api_key)
                    .env("LLM_MODEL", &llm.model);
            }
            None => {
                cmd.env("PDF_NO_LLM", "1");
            }
        }
        let mut child = cmd.spawn().map_err(|source| Error::Worker {
            what: format!("starting {}", exe.display()),
            source,
        })?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            unreachable!("worker stdin and stdout are piped");
        };
        let tx = done_tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let ack = line.strip_prefix("OK ").and_then(|rest| {
                    let mut it = rest.trim().splitn(3, ':');
                    Some((
                        it.next()?.parse().ok()?,
                        it.next()?.parse().ok()?,
                        it.next()?.parse().ok()?,
                    ))
                });
                let _ = tx.send((slot, ack));
            }
            let _ = tx.send((slot, None));
        });
        pool.push((
            BatchWorker {
                child,
                stdin: Some(stdin),
                in_flight: None,
                alive: true,
            },
            PathBuf::new(),
        ));
    }
    drop(done_tx);

    let assign_batch = |worker: &mut BatchWorker,
                        out_buf: &mut PathBuf,
                        queue: &mut std::collections::VecDeque<BatchChunk>,
                        make_out: &mut dyn FnMut(&BatchChunk) -> PathBuf| {
        if !worker.alive {
            return;
        }
        let Some(chunk) = queue.pop_front() else {
            worker.stdin = None;
            return;
        };
        let out_p = make_out(&chunk);
        let job = &jobs[chunk.job_idx];
        let cmd = BatchWorkerCmd {
            job_idx: chunk.job_idx,
            start: chunk.start,
            end: chunk.end,
            pdf_path: job.pdf_path.to_path_buf(),
            assets_dir: job.assets_dir.to_path_buf(),
            out_path: out_p.clone(),
        };
        let Ok(mut cmd_line) = serde_json::to_string(&cmd) else {
            queue.push_front(chunk);
            worker.alive = false;
            worker.stdin = None;
            return;
        };
        cmd_line.push('\n');
        let ok = worker.stdin.as_mut().is_some_and(|s| {
            s.write_all(cmd_line.as_bytes())
                .and_then(|()| s.flush())
                .is_ok()
        });
        if ok {
            *out_buf = out_p;
            worker.in_flight = Some(chunk);
        } else {
            queue.push_front(chunk);
            worker.alive = false;
            worker.stdin = None;
        }
    };

    for (worker, out_buf) in &mut pool {
        assign_batch(worker, out_buf, queue, &mut next_out_path);
    }

    let mut outstanding = pool.iter().filter(|(w, _)| w.in_flight.is_some()).count();
    while outstanding > 0 {
        let Ok((slot, finished)) = done_rx.recv() else {
            break;
        };
        match finished {
            Some(ack) => {
                let Some(chunk) = pool[slot].0.in_flight.take() else {
                    eprintln!(
                        "\n[Warning] batch worker {slot} sent spurious ack {ack:?}; ignoring"
                    );
                    continue;
                };
                let expected = (chunk.job_idx, chunk.start, chunk.end);
                if let Some(Some((_, _, collected))) = job_states.get_mut(chunk.job_idx) {
                    if ack != expected {
                        eprintln!(
                            "\n[Warning] batch worker {slot} reported {ack:?} while assigned {expected:?}; failing assigned chunk"
                        );
                        collected.fail_chunk(
                            (chunk.start, chunk.end),
                            &format!("batch worker {slot} ack mismatch: reported {ack:?}"),
                        );
                    } else {
                        collect_worker_output(
                            &pool[slot].1,
                            (chunk.start, chunk.end),
                            collected,
                            None,
                        );
                    }
                }
                outstanding -= 1;
                let (ref mut worker, ref mut out_buf) = pool[slot];
                assign_batch(worker, out_buf, queue, &mut next_out_path);
                if worker.in_flight.is_some() {
                    outstanding += 1;
                }
            }
            None => {
                pool[slot].0.alive = false;
                pool[slot].0.stdin = None;
                if let Some(chunk) = pool[slot].0.in_flight.take() {
                    let status = pool[slot].0.child.wait().ok();
                    if let Some(Some((_, _, collected))) = job_states.get_mut(chunk.job_idx) {
                        collect_worker_output(
                            &pool[slot].1,
                            (chunk.start, chunk.end),
                            collected,
                            status,
                        );
                    }
                    outstanding -= 1;
                }
                for (worker, out_buf) in &mut pool {
                    if worker.alive && worker.in_flight.is_none() {
                        assign_batch(worker, out_buf, queue, &mut next_out_path);
                        if worker.in_flight.is_some() {
                            outstanding += 1;
                        }
                    }
                }
            }
        }
    }

    while let Some(chunk) = queue.pop_front() {
        if let Some(Some((_, _, collected))) = job_states.get_mut(chunk.job_idx) {
            collected.fail_chunk(
                (chunk.start, chunk.end),
                "no worker survived to parse this page",
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod chunk_tests {
    use super::*;
    use crate::page::TableBlockData;

    fn mk_block(page: usize, kind: &str, text: &str, level: Option<usize>) -> DocumentBlock {
        DocumentBlock {
            page,
            kind: kind.to_string(),
            bbox: [10.0, 10.0, 200.0, 30.0],
            text: text.to_string(),
            markdown: match (kind, level) {
                ("heading", Some(l)) => format!("{} {text}", "#".repeat(l)),
                _ => text.to_string(),
            },
            level,
            ordered: None,
            table: (kind == "table").then(|| TableBlockData {
                num_rows: 2,
                num_cols: 2,
                rows: vec![
                    vec![Some("A".into()), Some("B".into())],
                    vec![Some("1".into()), Some("2".into())],
                ],
                cells: Vec::new(),
                has_spans: false,
                html: "<table></table>".to_string(),
            }),
            image_path: None,
        }
    }

    #[test]
    fn chunk_blocks_keeps_tables_atomic_and_tracks_headings() {
        let long_para = "word ".repeat(30); // ~150 chars
        let blocks = vec![
            mk_block(1, "heading", "1. Overview", Some(1)),
            mk_block(1, "paragraph", &long_para, None),
            mk_block(1, "table", &long_para, None),
            mk_block(2, "heading", "2. Results", Some(1)),
            mk_block(2, "paragraph", "Short conclusion.", None),
        ];
        // ~40 tokens -> 160 chars budget forces split around table without breaking table
        let chunks = chunk_blocks(&blocks, 40, 0);
        assert!(chunks.len() >= 2);
        assert_eq!(chunks[0].heading_path, vec!["1. Overview"]);
        let tbl_chunk = chunks
            .iter()
            .find(|c| c.blocks.iter().any(|b| b.kind == "table"))
            .expect("table chunk present");
        assert!(tbl_chunk.blocks.iter().any(|b| b.table.is_some()));
        let last = chunks.last().expect("non-empty");
        assert_eq!(last.heading_path, vec!["2. Results"]);
        assert_eq!(last.pages, (2, 2));
    }
}
