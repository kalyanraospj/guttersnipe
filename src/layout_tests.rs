//! Unit tests for [`super`]'s reading order. In its own file, included via
//! `#[path]`, to keep `layout.rs` near the project's 500-line limit while still
//! compiling as `layout::tests` with access to private items.
//!
//! Fixtures are built from [`Fragment`]s rather than chars: this module's input
//! is fragments and boxes, so a char-level fixture would only add the fragment
//! extraction step these tests are not about (`page_tests.rs` covers that end).
//!
//! Every multi-column fixture assigns stream indices in **row-major** order —
//! left fragment, right fragment, left, right — which is the order a naive
//! producer emits and the *wrong* reading order. Any test that passes therefore
//! proves geometry produced the answer, not [`Fragment::stream_first`].

use super::*;

/// Advance width per glyph in these fixtures, so a fragment's width is simply
/// `5 * text.len()` and the geometry in each test stays readable.
const GLYPH: f64 = 5.0;
const SIZE: f64 = 10.0;

/// A page under construction: fragments plus a human-readable label per fragment,
/// since [`Fragment`] deliberately carries counts rather than text.
struct Fx {
    frags: Vec<Fragment>,
    labels: Vec<String>,
}

impl Fx {
    fn new() -> Self {
        Fx {
            frags: Vec::new(),
            labels: Vec::new(),
        }
    }

    /// One fragment of `text` with its left edge at `x0`, on baseline `top`.
    fn frag(&mut self, text: &str, x0: f64, top: f64, stream: usize) {
        let ink = text.chars().filter(|c| !c.is_whitespace()).count();
        self.frags.push(Fragment {
            x0,
            x1: x0 + text.chars().count() as f64 * GLYPH,
            top,
            bottom: top + SIZE,
            // Rewritten by `rows()` once the whole fixture is built.
            row: 0,
            stream_first: stream,
            ink,
            digits: text.chars().filter(char::is_ascii_digit).count(),
            size: SIZE,
            chars: Vec::new(),
        });
        self.labels.push(text.to_string());
    }

    /// `n` fragments of `text` down a column on a 14pt pitch, stream indices
    /// stepping by `stride` so two columns can be interleaved.
    fn column(&mut self, text: &str, x0: f64, top: f64, n: usize, stream: usize, stride: usize) {
        for i in 0..n {
            self.frag(text, x0, top + i as f64 * 14.0, stream + i * stride);
        }
    }

    /// Assign row ids by unique `top`, as `extract_fragments` does.
    fn rows(&self) -> Vec<Fragment> {
        let mut tops: Vec<f64> = self.frags.iter().map(|f| f.top).collect();
        tops.sort_by(|a, b| a.partial_cmp(b).unwrap());
        tops.dedup();
        self.frags
            .iter()
            .cloned()
            .map(|mut f| {
                f.row = tops.iter().position(|t| *t == f.top).unwrap_or(0);
                f
            })
            .collect()
    }

    fn items(&self, frags: &[Fragment], extra: &[Item]) -> Vec<Item> {
        let mut items: Vec<Item> = frags
            .iter()
            .enumerate()
            .map(|(i, f)| Item::text(i, f))
            .collect();
        items.extend_from_slice(extra);
        items
    }

    /// Reading order, keeping the block grouping [`reading_order`] returns.
    fn blocks_with(&self, extra: &[Item]) -> Vec<Vec<String>> {
        let frags = self.rows();
        let items = self.items(&frags, extra);
        reading_order(&items, &frags)
            .iter()
            .map(|block| {
                block
                    .iter()
                    .map(|it| match it.kind {
                        ItemKind::Text(i) => self.labels[i].clone(),
                        ItemKind::Table(i) => format!("<table {i}>"),
                        ItemKind::Figure(i) => format!("<figure {i}>"),
                        ItemKind::PreRendered(i) => format!("<pre {i}>"),
                    })
                    .collect()
            })
            .collect()
    }

    fn blocks(&self) -> Vec<Vec<String>> {
        self.blocks_with(&[])
    }

