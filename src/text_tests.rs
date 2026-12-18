//! Unit tests for [`super`]'s word/line extraction. Split into its own file to
//! keep `text.rs` under the project's 500-line limit; included via
//! `#[path]` so it still compiles as `text::tests` and can reach private items.

use super::*;

/// Default test char: 10pt font, which makes the default ratio tolerance
/// 0.15 * 10 = 1.5pt. Existing tests were written against a 3.0pt flat
/// tolerance with gaps either 0 or ~20pt, so they are unaffected.
fn mkchar(text: char, x0: f64, x1: f64, top: f64) -> Char {
    Char {
        text,
        x0,
        x1,
        top,
        bottom: top + 10.0,
        upright: true,
        size: 10.0,
        angle_deg: 0.0,
        rotated_bbox: None,
        bold: false,
        forced_word_start: false,
        line_break_hyphen: false,
    }
}

/// Test char with an explicit font size, for the ratio tests.
fn mkchar_sized(text: char, x0: f64, x1: f64, top: f64, size: f64) -> Char {
    Char {
        text,
        x0,
        x1,
        top,
        bottom: top + size,
        upright: true,
        size,
        angle_deg: 0.0,
        rotated_bbox: None,
        bold: false,
        forced_word_start: false,
        line_break_hyphen: false,
    }
}

/// Test char carrying PDFium's generated-space word-start hint.
fn mkchar_forced(text: char, x0: f64, x1: f64, top: f64, size: f64) -> Char {
    Char {
        text,
        x0,
        x1,
        top,
        bottom: top + size,
        upright: true,
        size,
        angle_deg: 0.0,
        rotated_bbox: None,
        bold: false,
        forced_word_start: true,
        line_break_hyphen: false,
    }
}

/// Test char flagged by PDFium as a line-break hyphen.
fn mkchar_hyphen(x0: f64, x1: f64, top: f64) -> Char {
    Char {
        text: '-',
        x0,
        x1,
        top,
        bottom: top + 10.0,
        upright: true,
        size: 10.0,
        angle_deg: 0.0,
        rotated_bbox: None,
        bold: false,
        forced_word_start: false,
        line_break_hyphen: true,
    }
}

#[test]
fn test_zero_ratio_falls_back_to_flat_x() {
    // `--x-tolerance-ratio 0` is the documented way to disable font-relative
    // gaps. Without the `x_ratio > 0.0` guard it yields a 0pt tolerance, which
    // splits every adjacent glyph pair into its own word -- the opposite of
    // "fall back to the flat value".
    let tol = TextTolerance {
        x: 3.0,
        y: 3.0,
        x_ratio: 0.0,
    };
    assert_eq!(tol.effective_x(10.0), 3.0);
    // A nonzero ratio still scales with the font, and still falls back when the
    // glyph reports no size.
    let scaled = TextTolerance {
        x_ratio: 0.15,
        ..tol
    };
    assert_eq!(scaled.effective_x(10.0), 1.5);
    assert_eq!(scaled.effective_x(0.0), 3.0);
}

#[test]
fn test_single_word() {
    let chars = vec![mkchar('H', 0.0, 8.0, 100.0), mkchar('i', 8.0, 12.0, 100.0)];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "Hi");
}

