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
    // Certain scanned patents live in a user space with char widths ~4588 and
    // font sizes in the thousands. A flat 3.0pt tolerance is meaningless there;
    // a ratio adapts. Same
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

#[test]
fn test_collapse_spaced_dot_leaders_keeps_short_ellipses() {
    let mut leader: Vec<(String, bool)> = (0..6).map(|_| (".".to_string(), false)).collect();
    leader.insert(0, ("Contents".to_string(), false));
    leader.push(("12".to_string(), false));
    collapse_spaced_dot_leaders(&mut leader);
    assert_eq!(
        leader.iter().map(|(w, _)| w.as_str()).collect::<Vec<_>>(),
        vec!["Contents", "......", "12"]
    );

    let mut ellipsis: Vec<(String, bool)> = (0..3).map(|_| (".".to_string(), false)).collect();
    collapse_spaced_dot_leaders(&mut ellipsis);
    assert_eq!(ellipsis.len(), 3);
}

#[test]
fn test_sort_line_chars_tie_breaks_by_stream_order() {
    let c0 = mkchar('a', 10.0, 15.0, 100.0);
    let c1 = mkchar('b', 10.0, 15.0, 100.0);
    let c2 = mkchar('c', 10.0, 15.0, 100.0);
    // Input scrambled relative to stream indices 0, 1, 2.
    let mut items = vec![(2, &c2), (0, &c0), (1, &c1)];
    sort_line_chars(&mut items);
    let got: String = items.iter().map(|(_, c)| c.text).collect();
    assert_eq!(got, "abc");
}

#[test]
fn test_toc_degenerate_dot_leader_stays_before_page_number() {
    // Dots reported with zero/collapsed width colliding with page number x0=200.
    let mut chars = vec![
        mkchar('1', 10.0, 15.0, 100.0),
        mkchar('.', 15.0, 18.0, 100.0),
        mkchar(' ', 18.0, 21.0, 100.0),
        mkchar('A', 21.0, 28.0, 100.0),
        mkchar(' ', 28.0, 31.0, 100.0),
    ];
    for _ in 0..8 {
        chars.push(mkchar('.', 200.0, 200.0, 100.0));
    }
    chars.push(mkchar(' ', 200.0, 200.0, 100.0));
    chars.push(mkchar('1', 200.0, 205.0, 100.0));
    chars.push(mkchar('2', 205.0, 210.0, 100.0));

    let out = extract_text(&chars, TextTolerance::default());
    assert_eq!(out, "1. A ........ 12");
}

#[test]
fn test_toc_dot_leader_past_page_number_preserves_stream_order() {
    // Degenerate dot leaders whose x0 jumps past the trailing page number.
    let mut chars = vec![
        mkchar('C', 10.0, 16.0, 100.0),
        mkchar('h', 16.0, 22.0, 100.0),
        mkchar(' ', 22.0, 25.0, 100.0),
    ];
    for k in 0..6 {
        let x = 250.0 + k as f64 * 2.0;
        chars.push(mkchar('.', x, x + 1.5, 100.0));
    }
    chars.push(mkchar(' ', 262.0, 265.0, 100.0));
    chars.push(mkchar('9', 200.0, 206.0, 100.0));

    let out = extract_text(&chars, TextTolerance::default());
    assert_eq!(out, "Ch ...... 9");
}

#[test]
fn test_detrack_spaced_heading_collapses_words() {
    // Matches real geometry of odl_01030000000163 ("H O W C A N" / "Y O U H E L P ?").
    let sz = 24.9;
    let line1 = vec![
        mkchar_sized('H', 54.53, 74.10, 6.21, sz),
        mkchar_sized('O', 78.82, 98.87, 6.21, sz),
        mkchar_sized('W', 103.59, 130.68, 6.21, sz),
        mkchar_sized('C', 145.74, 162.97, 6.21, sz),
        mkchar_sized('A', 167.59, 186.99, 6.21, sz),
        mkchar_sized('N', 191.59, 211.16, 6.21, sz),
    ];
    assert_eq!(extract_text(&line1, TextTolerance::default()), "HOW CAN");

    let line2 = vec![
        mkchar_sized('Y', 43.54, 60.70, 33.21, sz),
        mkchar_sized('O', 65.30, 85.34, 33.21, sz),
        mkchar_sized('U', 90.07, 108.94, 33.21, sz),
        mkchar_sized('H', 124.17, 143.74, 33.21, sz),
        mkchar_sized('E', 148.47, 165.25, 33.21, sz),
        mkchar_sized('L', 169.98, 183.92, 33.21, sz),
        mkchar_sized('P', 188.65, 205.58, 33.21, sz),
        mkchar_sized('?', 210.30, 222.06, 33.21, sz),
    ];
    assert_eq!(extract_text(&line2, TextTolerance::default()), "YOU HELP?");
}

