//! CLI entry point, ported from `main()` in pdf_parser.py. Runs in one of two
//! modes: the default orchestrator, or a hidden `--worker` mode that parses a
//! single page range (spawned by the orchestrator for parallelism, since PDFium
//! is not thread-safe and must be confined to one instance per process).

use anyhow::Context;
use clap::{ArgAction, Parser};
use pdf4rag::chunking::{
    ChunkConfig, ChunkStrategy, SizeUnit, DEFAULT_CHILD_OVERLAP, DEFAULT_CHILD_SIZE,
    DEFAULT_PARENT_OVERLAP, DEFAULT_PARENT_SIZE, DEFAULT_SPATIAL_GAP_PT,
};
use pdf4rag::highlight::{
    parse_highlight_color, save_highlighted_pages, HighlightOptions, DEFAULT_HIGHLIGHT_DPI,
};
use pdf4rag::parser::{
    parse_pdf, process_page_range, resolve_output_paths_with, run_batch_worker_loop,
    run_persistent_worker_loop, ParseOptions, DEFAULT_LLM_CONCURRENCY, DEFAULT_MAX_CHUNK_TOKENS,
    DEFAULT_RESOLUTION,
};
use pdf4rag::LlmConfig;
use std::path::{Path, PathBuf};
use std::str::FromStr;

#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Markdown,
    Json,
}

#[derive(Parser, Debug)]
#[command(
    about = "Local page-parallel, layout-aware PDF parser, table formatter and visual asset cropper."
)]
struct Args {
    /// Path to the local PDF file to read.
    #[arg(short = 'i', long)]
    input: PathBuf,

    /// Optional path to output Markdown file. Defaults to <input>/<input>.md.
    #[arg(short = 'o', long)]
    output: Option<PathBuf>,

    /// Directory for the Markdown and its `extracted_assets/` subdir. Defaults
    /// to <input_dir>/<input_stem>/. Created if missing.
    #[arg(long)]
    output_dir: Option<PathBuf>,

    /// Number of concurrent worker processes. Defaults to CPU core count.
    #[arg(short = 'w', long)]
    num_workers: Option<usize>,

    /// Resolution in DPI for saving cropped visuals.
    #[arg(short = 'r', long, default_value_t = DEFAULT_RESOLUTION)]
    resolution: u32,

    /// Base URL of an OpenAI-compatible API, e.g. https://api.openai.com/v1.
    /// Falls back to LLM_BASE_URL, then OPENAI_BASE_URL.
    #[arg(long)]
    base_url: Option<String>,

    /// API key for that endpoint. Falls back to LLM_API_KEY, then OPENAI_API_KEY.
    #[arg(short = 'k', long)]
    api_key: Option<String>,

    /// Vision model for OCR fallback and figure summaries. Falls back to
    /// LLM_MODEL. The LLM is used only when base URL, key and model are all set.
    #[arg(short = 'm', long)]
    model: Option<String>,

    /// Skip LLM image/figure summarization (scanned-page OCR fallback still runs).
    #[arg(long)]
    no_image_summary: bool,

    /// LLM requests allowed in flight across the whole document. Split
    /// between concurrently running worker processes. 1 = fully serial.
    #[arg(long, default_value_t = DEFAULT_LLM_CONCURRENCY)]
    llm_concurrency: usize,

    /// Flat intra-line word-gap tolerance in points. Used only where a glyph
    /// reports no font size; otherwise --x-tolerance-ratio governs.
    #[arg(long)]
    x_tolerance: Option<f64>,

    /// Inter-line tolerance in points: glyphs within this much of each other
    /// vertically are one line.
    #[arg(long)]
    y_tolerance: Option<f64>,

    /// Intra-line word-gap tolerance as a fraction of font size. 0 disables it
    /// and falls back to the flat --x-tolerance.
    #[arg(long)]
    x_tolerance_ratio: Option<f64>,

    /// Emit flat text: no `#` heading markers, no blank lines between
    /// paragraphs. Reverts prose extraction to plain line joining.
    #[arg(long)]
    no_structure: bool,