#[test]
fn test_two_words_by_gap() {
    // Gap of 20 between 'o' end (16) and 'W' start (36) > x_tol -> new word.
    let chars = vec![
        mkchar('H', 0.0, 8.0, 100.0),
        mkchar('o', 8.0, 16.0, 100.0),
        mkchar('W', 36.0, 44.0, 100.0),
        mkchar('o', 44.0, 52.0, 100.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "Ho Wo");
}

#[test]
fn test_two_lines() {
    let chars = vec![
        mkchar('A', 0.0, 8.0, 100.0),
        mkchar('B', 0.0, 8.0, 130.0), // far below -> new line
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "A\nB");
}

#[test]
fn test_explicit_whitespace_splits_word() {
    let chars = vec![
        mkchar('A', 0.0, 8.0, 100.0),
        mkchar(' ', 8.0, 11.0, 100.0),
        mkchar('B', 11.0, 19.0, 100.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "A B");
}

#[test]
fn test_chars_in_bbox_center() {
    let chars = vec![
        mkchar('A', 0.0, 8.0, 100.0),     // center (4,105) inside
        mkchar('Z', 500.0, 508.0, 100.0), // outside
    ];
    let bbox = BBox::new(0.0, 90.0, 100.0, 120.0);
    let inside = chars_in_bbox(&chars, &bbox);
    assert_eq!(inside.len(), 1);
    assert_eq!(inside[0].text, 'A');
}

#[test]
fn test_empty() {
    let empty: [Char; 0] = [];
    assert_eq!(extract_text(&empty, TextTolerance::default()), "");
}

#[test]
fn test_effective_x_scales_with_font_size() {
    let tol = TextTolerance::default();
    // 0.15 * 9.46 = 1.419
    assert!((tol.effective_x(9.46) - 1.419).abs() < 1e-6);
    // 0.15 * 20.0 = 3.0
    assert!((tol.effective_x(20.0) - 3.0).abs() < 1e-6);
}

#[test]
fn test_effective_x_falls_back_to_flat_when_size_unavailable() {
    let tol = TextTolerance::default();
    // A ratio times zero would be a 0.0 tolerance, which would split every
    // single character into its own word. Must fall back to the flat value.
    assert_eq!(tol.effective_x(0.0), DEFAULT_X_TOLERANCE);
    assert_eq!(tol.effective_x(-1.0), DEFAULT_X_TOLERANCE);
}

#[test]
fn test_no_space_glyph_document_splits_words() {
    // The reported bug, reduced. Real geometry from page 1 of
    // "Akenroye 2020.pdf": 9.46pt font, word gaps of ~1.85pt, and NO space
    // glyphs anywhere. Flat 3.0pt swallowed these gaps and emitted
    // "abcd" as one word; ratio 0.15 gives 1.419pt, so 1.85 > 1.419 splits.
    let s = 9.46;
    let chars = vec![
        mkchar_sized('a', 0.0, 5.0, 100.0, s),
        mkchar_sized('b', 5.0, 10.0, 100.0, s),
        // gap of 1.85 -> new word
        mkchar_sized('c', 11.85, 16.85, 100.0, s),
        mkchar_sized('d', 16.85, 21.85, 100.0, s),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "ab cd");
}

#[test]
fn test_flat_tolerance_still_glues_pinning_the_root_cause() {
    // Same 1.85pt-gap geometry, but routed down the FLAT path by reporting
    // size 0.0. This pins WHY the bug existed: 1.85 < 3.0 -> one word.
    //
    // Note you cannot force the flat path with `x_ratio: 0.0` on
    // positive-size chars -- that yields a 0.0 tolerance (ratio * size),
    // which splits on every gap instead of gluing.
    let chars = vec![
        mkchar_sized('a', 0.0, 5.0, 100.0, 0.0),
        mkchar_sized('b', 5.0, 10.0, 100.0, 0.0),
        mkchar_sized('c', 11.85, 16.85, 100.0, 0.0),
        mkchar_sized('d', 16.85, 21.85, 100.0, 0.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "abcd");
}

#[test]
fn test_large_font_kerning_does_not_oversplit() {
    // At 30pt type the ratio tolerance is 4.5pt, wider than the old flat
    // 3.0pt. A 3.5pt kern inside a word must NOT split -- this is the
    // over-splitting direction a flat tolerance got wrong.
    let s = 30.0;
    let chars = vec![
        mkchar_sized('A', 0.0, 20.0, 100.0, s),
        mkchar_sized('V', 23.5, 43.5, 100.0, s), // 3.5pt kern
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "AV");
}

#[test]
fn test_zero_size_chars_fall_back_to_flat_not_shattered() {
    // PDFium reports size 0 for some glyphs. With ratio*0 == 0 tolerance, every
    // gap here would split ("A B C") -- this upright, positive-gap geometry is
    // what the guard protects; whole-doc impact on the real corpus is ~600
    // fragments, not the per-character shattering the bound suggests.
    let chars = vec![
        mkchar_sized('A', 0.0, 8.0, 100.0, 0.0),
        mkchar_sized('B', 8.5, 16.5, 100.0, 0.0),
        mkchar_sized('C', 17.0, 25.0, 100.0, 0.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "ABC");
}

#[test]
fn test_scale_invariance_in_giant_user_space() {
    // benchmark/public_corpus/patent_us4405829_1980_scanned.pdf lives in a
    // user space with char widths ~4588 and font sizes in the thousands. A
    // flat 3.0pt tolerance is meaningless there; a ratio adapts. Same
    // proportions as test_no_space_glyph_document_splits_words, scaled 1000x.
    let s = 9460.0;
    let chars = vec![
        mkchar_sized('a', 0.0, 5000.0, 100.0, s),
        mkchar_sized('b', 5000.0, 10000.0, 100.0, s),
        mkchar_sized('c', 11850.0, 16850.0, 100.0, s),
        mkchar_sized('d', 16850.0, 21850.0, 100.0, s),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "ab cd");
}

#[test]
fn test_tolerance_derives_from_previous_char_size() {
    // pdfplumber resolves the ratio against current_word[-1], i.e. the
    // PREVIOUS char, not the current one. Mixed-size runs must follow that.
    // prev='a' at 40pt -> tolerance 6.0pt; a 5pt gap stays one word even
    // though the following char is tiny (5pt -> 0.75pt tolerance).
    let chars = vec![
        mkchar_sized('a', 0.0, 20.0, 100.0, 40.0),
        mkchar_sized('b', 25.0, 28.0, 100.0, 5.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "ab");
}

#[test]
fn test_forced_word_start_splits_below_tolerance() {
    // The real bug, reduced: "Dermatophagoides farinae" page 3 of the
    // fixture. libpdfium 7920 returns a collapsed loose box for 'f', so the
    // measured gap is 0.854 while the tolerance is 0.15 * 7.970 = 1.196 --
    // geometry alone cannot split here. PDFium's generated space can.
    let s = 7.970;
    let chars = vec![
        mkchar_sized('e', 0.0, 5.0, 100.0, s),
        mkchar_sized('s', 5.0, 10.0, 100.0, s),
        mkchar_forced('f', 10.854, 15.0, 100.0, s), // gap 0.854 < 1.196
        mkchar_sized('a', 15.0, 20.0, 100.0, s),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "es fa");
}

#[test]
fn test_forced_word_start_absent_still_glues() {
    // Same geometry WITHOUT the hint stays one word. Pins that the hint is
    // what does the work, not a tolerance change.
    let s = 7.970;
    let chars = vec![
        mkchar_sized('e', 0.0, 5.0, 100.0, s),
        mkchar_sized('s', 5.0, 10.0, 100.0, s),
        mkchar_sized('f', 10.854, 15.0, 100.0, s),
        mkchar_sized('a', 15.0, 20.0, 100.0, s),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "esfa");
}

#[test]
fn test_line_break_hyphen_rejoins_word() {
    // The reported bug, reduced: "investi-" / "gate" on page 2 of
    // "Amelink 2014.pdf". PDFium flags the trailing hyphen, so the two
    // halves must become one word with the hyphen dropped.
    let chars = vec![
        mkchar('a', 0.0, 8.0, 100.0),
        mkchar_hyphen(8.0, 12.0, 100.0),
        mkchar('b', 0.0, 8.0, 130.0), // next line
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "ab");
}

#[test]
fn test_unflagged_hyphen_is_preserved() {
    // "severe non-" / "prednisone" has the same geometry but a REAL
    // punctuation hyphen. Without the flag the hyphen and the line break
    // must both survive -- this pins that the flag does the work.
    let chars = vec![
        mkchar('a', 0.0, 8.0, 100.0),
        mkchar('-', 8.0, 12.0, 100.0),
        mkchar('b', 0.0, 8.0, 130.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "a-\nb");
}

#[test]
fn test_line_break_hyphen_not_joined_before_uppercase() {
    // A capital after the break is a new sentence or list item, not the tail
    // of a split word, so the line break must be kept.
    let chars = vec![
        mkchar('a', 0.0, 8.0, 100.0),
        mkchar_hyphen(8.0, 12.0, 100.0),
        mkchar('B', 0.0, 8.0, 130.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "a-\nB");
}

#[test]
fn test_line_break_hyphen_on_last_line_is_harmless() {
    // Nothing follows the hyphen, so there is nothing to join to; the
    // hyphen stays rather than being silently eaten.
    let chars = vec![
        mkchar('a', 0.0, 8.0, 100.0),
        mkchar_hyphen(8.0, 12.0, 100.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "a-");
}

#[test]
fn test_consecutive_hyphenated_lines_all_rejoin() {
    // Three lines each ending in a flagged hyphen must collapse into one
    // word -- the join state has to carry across every line, not just one.
    let chars = vec![
        mkchar('a', 0.0, 8.0, 100.0),
        mkchar_hyphen(8.0, 12.0, 100.0),
        mkchar('b', 0.0, 8.0, 130.0),
        mkchar_hyphen(8.0, 12.0, 130.0),
        mkchar('c', 0.0, 8.0, 160.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "abc");
}

#[test]
fn test_forced_word_start_on_first_char_is_harmless() {
    // A hint on a line's first char must not emit a leading empty word.
    let chars = vec![
        mkchar_forced('A', 0.0, 8.0, 100.0, 10.0),
        mkchar_sized('B', 8.0, 16.0, 100.0, 10.0),
    ];
    assert_eq!(extract_text(&chars, TextTolerance::default()), "AB");
}

// -------------------------------------------------------------- cluster_by

#[test]
fn cluster_by_groups_within_tolerance_in_ascending_order() {
    let tops = [10.0, 30.0, 11.5, 29.0, 12.0];
    assert_eq!(
        cluster_by(&tops, |v| *v, 3.0),
        vec![vec![0, 2, 4], vec![1, 3]],
        "clusters ascend; members keep input order"
    );
}

#[test]
fn cluster_by_chains_through_consecutive_values() {
    // 0 -> 2 -> 4 are each within 3 of the previous, so all three chain.
    assert_eq!(
        cluster_by(&[4.0, 0.0, 2.0], |v| *v, 3.0),
        vec![vec![0, 1, 2]]
    );
}

#[test]
fn cluster_by_without_tolerance_splits_every_distinct_value() {
    assert_eq!(
        cluster_by(&[1.0, 1.0, 2.0], |v| *v, 0.0),
        vec![vec![0, 1], vec![2]]
    );
}

#[test]
fn cluster_by_tolerates_non_finite_keys() {
    let groups = cluster_by(&[f64::NAN, 1.0, f64::INFINITY, f64::NAN], |v| *v, 3.0);
    let mut members: Vec<usize> = groups.concat();
    members.sort_unstable();
    assert_eq!(
        members,
        vec![0, 1, 2, 3],
        "every item lands in exactly one group"
    );
    assert!(groups.iter().all(|g| !g.is_empty()));
}

/// `-0.0 == 0.0`, so deduplicating by value kept only one of them while the
/// cluster lookup is by bit pattern: the other key then indexed a missing entry
/// and panicked, taking the whole page range down with it. A coordinate of
/// `-0.0` is an ordinary product of a negated or mirrored transform.
#[test]
fn cluster_by_accepts_both_signed_zeros() {
    let groups = cluster_by(&[-0.0, 0.0, 5.0], |v| *v, 3.0);
    assert_eq!(groups, vec![vec![0, 1], vec![2]]);
    let groups = cluster_by(&[0.0, -0.0], |v| *v, 0.0);
    assert_eq!(
        groups.concat().len(),
        2,
        "no tolerance: still every item placed"
    );
}
