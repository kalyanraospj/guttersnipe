//! Unit tests for [`super`]'s page assembly: that [`page_elements`] orders a
//! page's content and hands prose to the structure layer intact. Split into its
//! own file to keep `page.rs` closer to the project's 500-line limit; included
//! via `#[path]` so it still compiles as `page::tests` and can reach private
//! items.
//!
//! Ordering itself is tested at the layout level in `layout_tests.rs`, against
//! line geometry. These tests start from *chars*, so they additionally cover the
//! wiring every layout test cannot see: line extraction, table and figure
//! ownership, and whether `BodyStyle` reaches the Markdown renderer.

use super::*;

/// One glyph of the given type size on the given baseline.
fn ch_sized(text: char, x0: f64, x1: f64, top: f64, size: f64, bold: bool) -> Char {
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
        bold,
        forced_word_start: false,
        line_break_hyphen: false,
    }
}

/// One glyph, 10pt type, on the given baseline.
fn ch(text: char, x0: f64, x1: f64, top: f64) -> Char {
    ch_sized(text, x0, x1, top, 10.0, false)
}

/// `n` glyphs of 5pt advance starting at `x`, spelling `word` cyclically.
fn run(out: &mut Vec<Char>, x: f64, n: usize, top: f64, word: &str) {
    let letters: Vec<char> = word.chars().collect();
    for i in 0..n {
        let x0 = x + i as f64 * 5.0;
        out.push(ch(letters[i % letters.len()], x0, x0 + 5.0, top));
    }
}

/// The fixtures below are uniform 10pt type at one `x0` on a 14pt pitch, so the
/// page's modal size is 10.0 and nothing in them is a heading or a paragraph
/// break -- which is what lets these tests measure ordering alone.
fn fixture_style() -> BodyStyle {
    BodyStyle {
        size: 10.0,
        page_height: 400.0,
    }
}

/// A clean two-column page: 12 lines, 40..280 and 300..540, 20pt gutter. Chars
/// are appended row-major (left line, right line, left line, ...), which is the
/// *wrong* reading order, so a stream-order fallback cannot pass these tests.
fn two_column_chars() -> Vec<Char> {
    let mut chars = Vec::new();
    for i in 0..12 {
        let top = 50.0 + i as f64 * 14.0;
        run(&mut chars, 40.0, 48, top, "left");
        run(&mut chars, 300.0, 48, top, "right");
    }
    chars
}