    /// Reading order flattened. Fine for order assertions; `blocks` covers the
    /// grouping.
    fn order(&self) -> Vec<String> {
        self.blocks().into_iter().flatten().collect()
    }

    fn order_with(&self, extra: &[Item]) -> Vec<String> {
        self.blocks_with(extra).into_iter().flatten().collect()
    }
}

/// Index of the first occurrence of `needle`, for order assertions.
fn pos(order: &[String], needle: &str) -> usize {
    order
        .iter()
        .position(|s| s == needle)
        .unwrap_or_else(|| panic!("{needle:?} missing from {order:?}"))
}

// ---------------------------------------------------------------- single column

#[test]
fn single_column_keeps_document_order() {
    // Ragged right, so the widest-first separator search has plenty of long
    // fragments to withhold. It must still find no gutter: fragments sharing a
    // left margin never separate, which is what makes that search safe on prose.
    let mut fx = Fx::new();
    let long = "a full and rather long line of body text here";
    let short = "a shorter line";
    for i in 0..12 {
        fx.frag(
            if i % 3 == 0 { long } else { short },
            40.0,
            50.0 + i as f64 * 14.0,
            i,
        );
    }
    let order = fx.order();
    assert_eq!(order.len(), 12);
    for (i, got) in order.iter().enumerate() {
        let want = if i % 3 == 0 { long } else { short };
        assert_eq!(got, want, "order changed at {i}: {order:?}");
    }
    assert_eq!(fx.blocks().len(), 1, "a single-column page was cut up");
}

#[test]
fn wide_left_margin_is_not_a_gutter() {
    // Every fragment starts at x=200 on a 595pt page. The old detector needed an
    // "exclude the outer 20%" rule to reject this; a region here is the union of
    // its own items, so the margin is not part of the region at all.
    let mut fx = Fx::new();
    fx.column("indented body text line", 200.0, 50.0, 12, 0, 1);
    assert_eq!(fx.blocks().len(), 1, "a margin was read as a gutter");
    assert_eq!(fx.order().len(), 12);
}

#[test]
fn narrow_gap_is_not_a_gutter() {
    // A consistent 4pt gap at 10pt type is 0.4em, below X_GAP_MIN_EMS: still
    // inter-word whitespace, not a column boundary. (Real extraction would not
    // even split these into two fragments -- this fixture hands the layout the
    // worst case directly.)
    let mut fx = Fx::new();
    for i in 0..10 {
        let top = 50.0 + i as f64 * 14.0;
        fx.frag("left half of the line", 40.0, top, i * 2);
        fx.frag("right half of line", 149.0, top, i * 2 + 1);
    }
    let order = fx.order();
    assert_eq!(order[0], "left half of the line");
    assert_eq!(order[1], "right half of line", "a 0.6em gap split a line");
}

// ----------------------------------------------------------------- two columns

#[test]
fn two_columns_read_left_then_right() {
    let mut fx = Fx::new();
    fx.column("left column text here", 40.0, 50.0, 10, 0, 2);
    fx.column("right column text here", 300.0, 50.0, 10, 1, 2);
    let order = fx.order();
    assert_eq!(order.len(), 20);
    assert!(
        order[..10].iter().all(|t| t == "left column text here"),
        "left column not read first: {order:?}"
    );
    assert!(
        order[10..].iter().all(|t| t == "right column text here"),
        "right column not read second: {order:?}"
    );
}

#[test]
fn each_column_is_its_own_block() {
    // The grouping the caller depends on: rendering both columns as one run would
    // put the left column's last line next to the right column's first, whose
    // vertical gap is negative, and `structure` would join them into a paragraph.
    let mut fx = Fx::new();
    fx.column("left column text", 40.0, 50.0, 6, 0, 2);
    fx.column("right column text", 300.0, 50.0, 6, 1, 2);
    let blocks = fx.blocks();
    assert_eq!(blocks.len(), 2, "columns not separate blocks: {blocks:?}");
    assert!(blocks[0].iter().all(|t| t == "left column text"));
    assert!(blocks[1].iter().all(|t| t == "right column text"));
}