#[test]
fn test_detrack_leaves_short_runs_math_and_wide_acronyms_alone() {
    // Only 3 single-letter tokens ("a b c") -> untouched.
    let short = vec![
        mkchar_sized('a', 0.0, 5.0, 100.0, 10.0),
        mkchar_sized('b', 8.0, 13.0, 100.0, 10.0),
        mkchar_sized('c', 16.0, 21.0, 100.0, 10.0),
    ];
    assert_eq!(extract_text(&short, TextTolerance::default()), "a b c");

    // Wide uniform gaps (>= 0.85 * em) like table columns/acronyms -> untouched.
    let wide = vec![
        mkchar_sized('A', 0.0, 6.0, 100.0, 10.0),
        mkchar_sized('B', 20.0, 26.0, 100.0, 10.0),
        mkchar_sized('C', 40.0, 46.0, 100.0, 10.0),
        mkchar_sized('D', 60.0, 66.0, 100.0, 10.0),
    ];
    assert_eq!(extract_text(&wide, TextTolerance::default()), "A B C D");

    // Variable/non-uniform gaps -> untouched.
    let uneven = vec![
        mkchar_sized('x', 0.0, 5.0, 100.0, 10.0),
        mkchar_sized('y', 7.0, 12.0, 100.0, 10.0),
        mkchar_sized('z', 17.0, 22.0, 100.0, 10.0),
        mkchar_sized('w', 25.0, 30.0, 100.0, 10.0),
    ];
    assert_eq!(extract_text(&uneven, TextTolerance::default()), "x y z w");

    // Single-digit runs are not alphabetic -> untouched.
    let digits = vec![
        mkchar_sized('1', 0.0, 5.0, 100.0, 10.0),
        mkchar_sized('2', 8.0, 13.0, 100.0, 10.0),
        mkchar_sized('3', 16.0, 21.0, 100.0, 10.0),
        mkchar_sized('4', 24.0, 29.0, 100.0, 10.0),
    ];
    assert_eq!(extract_text(&digits, TextTolerance::default()), "1 2 3 4");
}

#[test]
fn test_detrack_tolerates_tight_kern_outlier_and_negative_punct_gap() {
    // Tight kern outlier between W and A (2.2pt) alongside uniform 4.5pt tracking.
    let sz = 12.0;
    let water = vec![
        mkchar_sized('W', 0.0, 10.0, 100.0, sz),
        mkchar_sized('A', 12.2, 20.0, 100.0, sz), // gap = 2.2
        mkchar_sized('T', 24.5, 32.0, 100.0, sz), // gap = 4.5
        mkchar_sized('E', 36.5, 43.0, 100.0, sz), // gap = 4.5
        mkchar_sized('R', 47.5, 55.0, 100.0, sz), // gap = 4.5
    ];
    assert_eq!(extract_text(&water, TextTolerance::default()), "WATER");

    // Isolated negative overlap (-0.3pt) from loose_bounds kern + negative punct_gap.
    let mut help = vec![
        mkchar_sized('H', 0.0, 8.0, 100.0, sz),
        mkchar_forced('E', 7.7, 15.0, 100.0, sz), // gap = -0.3
        mkchar_sized('L', 19.5, 25.0, 100.0, sz), // gap = 4.5
        mkchar_sized('P', 29.5, 37.0, 100.0, sz), // gap = 4.5
        mkchar_forced('?', 36.5, 42.0, 100.0, sz), // punct_gap = -0.5
    ];
    help[3].size = sz;
    assert_eq!(extract_text(&help, TextTolerance::default()), "HELP?");
}