    /// Parse fully locally: no LLM figure summaries, no scanned-page OCR
    /// fallback. Implies --no-image-summary and makes the run offline and
    /// deterministic.
    #[arg(long)]
    no_llm: bool,

    /// Emit document content only: no `<!-- PAGE_ID -->` markers, no figure
    /// placeholder links or summary comments, no blank-page marker. Figures are
    /// not cropped at all, which also skips the page render they need. Genuine
    /// failure comments are still emitted.
    #[arg(long)]
    plain: bool,

    /// Output format: `markdown` (default) or `json` (structured blocks with
    /// bounding boxes, colspan/rowspan tables, and semantic RAG chunks).
    #[arg(long, value_enum, default_value_t = OutputFormat::Markdown)]
    format: OutputFormat,

    /// Maximum approximate token budget (~4 chars/token) per RAG chunk in JSON output.
    #[arg(long, default_value_t = DEFAULT_MAX_CHUNK_TOKENS)]
    max_chunk_tokens: usize,

    /// Trailing prose blocks carried over as overlap between consecutive RAG chunks
    /// (or overlap in `--chunk-size-unit` when `--chunk-size` or a non-default strategy is set).
    #[arg(long, default_value_t = 0)]
    chunk_overlap: usize,

    /// Chunking strategy: `structure`, `fixed`, `recursive`, `sentence`, `page`,
    /// `layout`, `parent_child` (`parent-child`), or `semantic`.
    #[arg(long, default_value = "structure")]
    chunk_strategy: String,

    /// Optional ready-made chunking preset: `rag-default` (structure, 384 tokens),
    /// `citation-fine` (sentence, 3 sentences, overlap 1), or `long-context`
    /// (parent_child, 1024/256 tokens). Explicit flags override preset defaults.
    #[arg(long)]
    chunk_preset: Option<String>,

    /// Target chunk size measured in `--chunk-size-unit`. Overrides `--max-chunk-tokens` when set.
    #[arg(long)]
    chunk_size: Option<usize>,

    /// Unit for `--chunk-size`, `--chunk-overlap`, and `--min-chunk-size`:
    /// `tokens`, `chars`, `words`, `sentences`, or `pages`.
    #[arg(long, default_value = "tokens")]
    chunk_size_unit: String,

    /// Minimum chunk size; undersized trailing chunks merge into their neighbor when safe.
    #[arg(long, default_value_t = 0)]
    min_chunk_size: usize,

    /// Keep table blocks atomic (never split across chunks).
    #[arg(long, default_value_t = true, action = ArgAction::Set)]
    keep_tables_atomic: bool,

    /// Keep figure blocks atomic (never split across chunks).
    #[arg(long, default_value_t = true, action = ArgAction::Set)]
    keep_figures_atomic: bool,

    /// Prepend active heading breadcrumb to each chunk's text and markdown.
    #[arg(long)]
    prepend_heading_path: bool,

    /// Comma-separated custom delimiters for `--chunk-strategy recursive` (supports `\n`).
    #[arg(long)]
    separators: Option<String>,

    /// Number of pages per chunk for `--chunk-strategy page`.
    #[arg(long, default_value_t = 1)]
    pages_per_chunk: usize,

    /// Overlapping pages between consecutive chunks for `--chunk-strategy page`.
    #[arg(long, default_value_t = 0)]
    page_overlap: usize,

    /// Vertical gap in PDF points triggering a split in `--chunk-strategy layout`.
    #[arg(long, default_value_t = DEFAULT_SPATIAL_GAP_PT)]
    spatial_gap_pt: f64,

    /// Parent chunk size for `--chunk-strategy parent_child`.
    #[arg(long, default_value_t = DEFAULT_PARENT_SIZE)]
    parent_size: usize,

    /// Parent chunk overlap for `--chunk-strategy parent_child`.
    #[arg(long, default_value_t = DEFAULT_PARENT_OVERLAP)]
    parent_overlap: usize,

    /// Child chunk size for `--chunk-strategy parent_child`.
    #[arg(long, default_value_t = DEFAULT_CHILD_SIZE)]
    child_size: usize,

