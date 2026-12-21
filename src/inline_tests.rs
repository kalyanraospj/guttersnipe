//! Unit tests for [`super`]'s emphasis and line joining. Split into its own file
//! to keep `inline.rs` under the project's 500-line limit; included via `#[path]`
//! so it still compiles as `inline::tests` and can reach private items.

use super::*;

/// A line whose words carry the given bold flags. `bold_flags` is indexed by
/// word, matching [`Line::bold_words`].
fn mkline(text: &str, bold_flags: &[bool]) -> Line {
    Line {
        text: text.to_string(),
        x0: 72.0,
        x1: 400.0,
        top: 100.0,
        bottom: 112.0,
        size: 12.0,
        bold: if bold_flags.is_empty() {
            0.0
        } else {
            bold_flags.iter().filter(|b| **b).count() as f64 / bold_flags.len() as f64
        },
        bold_words: bold_flags.to_vec(),
        hyphenated: false,
        upright: true,
        // Stream order is irrelevant to these tests; every fixture line
        // reports the same position.
        stream_first: 0,
    }
}

#[test]
fn test_run_in_lead_in_is_wrapped() {
    // Corpus doc A p5: only the arm label is bold.
    let line = mkline(
        "SoC (Arm A; control): Platinum-based chemotherapy",
        &[true, true, true, true, false, false],
    );
    assert_eq!(
        emphasized_from(&line, 0),
        "**SoC (Arm A; control):** Platinum-based chemotherapy"
    );
}

#[test]
fn test_nothing_bold_borrows_the_text() {
    let line = mkline("ordinary body text here", &[false, false, false, false]);
    let out = emphasized_from(&line, 0);
    assert!(
        matches!(out, Cow::Borrowed(_)),
        "allocated for a plain line"
    );
    assert_eq!(out, "ordinary body text here");
}

#[test]
fn test_wholly_bold_line_gets_no_emphasis() {
    // "wikipedia_rust_language.pdf": the monospace code blocks report weight 600,
    // so a whole comment line is "bold". Emphasis needs roman text on the same
    // line to contrast against, or it is just noise.
    let line = mkline(
        "// This will output \"The value of foo is 10\"",
        &[true, true, true, true, true, true, true, true, true, true],
    );
    assert_eq!(
        emphasized_from(&line, 0),
        "// This will output \"The value of foo is 10\""
    );
}

#[test]
fn test_bold_run_at_the_end_closes() {
    let line = mkline("see Table 3 BOLD TAIL", &[false, false, false, true, true]);
    assert_eq!(emphasized_from(&line, 0), "see Table 3 **BOLD TAIL**");
}

#[test]
fn test_two_separate_runs() {
    let line = mkline("A plain B plain", &[true, false, true, false]);
    assert_eq!(emphasized_from(&line, 0), "**A** plain **B** plain");
}

#[test]
fn test_skip_words_drops_a_list_marker() {
    // The bullet glyph is word 0 and may itself be bold; dropping it by index
    // rather than by text is what keeps `**` off the marker.
    let line = mkline(
        "\u{2022} SoC (Arm A): dose",
        &[true, true, true, true, false],
    );
    assert_eq!(emphasized_from(&line, 1), "**SoC (Arm A):** dose");
    assert_eq!(words_from(&line, 1), "SoC (Arm A): dose");
}

#[test]
fn test_hyphenated_line_gets_no_emphasis() {
    // A closing `**` after "investi-" would stop `join_lines_with` rejoining the
    // word. Keeping the word intact wins.
    let mut line = mkline("we investi-", &[false, true]);
    line.hyphenated = true;
    assert_eq!(emphasized_from(&line, 0), "we investi-");
}

#[test]
fn test_flag_count_mismatch_falls_back() {
    // Defensive: a `Line` built by hand with the wrong number of flags must not
    // panic or misplace markers.
    let line = mkline("three words here", &[true]);
    assert_eq!(emphasized_from(&line, 0), "three words here");
}

