//! Unit tests for [`super`]'s list recovery. Split into its own file to keep
//! `lists.rs` under the project's 500-line limit; included via `#[path]` so it
//! still compiles as `lists::tests` and can reach private items.
//!
//! Every fixture reduces a geometry actually measured in this repo's corpus; the
//! document is named in each test so a threshold change can be re-measured
//! against the same page rather than re-guessed.

use super::*;

/// A line at `x`, with the marker (if any) already part of `text` as word 0.
/// Only `text` and `x0` matter to this module.
fn mkline(text: &str, x: f64) -> Line {
    Line {
        text: text.to_string(),
        x0: x,
        x1: x + 200.0,
        top: 100.0,
        bottom: 112.0,
        size: 12.0,
        bold: 0.0,
        bold_words: text.split(' ').map(|_| false).collect(),
        hyphenated: false,
        upright: true,
        // Stream order is irrelevant to these tests; every fixture line
        // reports the same position.
        stream_first: 0,
    }
}

fn all(lines: &[Line]) -> Vec<usize> {
    (0..lines.len()).collect()
}

#[test]
fn test_bullet_glyphs_parse() {
    for glyph in ["\u{2022}", "\u{25CF}", "\u{25E6}", "\u{2013}", "-", "*"] {
        assert_eq!(parse_marker(glyph), Some(Marker::Bullet), "glyph {glyph:?}");
    }
    // Not a whole word: an en dash opening a negative number or a range.
    assert_eq!(parse_marker("-5.2"), None);
    assert_eq!(parse_marker("\u{2013}12"), None);
}

#[test]
fn test_symbol_font_pua_bullet_parses() {
    // Corpus doc A p5: Word sets its default bullet in
    // the Symbol font, and PDFium reports it as U+F0B7 -- so matching only
    // U+2022 found zero bullets anywhere in this corpus, even though
    // `pdf_inspector` shows them as `•`.
    assert_eq!(parse_marker("\u{f0b7}"), Some(Marker::Bullet));
    assert_eq!(parse_marker("\u{f0a7}"), Some(Marker::Bullet));
    // Only as a lone glyph: a PUA char inside a word is a subset-font letter.
    assert_eq!(parse_marker("\u{f0b7}SoC"), None);
}

#[test]
fn test_ordered_markers_parse_and_keep_their_text() {
    for word in ["1.", "12.", "1)", "(1)", "a.", "b)", "(c)", "(iv)", "(II)"] {
        assert_eq!(
            parse_marker(word),
            Some(Marker::Ordered(word.to_string())),
            "word {word:?}"
        );
    }
    // A bare roman numeral is a name initial far more often than a marker, and a
    // four-digit number is a year.
    assert_eq!(parse_marker("I."), Some(Marker::Ordered("I.".to_string()))); // single letter
    assert_eq!(parse_marker("iv."), None);
    assert_eq!(parse_marker("2020."), None);
    assert_eq!(parse_marker("word"), None);
    assert_eq!(parse_marker("1"), None); // no delimiter
}

#[test]
fn test_bullet_list_with_hanging_continuations() {
    // Corpus doc A p5: bullet at x=84.96 (the body
    // margin), item text at 106.32, continuations hanging there too.
    let lines = vec![
        mkline(
            "\u{2022} SoC (Arm A; control): Platinum-based chemotherapy every",
            84.96,
        ),
        mkline(
            "3 weeks for a maximum of 6 cycles with durvalumab placebo.",
            106.32,
        ),
        mkline(
            "\u{2022} SoC + D (Arm B): Platinum-based chemotherapy Q3W for a",
            84.96,
        ),
        mkline("maximum of 6 cycles with 1120 mg durvalumab.", 106.32),
    ];
    let segs = split_lists(&lines, &all(&lines)).expect("a list");
    assert_eq!(
        segs,
        vec![
            Segment::Item {
                start: 0,
                end: 1,
                level: 0,
                marker: Marker::Bullet
            },
            Segment::Item {
                start: 2,
                end: 3,
                level: 0,
                marker: Marker::Bullet
            },
        ]
    );
}

#[test]
fn test_ordered_siblings_confirm_each_other() {
    // "fallback_test_doc.pdf" p1: three single-line items flush at x=46, no
    // hanging indent to corroborate them -- the siblings are the only evidence.
    let lines = vec![
        mkline("1. Fast execution using local pdfplumber extraction.", 46.0),
        mkline("2. Extraction of paragraphs based on block flow.", 46.0),
        mkline("3. Low latency and extremely low cost execution.", 46.0),
    ];
    let segs = split_lists(&lines, &all(&lines)).expect("a list");
    assert_eq!(segs.len(), 3);
    assert!(matches!(
        &segs[2],
        Segment::Item { start: 2, end: 2, level: 0, marker: Marker::Ordered(m) } if m == "3."
    ));
}