    /// Child chunk overlap for `--chunk-strategy parent_child`.
    #[arg(long, default_value_t = DEFAULT_CHILD_OVERLAP)]
    child_overlap: usize,

    /// Cosine-similarity break threshold `(0.0, 1.0]` for `--chunk-strategy semantic`.
    #[arg(long)]
    similarity_threshold: Option<f64>,

    /// Similarity percentile cutoff `(0.0, 100.0)` for `--chunk-strategy semantic`.
    #[arg(long)]
    similarity_percentile: Option<f64>,

    /// Sliding context window radius for `--chunk-strategy semantic`.
    #[arg(long, default_value_t = 1)]
    buffer_size: usize,

    /// OpenAI-compatible embedding model id for `--chunk-strategy semantic`.
    #[arg(long)]
    embedding_model: Option<String>,

    /// Allow falling back to deterministic pure-Rust TF-IDF embeddings when no endpoint is configured.
    #[arg(long)]
    lexical_fallback: bool,

    /// Directory to write yellow-highlighted PDF page PNGs for chunk source traceability.
    #[arg(long)]
    highlight_dir: Option<PathBuf>,

    /// Which chunk indices to highlight: `all` or comma-separated 0-based indices (e.g. `0,2,5`).
    #[arg(long, default_value = "all")]
    highlight_chunks: String,

    /// Optional 1-based page filter for `--highlight-dir` (e.g. `1,3` or `2-4`).
    /// Highlights only chunks overlapping those pages.
    #[arg(long)]
    highlight_pages: Option<String>,

    /// Render DPI for highlighted page PNGs (`36..=600`).
    #[arg(long, default_value_t = DEFAULT_HIGHLIGHT_DPI)]
    highlight_dpi: u32,

    /// Highlight tint color (`#RRGGBB`, `#RRGGBBAA`, `R,G,B`, or `R,G,B,A`).
    #[arg(long, default_value = "#FFE60060")]
    highlight_color: String,

    /// Optional crop margin in PDF points around highlighted spans.
    #[arg(long)]
    highlight_crop_margin: Option<f64>,

    // --- Hidden worker-mode flags (used internally for parallelism) ---
    #[arg(long, hide = true)]
    worker: bool,
    #[arg(long, hide = true)]
    emit_blocks: bool,
    #[arg(long, hide = true)]
    no_write_files: bool,
    #[arg(long, hide = true)]
    range: Option<String>,
    #[arg(long, hide = true)]
    assets_dir: Option<PathBuf>,
    #[arg(long, hide = true)]
    worker_out: Option<PathBuf>,
    /// Serve page ranges from stdin instead of parsing one `--range` and exiting,
    /// so the document is opened once per worker rather than once per chunk.
    #[arg(long, hide = true)]
    worker_persistent: bool,
    /// Persistent multi-document batch worker reading newline-delimited JSON commands.
    #[arg(long, hide = true)]
    worker_batch: bool,
}

fn main() {
    let args = Args::parse();
    export_tuning_flags(&args);

    let result = validate(&args).and_then(|()| {
        if args.worker {
            run_worker(&args)
        } else {
            run_orchestrator(&args)
        }
    });
    if let Err(e) = result {
        eprintln!("[!] {e:#}");
        std::process::exit(1);
    }
}