#[test]
fn test_join_rejoins_a_line_break_hyphen() {
    let mut first = mkline("we investi-", &[false, false]);
    first.hyphenated = true;
    let lines = vec![first, mkline("gate the prevalence", &[false, false, false])];
    assert_eq!(join_lines(&lines), "we investigate the prevalence");
}

#[test]
fn test_join_with_emphasis_on_the_second_line_only() {
    let lines = vec![
        mkline("plain first line", &[false, false, false]),
        mkline("BOLD tail here", &[true, false, false]),
    ];
    let out = join_lines_with(&lines, |_, l| emphasized_from(l, 0));
    assert_eq!(out, "plain first line\n**BOLD** tail here");
}

// ------------------------------------------------------- Markdown escaping

#[test]
fn test_escape_inline_defuses_span_syntax() {
    assert_eq!(escape_inline("plain text here"), "plain text here");
    assert_eq!(escape_inline("a*b"), "a\\*b");
    assert_eq!(escape_inline("snake_case_name"), "snake\\_case\\_name");
    assert_eq!(escape_inline("use `code`"), "use \\`code\\`");
    assert_eq!(escape_inline("see [1] and [2]"), "see \\[1\\] and \\[2\\]");
    assert_eq!(escape_inline("a\\b"), "a\\\\b");
    // The one that could swallow the rest of the document.
    assert_eq!(escape_inline("<!-- not a comment"), "\\<!-- not a comment");
}

/// Escaping must not change the space structure: `emphasized_from` pairs the
/// escaped line's words with `bold_words` positionally.
#[test]
fn test_escape_inline_preserves_word_count() {
    for s in ["a*b c_d `e`", "no specials at all", "*** _ [x]"] {
        assert_eq!(
            escape_inline(s).split(' ').count(),
            s.split(' ').count(),
            "word count changed for {s:?}"
        );
    }
}

#[test]
fn test_defuse_block_openers_on_body_text() {
    // Constructs that would change the shape of the document.
    assert_eq!(defuse_block_openers("# not a heading"), "\\# not a heading");
    assert_eq!(defuse_block_openers("> not a quote"), "\\> not a quote");
    assert_eq!(defuse_block_openers("| not a table"), "\\| not a table");
    assert_eq!(defuse_block_openers("``` not a fence"), "\\``` not a fence");
    assert_eq!(defuse_block_openers("--- not a rule"), "\\--- not a rule");
    assert_eq!(defuse_block_openers("- not an item"), "\\- not an item");
    assert_eq!(defuse_block_openers("1. not an item"), "1\\. not an item");
    assert_eq!(defuse_block_openers("12) not an item"), "12\\) not an item");
    // Every line of a multi-line paragraph starts a line of output.
    assert_eq!(
        defuse_block_openers("ordinary first line\n# second line"),
        "ordinary first line\n\\# second line"
    );
}

#[test]
fn test_defuse_block_openers_leaves_prose_alone() {
    for s in [
        "ordinary prose",
        "the value was 1.5 mg", // digits, but no space after the dot
        "step 1.",              // marker not at line start
        "a - b",                // dash mid-line
        "2020 was the year",    // bare year
        "-5.2 degrees",         // no space after the dash
        "**already bold**",     // our own emphasis must survive
    ] {
        assert_eq!(defuse_block_openers(s), s, "rewrote {s:?}");
    }
}

/// The composition that matters: emphasis is inserted after inline escaping, so
/// the `**` is the only live Markdown in a rendered paragraph.
#[test]
fn test_emphasis_survives_escaping() {
    let line = mkline("BOLD a*b tail", &[true, false, false]);
    assert_eq!(emphasized_from(&line, 0), "**BOLD** a\\*b tail");
}

#[test]
fn test_join_keeps_compound_hyphen_without_newline() {
    let mut first = mkline("using severe non-", &[false, false, false]);
    first.hyphenated = true;
    let second = mkline("prednisone therapy", &[false, false]);
    assert_eq!(
        join_lines(&[first, second]),
        "using severe non-prednisone therapy"
    );

    let mut self_line = mkline("a self-", &[false, false]);
    self_line.hyphenated = true;
    let cont = mkline("contained module", &[false, false]);
    assert_eq!(join_lines(&[self_line, cont]), "a self-contained module");
}

