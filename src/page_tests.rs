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
