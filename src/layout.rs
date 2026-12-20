//! Reading order by recursive XY-cut.
//!
//! Everything on a page — text fragments, tables, figures — becomes an [`Item`] with
//! a bounding box. [`reading_order`] recursively splits the region those items
//! occupy and emits them in the order a human reads: bands top to bottom,
//! columns left to right.
//!
//! # Why not project the page for gutters
//!
//! The previous implementation looked for a vertical stripe blank on ≥85% of a
//! region's lines and split the region's width there. Measured against
//! olmOCR-bench's 884 multi-column reading-order tests it scored **~36%** —
//! *worse* than emitting PDFium's raw content-stream order (55.4%), and only
//! three times better than sorting every line by `(top, x0)` (10.5%). Two
//! structural reasons, both addressed here:
//!
//! - A full-width element inside a two-column body — a section title, a figure
//!   caption, a wide formula — had to be special-cased as a "bridging" line, and
//!   handling one flushed both column buffers, emitting
//!   `[left-part-1, right-part-1, bridge, left-part-2, right-part-2]`. A single
//!   caption shredded a page's order. Here such an element is a *separator*: the
//!   region splits into the part above it, the element, and the part below.
//! - Regions with no detectable gutter fell through to `(top, x0)`, the 10.5%
//!   strategy. Here they fall through to stream order via [`Fragment::stream_first`].
//!
//! # Cut order
//!
//! For each region, in order:
//!
//! 1. **Plan a vertical cut.** Project the items onto the x-axis as a coverage
//!    profile and find the smallest number of crossing items — the *budget* — for
//!    which some interior stripe at least a gutter wide is covered by no more than
//!    that many. See `plan_x_cut`; ranking by coverage rather than by item width
//!    is what makes it work on real pages.
//!    - Budget zero → **X-cut into columns**, subject to the tabular veto.
//!    - Budget above zero → the crossing items span the columns, so they are
//!      **band separators**: split top to bottom, with consecutive separators
//!      sharing a band so a multi-line full-width abstract stays intact. Each
//!      band recurses.
//!    - No stripe at any budget → the region is single-column and is left whole.
//!      Leaving it whole matters beyond speed: [`crate::structure`] recovers
//!      headings, paragraphs and lists from a *contiguous* run of lines, so a
//!      region needing no cut must not be diced.
//! 2. **Y-cut at the widest whitespace gap**, as a last resort — reached when a
//!    region shows side-by-side structure that no single cut resolves, which is
//!    the stacked-blocks case (a two-column body above a three-column table).
//! 3. **Leaf**, ordered by row, then within a row by stream order.
//!
//! Thresholds are relative to the region's own median line height and font size,
//! so nothing here is tied to a page size, a font size, or a corpus.

use crate::geometry::{BBox, Coverage};
use crate::text::{cluster_by, Fragment};

/// Recursion limit. Every cut strictly reduces a region's item count, so this is
/// a backstop against a pathological page, not the termination condition.
const MAX_DEPTH: usize = 12;

/// Minimum column gutter, in ems of the region's median font size.
///
/// Low, because a gutter has to be clear across the region's *whole height*: one
/// stretched word space cannot open one, and neither can a river through
/// justified text unless it happens to align down every row. Measured on
/// olmOCR-bench, two-column pages with a sub-em gutter are common, and a one-em
/// floor left all of them unsplit.
const X_GAP_MIN_EMS: f64 = 0.6;

/// Minimum last-resort horizontal cut, in multiples of the region's median line
/// height. Above paragraph leading, so a band break is a real section break.
const Y_GAP_MIN_LINE_HEIGHTS: f64 = 1.5;

/// Minimum full-width horizontal whitespace band, in multiples of the region's
/// median line height, that peels an isolated top/bottom band (e.g. a running
/// footer spanning only columns 1–2) before vertical X-cutting runs.
const MACRO_Y_GAP_LINE_HEIGHTS: f64 = 3.5;