#[test]
fn test_join_compound_hyphen_before_uppercase_keeps_newline() {
    let mut first = mkline("severe non-", &[false, false]);
    first.hyphenated = true;
    let second = mkline("Prednisone", &[false]);
    assert_eq!(join_lines(&[first, second]), "severe non-\nPrednisone");
}

#[test]
fn test_join_non_etheless_vs_non_ethical() {
    let mut non1 = mkline("non-", &[false]);
    non1.hyphenated = true;
    let etheless = mkline("etheless important", &[false, false]);
    assert_eq!(join_lines(&[non1, etheless]), "nonetheless important");

    let mut non2 = mkline("non-", &[false]);
    non2.hyphenated = true;
    let ethical = mkline("ethical behavior", &[false, false]);
    assert_eq!(join_lines(&[non2, ethical]), "non-ethical behavior");
}

#[test]
fn test_bold_symbol_only_runs_are_not_wrapped() {
    // Simulates TeX CMSY10 minus sign reported bold on odl_01030000000144.
    let line = mkline(
        "M \u{2212} Q(h) = e \u{2212} 2.7525",
        &[false, true, false, false, false, true, false],
    );
    assert_eq!(
        emphasized_from(&line, 0),
        "M \u{2212} Q(h) = e \u{2212} 2.7525"
    );

    // Standalone punctuation/bullet runs are also skipped.
    let punct = mkline("Item + = \u{2022} value", &[false, true, true, true, false]);
    assert_eq!(emphasized_from(&punct, 0), "Item + = \u{2022} value");
}

#[test]
fn test_bold_alphanumeric_runs_keep_trailing_punctuation() {
    let note = mkline("Note: see details", &[true, false, false]);
    assert_eq!(emphasized_from(&note, 0), "**Note:** see details");

    let lead = mkline(
        "Filtered task names. Continue here.",
        &[true, true, true, false, false],
    );
    assert_eq!(
        emphasized_from(&lead, 0),
        "**Filtered task names.** Continue here."
    );
}

#[test]
fn test_join_lines_tracked_offsets_plain_and_hyphenated() {
    let slice = |s: &str, start: usize, end: usize| -> String {
        s.chars().skip(start).take(end - start).collect()
    };

    // Plain multi-line with multi-byte UTF-8.
    let lines = vec![
        mkline("Café résumé", &[false, false]),
        mkline("Second line", &[false, false]),
    ];
    let (joined, spans) = join_lines_tracked(&lines);
    assert_eq!(joined, "Café résumé\nSecond line");
    assert_eq!(spans.len(), 2);
    assert_eq!(
        slice(&joined, spans[0].char_start, spans[0].char_end),
        "Café résumé"
    );
    assert_eq!(
        slice(&joined, spans[1].char_start, spans[1].char_end),
        "Second line"
    );

    // Soft-hyphen rejoined word drops hyphen from line 0 span end.
    let mut h1 = mkline("we investi-", &[false, false]);
    h1.hyphenated = true;
    let h2 = mkline("gate the result", &[false, false, false]);
    let (hjoined, hspans) = join_lines_tracked(&[h1, h2]);
    assert_eq!(hjoined, "we investigate the result");
    assert_eq!(
        slice(&hjoined, hspans[0].char_start, hspans[0].char_end),
        "we investi"
    );
    assert_eq!(
        slice(&hjoined, hspans[1].char_start, hspans[1].char_end),
        "gate the result"
    );

    // Compound hyphen kept intact.
    let mut c1 = mkline("self-", &[false]);
    c1.hyphenated = true;
    let c2 = mkline("contained module", &[false, false]);
    let (cjoined, cspans) = join_lines_tracked(&[c1, c2]);
    assert_eq!(cjoined, "self-contained module");
    assert_eq!(
        slice(&cjoined, cspans[0].char_start, cspans[0].char_end),
        "self-"
    );
    assert_eq!(
        slice(&cjoined, cspans[1].char_start, cspans[1].char_end),
        "contained module"
    );
}