#[test]
fn uneven_column_widths_still_split() {
    // A 130pt byline column beside a 340pt abstract column: the measured
    // "Ambrose 2020 (CHRONICLE).pdf" page 1 geometry, whose 0.38 width ratio the
    // old detector needed a numeric-density escape hatch to admit. Nothing here
    // looks at column balance at all.
    let mut fx = Fx::new();
    fx.column("Author Name", 40.0, 100.0, 6, 0, 2);
    fx.column(
        "Background: approximately five to ten percent of",
        190.0,
        100.0,
        6,
        1,
        2,
    );
    let order = fx.order();
    assert!(
        order[..6].iter().all(|t| t == "Author Name"),
        "byline column not read first: {order:?}"
    );
}

#[test]
fn few_lines_still_split() {
    // Deliberate change from the old MIN_LINES_FOR_DETECTION = 6: four lines of
    // clean two-column geometry are still two columns. The old rule called any
    // region under six lines single-column, mis-ordering every short two-column
    // header block.
    let mut fx = Fx::new();
    fx.column("left text here", 40.0, 50.0, 4, 0, 2);
    fx.column("right text here", 300.0, 50.0, 4, 1, 2);
    let order = fx.order();
    assert!(
        order[..4].iter().all(|t| t == "left text here"),
        "a 4-line two-column region was not split: {order:?}"
    );
}

#[test]
fn three_columns_read_left_to_right() {
    let mut fx = Fx::new();
    fx.column("one", 20.0, 50.0, 8, 0, 3);
    fx.column("two", 220.0, 50.0, 8, 1, 3);
    fx.column("three", 420.0, 50.0, 8, 2, 3);
    let order = fx.order();
    assert_eq!(order.len(), 24);
    assert!(order[..8].iter().all(|t| t == "one"), "{order:?}");
    assert!(order[8..16].iter().all(|t| t == "two"), "{order:?}");
    assert!(order[16..].iter().all(|t| t == "three"), "{order:?}");
}

#[test]
fn columns_starting_and_ending_at_different_heights_still_split() {
    // The left column runs the full height; the right starts a third of the way
    // down and stops early, as it would where a figure took the top right corner.
    // Nothing requires two columns to share a vertical extent.
    let mut fx = Fx::new();
    fx.column("left column line", 40.0, 50.0, 12, 0, 1);
    fx.column("right column line", 300.0, 120.0, 5, 100, 1);
    let order = fx.order();
    assert!(
        order[..12].iter().all(|t| t == "left column line"),
        "staggered columns not read in column order: {order:?}"
    );
}

// -------------------------------------------------------------- band separators

#[test]
fn full_width_title_reads_before_the_columns() {
    let mut fx = Fx::new();
    let title = "A Full Width Title Spanning Both Of The Columns Below It";
    fx.frag(title, 40.0, 30.0, 0);
    fx.column("left column text", 40.0, 60.0, 8, 1, 2);
    fx.column("right column text", 300.0, 60.0, 8, 2, 2);
    let order = fx.order();
    assert_eq!(order[0], title, "title not first: {order:?}");
    assert!(
        order[1..9].iter().all(|t| t == "left column text"),
        "columns not recovered under the title: {order:?}"
    );
}

#[test]
fn centred_title_narrower_than_the_region_still_separates() {
    // The case a width-ratio rule misses: a centred title covering ~60% of the
    // region, which still crosses the gutter. The widest-first search withholds it
    // because it is wider than either column, not because it is full width.
    let mut fx = Fx::new();
    fx.frag("Centred Section Heading Goes Here", 150.0, 30.0, 0);
    fx.column("left column text", 40.0, 60.0, 8, 1, 2);
    fx.column("right column text", 300.0, 60.0, 8, 2, 2);
    let order = fx.order();
    assert_eq!(
        order[0], "Centred Section Heading Goes Here",
        "centred title not treated as a separator: {order:?}"
    );
    assert!(
        order[1..9].iter().all(|t| t == "left column text"),
        "columns not recovered under a centred title: {order:?}"
    );
}