/// Row-clustering tolerance for leaf ordering, in multiples of median line
/// height. Half a line height puts side-by-side lines in one row while keeping
/// consecutive lines of one column in separate rows.
const ROW_TOLERANCE_LINE_HEIGHTS: f64 = 0.5;

/// Ceiling on how many items may cross a gutter and still count as separators, as
/// a fraction of the region's items. Beyond this it is not "a few things span the
/// columns" any more, it is a region with no column structure.
const MAX_SEPARATOR_FRACTION: f64 = 0.25;

/// Absolute ceiling on crossing items, for a region with enough items that the
/// fraction alone would allow dozens. 16 clears the 8 measured on page 2 of
/// "Amelink 2014.pdf" -- a running head, a footer, and a figure caption band --
/// with room for a busier page.
const MAX_SEPARATORS: usize = 16;

/// Fraction of one side's lines that must share a baseline with a line on the
/// other side for a split to look like table *rows* rather than columns.
const TABULAR_ALIGNMENT: f64 = 0.8;

/// Median `line width / column ink width` below which a candidate column's lines
/// are too short to be wrapped prose. Wrapped text fills its measure; table
/// cells do not.
const TABULAR_FILL: f64 = 0.5;

/// Below this many non-whitespace chars a candidate column's digit fraction is
/// too noisy to judge. Carried over from the previous implementation.
const MIN_CHARS_FOR_DENSITY_CHECK: usize = 20;

/// A candidate column at least this fraction digits is a numeric table column,
/// not prose. Carried over from the previous implementation, where it was
/// measured against genuine two- and three-column prose pages (which topped out
/// at 0.40) and the Berkshire letters' borderless financial tables (0.73+).
const NUMERIC_VETO_THRESHOLD: f64 = 0.5;

/// What an [`Item`] stands for. Indices point into the caller's own slices, so
/// this module never owns page content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// Index into the `frags` slice passed to [`reading_order`].
    Text(usize),
    /// Index into the caller's table list.
    Table(usize),
    /// Index into the caller's figure list.
    Figure(usize),
    /// Index into pre-rendered Markdown blocks (used for rotated orientation groups).
    PreRendered(usize),
}

/// One atomic thing on the page. No cut may split an item.
#[derive(Debug, Clone, Copy)]
pub struct Item {
    /// What the item stands for.
    pub kind: ItemKind,
    /// Its extent on the page, top-down.
    pub bbox: BBox,
    /// Rank in PDFium's content-stream order; `None` for an item with no text of
    /// its own, such as a photograph. See [`Fragment::stream_first`].
    pub stream_first: Option<usize>,
}

impl Item {
    /// A text fragment — the only item kind whose content this module measures.
    pub fn text(index: usize, frag: &Fragment) -> Self {
        Item {
            kind: ItemKind::Text(index),
            bbox: BBox::new(frag.x0, frag.top, frag.x1, frag.bottom),
            stream_first: Some(frag.stream_first),
        }
    }

    /// A table or figure: opaque, never split by a cut.
    pub fn opaque(kind: ItemKind, bbox: BBox, stream_first: Option<usize>) -> Self {
        Item {
            kind,
            bbox,
            stream_first,
        }
    }

    fn is_text(&self) -> bool {
        matches!(self.kind, ItemKind::Text(_))
    }
}

/// Order `items` for reading, following the page's layout. `frags` supplies the
/// geometry and content behind every [`ItemKind::Text`]; other kinds are placed by
/// their box alone.
///
/// Returns one **block** per region no further cut applies to, in reading order,
/// rather than one flat list. The grouping is load-bearing: the caller renders a
/// block's lines together through [`crate::structure`], which reads paragraph
/// breaks from the vertical gap between consecutive lines. Flattened, the last
/// line of one column and the first line of the next would be adjacent with a
/// *negative* gap between them, and would be joined into a single paragraph.
pub fn reading_order(items: &[Item], frags: &[Fragment]) -> Vec<Vec<Item>> {
    let mut out = Vec::new();
    segment(items, frags, 0, &mut out);
    out
}