#[test]
fn test_split_at_global_gutters_splits_three_columns_in_one_pass() {
    // Three columns with 20pt gutters at x=100..120 and x=220..240.
    // A single merged fragment spans all three columns on row 0, while rows 1..5
    // define both gutters cleanly.
    let mut chars: Vec<Char> = Vec::new();
    let push_word = |out: &mut Vec<Char>, x: f64, top: f64, s: &str| -> Vec<usize> {
        let mut idxs = Vec::new();
        for (k, ch) in s.chars().enumerate() {
            let x0 = x + k as f64 * 5.0;
            idxs.push(out.len());
            out.push(mkchar(ch, x0, x0 + 4.8, top));
        }
        idxs
    };
    let row0_l = push_word(&mut chars, 40.0, 50.0, "leftcoltext1"); // 40..99.8
    let row0_m = push_word(&mut chars, 120.0, 50.0, "middlecoltxt"); // 120..179.8 -> wait 20 cols
    let mut row0_all = row0_l;
    row0_all.extend(row0_m);
    row0_all.extend(push_word(&mut chars, 240.0, 50.0, "rightcoltext")); // 240..299.8
                                                                         // Pad middle to end at 219.8 so both gutters are 20pt wide (100..120 and 220..240).
    let mut frags = Vec::new();
    let mid_pad = push_word(&mut chars, 180.0, 50.0, "padword1"); // 180..219.8
    row0_all.extend(mid_pad);
    row0_all.sort_unstable();
    frags.push(Fragment {
        x0: 40.0,
        x1: 299.8,
        top: 50.0,
        bottom: 60.0,
        row: 0,
        stream_first: row0_all[0],
        ink: row0_all.len(),
        digits: 0,
        size: 10.0,
        chars: row0_all,
    });
    for r in 1..6 {
        let top = 50.0 + r as f64 * 14.0;
        for (x, s) in [
            (40.0, "leftcoltext1"),
            (120.0, "middlecoltxtpad1"),
            (240.0, "rightcoltext"),
        ] {
            let idxs = push_word(&mut chars, x, top, s);
            let x1 = chars[*idxs.last().unwrap()].x1;
            frags.push(Fragment {
                x0: x,
                x1,
                top,
                bottom: top + 10.0,
                row: r,
                stream_first: idxs[0],
                ink: idxs.len(),
                digits: 0,
                size: 10.0,
                chars: idxs,
            });
        }
    }
    let split = split_at_global_gutters(frags, &chars);
    let row0: Vec<&Fragment> = split.iter().filter(|f| f.row == 0).collect();
    assert_eq!(
        row0.len(),
        3,
        "3-column row must split across both gutters in one pass: {row0:?}"
    );
    assert!(row0[0].x1 < 105.0 && row0[1].x0 > 115.0 && row0[1].x1 < 225.0 && row0[2].x0 > 235.0);
}

#[test]
fn test_split_at_global_gutters_ignores_unreferenced_table_chars() {
    // Prose has a clean 20pt gutter at x=100..120, while table chars NOT
    // referenced by `frags` sit squarely inside that gutter.
    let mut chars: Vec<Char> = Vec::new();
    let mut frags: Vec<Fragment> = Vec::new();
    let push_word = |out: &mut Vec<Char>, x: f64, top: f64, s: &str| -> Vec<usize> {
        let mut idxs = Vec::new();
        for (k, ch) in s.chars().enumerate() {
            let x0 = x + k as f64 * 5.0;
            idxs.push(out.len());
            out.push(mkchar(ch, x0, x0 + 4.8, top));
        }
        idxs
    };
    let mut r0 = push_word(&mut chars, 40.0, 50.0, "leftcoltext1"); // 40..99.8
    r0.extend(push_word(&mut chars, 120.0, 50.0, "rightcoltext")); // 120..179.8
    frags.push(Fragment {
        x0: 40.0,
        x1: 179.8,
        top: 50.0,
        bottom: 60.0,
        row: 0,
        stream_first: r0[0],
        ink: r0.len(),
        digits: 0,
        size: 10.0,
        chars: r0,
    });
    for r in 1..6 {
        let top = 50.0 + r as f64 * 14.0;
        for (x, s) in [(40.0, "leftcoltext1"), (120.0, "rightcoltext")] {
            let idxs = push_word(&mut chars, x, top, s);
            let x1 = chars[*idxs.last().unwrap()].x1;
            frags.push(Fragment {
                x0: x,
                x1,
                top,
                bottom: top + 10.0,
                row: r,
                stream_first: idxs[0],
                ink: idxs.len(),
                digits: 0,
                size: 10.0,
                chars: idxs,
            });
        }
    }
    // Add unreferenced "table" chars bridging x=100..120 across 12 rows.
    for r in 0..12 {
        let _ = push_word(&mut chars, 101.0, 200.0 + r as f64 * 12.0, "999");
    }
    let split = split_at_global_gutters(frags, &chars);
    let row0: Vec<&Fragment> = split.iter().filter(|f| f.row == 0).collect();
    assert_eq!(
        row0.len(),
        2,
        "unreferenced table chars must not block prose gutter split: {row0:?}"
    );
}