/// Just the prose, in order.
fn texts(elements: &[Emitted]) -> Vec<String> {
    elements
        .iter()
        .filter_map(|e| match e {
            Emitted::Text(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn test_two_column_page_reads_column_by_column() {
    let chars = two_column_chars();
    let out = page_elements(&chars, &[], &[], fixture_style(), false);
    let blocks = texts(&out);
    assert_eq!(
        blocks.len(),
        2,
        "columns not emitted as two blocks: {blocks:?}"
    );
    assert!(
        blocks[0].contains("left") && !blocks[0].contains("right"),
        "left column block is not column-pure: {:?}",
        blocks[0]
    );
    assert!(
        blocks[1].contains("right") && !blocks[1].contains("left"),
        "right column block is not column-pure: {:?}",
        blocks[1]
    );
    // Every line of a column survives, one per line of the fixture.
    assert_eq!(blocks[0].lines().count(), 12, "got {:?}", blocks[0]);
    assert_eq!(blocks[1].lines().count(), 12, "got {:?}", blocks[1]);
}

#[test]
fn test_single_column_page_is_one_block() {
    let mut chars = Vec::new();
    for i in 0..12 {
        run(&mut chars, 40.0, 100, 50.0 + i as f64 * 14.0, "text");
    }
    let out = page_elements(&chars, &[], &[], fixture_style(), false);
    let blocks = texts(&out);
    assert_eq!(blocks.len(), 1, "a single-column page was cut: {blocks:?}");
    assert_eq!(blocks[0].lines().count(), 12, "got {:?}", blocks[0]);
    assert!(
        !blocks[0].contains("\n\n"),
        "spurious paragraph break: {:?}",
        blocks[0]
    );
}

#[test]
fn test_heading_is_marked_through_the_column_path() {
    // Proves `BodyStyle` reaches the Markdown renderer: every `structure` unit
    // test would still pass with this wiring missing. 16pt bold over the 10pt
    // two-column body is a ratio of 1.6.
    //
    // Baseline 32.0 clears the running-head band, which is 28pt on this
    // fixture's 400pt page.
    let mut chars = two_column_chars();
    let mut x = 40.0;
    for c in "Section Title".chars() {
        chars.push(ch_sized(c, x, x + 8.0, 32.0, 16.0, true));
        x += 8.0;
    }
    let out = page_elements(&chars, &[], &[], fixture_style(), false);
    let joined = texts(&out).join("\n\n");
    assert!(joined.contains("# Section Title"), "got {joined:?}");
}

#[test]
fn test_full_width_title_reads_before_both_columns() {
    let mut chars = two_column_chars();
    // A title spanning both columns, above them.
    run(&mut chars, 40.0, 100, 30.0, "TITLE");
    let out = page_elements(&chars, &[], &[], fixture_style(), false);
    let blocks = texts(&out);
    assert!(
        blocks[0].starts_with("TITLE") || blocks[0].contains("TITLE"),
        "title not read first: {blocks:?}"
    );
    assert!(
        !blocks[0].contains("left"),
        "title block absorbed column text: {:?}",
        blocks[0]
    );
}

#[test]
fn test_text_beside_a_figure_survives() {
    // The dropped-text bug. Full-width slices between blocks meant a half-width
    // figure's vertical band was skipped whole, so prose beside it reached no
    // slice at all. The figure is now an item in its own column.
    let mut chars = Vec::new();
    for i in 0..6 {
        run(&mut chars, 300.0, 40, 50.0 + i as f64 * 14.0, "beside");
    }
    let figure = BBox::new(40.0, 50.0, 260.0, 140.0);
    let out = page_elements(&chars, &[], &[figure], fixture_style(), false);

    assert!(
        matches!(out.first(), Some(Emitted::Figure(0))),
        "figure not read first: {out:?}"
    );
    let joined = texts(&out).join("\n");
    assert!(
        joined.contains("beside"),
        "text beside the figure was dropped: {out:?}"
    );
    assert_eq!(joined.lines().count(), 6, "lost lines: {joined:?}");
}

#[test]
fn test_figure_interior_text_is_not_emitted_as_prose() {
    // A chart's axis labels belong to the cropped image, not the prose stream.
    let mut chars = Vec::new();
    run(&mut chars, 60.0, 8, 80.0, "axis");
    for i in 0..4 {
        run(&mut chars, 300.0, 40, 50.0 + i as f64 * 14.0, "body");
    }
    let figure = BBox::new(40.0, 50.0, 260.0, 140.0);
    let out = page_elements(&chars, &[], &[figure], fixture_style(), false);
    let joined = texts(&out).join("\n");
    assert!(
        !joined.contains("axis"),
        "figure interior text leaked into prose: {joined:?}"
    );
    assert!(joined.contains("body"), "body text lost: {joined:?}");
}

#[test]
fn test_blank_page_emits_nothing() {
    assert!(page_elements(&[], &[], &[], fixture_style(), false).is_empty());
}

/// `--plain` drops the figure placeholder while keeping every word of prose.
///
/// The flag arrives as an argument, not through the environment: cargo runs tests
/// as threads in one process, so setting `PDF_PLAIN` here would change what the
/// sibling figure test sees. The `PAGE_ID` marker, which `parser.rs` adds when
/// stitching pages, is covered by the CLI check in the benchmark harness.
#[test]
fn test_plain_mode_drops_the_figure_placeholder() {
    let mut chars = Vec::new();
    for i in 0..6 {
        run(&mut chars, 300.0, 40, 50.0 + i as f64 * 14.0, "beside");
    }
    let figure = BBox::new(40.0, 50.0, 260.0, 140.0);
    let out = page_elements(&chars, &[], &[figure], fixture_style(), true);

    assert!(
        !out.iter().any(|e| matches!(e, Emitted::Figure(_))),
        "plain mode still emitted a figure: {out:?}"
    );
    let joined = texts(&out).join("\n");
    assert!(
        joined.contains("beside"),
        "plain mode dropped the prose beside the figure: {joined:?}"
    );
    assert_eq!(joined.lines().count(), 6, "lost lines: {joined:?}");
}

#[test]
fn test_rotated_text_projects_into_baseline_frame() {
    // Simulate 180-degree rotated heading + body: page-space x descends along the
    // line and heading sits below body in page space, while `rotated_bbox` holds
    // canonical baseline coordinates.
    let mut chars = Vec::new();
    let push_rot =
        |out: &mut Vec<Char>, text: &str, rx0_start: f64, rtop: f64, size: f64, bold: bool| {
            for (i, ch_txt) in text.chars().enumerate() {
                let rx0 = rx0_start + i as f64 * (size * 0.55);
                let rx1 = rx0 + size * 0.5;
                out.push(Char {
                    text: ch_txt,
                    // Inverted page-space positions (would spell backwards without rotated_bbox).
                    x0: 400.0 - rx1,
                    x1: 400.0 - rx0,
                    top: 400.0 - (rtop + size),
                    bottom: 400.0 - rtop,
                    upright: false,
                    size,
                    angle_deg: 180.0,
                    rotated_bbox: Some(BBox::new(rx0, rtop, rx1, rtop + size)),
                    bold,
                    forced_word_start: false,
                    line_break_hyphen: false,
                });
            }
        };
    push_rot(&mut chars, "Rotated Title", 50.0, 20.0, 14.0, true);
    push_rot(&mut chars, "First body line here", 50.0, 48.0, 10.0, false);
    push_rot(&mut chars, "Second body line here", 50.0, 62.0, 10.0, false);

    let out = page_elements(&chars, &[], &[], BodyStyle::from_page(&chars, 400.0), false);
    let joined = texts(&out).join("\n");
    assert!(
        joined.contains("## Rotated Title"),
        "expected H2 heading in rotated frame, got: {joined:?}"
    );
    assert!(
        joined.contains("First body line here\nSecond body line here"),
        "expected unreversed body lines in reading order, got: {joined:?}"
    );
}

#[test]
fn test_figure_overlapping_prose_preserves_prose_text() {
    let mut chars = Vec::new();
    let push_line = |out: &mut Vec<Char>, text: &str, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let x0 = 50.0 + i as f64 * 5.0;
            out.push(ch(c, x0, x0 + 4.5, top));
        }
    };
    push_line(
        &mut chars,
        "This is a real body paragraph line inside box",
        80.0,
    );
    push_line(
        &mut chars,
        "Another genuine sentence overlapping a vector",
        96.0,
    );
    push_line(
        &mut chars,
        "Outside paragraph text below the vector area.",
        200.0,
    );
    push_line(
        &mut chars,
        "Extra outside paragraph line keeping ink high.",
        216.0,
    );
    push_line(
        &mut chars,
        "Third outside paragraph line keeping ink high.",
        232.0,
    );
    push_line(
        &mut chars,
        "Fourth outside paragraph line keeping ink high",
        248.0,
    );

    let fig = BBox::new(40.0, 60.0, 320.0, 140.0);
    let out = page_elements(&chars, &[], &[fig], fixture_style(), false);
    let joined = texts(&out).join("\n");
    assert!(joined.contains("real body paragraph"), "got: {joined:?}");
    assert!(joined.contains("genuine sentence"), "got: {joined:?}");
    assert!(joined.contains("Outside paragraph"), "got: {joined:?}");
}

fn minimal_geom(width: f64, height: f64, images: Vec<BBox>) -> PageGeometry {
    PageGeometry {
        width,
        height,
        images: images
            .into_iter()
            .map(|bbox| crate::pdf::RasterImage { bbox })
            .collect(),
        lines: Vec::new(),
        rects: Vec::new(),
        curves: Vec::new(),
    }
}

fn dummy_table(bbox: BBox, rows: usize) -> DetectedTable {
    let h = bbox.height() / rows as f64;
    let cells: Vec<BBox> = (0..rows)
        .map(|r| {
            let y0 = bbox.top + r as f64 * h;
            BBox::new(bbox.x0, y0, bbox.x1, y0 + h)
        })
        .collect();
    DetectedTable { bbox, cells }
}

fn push_rot90_word(
    out: &mut Vec<Char>,
    word: &str,
    x0: f64,
    start_bottom: f64,
    size: f64,
    rtop: f64,
) {
    // 90° CCW vertical label reading bottom-to-top, with canonical baseline coords
    // in `rotated_bbox`. Distinct `rtop` keeps labels separated in the rotated frame.
    let step = size * 0.65;
    for (i, c) in word.chars().enumerate() {
        let b = start_bottom - i as f64 * step;
        let t = b - size * 0.6;
        let rx0 = i as f64 * step;
        out.push(Char {
            text: c,
            x0,
            x1: x0 + size,
            top: t,
            bottom: b,
            upright: false,
            size,
            angle_deg: 90.0,
            rotated_bbox: Some(BBox::new(rx0, rtop, rx0 + size * 0.6, rtop + size)),
            bold: false,
            forced_word_start: false,
            line_break_hyphen: false,
        });
    }
}

#[test]
fn test_rotated_label_partial_overlap_preserved_wholly_inside_claimed() {
    let mut chars = Vec::new();
    // Outside body text so figures_swallow_page stays false.
    for i in 0..4 {
        run(&mut chars, 40.0, 40, 320.0 + i as f64 * 14.0, "body");
    }
    // Rotated label "01/2019" starting below the figure; only its final digit '9'
    // overlaps the figure's bottom edge (y=228.0), well below 60% containment.
    push_rot90_word(&mut chars, "01/2019", 150.0, 258.0, 7.0, 0.0);
    // Rotated label "IN99" wholly inside the figure (100% containment).
    push_rot90_word(&mut chars, "IN99", 220.0, 180.0, 7.0, 70.0);

    let fig = BBox::new(140.0, 90.0, 470.0, 228.0);
    let out = page_elements(&chars, &[], &[fig], fixture_style(), false);
    let joined = texts(&out).join("\n");
    assert!(
        joined.contains("01/2019"),
        "partially overlapping rotated label was chopped or dropped: {joined:?}"
    );
    assert!(
        !joined.contains("IN99"),
        "wholly enclosed rotated label should be claimed by figure: {joined:?}"
    );
}

#[test]
fn test_upright_prose_fragment_edge_overlap_preserved() {
    let mut chars = Vec::new();
    // Outside body text so figures_swallow_page stays false.
    for i in 0..4 {
        run(&mut chars, 40.0, 40, 300.0 + i as f64 * 14.0, "prose");
    }
    // "format." spans x=50..85, y=100..110; figure starts at x=76, so overlap is
    // 9 / 35 = 25.7% (< 60%) -> must be preserved intact.
    for (i, c) in "format.".chars().enumerate() {
        let x0 = 50.0 + i as f64 * 5.0;
        chars.push(ch(c, x0, x0 + 5.0, 100.0));
    }
    // "tick" sits completely inside the figure (100%) -> must be swallowed.
    for (i, c) in "tick".chars().enumerate() {
        let x0 = 120.0 + i as f64 * 5.0;
        chars.push(ch(c, x0, x0 + 5.0, 100.0));
    }

    let fig = BBox::new(76.0, 80.0, 260.0, 180.0);
    let out = page_elements(&chars, &[], &[fig], fixture_style(), false);
    let joined = texts(&out).join("\n");
    assert!(
        joined.contains("format."),
        "edge-overlapping prose word was dropped: {joined:?}"
    );
    assert!(
        !joined.contains("tick"),
        "wholly interior label should be claimed by figure: {joined:?}"
    );

    // Zero-height degenerate fragment falls back to non-whitespace char centers.
    let zero_h = vec![
        Char {
            text: 'a',
            x0: 70.0,
            x1: 72.0,
            top: 100.0,
            bottom: 100.0,
            upright: true,
            size: 10.0,
            angle_deg: 0.0,
            rotated_bbox: None,
            bold: false,
            forced_word_start: false,
            line_break_hyphen: false,
        },
        Char {
            text: 'b',
            x0: 72.0,
            x1: 74.0,
            top: 100.0,
            bottom: 100.0,
            upright: true,
            size: 10.0,
            angle_deg: 0.0,
            rotated_bbox: None,
            bold: false,
            forced_word_start: false,
            line_break_hyphen: false,
        },
        Char {
            text: 'c',
            x0: 78.0,
            x1: 80.0,
            top: 100.0,
            bottom: 100.0,
            upright: true,
            size: 10.0,
            angle_deg: 0.0,
            rotated_bbox: None,
            bold: false,
            forced_word_start: false,
            line_break_hyphen: false,
        },
    ];
    let frag = Fragment {
        x0: 70.0,
        x1: 80.0,
        top: 100.0,
        bottom: 100.0,
        row: 0,
        stream_first: 0,
        ink: 3,
        digits: 0,
        size: 10.0,
        chars: vec![0, 1, 2],
    };
    // Only 1 of 3 char centers (33%) is inside `fig` (x0=76).
    assert!(!frag_owned_by_figures(&frag, &zero_h, &[fig]));
    // 3 of 3 char centers (100%) are inside `fig_all`.
    let fig_all = BBox::new(60.0, 80.0, 100.0, 120.0);
    assert!(frag_owned_by_figures(&frag, &zero_h, &[fig_all]));
}

#[test]
fn test_backdrop_figure_isolated_while_full_page_scan_preserved() {
    // Part A: Full-page backdrop (>= 60% page area) on a text-bearing page is
    // isolated (emits no figure, swallows no text).
    let mut slide_chars = Vec::new();
    run(&mut slide_chars, 40.0, 20, 40.0, "SlideTitle");
    let slide_geom = minimal_geom(720.0, 405.0, vec![BBox::new(0.0, 0.0, 720.0, 405.0)]);
    assert!(
        find_figures(&slide_geom, &[], &slide_chars).is_empty(),
        "find_figures should drop >=85% wallpaper on text-bearing page"
    );
    let out_a = page_assembled_with_geom(
        &slide_chars,
        &[],
        &[BBox::new(0.0, 0.0, 720.0, 405.0)],
        Some(&slide_geom),
        fixture_style(),
        false,
        false,
    );
    assert!(
        !out_a.iter().any(|e| matches!(e, Assembled::Figure(_))),
        "backdrop figure should not be emitted"
    );
    let txt_a: String = out_a
        .iter()
        .filter_map(|e| match e {
            Assembled::Text(s, _, _) => Some(s.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(txt_a.contains("SlideTitle"), "text swallowed: {txt_a:?}");

    // Part B: Table-enclosing shadow (>= 70% of a real multi-row ruled table)
    // is isolated even when smaller than 60% of the page area.
    let mut tbl_chars = Vec::new();
    run(&mut tbl_chars, 50.0, 10, 105.0, "HeaderCol");
    run(&mut tbl_chars, 50.0, 10, 130.0, "RowOneVal");
    run(&mut tbl_chars, 50.0, 10, 155.0, "RowTwoVal");
    let tbl = dummy_table(BBox::new(40.0, 100.0, 400.0, 180.0), 3);
    let shadow = BBox::new(30.0, 90.0, 410.0, 190.0); // ~13% of 720x405 page area
    let out_b = page_assembled_with_geom(
        &tbl_chars,
        &[tbl],
        &[shadow],
        Some(&slide_geom),
        fixture_style(),
        false,
        false,
    );
    assert!(
        !out_b.iter().any(|e| matches!(e, Assembled::Figure(_))),
        "table-enclosing shadow figure should be isolated"
    );
    assert!(
        out_b.iter().any(|e| matches!(e, Assembled::Table(_, _, _))),
        "enclosed table must still be emitted"
    );

    // Part C: Full-page scan on a text-free page MUST still be extracted.
    let scan_bbox = BBox::new(0.0, 0.0, 612.0, 792.0);
    let scan_geom = minimal_geom(612.0, 792.0, vec![scan_bbox]);
    let found = find_figures(&scan_geom, &[], &[]);
    assert_eq!(found, vec![scan_bbox], "scanned page image must be kept");
    let out_c = page_assembled_with_geom(
        &[],
        &[],
        &found,
        Some(&scan_geom),
        fixture_style(),
        false,
        false,
    );
    assert!(
        matches!(out_c.as_slice(), [Assembled::Figure(0)]),
        "scanned page image must emit Figure(0)"
    );

    // Part D: A 1-row strip inside a chart must NOT disqualify the chart as a
    // table backdrop.
    let mut chart_chars = Vec::new();
    run(&mut chart_chars, 160.0, 8, 120.0, "axis");
    for i in 0..4 {
        run(&mut chart_chars, 40.0, 40, 320.0 + i as f64 * 14.0, "body");
    }
    let chart_fig = BBox::new(140.0, 80.0, 500.0, 280.0);
    let one_row_strip = dummy_table(BBox::new(160.0, 230.0, 480.0, 260.0), 1);
    let out_d = page_assembled_with_geom(
        &chart_chars,
        &[one_row_strip],
        &[chart_fig],
        Some(&scan_geom),
        fixture_style(),
        false,
        false,
    );
    assert!(
        out_d.iter().any(|e| matches!(e, Assembled::Figure(0))),
        "1-row strip must not disqualify chart figure"
    );
}

#[test]
fn test_staggered_images_with_text_in_corner_do_not_merge() {
    let img1 = BBox::new(95.7, 130.5, 524.3, 400.5);
    let img2 = BBox::new(54.0, 405.0, 488.5, 675.0);
    let mut chars = Vec::new();
    for (i, c) in "format.".chars().enumerate() {
        let x0 = 54.2 + i as f64 * 5.8;
        chars.push(ch(c, x0, x0 + 5.0, 391.9));
    }
    let kept = merge_nearby_images_avoiding_text(&[img1, img2], IMAGE_CLUSTER_TOL, &chars);
    assert_eq!(
        kept.len(),
        2,
        "staggered charts trapping text must stay split"
    );

    // Without text in the gap, nearby patches still merge into one figure.
    let patch1 = BBox::new(10.0, 10.0, 30.0, 30.0);
    let patch2 = BBox::new(34.0, 10.0, 54.0, 30.0);
    let merged = merge_nearby_images_avoiding_text(&[patch1, patch2], IMAGE_CLUSTER_TOL, &[]);
    assert_eq!(
        merged.len(),
        1,
        "text-free adjacent patches must still merge"
    );
}

#[test]
fn test_layout_parity_with_and_without_figures() {
    let mut chars = Vec::new();
    // Large title + small label + body lines with a narrow margin graphic
    // overlapping the left edge of the label (mirroring odl_01030000000163).
    let mut x = 40.0;
    for c in "HOW CAN YOU HELP?".chars() {
        chars.push(ch_sized(c, x, x + 8.0, 20.0, 16.0, true));
        x += 8.0;
    }
    let push_line = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let cx0 = lx + i as f64 * 5.0;
            out.push(ch(c, cx0, cx0 + 4.8, top));
        }
    };
    push_line(&mut chars, "As a boater:", 13.2, 70.0);
    push_line(&mut chars, "Check tidal conditions beforehand", 31.0, 84.0);
    push_line(&mut chars, "Stay within marked channels", 31.0, 98.0);
    push_line(
        &mut chars,
        "Pay attention to buoys and markers",
        31.0,
        112.0,
    );
    push_line(&mut chars, "Do not run aground", 31.0, 126.0);
    push_line(&mut chars, "Wear polarized sunglasses", 31.0, 140.0);

    // Part A: A truly overlapping margin figure (overlapping "As a boater:" at
    // y=70..80 by 5pt) is decoupled from reading_order, matching `figures=&[]`.
    let overlapping_fig = BBox::new(0.0, 75.0, 27.0, 498.0);
    let style = BodyStyle::from_page(&chars, 612.0);
    let join_non_fig = |els: Vec<Emitted>| {
        els.into_iter()
            .filter_map(|e| match e {
                Emitted::Text(s) | Emitted::Table(s) => Some(s),
                Emitted::Figure(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let with_overlap_md =
        join_non_fig(page_elements(&chars, &[], &[overlapping_fig], style, false));
    let no_figs_md = join_non_fig(page_elements(&chars, &[], &[], style, true));
    assert_eq!(
        with_overlap_md, no_figs_md,
        "overlapping figure must not perturb text/table ordering vs --plain"
    );

    // Part B: Non-overlapping figure passed to both `-w 4` and `--plain` (as
    // `parse_page_local` does) produces identical non-figure output.
    let touching_fig = BBox::new(0.0, 80.0, 27.0, 498.0);
    let w4_md = join_non_fig(page_elements(&chars, &[], &[touching_fig], style, false));
    let plain_md = join_non_fig(page_elements(&chars, &[], &[touching_fig], style, true));
    assert_eq!(
        w4_md, plain_md,
        "inline figure must flush identically in -w 4 and --plain"
    );
}

#[test]
fn test_bleeding_image_clipped_before_backdrop_check() {
    // Raw area = 800 * 800 = 133% of 600x800 page, but clipped to [0..600, 0..800]
    // it covers only 200 * 800 / 480_000 = 33.3% (< 60%) -> NOT a backdrop.
    let bleeding = BBox::new(-600.0, 0.0, 200.0, 800.0);
    assert!(!is_backdrop_figure(
        &bleeding,
        Some((600.0, 800.0)),
        true,
        &[]
    ));

    // Clipped coverage of 400 * 800 / 480_000 = 66.7% (>= 60%) -> IS a backdrop.
    let mostly_covering = BBox::new(-200.0, 0.0, 400.0, 800.0);
    assert!(is_backdrop_figure(
        &mostly_covering,
        Some((600.0, 800.0)),
        true,
        &[]
    ));
}

#[test]
fn test_text_free_scan_with_spurious_table_preserved_in_find_figures() {
    let scan_bbox = BBox::new(0.0, 0.0, 612.0, 792.0);
    let scan_geom = minimal_geom(612.0, 792.0, vec![scan_bbox]);
    // Empty 1-row and 2-row ruled rectangles with no native text on the page.
    let spurious_1row = dummy_table(BBox::new(50.0, 100.0, 300.0, 130.0), 1);
    let spurious_2row = dummy_table(BBox::new(50.0, 200.0, 300.0, 260.0), 2);
    assert_eq!(
        find_figures(&scan_geom, &[spurious_1row, spurious_2row], &[]),
        vec![scan_bbox],
        "text-free scan with empty ruled boxes must not be dropped as wallpaper"
    );
}

#[test]
fn test_side_by_side_figure_caption_pairs_stay_separated() {
    let mut chars = Vec::new();
    let push_line = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let x0 = lx + i as f64 * 5.0;
            out.push(ch(c, x0, x0 + 4.8, top));
        }
    };
    push_line(&mut chars, "Intro line above both charts.", 54.0, 86.0);
    push_line(&mut chars, "Figure 1: Raster chart.", 54.0, 252.0);
    push_line(&mut chars, "Figure 2: Vector plot.", 310.0, 252.0);
    push_line(&mut chars, "Footer note below both charts.", 54.0, 310.0);

    let fig1 = BBox::new(54.0, 124.0, 234.0, 244.0);
    let fig2 = BBox::new(305.0, 119.0, 525.0, 249.0);
    let out = page_elements(&chars, &[], &[fig1, fig2], fixture_style(), false);

    let idx_fig1 = out
        .iter()
        .position(|e| matches!(e, Emitted::Figure(0)))
        .expect("fig1 missing");
    let idx_cap1 = out
        .iter()
        .position(|e| matches!(e, Emitted::Text(t) if t.contains("Figure 1:")))
        .expect("cap1 missing");
    let idx_fig2 = out
        .iter()
        .position(|e| matches!(e, Emitted::Figure(1)))
        .expect("fig2 missing");
    let idx_cap2 = out
        .iter()
        .position(|e| matches!(e, Emitted::Text(t) if t.contains("Figure 2:")))
        .expect("cap2 missing");

    // Captions must NOT merge into the same text block.
    assert_ne!(idx_cap1, idx_cap2, "side-by-side captions merged: {out:?}");
    assert!(
        idx_fig1 < idx_cap1 && idx_cap1 < idx_fig2 && idx_fig2 < idx_cap2,
        "expected Figure 1 -> Cap 1 -> Figure 2 -> Cap 2 order, got: {out:?}"
    );
}

#[test]
fn test_stacked_charts_keep_captions_interleaved_in_order() {
    let mut chars = Vec::new();
    let push_line = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let x0 = lx + i as f64 * 5.0;
            out.push(ch(c, x0, x0 + 4.8, top));
        }
    };
    push_line(&mut chars, "Figure 6.1.1: First chart", 100.0, 60.0);
    push_line(&mut chars, "Figure 6.1.2: Second chart", 100.0, 315.0);
    push_line(&mut chars, "6.2. Expectations section", 54.0, 600.0);

    let fig1 = BBox::new(150.0, 80.0, 500.0, 300.0);
    let fig2 = BBox::new(110.0, 335.0, 540.0, 580.0);
    let out = page_elements(&chars, &[], &[fig1, fig2], fixture_style(), false);

    let idx_cap1 = out
        .iter()
        .position(|e| matches!(e, Emitted::Text(t) if t.contains("Figure 6.1.1:")))
        .expect("cap1 missing");
    let idx_fig1 = out
        .iter()
        .position(|e| matches!(e, Emitted::Figure(0)))
        .expect("fig1 missing");
    let idx_cap2 = out
        .iter()
        .position(|e| matches!(e, Emitted::Text(t) if t.contains("Figure 6.1.2:")))
        .expect("cap2 missing");
    let idx_fig2 = out
        .iter()
        .position(|e| matches!(e, Emitted::Figure(1)))
        .expect("fig2 missing");
    let idx_body = out
        .iter()
        .position(|e| matches!(e, Emitted::Text(t) if t.contains("6.2. Expectations")))
        .expect("body missing");

    assert!(
        idx_cap1 < idx_fig1 && idx_fig1 < idx_cap2 && idx_cap2 < idx_fig2 && idx_fig2 < idx_body,
        "expected Cap 1 -> Fig 1 -> Cap 2 -> Fig 2 -> Body, got: {out:?}"
    );
}

#[test]
fn test_prose_callout_box_does_not_trigger_swallow_page_for_clean_chart() {
    let mut chars = Vec::new();
    let push_line = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let x0 = lx + i as f64 * 5.0;
            out.push(ch(c, x0, x0 + 4.8, top));
        }
    };
    // Bordered prose callout holding >50% of page ink across multi-word lines.
    push_line(
        &mut chars,
        "This is a long prose callout box sentence one",
        50.0,
        60.0,
    );
    push_line(
        &mut chars,
        "This is a second prose callout box sentence two",
        50.0,
        76.0,
    );
    push_line(
        &mut chars,
        "This is a third prose callout box sentence three",
        50.0,
        92.0,
    );
    let callout_box = BBox::new(40.0, 45.0, 340.0, 120.0);

    // Clean chart on the same page holding a short axis label.
    push_line(&mut chars, "AXIS99", 80.0, 220.0);
    let clean_chart = BBox::new(50.0, 180.0, 260.0, 260.0);

    let out = page_elements(
        &chars,
        &[],
        &[callout_box, clean_chart],
        fixture_style(),
        false,
    );
    let joined = texts(&out).join("\n");
    assert!(
        joined.contains("prose callout box sentence one"),
        "callout prose must be preserved: {joined:?}"
    );
    assert!(
        !joined.contains("AXIS99"),
        "prose callout must not trigger figures_swallow_page and leak clean chart label: {joined:?}"
    );
}

#[test]
fn test_unmerged_single_row_strip_vetoed_to_prose() {
    let mut chars = Vec::new();
    let push_line = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let x0 = lx + i as f64 * 5.0;
            out.push(ch(c, x0, x0 + 4.8, top));
        }
    };
    push_line(&mut chars, "23", 100.0, 60.0);
    push_line(&mut chars, "Diagram 5", 50.0, 120.0);
    push_line(&mut chars, "Distribution of YouTube Content", 120.0, 120.0);
    push_line(&mut chars, "Following body paragraph.", 50.0, 170.0);

    let box_23 = DetectedTable {
        cells: vec![BBox::new(95.0, 56.0, 120.0, 74.0)],
        bbox: BBox::new(95.0, 56.0, 120.0, 74.0),
    };
    let caption_strip = DetectedTable {
        cells: vec![
            BBox::new(45.0, 116.0, 115.0, 134.0),
            BBox::new(115.0, 116.0, 300.0, 134.0),
        ],
        bbox: BBox::new(45.0, 116.0, 300.0, 134.0),
    };

    let out = page_elements(
        &chars,
        &[box_23, caption_strip],
        &[],
        fixture_style(),
        false,
    );
    assert!(
        !out.iter().any(|e| matches!(e, Emitted::Table(_))),
        "unmerged 1-row strips must not be emitted as standalone tables: {out:?}"
    );
    let joined = texts(&out).join("\n");
    assert!(joined.contains("23"), "chart box text lost: {joined:?}");
    assert!(
        joined.contains("Diagram 5") && joined.contains("Distribution of YouTube Content"),
        "caption box text lost: {joined:?}"
    );
}