fn segment(items: &[Item], frags: &[Fragment], depth: usize, out: &mut Vec<Vec<Item>>) {
    if items.len() <= 1 || depth >= MAX_DEPTH {
        emit_leaf(items, frags, out);
        return;
    }
    let m = Metrics::of(items, frags);
    let has_multi = has_side_by_side_rows(items, frags, &m);

    // Peel isolated top/bottom margin bands (e.g. a running header or footer
    // spanning only a subset of columns) across a macro full-width whitespace
    // gap before X-cutting, so a vertical gutter cannot drag a margin band
    // between columns. Never slice between two multi-column regions sharing the
    // page's columns (e.g. around a decoupled chart figure).
    if has_multi {
        if let Some(parts) = try_margin_y_cut(items, frags, &m, m.macro_y_gap_min) {
            for part in parts {
                segment(&part, frags, depth + 1, out);
            }
            return;
        }
    }

    let x_plan = plan_x_cut(items, &m);
    let combined_has_plan = x_plan.is_some();
    match x_plan {
        // A clean gutter across every item: these are columns.
        Some(Plan { separators, gaps }) if separators.is_empty() => {
            if let Some(cols) = split_columns(items, &gaps, frags) {
                if let Some((above, below)) =
                    peel_below_column_tail(items, &cols, frags, m.y_gap_min)
                {
                    segment(&above, frags, depth + 1, out);
                    segment(&below, frags, depth + 1, out);
                    return;
                }
                for col in cols {
                    segment(&col, frags, depth + 1, out);
                }
                return;
            }
        }
        // A gutter appears once some items are withheld: those items span the
        // columns, so they are band separators rather than column content.
        Some(Plan { separators, .. }) => {
            let bands = bands_by_separators(items, &separators);
            if bands.len() > 1 {
                for band in bands {
                    segment(&band, frags, depth + 1, out);
                }
                return;
            }
        }
        // No side-by-side cut across the whole region: keep true single-column
        // regions whole, but allow a vertical cut when stacked bands mix
        // multi-column and full-width blocks.
        None => {
            if !has_multi {
                emit_leaf(items, frags, out);
                return;
            }
        }
    }

    if let Some(parts) = try_margin_y_cut(items, frags, &m, m.y_gap_min)
        .or_else(|| try_y_cut(items, m.y_gap_min))
        .or_else(|| try_layout_transition_y_cut(items, frags, &m, combined_has_plan))
    {
        for part in parts {
            segment(&part, frags, depth + 1, out);
        }
        return;
    }
    emit_leaf(items, frags, out);
}

/// Region-relative measurements every threshold is expressed in.
struct Metrics {
    line_height: f64,
    x_gap_min: f64,
    y_gap_min: f64,
    macro_y_gap_min: f64,
    row_tolerance: f64,
}

impl Metrics {
    fn of(items: &[Item], frags: &[Fragment]) -> Self {
        // Measure line height from text items only when present, so a tall
        // opaque table or figure cannot inflate `row_tolerance` and collapse
        // stacked headings into one row cluster.
        let text_heights: Vec<f64> = items
            .iter()
            .filter(|it| it.is_text())
            .map(|it| it.bbox.height())
            .filter(|h| *h > 0.0)
            .collect();
        let line_height = median(&text_heights)
            .or_else(|| {
                let all_heights: Vec<f64> = items
                    .iter()
                    .map(|it| it.bbox.height())
                    .filter(|h| *h > 0.0)
                    .collect();
                median(&all_heights)
            })
            .unwrap_or(1.0);
        let sizes: Vec<f64> = items
            .iter()
            .filter_map(|it| frag_of(it, frags))
            .map(|f| f.size)
            .filter(|s| s.is_finite() && *s > 0.0)
            .collect();
        // No usable font size (PDFium reports none for rotated text): the line
        // height is the same order of magnitude as an em.
        let em = median(&sizes).unwrap_or(line_height);
        Metrics {
            line_height,
            x_gap_min: em * X_GAP_MIN_EMS,
            y_gap_min: line_height * Y_GAP_MIN_LINE_HEIGHTS,
            macro_y_gap_min: line_height * MACRO_Y_GAP_LINE_HEIGHTS,
            row_tolerance: line_height * ROW_TOLERANCE_LINE_HEIGHTS,
        }
    }
}