/// Reject argument values that would otherwise produce nonsense downstream
/// rather than an error.
fn build_chunk_config(args: &Args) -> anyhow::Result<ChunkConfig> {
    let mut cfg = ChunkConfig::default();
    let mut preset_set_strategy = false;
    let mut preset_set_size = false;
    if let Some(preset) = &args.chunk_preset {
        match preset.trim().to_ascii_lowercase().as_str() {
            "rag-default" | "rag_default" => {
                cfg.strategy = ChunkStrategy::Structure;
                cfg.chunk_size = DEFAULT_MAX_CHUNK_TOKENS;
                cfg.size_unit = SizeUnit::Tokens;
                preset_set_strategy = true;
                preset_set_size = true;
            }
            "citation-fine" | "citation_fine" => {
                cfg.strategy = ChunkStrategy::Sentence;
                cfg.chunk_size = 3;
                cfg.chunk_overlap = 1;
                cfg.size_unit = SizeUnit::Sentences;
                preset_set_strategy = true;
                preset_set_size = true;
            }
            "long-context" | "long_context" => {
                cfg.strategy = ChunkStrategy::ParentChild;
                cfg.parent_size = DEFAULT_PARENT_SIZE;
                cfg.parent_overlap = DEFAULT_PARENT_OVERLAP;
                cfg.child_size = DEFAULT_CHILD_SIZE;
                cfg.child_overlap = DEFAULT_CHILD_OVERLAP;
                cfg.size_unit = SizeUnit::Tokens;
                preset_set_strategy = true;
                preset_set_size = true;
            }
            other => {
                anyhow::bail!(
                    "unknown --chunk-preset {other:?}; expected one of: rag-default, citation-fine, long-context"
                );
            }
        }
    }

    let strategy = if preset_set_strategy && args.chunk_strategy == "structure" {
        cfg.strategy
    } else {
        ChunkStrategy::from_str(&args.chunk_strategy)?
    };
    let size_unit = if preset_set_size && args.chunk_size_unit == "tokens" {
        cfg.size_unit
    } else {
        SizeUnit::from_str(&args.chunk_size_unit)?
    };
    let legacy_structure = !preset_set_size
        && args.chunk_size.is_none()
        && strategy == ChunkStrategy::Structure
        && size_unit == SizeUnit::Tokens;
    cfg.strategy = strategy;
    cfg.size_unit = size_unit;
    if let Some(sz) = args.chunk_size {
        cfg.chunk_size = sz;
    } else if !preset_set_size {
        cfg.chunk_size = args.max_chunk_tokens;
    }
    if !legacy_structure && (args.chunk_overlap > 0 || !preset_set_size) {
        cfg.chunk_overlap = args.chunk_overlap;
    }
    cfg.min_chunk_size = args.min_chunk_size;
    cfg.keep_tables_atomic = args.keep_tables_atomic;
    cfg.keep_figures_atomic = args.keep_figures_atomic;
    cfg.include_heading_path = true;
    cfg.prepend_heading_path = args.prepend_heading_path;
    cfg.overlap_blocks = legacy_structure.then_some(args.chunk_overlap);
    cfg.pages_per_chunk = args.pages_per_chunk;
    cfg.page_overlap = args.page_overlap;
    cfg.spatial_gap_pt = args.spatial_gap_pt;
    cfg.parent_size = args.parent_size;
    cfg.parent_overlap = args.parent_overlap;
    cfg.child_size = args.child_size;
    cfg.child_overlap = args.child_overlap;
    cfg.similarity_threshold = args.similarity_threshold;
    cfg.similarity_percentile = args.similarity_percentile;
    cfg.buffer_size = args.buffer_size;
    cfg.lexical_fallback = args.lexical_fallback;
    cfg.embedding_base_url = args.base_url.clone();
    cfg.embedding_api_key = args.api_key.clone();
    cfg.embedding_model = args.embedding_model.clone();
    if let Some(seps) = &args.separators {
        let parsed: Vec<String> = seps
            .split(',')
            .map(|s| s.replace("\\n", "\n").replace("\\t", "\t"))
            .filter(|s| !s.is_empty())
            .collect();
        if !parsed.is_empty() {
            cfg.separators = parsed;
        }
    }
    cfg.validate()?;
    Ok(cfg)
}