#[test]
fn test_split_at_global_gutters_handles_tight_sub_em_gutter() {
    // 9.5pt type with a tight 6.3pt (~0.66 em) gutter at x=100.0..106.3.
    let sz = 9.5;
    let mut chars: Vec<Char> = Vec::new();
    let mut frags: Vec<Fragment> = Vec::new();
    let push_word = |out: &mut Vec<Char>, x: f64, top: f64, s: &str| -> Vec<usize> {
        let mut idxs = Vec::new();
        for (k, ch) in s.chars().enumerate() {
            let x0 = x + k as f64 * 5.0;
            idxs.push(out.len());
            out.push(mkchar_sized(ch, x0, x0 + 5.0, top, sz));
        }
        idxs
    };
    let mut r0 = push_word(&mut chars, 40.0, 50.0, "leftcoltext1"); // 40..100.0
    r0.extend(push_word(&mut chars, 106.3, 50.0, "rightcoltext")); // 106.3..166.3
    frags.push(Fragment {
        x0: 40.0,
        x1: 166.3,
        top: 50.0,
        bottom: 59.5,
        row: 0,
        stream_first: r0[0],
        ink: r0.len(),
        digits: 0,
        size: sz,
        chars: r0,
    });
    for r in 1..6 {
        let top = 50.0 + r as f64 * 12.0;
        for (x, s) in [(40.0, "leftcoltext1"), (106.3, "rightcoltext")] {
            let idxs = push_word(&mut chars, x, top, s);
            let x1 = chars[*idxs.last().unwrap()].x1;
            frags.push(Fragment {
                x0: x,
                x1,
                top,
                bottom: top + sz,
                row: r,
                stream_first: idxs[0],
                ink: idxs.len(),
                digits: 0,
                size: sz,
                chars: idxs,
            });
        }
    }
    let split = split_at_global_gutters(frags, &chars);
    let row0: Vec<&Fragment> = split.iter().filter(|f| f.row == 0).collect();
    assert_eq!(row0.len(), 2, "0.66em gutter must split cleanly: {row0:?}");
    assert!((row0[0].x1 - 100.0).abs() < 1e-6);
    assert!((row0[1].x0 - 106.3).abs() < 1e-6);
}

#[test]
fn test_split_at_global_gutters_ignores_whitespace_only_fragment() {
    // Regression guard: `find_row_fraction_gutters` must never panic when a
    // caller passes a whitespace-only or empty fragment alongside 8+ rows.
    let mut chars: Vec<Char> = Vec::new();
    let mut frags: Vec<Fragment> = Vec::new();
    let push_word = |out: &mut Vec<Char>, x: f64, top: f64, s: &str| -> Vec<usize> {
        let mut idxs = Vec::new();
        for (k, ch) in s.chars().enumerate() {
            let x0 = x + k as f64 * 5.0;
            idxs.push(out.len());
            out.push(mkchar(ch, x0, x0 + 4.8, top));
        }
        idxs
    };
    // Whitespace-only fragment on row 0.
    let ws_idx = chars.len();
    chars.push(mkchar(' ', 105.0, 110.0, 50.0));
    frags.push(Fragment {
        x0: 105.0,
        x1: 110.0,
        top: 50.0,
        bottom: 60.0,
        row: 0,
        stream_first: ws_idx,
        ink: 0,
        digits: 0,
        size: 10.0,
        chars: vec![ws_idx],
    });
    // Empty fragment on row 1.
    frags.push(Fragment {
        x0: 105.0,
        x1: 110.0,
        top: 64.0,
        bottom: 74.0,
        row: 1,
        stream_first: ws_idx,
        ink: 0,
        digits: 0,
        size: 10.0,
        chars: Vec::new(),
    });
    // Add 9 normal rows crossed by a wide full-width line (> 8 chars in the
    // gutter) so `split_at_global_gutters` falls through to `find_row_fraction_gutters`.
    let bridge = push_word(&mut chars, 40.0, 78.0, "xxxxxxxxxxxxxxxxxxxxxxxxxxxx");
    frags.push(Fragment {
        x0: 40.0,
        x1: chars[*bridge.last().unwrap()].x1,
        top: 78.0,
        bottom: 88.0,
        row: 2,
        stream_first: bridge[0],
        ink: bridge.len(),
        digits: 0,
        size: 10.0,
        chars: bridge,
    });
    for r in 3..12 {
        let top = 50.0 + r as f64 * 14.0;
        for (x, s) in [(40.0, "leftcoltext1"), (120.0, "rightcoltext")] {
            let idxs = push_word(&mut chars, x, top, s);
            let x1 = chars[*idxs.last().unwrap()].x1;
            frags.push(Fragment {
                x0: x,
                x1,
                top,
                bottom: top + 10.0,
                row: r,
                stream_first: idxs[0],
                ink: idxs.len(),
                digits: 0,
                size: 10.0,
                chars: idxs,
            });
        }
    }
    let split = split_at_global_gutters(frags, &chars);
    assert!(!split.is_empty());
}