/// How a region can be cut vertically: the gutters found, and which items had to
/// be withheld to find them.
struct Plan {
    separators: Vec<usize>,
    gaps: Vec<(f64, f64)>,
}

/// Search for gutters by raising an allowance for how many items may cross one.
///
/// The x-axis is projected into a coverage profile — how many items cover each
/// point — and the smallest *budget* is found for which some interior stripe at
/// least a gutter wide is covered by no more than that many items. Budget zero is
/// a clean gutter, and the region's columns follow directly. Any higher budget
/// means a handful of items cross an otherwise-clear gutter: those items are the
/// band separators, and the search reports exactly which ones they are.
///
/// Ranking candidates by *coverage of the gutter* rather than by width is what
/// makes this work on real pages. Withholding the widest items instead looks
/// plausible and fails: measured on page 2 of "Amelink 2014.pdf", whose gutter at
/// x 285.4-302.4 is crossed by 8 fragments, only 6 of those are among the page's
/// widest, so a width-ranked search never clears the gutter however deep it goes.
/// A centred page number, a footnote marker or a stray superscript sitting in a
/// gutter is narrow, not wide.
///
/// The stripe must be *interior* — coverage strictly above the budget on both
/// sides — so the ragged right edge of the last column is never mistaken for a
/// gutter, which is what the old implementation needed an "ignore the outer 20%
/// of the page" rule for.
fn plan_x_cut(items: &[Item], m: &Metrics) -> Option<Plan> {
    let lo = items
        .iter()
        .map(|it| it.bbox.x0)
        .fold(f64::INFINITY, f64::min);
    let hi = items
        .iter()
        .map(|it| it.bbox.x1)
        .fold(f64::NEG_INFINITY, f64::max);
    if !lo.is_finite() || hi <= lo {
        return None;
    }

    // Coverage via a difference array: O(items + buckets) rather than
    // O(items x buckets), with the bucket count capped so a pathological
    // coordinate extent loses resolution instead of aborting the process.
    let coverage = Coverage::project(lo, hi, items.iter().map(|it| (it.bbox.x0, it.bbox.x1)))?;

    let max_budget = ((items.len() as f64 * MAX_SEPARATOR_FRACTION) as usize).min(MAX_SEPARATORS);

    for budget in 0..=max_budget {
        let gaps = coverage.interior_runs(budget as i32, m.x_gap_min);
        if gaps.is_empty() {
            continue;
        }
        if budget == 0 {
            return Some(Plan {
                separators: Vec::new(),
                gaps,
            });
        }
        let separators: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                gaps.iter()
                    .any(|&(ga, gb)| it.bbox.x0 < gb && it.bbox.x1 > ga)
            })
            .map(|(i, _)| i)
            .collect();
        // Everything crossing means there is nothing left to be a column.
        if !separators.is_empty() && separators.len() < items.len() {
            return Some(Plan { separators, gaps });
        }
    }
    None
}

fn frag_of<'a>(item: &Item, frags: &'a [Fragment]) -> Option<&'a Fragment> {
    match item.kind {
        ItemKind::Text(i) => frags.get(i),
        _ => None,
    }
}

/// Maximal intervals of the items' extent covered by no item's projection and at
/// least `min_width` wide. `project` picks the axis.
fn uncovered_gaps<F>(items: &[Item], min_width: f64, project: F) -> Vec<(f64, f64)>
where
    F: Fn(&BBox) -> (f64, f64),
{
    if items.is_empty() {
        return Vec::new();
    }
    let mut spans: Vec<(f64, f64)> = items.iter().map(|it| project(&it.bbox)).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut gaps = Vec::new();
    let mut reach = spans[0].1;
    for &(lo, hi) in &spans[1..] {
        if lo - reach >= min_width {
            gaps.push((reach, lo));
        }
        reach = reach.max(hi);
    }
    gaps
}