/// Parse a 1-based page filter spec such as `"1,3"` or `"2-4"`.
fn parse_page_filter(spec: &str) -> anyhow::Result<std::collections::HashSet<usize>> {
    let mut pages = std::collections::HashSet::new();
    for part in spec.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            let start = a
                .trim()
                .parse::<usize>()
                .with_context(|| format!("invalid page range start {a:?} in --highlight-pages"))?;
            let end = b
                .trim()
                .parse::<usize>()
                .with_context(|| format!("invalid page range end {b:?} in --highlight-pages"))?;
            if start == 0 || end < start {
                anyhow::bail!("invalid page range {p:?} in --highlight-pages");
            }
            for pg in start..=end {
                pages.insert(pg);
            }
        } else {
            let pg = p
                .parse::<usize>()
                .with_context(|| format!("invalid page number {p:?} in --highlight-pages"))?;
            if pg == 0 {
                anyhow::bail!("--highlight-pages numbers are 1-based (got 0)");
            }
            pages.insert(pg);
        }
    }
    if pages.is_empty() {
        anyhow::bail!("--highlight-pages cannot be empty");
    }
    Ok(pages)
}

fn build_highlight_options(args: &Args) -> anyhow::Result<HighlightOptions> {
    let color = parse_highlight_color(&args.highlight_color)?;
    let opts = HighlightOptions {
        dpi: args.highlight_dpi,
        color,
        crop_margin_pt: args.highlight_crop_margin,
        ..HighlightOptions::default()
    };
    opts.validate()?;
    Ok(opts)
}

fn select_chunk_indices(spec: &str, total: usize) -> anyhow::Result<Vec<usize>> {
    let trimmed = spec.trim();
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok((0..total).collect());
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let idx = p
            .parse::<usize>()
            .with_context(|| format!("invalid chunk index {p:?} in --highlight-chunks"))?;
        if idx >= total {
            anyhow::bail!("--highlight-chunks index {idx} out of range (total chunks: {total})");
        }
        out.push(idx);
    }
    Ok(out)
}

fn validate(args: &Args) -> anyhow::Result<()> {
    if args.resolution == 0 {
        anyhow::bail!("--resolution must be at least 1 DPI");
    }
    if args.llm_concurrency == 0 {
        anyhow::bail!("--llm-concurrency must be at least 1 (use --no-llm to disable the LLM)");
    }
    if !args.worker {
        let _ = build_chunk_config(args)?;
        if args.highlight_dir.is_some() {
            let _ = build_highlight_options(args)?;
            if let Some(pf) = &args.highlight_pages {
                let _ = parse_page_filter(pf)?;
            }
        }
    }
    Ok(())
}

/// Publish the extraction tuning flags as the env vars `TextTolerance::default`
/// and `structure::structure_enabled` read. Going through the environment rather
/// than a `ParseOptions` field is what makes them reach the worker subprocesses:
/// children inherit it, so the flags need no plumbing through the spawn closure.
/// Called in worker mode too, harmlessly -- the vars are already set there by
/// inheritance.
fn export_tuning_flags(args: &Args) {
    for (var, val) in [
        ("PDF_X_TOLERANCE", args.x_tolerance),
        ("PDF_Y_TOLERANCE", args.y_tolerance),
        ("PDF_X_TOLERANCE_RATIO", args.x_tolerance_ratio),
    ] {
        if let Some(v) = val {
            std::env::set_var(var, v.to_string());
        }
    }
    if args.no_structure {
        std::env::set_var("PDF_NO_STRUCTURE", "1");
    }
    if args.plain {
        std::env::set_var("PDF_PLAIN", "1");
    }
    if args.no_llm {
        // `LlmConfig::resolve` checks this first, here and in every child.
        std::env::set_var("PDF_NO_LLM", "1");
    }
}

/// Worker mode: parse one page range and write JSON results to --worker-out.
///
/// Every precondition is an error rather than an `expect`: a panicking worker
/// exits 101 with a Rust backtrace on the shared stderr, and the orchestrator --
/// which only checks whether the output file appeared -- reported that as
/// `worker output missing`, hiding the real cause.
fn run_worker(args: &Args) -> anyhow::Result<()> {
    if args.worker_batch {
        return Ok(run_batch_worker_loop(&worker_options(args))?);
    }
    if args.worker_persistent {
        let assets_dir = args
            .assets_dir
            .as_deref()
            .context("--worker requires --assets-dir")?;
        return Ok(run_persistent_worker_loop(
            &args.input,
            assets_dir,
            &worker_options(args),
        )?);
    }
    let range = args
        .range
        .as_deref()
        .context("--worker requires --range START:END")?;
    let range = parse_range(range)?;
    let assets_dir = args
        .assets_dir
        .as_deref()
        .context("--worker requires --assets-dir")?;
    let out = args
        .worker_out
        .as_deref()
        .context("--worker requires --worker-out")?;
    parse_range_to(args, assets_dir, &worker_options(args), range, out)
}