#[test]
fn full_width_caption_between_column_bodies_splits_both() {
    // The bridge-fragmentation case. The old code flushed both column buffers on a
    // bridging line, emitting left-1, right-1, caption, left-2, right-2 -- which is
    // the right reading for a genuinely full-width element. What it got wrong was
    // doing that per *line* while the columns stayed one region, so an ordinary
    // line grazing the gutter shredded the page. Here the caption is a band
    // separator, so the column blocks above and below it are each read in full.
    let caption = "Figure 1. A caption running the full width of the text block";
    let mut fx = Fx::new();
    fx.column("upper left", 40.0, 50.0, 5, 0, 2);
    fx.column("upper right", 300.0, 50.0, 5, 1, 2);
    fx.frag(caption, 40.0, 130.0, 50);
    fx.column("lower left", 40.0, 160.0, 5, 60, 2);
    fx.column("lower right", 300.0, 160.0, 5, 61, 2);

    let order = fx.order();
    let c = pos(&order, caption);
    assert!(
        order[..c].iter().all(|t| t.starts_with("upper")),
        "content from below the caption read before it: {order:?}"
    );
    assert!(
        order[c + 1..].iter().all(|t| t.starts_with("lower")),
        "content from above the caption read after it: {order:?}"
    );
    assert!(order[..5].iter().all(|t| t == "upper left"), "{order:?}");
    assert!(
        order[c + 1..c + 6].iter().all(|t| t == "lower left"),
        "{order:?}"
    );
}

#[test]
fn footnote_band_below_columns_reads_last() {
    let footnote = "1. A footnote set across the full measure of the page below the body";
    let mut fx = Fx::new();
    fx.column("body left", 40.0, 50.0, 8, 0, 2);
    fx.column("body right", 300.0, 50.0, 8, 1, 2);
    fx.frag(footnote, 40.0, 200.0, 99);
    let order = fx.order();
    assert_eq!(
        order.last().unwrap(),
        footnote,
        "footnote not last: {order:?}"
    );
}

#[test]
fn multi_line_full_width_block_stays_one_band() {
    // A three-line abstract above two columns must not become three bands: the
    // structure layer needs a contiguous run of lines to find paragraphs.
    // Long enough to genuinely cross the gutter at 285..300 -- an "abstract" that
    // stops short of it is not a separator, it is just a wide left-column line.
    let abstract_line =
        "abstract line running the full width of the block above both of the body columns below it";
    let mut fx = Fx::new();
    fx.column(abstract_line, 40.0, 30.0, 3, 0, 1);
    fx.column("left column", 40.0, 100.0, 6, 10, 2);
    fx.column("right column", 300.0, 100.0, 6, 11, 2);
    let blocks = fx.blocks();
    assert_eq!(
        blocks[0].len(),
        3,
        "abstract not read as one leading band: {blocks:?}"
    );
    assert!(blocks[0].iter().all(|t| t == abstract_line));
    let order = fx.order();
    assert!(
        order[3..9].iter().all(|t| t == "left column"),
        "columns not recovered below the abstract: {order:?}"
    );
}

// -------------------------------------------------------- tables and figures

#[test]
fn figure_beside_text_does_not_swallow_the_text() {
    // The dropped-text bug: a half-width figure with prose beside it. The figure
    // is the only item in its column, which the lone-item rule must allow --
    // otherwise the split is refused and the two interleave.
    let mut fx = Fx::new();
    fx.column(
        "caption or body text beside the figure",
        300.0,
        50.0,
        6,
        0,
        1,
    );
    let figure = Item::opaque(
        ItemKind::Figure(0),
        BBox::new(40.0, 50.0, 260.0, 140.0),
        None,
    );
    let order = fx.order_with(&[figure]);
    assert_eq!(order[0], "<figure 0>", "figure not read first: {order:?}");
    assert_eq!(order.len(), 7, "text beside the figure was lost: {order:?}");
    assert!(order[1..].iter().all(|t| t.contains("beside the figure")));
}