#[test]
fn test_lone_numbered_sentence_is_not_a_list() {
    // No sibling at its left edge and nothing hanging under it. A sentence, not
    // a one-item list.
    let lines = vec![
        mkline(
            "Randomisation was stratified according to the following.",
            84.96,
        ),
        mkline(
            "1. of the patients had measurable disease at baseline.",
            84.96,
        ),
        mkline(
            "Tumour assessments were then performed every 9 weeks.",
            84.96,
        ),
    ];
    assert_eq!(split_lists(&lines, &all(&lines)), None);
}

#[test]
fn test_lone_bullet_is_a_list() {
    // A bullet glyph needs no corroboration: nothing else puts one at the start
    // of a line.
    let lines = vec![mkline("\u{2022} Serum concentrations of durvalumab", 336.0)];
    let segs = split_lists(&lines, &all(&lines)).expect("a list");
    assert_eq!(
        segs,
        vec![Segment::Item {
            start: 0,
            end: 0,
            level: 0,
            marker: Marker::Bullet
        }]
    );
}

#[test]
fn test_nested_bullets_take_two_levels() {
    // Corpus doc B (statistical methods appendix) p11: an outer
    // list at x=336 with a nested one at x=354.
    let lines = vec![
        mkline("\u{2022} Change from baseline in:", 336.0),
        mkline(
            "\u{2022} Physical functioning score of the EORTC QLQ-C30",
            354.0,
        ),
        mkline(
            "\u{2022} Role functioning score of the EORTC QLQ-C30",
            354.0,
        ),
    ];
    let segs = split_lists(&lines, &all(&lines)).expect("a list");
    let levels: Vec<usize> = segs
        .iter()
        .map(|s| match s {
            Segment::Item { level, .. } => *level,
            Segment::Prose { .. } => usize::MAX,
        })
        .collect();
    assert_eq!(levels, vec![0, 1, 1]);
}

#[test]
fn test_prose_after_a_list_is_its_own_segment() {
    // The list ends where a line returns to the marker's own left edge.
    let lines = vec![
        mkline("\u{2022} first item", 84.96),
        mkline("continuation of the first item", 106.32),
        mkline("\u{2022} second item", 84.96),
        mkline(
            "Tumour assessments were then performed every 9 weeks.",
            84.96,
        ),
    ];
    let segs = split_lists(&lines, &all(&lines)).expect("a list");
    assert_eq!(
        segs,
        vec![
            Segment::Item {
                start: 0,
                end: 1,
                level: 0,
                marker: Marker::Bullet
            },
            Segment::Item {
                start: 2,
                end: 2,
                level: 0,
                marker: Marker::Bullet
            },
            Segment::Prose { start: 3, end: 3 },
        ]
    );
}

#[test]
fn test_deeper_than_three_edges_clamps() {
    let lines = vec![
        mkline("\u{2022} level one", 40.0),
        mkline("\u{2022} level two", 60.0),
        mkline("\u{2022} level three", 80.0),
        mkline("\u{2022} level four clamps to three", 100.0),
    ];
    let segs = split_lists(&lines, &all(&lines)).expect("a list");
    let levels: Vec<usize> = segs
        .iter()
        .map(|s| match s {
            Segment::Item { level, .. } => *level,
            Segment::Prose { .. } => usize::MAX,
        })
        .collect();
    assert_eq!(levels, vec![0, 1, 2, 2]);
    assert_eq!(indent(2), "    ");
}

#[test]
fn test_starts_with_bullet_only_matches_bullets() {
    assert!(starts_with_bullet("\u{2022} an item"));
    // A numbered heading must not be mistaken for a list item here, or
    // `structure::heading_level` would refuse to mark it.
    assert!(!starts_with_bullet("5. ETHICS"));
    assert!(!starts_with_bullet("Disease Background"));
}

#[test]
fn test_proportional_numeral_jitter_stays_flat() {
    let lines = vec![
        mkline("1. Front Matter", 72.4),
        mkline("2. Intro", 70.8),
        mkline("7. SIFTing", 72.0),
        mkline("8. Evaluating", 70.7),
    ];
    let segs = split_lists(&lines, &all(&lines)).expect("a list");
    let levels: Vec<usize> = segs
        .iter()
        .map(|s| match s {
            Segment::Item { level, .. } => *level,
            Segment::Prose { .. } => usize::MAX,
        })
        .collect();
    assert_eq!(levels, vec![0, 0, 0, 0]);
}