fn y_gaps(items: &[Item], min_height: f64) -> Vec<(f64, f64)> {
    uncovered_gaps(items, min_height, |b| (b.top, b.bottom))
}

/// Split into maximal top-to-bottom runs of separator and non-separator items.
/// Consecutive separators share one band, keeping a multi-line full-width block
/// together.
fn bands_by_separators(items: &[Item], separators: &[usize]) -> Vec<Vec<Item>> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&items[a].bbox, &items[b].bbox);
        x.top.total_cmp(&y.top).then(x.x0.total_cmp(&y.x0))
    });

    let mut bands: Vec<Vec<Item>> = Vec::new();
    let mut current: Vec<Item> = Vec::new();
    let mut current_is_sep: Option<bool> = None;
    for i in order {
        let is_sep = separators.contains(&i);
        if current_is_sep != Some(is_sep) && !current.is_empty() {
            bands.push(std::mem::take(&mut current));
        }
        current_is_sep = Some(is_sep);
        current.push(items[i]);
    }
    if !current.is_empty() {
        bands.push(current);
    }
    bands
}

/// Assign items to columns at the given gutters, unless the result looks like
/// table rows rather than columns.
fn split_columns(
    items: &[Item],
    gaps: &[(f64, f64)],
    frags: &[Fragment],
) -> Option<Vec<Vec<Item>>> {
    // Boundaries at gutter midpoints, so an item overhanging a gutter still
    // lands in exactly one column.
    let bounds: Vec<f64> = gaps.iter().map(|(a, b)| (a + b) / 2.0).collect();
    let mut cols: Vec<Vec<Item>> = vec![Vec::new(); bounds.len() + 1];
    for it in items {
        let mid = (it.bbox.x0 + it.bbox.x1) / 2.0;
        let idx = bounds.iter().take_while(|&&b| mid >= b).count();
        cols[idx].push(*it);
    }

    // A column of one lone fragment is a page number or a marginal note, not a
    // column. A column where every fragment is a tiny marker (e.g. `•`, `1.`)
    // is a list gutter that must stay attached to its item text. A lone table
    // or figure *is* substantial on its own, which lets an image sit beside
    // its caption.
    if cols.iter().any(|c| {
        c.is_empty()
            || (c.len() == 1 && c[0].is_text())
            || c.iter()
                .all(|it| frag_of(it, frags).is_some_and(|f| f.ink <= 2))
    }) {
        return None;
    }
    if looks_tabular(&cols, frags) {
        return None;
    }
    Some(cols)
}

/// True when the region contains at least two rows with genuinely wide-spaced
/// substantial items on the same baseline (ignoring narrow list markers).
fn has_side_by_side_rows(items: &[Item], frags: &[Fragment], m: &Metrics) -> bool {
    let mut multi_rows = 0usize;
    for row in cluster_by(items, |it| it.bbox.top, m.row_tolerance) {
        let mut substantial: Vec<BBox> = row
            .iter()
            .filter_map(|&idx| {
                let it = items[idx];
                let ok = frag_of(&it, frags).is_none_or(|f| f.ink > 2);
                ok.then_some(it.bbox)
            })
            .collect();
        if substantial.len() < 2 {
            continue;
        }
        substantial.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        if substantial
            .windows(2)
            .any(|w| w[1].x0 - w[0].x1 >= m.x_gap_min)
        {
            multi_rows += 1;
            if multi_rows >= 2 {
                return true;
            }
        }
    }
    false
}