#[test]
fn table_spanning_the_columns_is_a_band_separator() {
    let mut fx = Fx::new();
    fx.column("upper left", 40.0, 50.0, 5, 0, 2);
    fx.column("upper right", 300.0, 50.0, 5, 1, 2);
    fx.column("lower left", 40.0, 210.0, 5, 60, 2);
    fx.column("lower right", 300.0, 210.0, 5, 61, 2);
    let table = Item::opaque(
        ItemKind::Table(0),
        BBox::new(40.0, 130.0, 540.0, 190.0),
        Some(50),
    );
    let order = fx.order_with(&[table]);
    let t = pos(&order, "<table 0>");
    assert!(
        order[..t].iter().all(|s| s.starts_with("upper")),
        "{order:?}"
    );
    assert!(
        order[t + 1..].iter().all(|s| s.starts_with("lower")),
        "{order:?}"
    );
}

#[test]
fn borderless_numeric_table_is_not_split() {
    // The measured false positive: berkshire_letter_2022.pdf page 1, a financial
    // table whose leader-dot rows leave a tall blank stripe between a wide label
    // column and a narrow numeric one. Splitting detaches every label from its
    // values, so reading order must stay row-major.
    let mut fx = Fx::new();
    for i in 0..12 {
        let top = 50.0 + i as f64 * 14.0;
        fx.frag("Insurance underwriting", 60.0, top, i * 2);
        fx.frag("1,234 5,678", 423.0, top, i * 2 + 1);
    }
    let order = fx.order();
    assert_eq!(order[0], "Insurance underwriting", "{order:?}");
    assert_eq!(
        order[1], "1,234 5,678",
        "a numeric-dense column was split from its labels: {order:?}"
    );
}

#[test]
fn aligned_short_cell_rows_are_not_split() {
    // A borderless table with no digits at all: a label column plus a column of
    // short one-word cells. Numeric density says nothing here, so the veto rests
    // on aligned rows whose cells fall short of the column measure.
    let mut fx = Fx::new();
    let cells = ["yes", "no", "yes", "partial", "no", "yes", "no", "partial"];
    for (i, cell) in cells.iter().enumerate() {
        let top = 50.0 + i as f64 * 14.0;
        fx.frag("Criterion met for this study arm", 60.0, top, i * 2);
        fx.frag(cell, 420.0, top, i * 2 + 1);
    }
    let order = fx.order();
    assert_eq!(order[0], "Criterion met for this study arm", "{order:?}");
    assert_eq!(
        order[1], "yes",
        "short aligned cells were split into a column: {order:?}"
    );
}

// ------------------------------------------------------------ stream fallback

#[test]
fn staggered_overlapping_region_falls_back_to_stream_order() {
    // Boxes overlap on both axes, so no cut of either kind exists: a magazine
    // pull-quote layout. Geometry cannot order this, and `(top, x0)` would read
    // "second" first because it sits further left. Stream order is the only thing
    // that recovers the producer's intent.
    let mut fx = Fx::new();
    fx.frag("first", 200.0, 50.0, 0);
    fx.frag("second", 40.0, 52.0, 1);
    fx.frag("third", 120.0, 51.0, 2);
    assert_eq!(
        fx.order(),
        vec!["first", "second", "third"],
        "stream order was not used for an uncuttable region"
    );
}

#[test]
fn empty_and_single_item_inputs_are_safe() {
    let empty = Fx::new();
    assert!(empty.order().is_empty());
    let mut one = Fx::new();
    one.frag("only line", 40.0, 50.0, 0);
    assert_eq!(one.order(), vec!["only line"]);
}

#[test]
fn median_handles_even_and_odd_counts() {
    assert_eq!(median(&[]), None);
    assert_eq!(median(&[3.0]), Some(3.0));
    assert_eq!(median(&[1.0, 3.0]), Some(2.0));
    assert_eq!(median(&[5.0, 1.0, 3.0]), Some(3.0));
}