/// The options a worker parses with. The LLM configuration arrives through the
/// `LLM_*` environment the orchestrator set (or its `PDF_NO_LLM=1`), never argv,
/// and `--llm-concurrency` is this worker's share of the document-wide budget.
fn worker_options(args: &Args) -> ParseOptions {
    ParseOptions {
        resolution: args.resolution,
        llm: resolve_llm(args),
        num_workers: 1,
        image_summary: !args.no_image_summary,
        llm_concurrency: args.llm_concurrency,
        plain: args.plain,
        write_files: !args.no_write_files,
        include_blocks: args.emit_blocks,
    }
}

/// Parse one inclusive page range and write its JSON results to `out`, the file
/// the orchestrator reads back.
fn parse_range_to(
    args: &Args,
    assets_dir: &Path,
    opts: &ParseOptions,
    (start, end): (usize, usize),
    out: &Path,
) -> anyhow::Result<()> {
    let results = process_page_range(&args.input, start, end, assets_dir, opts);
    let json = serde_json::to_string(&results).context("serializing worker results")?;
    std::fs::write(out, json).with_context(|| format!("writing worker output to {}", out.display()))
}

/// Orchestrator mode: set up output dirs, resolve key, run parse_pdf.
fn run_orchestrator(args: &Args) -> anyhow::Result<()> {
    let (input_path, output_dir, assets_dir, output_md_path) = resolve_output_paths_with(
        &args.input,
        args.output.as_deref(),
        args.output_dir.as_deref(),
        args.format == OutputFormat::Markdown,
    )?;
    eprintln!(
        "[*] Output folder for this document: {}",
        output_dir.display()
    );

    let num_workers = args.num_workers.unwrap_or_else(num_cpus::get).max(1);
    eprintln!("[*] Using {num_workers} worker process(es) for parallel PDF parsing.");

    // Resolve once in the parent; workers get the result via the environment.
    // Absence is non-fatal: the local path degrades gracefully without an LLM.
    let need_blocks = args.format == OutputFormat::Json || args.highlight_dir.is_some();
    let opts = ParseOptions {
        resolution: args.resolution,
        llm: resolve_llm(args),
        num_workers,
        image_summary: !args.no_image_summary && !args.no_llm,
        llm_concurrency: args.llm_concurrency,
        plain: args.plain,
        write_files: args.format == OutputFormat::Markdown,
        include_blocks: need_blocks,
    };

    let outcome = parse_pdf(&input_path, &output_md_path, &assets_dir, &opts)?;
    let chunk_cfg = build_chunk_config(args)?;
    if args.format == OutputFormat::Json {
        let json_path = match &args.output {
            Some(_) => output_md_path,
            None => output_md_path.with_extension("json"),
        };
        if let Some(parent) = json_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
        }
        let json_text = outcome.to_json_with(&chunk_cfg, None)?;
        std::fs::write(&json_path, json_text)
            .with_context(|| format!("writing JSON output to {}", json_path.display()))?;
    }

    if let Some(highlight_dir) = &args.highlight_dir {
        let hl_opts = build_highlight_options(args)?;
        let chunks = outcome.chunks_with(&chunk_cfg, None)?;
        let mut indices = select_chunk_indices(&args.highlight_chunks, chunks.len())?;
        let page_filter = match &args.highlight_pages {
            Some(pf) => Some(parse_page_filter(pf)?),
            None => None,
        };
        let mut filtered_spans: Vec<(usize, Vec<pdf4rag::HighlightSpan>)> = Vec::new();
        for idx in indices.drain(..) {
            let spans: Vec<pdf4rag::HighlightSpan> = match &page_filter {
                Some(allowed) => chunks[idx]
                    .highlights
                    .iter()
                    .filter(|h| allowed.contains(&h.page))
                    .cloned()
                    .collect(),
                None => chunks[idx].highlights.clone(),
            };
            if !spans.is_empty() {
                filtered_spans.push((idx, spans));
            }
        }
        if let Some(source) = outcome.source.as_ref() {
            let refs: Vec<&[pdf4rag::HighlightSpan]> =
                filtered_spans.iter().map(|(_, s)| s.as_slice()).collect();
            let batch = pdf4rag::highlight_chunks(source, &refs, &hl_opts)?;
            for ((idx, _), rendered) in filtered_spans.into_iter().zip(batch) {
                save_highlighted_pages(&rendered, highlight_dir, &format!("chunk_{idx}"))?;
            }
        }
    }

    // A run in which nothing parsed is a failed run, not a successful one that
    // happens to contain only `<!-- Failed to parse page n -->` comments. It used
    // to exit 0, so no calling script could tell the difference -- a broken worker
    // binary looked exactly like a clean parse.
    //
    // A *partial* failure still exits 0 on purpose: a scanned page the LLM declined
    // is a normal outcome, and failing the whole run for it would be worse. It gets
    // a banner instead (see `print_summary`).
    if outcome.metrics.failures > 0 && outcome.metrics.failures >= outcome.pages.len() {
        anyhow::bail!(
            "every one of the {} pages failed to parse; see the warnings above",
            outcome.pages.len()
        );
    }
    Ok(())
}