/// When one column sits empty while a taller neighbour runs, and a trailing
/// item later resumes *strictly below* all other columns after a wide vertical
/// gap, peel that trailing full-width/lower band off so it reads after every
/// column finishes.
fn peel_below_column_tail(
    items: &[Item],
    cols: &[Vec<Item>],
    frags: &[Fragment],
    y_gap_min: f64,
) -> Option<(Vec<Item>, Vec<Item>)> {
    if cols.len() < 2 {
        return None;
    }
    for (ci, col) in cols.iter().enumerate() {
        let other_max_bottom = cols
            .iter()
            .enumerate()
            .filter(|&(j, _)| j != ci)
            .flat_map(|(_, c)| c.iter())
            .map(|it| it.bbox.bottom)
            .fold(f64::NEG_INFINITY, f64::max);
        if !other_max_bottom.is_finite() {
            continue;
        }
        let col_above_bottom = col
            .iter()
            .filter(|it| it.bbox.top <= other_max_bottom)
            .map(|it| it.bbox.bottom)
            .fold(f64::NEG_INFINITY, f64::max);
        let first_below_top = col
            .iter()
            .filter(|it| it.bbox.top > other_max_bottom)
            .map(|it| it.bbox.top)
            .fold(f64::INFINITY, f64::min);
        if !col_above_bottom.is_finite() || !first_below_top.is_finite() {
            continue;
        }
        let gap = first_below_top - col_above_bottom;
        let is_new_band_tail = if gap >= y_gap_min * 1.5 {
            true
        } else if gap >= y_gap_min {
            let above_max_x1 = col
                .iter()
                .filter(|it| it.bbox.top <= other_max_bottom)
                .map(|it| it.bbox.x1)
                .fold(f64::NEG_INFINITY, f64::max);
            let below_max_x1 = col
                .iter()
                .filter(|it| it.bbox.top > other_max_bottom)
                .map(|it| it.bbox.x1)
                .fold(f64::NEG_INFINITY, f64::max);
            let above_sizes: Vec<f64> = col
                .iter()
                .filter(|it| it.bbox.top <= other_max_bottom)
                .filter_map(|it| frag_of(it, frags))
                .map(|f| f.size)
                .filter(|s| s.is_finite() && *s > 0.0)
                .collect();
            let above_med = median(&above_sizes).unwrap_or(0.0);
            let below_max_size = col
                .iter()
                .filter(|it| it.bbox.top > other_max_bottom)
                .filter_map(|it| frag_of(it, frags))
                .map(|f| f.size)
                .fold(0.0, f64::max);
            (below_max_x1 > above_max_x1 + 10.0)
                || (above_med > 0.0 && below_max_size >= above_med * 1.15)
        } else {
            false
        };
        if is_new_band_tail {
            let cut = (other_max_bottom.max(col_above_bottom) + first_below_top) / 2.0;
            let (above, below): (Vec<Item>, Vec<Item>) = items
                .iter()
                .partition(|it| (it.bbox.top + it.bbox.bottom) / 2.0 < cut);
            if !above.is_empty() && !below.is_empty() {
                return Some((above, below));
            }
        }
    }
    None
}

/// When `plan_x_cut` found no page-wide gutter and `try_y_cut` found no gap
/// at least 1.5x line height, still split at a smaller full-width horizontal
/// gap (at least 0.5x line height) if the bands on either side have different
/// column geometry — e.g. a multi-column band (with or without its own header
/// separators) separated by ordinary leading from a full-width block or table
/// section below.
fn try_layout_transition_y_cut(
    items: &[Item],
    frags: &[Fragment],
    m: &Metrics,
    combined_has_plan: bool,
) -> Option<Vec<Vec<Item>>> {
    let min_gap = m.line_height * 0.5;
    let mut gaps = y_gaps(items, min_gap);
    gaps.sort_by(|a, b| (b.1 - b.0).total_cmp(&(a.1 - a.0)));
    for (ga, gb) in gaps {
        let split = (ga + gb) / 2.0;
        let (above, below): (Vec<Item>, Vec<Item>) = items
            .iter()
            .partition(|it| (it.bbox.top + it.bbox.bottom) / 2.0 < split);
        if above.len() < 2 || below.len() < 2 {
            continue;
        }
        let a_plan = plan_x_cut(&above, m);
        let b_plan = plan_x_cut(&below, m);
        let a_clean = matches!(a_plan, Some(Plan { ref separators, .. }) if separators.is_empty());
        let b_clean = matches!(b_plan, Some(Plan { ref separators, .. }) if separators.is_empty());
        let a_valid =
            matches!(a_plan, Some(Plan { ref separators, .. }) if separators.len() < above.len());
        let b_valid =
            matches!(b_plan, Some(Plan { ref separators, .. }) if separators.len() < below.len());
        let a_has_multi = has_side_by_side_rows(&above, frags, m);
        let b_has_multi = has_side_by_side_rows(&below, frags, m);
        let transition = (a_clean && !b_has_multi)
            || (b_clean && !a_has_multi)
            || (a_clean != b_clean)
            || (a_valid != b_valid)
            || (a_valid && b_valid && !combined_has_plan);
        if transition {
            return Some(vec![above, below]);
        }
    }
    None
}

