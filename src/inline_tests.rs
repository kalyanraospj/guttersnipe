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
