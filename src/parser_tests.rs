//! Unit tests for the pure halves of document orchestration: placeholder
//! substitution, OCR-fallback precedence, the worker completion protocol, and
//! metric rollup. Everything here runs without PDFium.

use super::*;

const TOKEN: &str = "\x00SUMMARY_1_2\x00";

fn tokens(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn page(page_num: usize) -> PageResult {
    PageResult {
        page_num,
        ..PageResult::default()
    }
}

/// A draft whose local parse produced `local [TOKEN]` with one figure, and which
/// was routed to the OCR fallback.
fn awaiting(fatal: Option<&str>, fallback: Option<(FallbackOutcome, f64)>) -> Draft {
    let mut result = page(1);
    result.used_fallback = true;
    result.image_summaries_count = 1;
    let mut draft = Draft::new(result, format!("local {TOKEN}"));
    draft.tokens = tokens(&[(TOKEN, "the summary")]);
    draft.awaiting_fallback = true;
    draft.fallback_fatal = fatal.map(str::to_string);
    draft.fallback = fallback;
    draft
}

// ------------------------------------------------------------- fill_tokens

#[test]
fn fill_tokens_without_tokens_returns_the_input() {
    assert_eq!(fill_tokens("plain text", &HashMap::new()), "plain text");
}

#[test]
fn fill_tokens_substitutes_every_known_token() {
    let md = format!("a {TOKEN} b {TOKEN} c");
    assert_eq!(fill_tokens(&md, &tokens(&[(TOKEN, "S")])), "a S b S c");
}

#[test]
fn fill_tokens_leaves_an_unknown_token_verbatim() {
    let md = format!("a {TOKEN} b");
    assert_eq!(fill_tokens(&md, &HashMap::new()), md);
}

#[test]
fn fill_tokens_leaves_an_unterminated_token_verbatim() {
    let md = "a \x00SUMMARY_1_2 and no closing nul";
    assert_eq!(fill_tokens(md, &tokens(&[(TOKEN, "S")])), md);
}

/// PDFium text can carry a NUL of its own; it must not desynchronize the scan.
#[test]
fn fill_tokens_survives_a_stray_nul_before_a_token() {
    let md = format!("x\x00y {TOKEN}");
    assert_eq!(fill_tokens(&md, &tokens(&[(TOKEN, "S")])), "x\x00y S");
}

// ---------------------------------------------------------------- finalize

#[test]
fn finalize_without_fallback_fills_tokens_and_succeeds() {
    let mut draft = Draft::new(page(1), format!("local {TOKEN}"));
    draft.tokens = tokens(&[(TOKEN, "the summary")]);
    let r = finalize(draft);
    assert!(r.success);
    assert_eq!(r.markdown, "local the summary");
}

#[test]
fn finalize_without_fallback_keeps_a_recorded_error() {
    let r = finalize(Draft::new(
        PageResult::failure(3, "boom".to_string()),
        String::new(),
    ));
    assert!(!r.success);
    assert_eq!(r.error.as_deref(), Some("boom"));
}

#[test]
fn finalize_render_failure_after_local_failure_is_a_failure() {
    let r = finalize(awaiting(
        Some("no text"),
        Some((FallbackOutcome::PrepFailed("render".into()), 0.5)),
    ));
    assert!(!r.success);
    assert_eq!(
        r.error.as_deref(),
        Some("Local engine exception: no text. LLM recovery exception: render")
    );
    assert_eq!(r.fallback_secs, 0.5);
}

#[test]
fn finalize_render_failure_keeps_the_local_page() {
    let r = finalize(awaiting(
        None,
        Some((FallbackOutcome::PrepFailed("render".into()), 0.5)),
    ));
    assert!(r.success);
    assert_eq!(
        r.markdown,
        "local the summary\n\n<!-- LLM OCR fallback exception: render -->"
    );
}

#[test]
fn finalize_ocr_success_replaces_the_page() {
    let r = finalize(awaiting(
        None,
        Some((FallbackOutcome::Transcribed("OCR TEXT".into(), 3), 2.0)),
    ));
    assert!(r.success);
    assert_eq!(r.markdown, "OCR TEXT");
    assert_eq!(r.image_summaries_count, 3);
    assert_eq!(r.fallback_secs, 2.0);
}

#[test]
fn finalize_ocr_success_after_local_failure_replaces_the_page() {
    let r = finalize(awaiting(
        Some("no text"),
        Some((FallbackOutcome::Transcribed("OCR TEXT".into(), 0), 2.0)),
    ));
    assert!(r.success);
    assert_eq!(r.markdown, "OCR TEXT");
}

fn llm_failed() -> Option<(FallbackOutcome, f64)> {
    Some((
        FallbackOutcome::LlmFailed("LLM Fallback Exception: LLM API error 400".into()),
        1.0,
    ))
}

/// One comment, not two nested: the inner `-->` used to close the outer comment
/// and leave a stray ` -->` in the rendered page.
#[test]
fn finalize_llm_failure_keeps_the_local_page() {
    let r = finalize(awaiting(None, llm_failed()));
    assert!(r.success);
    assert_eq!(
        r.markdown,
        "local the summary\n\n<!-- LLM OCR fallback attempted but failed: \
         LLM Fallback Exception: LLM API error 400 -->"
    );
    assert_eq!(r.image_summaries_count, 1, "the local figure count stands");
    assert_eq!(r.fallback_secs, 1.0);
}

/// Nothing parsed locally and nothing came back from the model: a failed page,
/// as it already was when the render failed. It used to report success with the
/// LLM's failure comment as the page's entire content.
#[test]
fn finalize_llm_failure_after_local_failure_is_a_failure() {
    let r = finalize(awaiting(Some("no text"), llm_failed()));
    assert!(!r.success);
    assert_eq!(
        r.error.as_deref(),
        Some("Local engine exception: no text. LLM recovery exception: LLM Fallback Exception: LLM API error 400")
    );
}

#[test]
fn finalize_lost_ocr_job_after_local_failure_is_a_failure() {
    let r = finalize(awaiting(Some("no text"), None));
    assert!(!r.success);
    assert_eq!(
        r.error.as_deref(),
        Some("Local engine exception: no text. LLM recovery produced no result.")
    );
}

#[test]
fn finalize_lost_ocr_job_keeps_the_local_page() {
    let r = finalize(awaiting(None, None));
    assert!(r.success);
    assert_eq!(
        r.markdown,
        "local the summary\n\n<!-- LLM OCR fallback produced no result -->"
    );
}

// ------------------------------------------------------- worker protocol

#[test]
fn parse_done_line_reads_a_completion() {
    assert_eq!(parse_done_line("OK 3:9"), Some((3, 9)));
    assert_eq!(parse_done_line("OK  17:1508 "), Some((17, 1508)));
}

#[test]
fn parse_done_line_rejects_anything_else() {
    for line in ["", "3:9", "OK", "OK 3", "OK a:b", "ok 3:9", "OK 3:9:1"] {
        assert_eq!(parse_done_line(line), None, "{line:?}");
    }
}

#[cfg(unix)]
#[test]
fn describe_exit_names_the_cause() {
    use std::os::unix::process::ExitStatusExt;
    let from_raw = std::process::ExitStatus::from_raw;
    assert_eq!(describe_exit(from_raw(0)), "exited 0");
    assert_eq!(describe_exit(from_raw(101 << 8)), "exited 101");
    assert_eq!(describe_exit(from_raw(9)), "killed by signal 9");
}

// ----------------------------------------------------------------- absorb

#[test]
fn collector_rolls_up_metrics_and_keys_by_page() {
    let mut collected = Collector::default();

    let mut ok = page(1);
    ok.success = true;
    ok.image_summaries_count = 2;
    ok.elapsed_local = 0.25;
    ok.used_fallback = true;
    ok.fallback_secs = 1.5;
    ok.summary_cache_hits = 1;
    ok.summary_cache_misses = 2;
    collected.absorb(ok);
    collected.absorb(PageResult::failure(2, "bad"));

    assert_eq!(collected.results.len(), 2);
    assert!(collected.results[&1].success && !collected.results[&2].success);
    let m = &collected.metrics;
    assert_eq!(m.failures, 1);
    assert_eq!(m.pages_scanned, 1);
    assert_eq!(m.total_image_summaries, 2, "failed pages add no summaries");
    assert_eq!((m.cache_hits, m.cache_misses), (1, 2));
    assert_eq!(m.local_secs, 0.25);
    assert_eq!(m.fallback_secs, 1.5);
}

#[test]
fn collector_fails_every_page_of_a_chunk() {
    let mut collected = Collector::default();
    collected.fail_chunk((4, 6), "worker died");
    assert_eq!(collected.metrics.failures, 3);
    for p in 4..=6 {
        assert_eq!(collected.results[&p].error.as_deref(), Some("worker died"));
    }
}

// ----------------------------------------------------------------- stitch

fn stitch_input() -> HashMap<usize, PageResult> {
    let mut ok = page(1);
    ok.success = true;
    ok.markdown = "Body one".to_string();
    HashMap::from([(1, ok), (2, PageResult::failure(2, "bad glyphs"))])
}

#[test]
fn stitch_marks_pages_and_explains_the_missing_ones() {
    let (doc, pages, _) = stitch(stitch_input(), 3, "doc", false);
    assert_eq!(
        doc,
        "<!-- PAGE_ID: doc_page_1 -->\n\nBody one\n\n---\n\n\
         <!-- Failed to parse page 2: bad glyphs -->\n\n---\n\n\
         <!-- Page 3 omitted from build sequence due to complete worker loss -->"
    );
    let ids: Vec<&str> = pages.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["doc_page_1", "doc_page_2", "doc_page_3"]);
    assert_eq!(pages[0].1, "Body one", "returned pages carry no marker");
    assert_eq!(pages[1].1, "<!-- Failed to parse page 2: bad glyphs -->");
}