#[test]
fn test_trailing_single_row_strip_merges_into_aligned_table() {
    let mut chars = Vec::new();
    let push_line = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let x0 = lx + i as f64 * 5.0;
            out.push(ch(c, x0, x0 + 4.8, top));
        }
    };
    for (y, a, b, c) in [
        (102.0, "Country", "2019", "2020"),
        (118.0, "Myanmar", "5.4%", "-7.1%"),
        (134.0, "Thailand", "4.6%", "-1.2%"),
        (150.0, "VietNam", "7.2%", "1.2%"),
    ] {
        push_line(&mut chars, a, 102.0, y);
        push_line(&mut chars, b, 182.0, y);
        push_line(&mut chars, c, 242.0, y);
    }
    let top_band = DetectedTable {
        cells: vec![
            BBox::new(100.0, 100.0, 180.0, 116.0),
            BBox::new(180.0, 100.0, 240.0, 116.0),
            BBox::new(240.0, 100.0, 300.0, 116.0),
            BBox::new(100.0, 116.0, 180.0, 132.0),
            BBox::new(180.0, 116.0, 240.0, 132.0),
            BBox::new(240.0, 116.0, 300.0, 132.0),
        ],
        bbox: BBox::new(100.0, 100.0, 300.0, 132.0),
    };
    let trailing_strip = DetectedTable {
        cells: vec![
            BBox::new(100.0, 148.0, 180.0, 164.0),
            BBox::new(180.0, 148.0, 240.0, 164.0),
            BBox::new(240.0, 148.0, 300.0, 164.0),
        ],
        bbox: BBox::new(100.0, 148.0, 300.0, 164.0),
    };

    let out = page_elements(
        &chars,
        &[top_band, trailing_strip],
        &[],
        fixture_style(),
        false,
    );
    let tbls: Vec<&String> = out
        .iter()
        .filter_map(|e| match e {
            Emitted::Table(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(tbls.len(), 1, "expected 1 merged table, got: {out:?}");
    assert!(
        tbls[0].contains("Thailand"),
        "unshaded gap row missing: {}",
        tbls[0]
    );
    assert!(
        tbls[0].contains("VietNam"),
        "trailing 1-row strip missing: {}",
        tbls[0]
    );
}

#[test]
fn test_prose_body_style_ignores_small_table_cells() {
    let mut chars = Vec::new();
    let push_sized = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64, size: f64, bold: bool| {
        for (i, c) in text.chars().enumerate() {
            let x0 = lx + i as f64 * (size * 0.5);
            out.push(ch_sized(c, x0, x0 + size * 0.45, top, size, bold));
        }
    };
    // Title (18pt), section heading (13.5pt), body prose (10pt, >= 60 ink chars).
    push_sized(
        &mut chars,
        "Quarterly Financial Report",
        54.0,
        50.0,
        18.0,
        true,
    );
    push_sized(
        &mut chars,
        "Statements of Operations",
        54.0,
        90.0,
        13.5,
        true,
    );
    push_sized(
        &mut chars,
        "Amounts reported below are expressed in millions of US dollars unless noted.",
        54.0,
        120.0,
        10.0,
        false,
    );
    // Dense 9pt table cells that would deflate whole-page modal_size to 9.0pt
    // (making 13.5 / 9.0 = 1.50 inflate the section heading to H1).
    let mut cells = Vec::new();
    for r in 0..5 {
        for c in 0..4 {
            let x0 = 54.0 + c as f64 * 100.0;
            let y0 = 160.0 + r as f64 * 20.0;
            push_sized(&mut chars, "123456789", x0 + 4.0, y0 + 4.0, 9.0, false);
            cells.push(BBox::new(x0, y0, x0 + 96.0, y0 + 18.0));
        }
    }
    let tbl = DetectedTable {
        cells,
        bbox: BBox::new(54.0, 160.0, 450.0, 258.0),
    };
    let all_style = BodyStyle::from_page(&chars, 792.0);
    assert_eq!(
        all_style.size, 9.0,
        "fixture should deflate whole-page modal size"
    );

    let out = page_elements(&chars, &[tbl], &[], all_style, false);
    let joined = texts(&out).join("\n");
    assert!(
        joined.contains("# Quarterly Financial Report"),
        "got: {joined:?}"
    );
    assert!(
        joined.contains("## Statements of Operations"),
        "prose-only BodyStyle must prevent 13.5pt H2 from inflating to H1: {joined:?}"
    );
}

#[test]
fn test_merged_striped_table_attaches_unshaded_header_without_top_rule() {
    let mut chars = Vec::new();
    let push_line = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let x0 = lx + i as f64 * 5.0;
            out.push(ch(c, x0, x0 + 4.8, top));
        }
    };
    // Unshaded header row directly above band 1 (no stroked top rule in `geom`).
    push_line(&mut chars, "Country", 104.0, 86.0);
    push_line(&mut chars, "Q1", 188.0, 86.0);
    push_line(&mut chars, "Q2", 248.0, 86.0);
    for (y, a, b, c) in [
        (104.0, "Alpha", "10", "20"),
        (120.0, "Beta", "11", "21"),
        (140.0, "Gamma", "12", "22"),
    ] {
        push_line(&mut chars, a, 104.0, y);
        push_line(&mut chars, b, 188.0, y);
        push_line(&mut chars, c, 248.0, y);
    }
    let band1 = DetectedTable {
        cells: vec![
            BBox::new(100.0, 102.0, 180.0, 118.0),
            BBox::new(180.0, 102.0, 240.0, 118.0),
            BBox::new(240.0, 102.0, 300.0, 118.0),
            BBox::new(100.0, 118.0, 180.0, 134.0),
            BBox::new(180.0, 118.0, 240.0, 134.0),
            BBox::new(240.0, 118.0, 300.0, 134.0),
        ],
        bbox: BBox::new(100.0, 102.0, 300.0, 134.0),
    };
    let band2 = DetectedTable {
        cells: vec![
            BBox::new(100.0, 138.0, 180.0, 154.0),
            BBox::new(180.0, 138.0, 240.0, 154.0),
            BBox::new(240.0, 138.0, 300.0, 154.0),
        ],
        bbox: BBox::new(100.0, 138.0, 300.0, 154.0),
    };
    let geom = PageGeometry {
        width: 600.0,
        height: 800.0,
        images: vec![],
        lines: vec![],
        rects: vec![],
        curves: vec![],
    };
    let out = page_assembled_with_geom(
        &chars,
        &[band1, band2],
        &[],
        Some(&geom),
        fixture_style(),
        false,
        false,
    );
    let tbls: Vec<String> = out
        .into_iter()
        .filter_map(|a| match a {
            Assembled::Table(s, _, _) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(tbls.len(), 1, "expected 1 merged table with header");
    assert!(
        tbls[0].contains("Country") && tbls[0].contains("Q1") && tbls[0].contains("Gamma"),
        "expected unshaded header + merged body, got: {}",
        tbls[0]
    );
}

#[test]
fn test_zero_anchor_collapse_to_single_row_is_vetoed() {
    let mut chars = Vec::new();
    let push_line = |out: &mut Vec<Char>, text: &str, lx: f64, top: f64| {
        for (i, c) in text.chars().enumerate() {
            let x0 = lx + i as f64 * 5.0;
            out.push(ch(c, x0, x0 + 4.8, top));
        }
    };
    push_line(&mut chars, "Only", 60.0, 110.0);
    push_line(&mut chars, "Banner", 180.0, 110.0);
    // Two distinct row tops (100 and 120) so `table_row_count == 2`, but the
    // row-0 spanning cell covers both columns and both rows, so both row-1
    // cells are skipped as covered and `extract_spanned_table` collapses the
    // zero-anchor row 1 down to `num_rows = 1`.
    let collapsed = DetectedTable {
        cells: vec![
            BBox::new(50.0, 100.0, 260.0, 140.0),
            BBox::new(50.0, 120.0, 150.0, 140.0),
            BBox::new(150.0, 120.0, 260.0, 140.0),
        ],
        bbox: BBox::new(50.0, 100.0, 260.0, 140.0),
    };
    assert_eq!(table_row_count(&collapsed), 2);
    let by_mid = sort_by_vertical_mid(&chars);
    assert_eq!(extract_spanned_table(&collapsed, &by_mid).num_rows, 1);
    let out = page_elements(&chars, &[collapsed], &[], fixture_style(), false);
    assert!(
        !out.iter().any(|e| matches!(e, Emitted::Table(_))),
        "collapsed 1-row table must be vetoed to prose: {out:?}"
    );
    let joined = texts(&out).join("\n");
    assert!(
        joined.contains("Only") && joined.contains("Banner"),
        "{joined:?}"
    );
}

#[test]
fn test_rotated_group_preserves_per_block_heading_sync() {
    let mut chars = Vec::new();
    let push_rot = |out: &mut Vec<Char>, text: &str, top: f64, size: f64, bold: bool| {
        for (i, c) in text.chars().enumerate() {
            let x0 = 60.0 + i as f64 * (size * 0.55);
            let mut g = ch(c, x0, x0 + size * 0.5, top);
            g.size = size;
            g.bold = bold;
            g.upright = false;
            g.angle_deg = 45.0;
            g.rotated_bbox = Some(BBox::new(x0, top, x0 + size * 0.5, top + size));
            out.push(g);
        }
    };
    push_rot(
        &mut chars,
        "Rotated intro body text line.",
        100.0,
        10.0,
        false,
    );
    push_rot(&mut chars, "Rotated Heading", 130.0, 16.0, true);
    let style = BodyStyle {
        size: 10.0,
        page_height: 792.0,
    };
    let (assembled, _) =
        page_assembled_with_active_figures(&chars, &[], &[], None, style, false, true);
    let text_blocks: Vec<&DocumentBlock> = assembled
        .iter()
        .flat_map(|a| match a {
            Assembled::Text(_, blks, _) => blks.iter().collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    let hstyles: Vec<&HeadingStyleMeta> = assembled
        .iter()
        .flat_map(|a| match a {
            Assembled::Text(_, _, hs) => hs.iter().collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    let heading_blocks: Vec<&&DocumentBlock> =
        text_blocks.iter().filter(|b| b.kind == "heading").collect();
    assert_eq!(
        heading_blocks.len(),
        hstyles.len(),
        "rotated heading DocumentBlocks must stay 1:1 with heading_styles: {text_blocks:?} vs {hstyles:?}"
    );
    assert_eq!(hstyles.len(), 1, "{hstyles:?}");
    assert!(
        text_blocks.iter().any(|b| b.kind == "paragraph"),
        "preceding rotated paragraph must remain a separate paragraph block: {text_blocks:?}"
    );
}