#[test]
fn marker_column_is_not_split_from_list_items() {
    let mut fx = Fx::new();
    for i in 0..3 {
        let top = 100.0 + i as f64 * 16.0;
        fx.frag("\u{2022}", 326.0, top, i * 2);
        fx.frag("Risk factor item spanning column", 340.0, top, i * 2 + 1);
    }
    let order = fx.order();
    assert_eq!(order[0], "\u{2022}");
    assert_eq!(order[1], "Risk factor item spanning column");
}

#[test]
fn bottom_heading_below_shorter_left_column_waits_for_right_column() {
    let mut fx = Fx::new();
    // Left column (shorter)
    fx.frag("Study Objectives", 54.0, 100.0, 0);
    fx.frag("Left column body prose.", 54.0, 120.0, 1);
    // Right column (taller)
    fx.frag("Inclusion Criteria", 318.0, 100.0, 2);
    fx.frag("Right column item one.", 318.0, 120.0, 3);
    fx.frag("Right column item two.", 318.0, 145.0, 4);
    fx.frag("Right column item three.", 318.0, 170.0, 5);
    // Lower section heading starting on the left below both columns
    fx.frag("Adverse Events Table", 54.0, 220.0, 6);
    assert_eq!(
        fx.order(),
        vec![
            "Study Objectives",
            "Left column body prose.",
            "Inclusion Criteria",
            "Right column item one.",
            "Right column item two.",
            "Right column item three.",
            "Adverse Events Table",
        ]
    );
}

#[test]
fn transition_y_cut_separates_header_plus_three_col_prose_from_tables() {
    // d04-style: [Title, H2, 3-col prose] separated by ~14pt (between 0.5x and
    // 1.5x line height) from [H2, Table 1, H2, Table 2], where the combined
    // region has no single X-cut (too many spanning items).
    let mut fx = Fx::new();
    fx.frag("Document Title Spanning Full Width", 54.0, 50.0, 0);
    fx.frags.last_mut().unwrap().x1 = 520.0;
    fx.frag("Portfolio Strategy and Commentary", 54.0, 74.0, 1);
    fx.frags.last_mut().unwrap().x1 = 360.0;
    for i in 0..3 {
        let top = 96.0 + i as f64 * 12.0;
        fx.frag("col one prose here", 54.0, top, 2 + i * 3); // 54..144
        fx.frag("col two prose line here", 228.0, top, 3 + i * 3); // 228..343
        fx.frag("col three prose line here", 402.0, top, 4 + i * 3); // 402..527
    }
    fx.frag("Top Holdings Allocation", 54.0, 144.0, 20);
    fx.frags.last_mut().unwrap().x1 = 520.0;
    fx.frag("Trailing Annualized Returns", 54.0, 240.0, 21);
    fx.frags.last_mut().unwrap().x1 = 520.0;
    let t1 = Item::opaque(
        ItemKind::Table(0),
        BBox::new(54.0, 160.0, 540.0, 226.0),
        Some(22),
    );
    let t2 = Item::opaque(
        ItemKind::Table(1),
        BBox::new(54.0, 256.0, 540.0, 320.0),
        Some(23),
    );
    let frags = fx.rows();
    let items = fx.items(&frags, &[t1, t2]);
    let m = Metrics::of(&items, &frags);
    assert!(
        plan_x_cut(&items, &m).is_none(),
        "combined region must fail plan_x_cut to exercise try_layout_transition_y_cut"
    );
    let order = fx.order_with(&[t1, t2]);
    assert_eq!(order[0], "Document Title Spanning Full Width");
    assert_eq!(order[1], "Portfolio Strategy and Commentary");
    assert!(
        order[2..5].iter().all(|s| s == "col one prose here"),
        "col 1 not contiguous: {order:?}"
    );
    assert!(
        order[5..8].iter().all(|s| s == "col two prose line here"),
        "col 2 not contiguous: {order:?}"
    );
    assert!(
        order[8..11]
            .iter()
            .all(|s| s == "col three prose line here"),
        "col 3 not contiguous: {order:?}"
    );
    assert_eq!(order[11], "Top Holdings Allocation");
    assert_eq!(order[12], "<table 0>");
    assert_eq!(order[13], "Trailing Annualized Returns");
    assert_eq!(order[14], "<table 1>");
}