/// Peel an isolated non-columnar top/bottom band (e.g. a running footer or
/// header spanning only a subset of columns) across the widest horizontal
/// whitespace gap at least `min_height` tall. Refuses to cut when both sides
/// have side-by-side rows, so an empty band left behind by a decoupled chart
/// inside a two-column page never slices both columns in half.
fn try_margin_y_cut(
    items: &[Item],
    frags: &[Fragment],
    m: &Metrics,
    min_height: f64,
) -> Option<Vec<Vec<Item>>> {
    let mut gaps = y_gaps(items, min_height);
    gaps.sort_by(|a, b| (b.1 - b.0).total_cmp(&(a.1 - a.0)));
    for (ga, gb) in gaps {
        let split = (ga + gb) / 2.0;
        let (above, below): (Vec<Item>, Vec<Item>) = items
            .iter()
            .partition(|it| (it.bbox.top + it.bbox.bottom) / 2.0 < split);
        if above.is_empty() || below.is_empty() {
            continue;
        }
        let a_multi = has_side_by_side_rows(&above, frags, m);
        let b_multi = has_side_by_side_rows(&below, frags, m);
        if !(a_multi && b_multi) {
            return Some(vec![above, below]);
        }
    }
    None
}

/// Split at the widest whitespace gap. One cut per call: the parts recurse, so
/// cutting every gap at once would only flatten the tree.
fn try_y_cut(items: &[Item], min_height: f64) -> Option<Vec<Vec<Item>>> {
    let widest = y_gaps(items, min_height)
        .into_iter()
        .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))?;
    let split = (widest.0 + widest.1) / 2.0;
    let (above, below): (Vec<Item>, Vec<Item>) = items
        .iter()
        .partition(|it| (it.bbox.top + it.bbox.bottom) / 2.0 < split);
    if above.is_empty() || below.is_empty() {
        return None;
    }
    Some(vec![above, below])
}