fn resolve_llm(args: &Args) -> Option<LlmConfig> {
    LlmConfig::resolve(
        args.base_url.clone(),
        args.api_key.clone(),
        args.model.clone(),
    )
}

/// Parse a `START:END` worker range. Both bounds are required, 1-based and
/// inclusive.
///
/// Strict on purpose. The `unwrap_or` defaults this replaces turned
/// `--range 1:abc` into a silent one-page parse and `--range 5:2` into an empty
/// range — which the orchestrator then reported as
/// `<!-- Page n omitted from build sequence due to complete worker loss -->`,
/// with no error recorded anywhere.
fn parse_range(s: &str) -> anyhow::Result<(usize, usize)> {
    let (a, b) = s
        .split_once(':')
        .with_context(|| format!("--range must be START:END, got {s:?}"))?;
    let bound = |p: &str, which: &str| -> anyhow::Result<usize> {
        p.trim()
            .parse::<usize>()
            .with_context(|| format!("--range {which} {p:?} is not a page number"))
    };
    let start = bound(a, "start")?;
    let end = bound(b, "end")?;
    if start == 0 {
        anyhow::bail!("--range start must be 1 or greater (pages are 1-based), got {start}");
    }
    if end < start {
        anyhow::bail!("--range end {end} is before start {start}");
    }
    Ok((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_range_accepts_a_well_formed_range() {
        assert_eq!(parse_range("1:1").expect("valid"), (1, 1));
        assert_eq!(parse_range("17:1508").expect("valid"), (17, 1508));
        assert_eq!(parse_range(" 3 : 9 ").expect("valid"), (3, 9));
    }

    /// Each of these used to parse as `(1, 1)` or an empty range and produce a
    /// silently wrong document instead of an error.
    #[test]
    fn parse_range_rejects_what_it_used_to_swallow() {
        for bad in [
            "foo", "1:abc", "abc:1", "5:2", "0:3", "1", "", "1:2:3", ":", "1:", ":2", "-1:3",
        ] {
            assert!(
                parse_range(bad).is_err(),
                "--range {bad:?} must be rejected, not silently reinterpreted"
            );
        }
    }

    #[test]
    fn parse_page_filter_accepts_singles_and_ranges() {
        let set = parse_page_filter("1, 3-5, 8").expect("valid");
        assert_eq!(set, [1, 3, 4, 5, 8].into_iter().collect());
        for bad in ["", "0", "4-2", "abc", "1-x"] {
            assert!(parse_page_filter(bad).is_err(), "expected err for {bad:?}");
        }
    }
}