#[test]
fn macro_y_gap_peels_partial_width_footer_after_all_three_columns() {
    // 03-style: footer spans columns 1+2 far below a 3-column body.
    let mut fx = Fx::new();
    let header = "Digest Issue 14 Header";
    let title = "Three-Column Layout Stress Test Heading";
    let footer = "Copyright 2026 Benchmark Suite — Page 1";
    fx.frag(header, 45.0, 20.0, 0);
    fx.frag(title, 45.0, 60.0, 1);
    fx.column("col one text", 45.0, 105.0, 6, 2, 3);
    fx.column("col two text", 225.0, 105.0, 5, 3, 3);
    fx.column("col three text", 405.0, 105.0, 5, 4, 3);
    fx.frag(footer, 45.0, 750.0, 99);
    let order = fx.order();
    assert_eq!(order[0], header, "{order:?}");
    assert_eq!(order[1], title, "{order:?}");
    assert!(order[2..8].iter().all(|s| s == "col one text"), "{order:?}");
    assert!(
        order[8..13].iter().all(|s| s == "col two text"),
        "{order:?}"
    );
    assert!(
        order[13..18].iter().all(|s| s == "col three text"),
        "{order:?}"
    );
    assert_eq!(order.last().unwrap(), footer, "footer not last: {order:?}");

    // Single-column page with a large gap stays one unpeeled block.
    let mut sc = Fx::new();
    sc.column("single col top", 45.0, 50.0, 3, 0, 1);
    sc.column("single col bottom", 45.0, 400.0, 3, 3, 1);
    assert_eq!(
        sc.blocks().len(),
        1,
        "macro y-gap must not peel a single-column page"
    );
}

