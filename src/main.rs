//! CLI entry point, ported from `main()` in pdf_parser.py. Runs in one of two
//! modes: the default orchestrator, or a hidden `--worker` mode that parses a
//! single page range (spawned by the orchestrator for parallelism, since PDFium
//! is not thread-safe and must be confined to one instance per process).

use anyhow::Context;
use clap::Parser;
use guttersnipe::parser::{
    parse_pdf, process_page_range, resolve_output_paths_with, run_batch_worker_loop,
    run_persistent_worker_loop, ParseOptions, DEFAULT_LLM_CONCURRENCY, DEFAULT_MAX_CHUNK_TOKENS,
    DEFAULT_RESOLUTION,
};
use guttersnipe::LlmConfig;
use std::path::{Path, PathBuf};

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

    /// Trailing prose blocks carried over as overlap between consecutive RAG chunks.
    #[arg(long, default_value_t = 0)]
    chunk_overlap: usize,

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
fn validate(args: &Args) -> anyhow::Result<()> {
    if args.resolution == 0 {
        anyhow::bail!("--resolution must be at least 1 DPI");
    }
    if args.llm_concurrency == 0 {
        anyhow::bail!("--llm-concurrency must be at least 1 (use --no-llm to disable the LLM)");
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
    let opts = ParseOptions {
        resolution: args.resolution,
        llm: resolve_llm(args),
        num_workers,
        image_summary: !args.no_image_summary && !args.no_llm,
        llm_concurrency: args.llm_concurrency,
        plain: args.plain,
        write_files: args.format == OutputFormat::Markdown,
        include_blocks: args.format == OutputFormat::Json,
    };

    let outcome = parse_pdf(&input_path, &output_md_path, &assets_dir, &opts)?;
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
        let json_text = outcome.to_json(args.max_chunk_tokens, args.chunk_overlap)?;
        std::fs::write(&json_path, json_text)
            .with_context(|| format!("writing JSON output to {}", json_path.display()))?;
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
}