#[test]
fn stitch_in_plain_mode_drops_only_the_markers() {
    let (doc, _, _) = stitch(stitch_input(), 2, "doc", true);
    assert_eq!(
        doc,
        "Body one\n\n---\n\n<!-- Failed to parse page 2: bad glyphs -->"
    );
}

// ------------------------------------------------------------------ errors

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gs_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

#[test]
fn resolve_output_paths_keeps_the_cause_of_a_missing_input() {
    let dir = scratch_dir("resolve_missing");
    let missing = dir.join("absent.pdf");
    match resolve_output_paths(&missing, None, None) {
        Err(Error::Input { path, source }) => {
            assert_eq!(path, missing);
            assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("expected Error::Input, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolve_output_paths_rejects_a_directory() {
    let dir = scratch_dir("resolve_dir");
    assert!(matches!(
        resolve_output_paths(&dir, None, None),
        Err(Error::NotAFile(_))
    ));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn validate_rejects_zero_resolution_and_zero_concurrency() {
    assert!(ParseOptions::default().validate().is_ok());
    for opts in [
        ParseOptions {
            resolution: 0,
            ..ParseOptions::default()
        },
        ParseOptions {
            llm_concurrency: 0,
            ..ParseOptions::default()
        },
    ] {
        assert!(matches!(opts.validate(), Err(Error::InvalidOption(_))));
    }
}

/// Validation comes first, so a bad option is reported as such rather than as
/// whatever the render at 0 DPI would have done, and without PDFium.
#[test]
fn parse_pdf_validates_before_opening_the_document() {
    let opts = ParseOptions {
        resolution: 0,
        ..ParseOptions::default()
    };
    let err = parse_pdf(
        Path::new("/nonexistent/input.pdf"),
        Path::new("/nonexistent/out.md"),
        Path::new("/nonexistent/assets"),
        &opts,
    )
    .map(|_| ())
    .expect_err("resolution 0 must be rejected");
    assert!(matches!(err, Error::InvalidOption(_)), "{err:?}");
}

// -------------------------------------------------------------- scratch dir

#[test]
fn scratch_dir_is_private_unique_and_removed_on_drop() {
    let a = ScratchDir::create().expect("create");
    let b = ScratchDir::create().expect("create");
    assert_ne!(a.path(), b.path(), "one directory per parse");
    let kept = a.path().to_path_buf();
    std::fs::write(kept.join("pages_1_16.json"), "[]").expect("write inside");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&kept).expect("stat").permissions().mode();
        assert_eq!(mode & 0o077, 0, "no access for group or others: {mode:o}");
    }
    drop(a);
    assert!(!kept.exists(), "removed with its contents");
}