#[test]
fn metrics_ignores_opaque_table_height_and_emit_leaf_respects_vertical_disjointness() {
    // 200-style: two stacked headings with inverted PDF stream order above a
    // giant opaque table.
    let mut fx = Fx::new();
    fx.frags.push(Fragment {
        x0: 34.9,
        x1: 293.9,
        top: 26.5,
        bottom: 39.8,
        row: 0,
        stream_first: 2,
        ink: 40,
        digits: 0,
        size: 11.0,
        chars: Vec::new(),
    });
    fx.labels.push("Introduction of product".to_string());
    fx.frags.push(Fragment {
        x0: 34.1,
        x1: 330.2,
        top: 47.1,
        bottom: 67.7,
        row: 1,
        stream_first: 1,
        ink: 30,
        digits: 0,
        size: 17.0,
        chars: Vec::new(),
    });
    fx.labels.push("Key Functions by Flow".to_string());
    let frags = fx.rows();
    let table = Item::opaque(
        ItemKind::Table(0),
        BBox::new(30.0, 90.0, 690.0, 390.0),
        Some(3),
    );
    let fig = Item::opaque(
        ItemKind::Figure(0),
        BBox::new(30.0, 90.0, 690.0, 390.0),
        None,
    );
    let items = fx.items(&frags, &[table, fig]);
    let m = Metrics::of(&items, &frags);
    assert!(
        m.row_tolerance < 12.0,
        "opaque table/figure must not inflate row_tolerance: {}",
        m.row_tolerance
    );

    // Direct `emit_leaf` check: heights [12, 12, 80, 80] yield median 46 and
    // row_tolerance 23, so all four items land in a single `cluster_by` row
    // cluster. `emit_leaf` must still split vertically disjoint sub-rows
    // top-to-bottom despite inverted `stream_first`, while using `stream_first`
    // for the genuinely overlapping pair at y=40..120.
    let mut stacked = Fx::new();
    for (label, top, bottom, stream) in [
        ("Top heading", 10.0, 22.0, 4),
        ("Middle heading", 25.0, 37.0, 3),
        ("Tall filler B", 40.0, 120.0, 2),
        ("Tall filler A", 40.0, 120.0, 1),
    ] {
        stacked.frags.push(Fragment {
            x0: 40.0,
            x1: 200.0,
            top,
            bottom,
            row: 0,
            stream_first: stream,
            ink: label.len(),
            digits: 0,
            size: 12.0,
            chars: Vec::new(),
        });
        stacked.labels.push(label.to_string());
    }
    let sfrags = stacked.rows();
    let sitems = stacked.items(&sfrags, &[]);
    let sm = Metrics::of(&sitems, &sfrags);
    assert_eq!(
        cluster_by(&sitems, |it| it.bbox.top, sm.row_tolerance).len(),
        1,
        "all 4 items must share one cluster_by row to exercise sub-row splitting"
    );
    let mut out = Vec::new();
    emit_leaf(&sitems, &sfrags, &mut out);
    let got: Vec<&str> = out[0]
        .iter()
        .map(|it| match it.kind {
            ItemKind::Text(i) => stacked.labels[i].as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(
        got,
        vec![
            "Top heading",
            "Middle heading",
            "Tall filler A",
            "Tall filler B"
        ]
    );
}

#[test]
fn justified_prose_with_word_split_rows_is_not_vetoed_as_tabular() {
    // 036-style: two justified columns where some right-column rows are split
    // into multiple single-word fragments. Per-row summed fill stays high, so
    // `looks_tabular` must allow the column split.
    let mut fx = Fx::new();
    for i in 0..8 {
        let top = 50.0 + i as f64 * 14.0;
        fx.frag(
            "a full justified left column line of text",
            40.0,
            top,
            i * 2,
        );
        if i == 0 || i == 3 || i == 5 {
            fx.frag("the", 275.0, top, i * 2 + 1);
            fx.frag("respondents", 302.0, top, i * 2 + 1);
            fx.frag("approx", 370.0, top, i * 2 + 1);
            fx.frag("fifty", 412.0, top, i * 2 + 1);
            fx.frag("percent", 450.0, top, i * 2 + 1);
        } else {
            fx.frag(
                "a full justified right column line of text",
                275.0,
                top,
                i * 2 + 1,
            );
        }
    }
    let order = fx.order();
    assert!(
        order[..8]
            .iter()
            .all(|s| s == "a full justified left column line of text"),
        "justified prose wrongly vetoed as tabular: {order:?}"
    );
}

#[test]
fn macro_y_gap_does_not_slice_continuous_two_column_page_at_empty_figure_band() {
    // 043-style: two columns with a large empty vertical band inside both
    // columns (where decoupled chart figures used to sit) plus a footer and
    // lone right-margin page number (which creates a budget-0 margin gap that
    // `split_columns` rejects). Must peel the footer first, then read all of
    // Col 1, then all of Col 2, then the footer + page number.
    let mut fx = Fx::new();
    fx.column("top left col", 50.0, 70.0, 4, 0, 2);
    fx.column("top right col", 315.0, 70.0, 4, 1, 2);
    // 120pt vertical gap inside both columns
    fx.column("bot left col", 50.0, 240.0, 5, 20, 2);
    fx.column("bot right col", 315.0, 240.0, 5, 21, 2);
    let footer = "Full width footer spanning across bottom of page";
    fx.frag(footer, 50.0, 340.0, 98);
    fx.frag("36", 552.0, 340.0, 99);
    let order = fx.order();
    assert!(
        order[..4].iter().all(|s| s == "top left col")
            && order[4..9].iter().all(|s| s == "bot left col"),
        "left column broken across internal gap: {order:?}"
    );
    assert!(
        order[9..13].iter().all(|s| s == "top right col")
            && order[13..18].iter().all(|s| s == "bot right col"),
        "right column broken across internal gap: {order:?}"
    );
    assert_eq!(order[18], footer);
    assert_eq!(order[19], "36");
}