/// Whether a candidate column split is really a borderless table.
///
/// Either signal vetoes the split. The project treats damaging a table as worse
/// than mis-ordering prose: a split table detaches every row label from its
/// values, while mis-ordered prose still carries every word.
///
/// - **Numeric density** — a column that is mostly digits is a value column.
/// - **Aligned rows with short lines** — table rows share baselines across the
///   gap *and* leave their cells short of the column measure. Wrapped prose also
///   shares baselines, both columns sitting on one leading grid, which is why the
///   fill test has to agree before this vetoes anything.
fn looks_tabular(cols: &[Vec<Item>], frags: &[Fragment]) -> bool {
    let per_col: Vec<Vec<&Fragment>> = cols
        .iter()
        .map(|c| c.iter().filter_map(|it| frag_of(it, frags)).collect())
        .collect();

    for fs in &per_col {
        let ink: usize = fs.iter().map(|f| f.ink).sum();
        if ink < MIN_CHARS_FOR_DENSITY_CHECK {
            continue;
        }
        let digits: usize = fs.iter().map(|f| f.digits).sum();
        if digits as f64 / ink as f64 >= NUMERIC_VETO_THRESHOLD {
            return true;
        }
    }

    // Fill is measured against each column's own ink width, not the gutter-derived
    // boundary: a boundary sits in the middle of a gutter, which would understate
    // every column's fill by half a gutter.
    let short = per_col.iter().any(|fs| {
        if fs.len() < 2 {
            return false;
        }
        let right = fs.iter().map(|f| f.x1).fold(f64::NEG_INFINITY, f64::max);
        let left = fs.iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
        let width = right - left;
        if width <= 0.0 {
            return false;
        }
        // Measure fill per visual row (summing fragment widths on the same
        // baseline) so justified prose rows split at wide word spaces keep
        // their true line fill, while sparse multi-cell rows still report low
        // fill.
        let mut by_row: std::collections::BTreeMap<usize, f64> = std::collections::BTreeMap::new();
        for f in fs {
            *by_row.entry(f.row).or_insert(0.0) += f.width();
        }
        let fills: Vec<f64> = by_row.into_values().map(|w| w / width).collect();
        if fills.len() < 2 {
            return false;
        }
        median(&fills).is_some_and(|f| f < TABULAR_FILL)
    });
    if !short {
        return false;
    }

    // Row alignment. Fragments carry the `top`-cluster they came from, so sharing
    // a row is an exact test rather than a tolerance comparison.
    let Some((first, rest)) = per_col.split_first() else {
        return false;
    };
    if first.is_empty() || rest.iter().all(Vec::is_empty) {
        return false;
    }
    let aligned = first
        .iter()
        .filter(|a| rest.iter().any(|fs| fs.iter().any(|b| b.row == a.row)))
        .count();
    aligned as f64 / first.len() as f64 >= TABULAR_ALIGNMENT
}

/// Emit a region no cut applies to: rows top to bottom, and inside a row the
/// producer's own stream order.
///
/// Stream order rather than `x0` inside a row is what carries the staggered and
/// overlapping layouts geometry cannot resolve. For ordinary prose each row holds
/// one line, so the two rules agree and this is simply top to bottom.
fn emit_leaf(items: &[Item], frags: &[Fragment], out: &mut Vec<Vec<Item>>) {
    if items.is_empty() {
        return;
    }
    if items.len() == 1 {
        out.push(items.to_vec());
        return;
    }
    let m = Metrics::of(items, frags);
    let mut block = Vec::with_capacity(items.len());
    for row in cluster_by(items, |it| it.bbox.top, m.row_tolerance) {
        let mut row_items: Vec<Item> = row.iter().map(|&i| items[i]).collect();
        // Keep only vertically overlapping items eligible for stream-order
        // tie-breaking; strictly stacked items (a.bottom <= b.top + 1.0) are
        // always emitted top-to-bottom even if PDF stream order is inverted.
        row_items.sort_by(|a, b| a.bbox.top.total_cmp(&b.bbox.top));
        let mut sub_row: Vec<Item> = Vec::new();
        let mut sub_bottom = f64::NEG_INFINITY;
        let flush_sub_row = |sr: &mut Vec<Item>, dst: &mut Vec<Item>| {
            if sr.is_empty() {
                return;
            }
            if sr.iter().all(|it| it.stream_first.is_some()) {
                sr.sort_by_key(|it| it.stream_first.unwrap_or(0));
            } else {
                sr.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
            }
            dst.append(sr);
        };
        for it in row_items {
            if !sub_row.is_empty() && sub_bottom <= it.bbox.top + 1.0 {
                flush_sub_row(&mut sub_row, &mut block);
                sub_bottom = f64::NEG_INFINITY;
            }
            sub_bottom = sub_bottom.max(it.bbox.bottom);
            sub_row.push(it);
        }
        flush_sub_row(&mut sub_row, &mut block);
    }
    out.push(block);
}

/// Median of `values`, or `None` when empty. Delegates to `crate::geometry::median`.
fn median(values: &[f64]) -> Option<f64> {
    let mut v = values.to_vec();
    crate::geometry::median(&mut v)
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
