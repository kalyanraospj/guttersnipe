//! Per-page reading order + figure extraction. Derived from
//! `process_page_worker` in pdf_parser.py, with one deliberate divergence: the
//! Python walks the page as a stack of full-width horizontal slices between
//! tables and figures, which cannot express a column.
//!
//! Pipeline:
//!   1. detect tables -> atomic items
//!   2. filter page images (drop <15pt, drop inside-table), merge tiles, dedup
//!   3. detect vector figures (cluster curves/lines/rects, veto text-heavy rects)
//!   4. split text into fragments (runs with no wide internal gap), dropping
//!      those a table or figure owns
//!   5. order fragments, tables and figures with [`crate::layout`]'s XY-cut
//!   6. walk the ordered items: prose runs through [`lines_to_markdown`], tables
//!      through [`table_to_markdown_or_html`], figures cropped to PNG + a summary token
//!   7. scanned-page heuristic (local_text_len < 80 with visuals present)
//!
//! Step 4-5 replace the slice walk. Slices were full page width, so text beside
//! a half-width figure fell into no slice at all and was silently dropped; and a
//! column could only be recovered by partitioning a slice's width, which broke
//! down the moment anything full-width sat between the columns.

use crate::geometry::{
    self, clip_bbox, dedup_overlapping, intersection_area, is_inside, merge_nearby_boxes,
    merge_tiled_image_slices, BBox, VectorElement, IMAGE_CLUSTER_TOL, IMAGE_TILE_EDGE_TOL,
    IMAGE_TILE_GAP_TOL,
};
use crate::layout::{reading_order, Item, ItemKind};
use crate::markdown::table_to_markdown_or_html;
use crate::pdf::{extract_chars_in_box, extract_page_geometry, PageGeometry};
use crate::structure::{lines_to_markdown, BodyStyle};
use crate::tables::{
    extract_spanned_table, find_booktabs_tables, find_borderless_tables, find_tables,
    sort_by_vertical_mid, DetectedTable,
};
use crate::text::{
    chars_in_bbox, extract_fragments, extract_lines, extract_text, split_at_global_gutters, Char,
    Fragment, TextTolerance,
};
use image::DynamicImage;
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Text-density veto threshold: a rect-only "figure" cluster holding at least
/// this many extractable chars is treated as text, not a figure.
pub const VECTOR_FIGURE_TEXT_VETO_CHARS: usize = 50;

/// Share of a page's ink the figures may collectively contain before none of them
/// owns its text. Past this they are not charts with labels, they are regions
/// drawn around the body -- and honouring them empties the page.
const FIGURE_TEXT_MAJORITY: f64 = 0.5;

// A table owns the text in its whole **bounding box**, not just its cells.
//
// Cell-level ownership looks safer -- a fragment inside the ruled border but
// outside every cell is rendered by nothing, so claiming it would delete it -- and
// it is wrong, because `extract_table_cells` extracts per *row band*, the union of
// a row's cells, not per cell. Ownership narrower than what the renderer consumes
// means the grid re-emits text the prose stream still holds, and the duplicate
// scrambles reading order: measured on olmOCR-bench, cell ownership cost 19 of 884
// multi-column order tests. Ownership has to match the renderer's reach, and the
// row band is inside the bbox.

/// Whether to emit **document content only**: no `<!-- PAGE_ID -->` markers, no
/// figure placeholder links or summary comments, no blank-page marker. Genuine
/// failure comments still appear -- a reader needs to know a page did not parse.
///
/// Set by the CLI's `--plain` as `PDF_PLAIN=1`. Read from the environment rather
/// than passed down because the figure placeholder is emitted inside a **worker
/// subprocess**, which inherits the variable; the same reason `--no-structure`
/// and `--no-llm` travel this way.
///
/// Consumers that want the page markers -- the Python bindings' `result.pages`,
/// and anything that splits output per page -- simply do not pass the flag.
/// Read once per page by `parse_page_local` and passed down from there, rather
/// than consulted deep in the walk: `page_elements` takes the answer as an
/// argument so its tests can set it directly. An environment read inside it would
/// make those tests race each other, since cargo runs them as threads in one
/// process.
pub fn plain_output() -> bool {
    crate::env_flag("PDF_PLAIN")
}

/// Structured table payload attached to a `"table"` [`DocumentBlock`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableBlockData {
    /// Number of rows in the normalized grid.
    pub num_rows: usize,
    /// Number of columns in the normalized grid.
    pub num_cols: usize,
    /// Flat row-major text grid (`null` for covered or empty slots).
    pub rows: Vec<Vec<Option<String>>>,
    /// Explicit anchor cells carrying `rowspan` and `colspan`.
    pub cells: Vec<crate::tables::SpannedCell>,
    /// True when any cell spans multiple rows or columns (`rowspan > 1 || colspan > 1`).
    pub has_spans: bool,
    /// HTML `<table>` rendering supporting `colspan` and `rowspan`.
    pub html: String,
}

/// A structured document element with bounding box and optional metadata,
/// emitted in reading order for JSON output and RAG chunking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentBlock {
    /// 1-based page number.
    pub page: usize,
    /// Block role: `"heading"`, `"paragraph"`, `"list_item"`, `"table"`, `"figure"`, or `"ocr"`.
    pub kind: String,
    /// Bounding box in top-down PDF points `[x0, top, x1, bottom]`.
    pub bbox: [f64; 4],
    /// Plain extracted text (empty for uncaptioned/non-LLM figures).
    pub text: String,
    /// Rendered Markdown (or `<table>` HTML for spanned tables).
    pub markdown: String,
    /// Heading depth (`1..=6`) or list nesting level (`0..`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<usize>,
    /// For `"list_item"`: `true` if ordered, `false` if bulleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ordered: Option<bool>,
    /// Structured cell/span payload when `kind == "table"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<TableBlockData>,
    /// Relative asset path (e.g. `"extracted_assets/page_1_img_1.png"`) when `kind == "figure"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
}

/// Per-page result, field-compatible with the Python result dict (serialized
/// between worker subprocess and orchestrator).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PageResult {
    /// 1-based page number.
    pub page_num: usize,
    /// The page's Markdown; empty when `success` is false.
    pub markdown: String,
    /// Whether the page produced usable Markdown.
    pub success: bool,
    /// Why it did not, when `success` is false.
    pub error: Option<String>,
    /// Figure summaries on this page, including those made during OCR.
    pub image_summaries_count: usize,
    /// Seconds of local parsing, from `FPDF_LoadPage` on.
    pub elapsed_local: f64,
    /// Whether the page was routed to the LLM OCR fallback.
    pub used_fallback: bool,
    /// Seconds the OCR request took, retries included.
    pub fallback_secs: f64,
    /// Figure summaries served from the disk cache, or shared with an identical figure already in flight.
    pub summary_cache_hits: usize,
    /// Figure summaries that needed an LLM call.
    pub summary_cache_misses: usize,
    /// Structured blocks recovered from this page (reading order).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<DocumentBlock>,
}

impl PageResult {
    /// A page that produced nothing, carrying the reason.
    pub fn failure(page_num: usize, msg: impl Into<String>) -> Self {
        PageResult {
            page_num,
            error: Some(msg.into()),
            ..PageResult::default()
        }
    }
}

/// Options controlling per-page parsing (mirrors the worker args).
pub struct PageOptions<'a> {
    /// Render DPI for figure crops.
    pub resolution: u32,
    /// Where figure crops are written.
    pub assets_dir: &'a Path,
    /// The document's file stem.
    pub pdf_stem: &'a str,
    /// Whether the *document* carries an AcroForm.
    ///
    /// Load-bearing for figure cropping, not cosmetic: `PdfRenderConfig::clip`
    /// switches PDFium to the matrix rendering path, which cannot draw form-field
    /// appearances (`FPDF_FFLDraw`). On a fillable PDF the clipped render would
    /// therefore silently drop filled-in field values out of every crop, so the
    /// clip optimisation is skipped for those documents.
    pub has_form_data: bool,
    /// Emit plain document content only (skip page markers and figure crops).
    pub plain: bool,
    /// Populate structured [`DocumentBlock`] metadata alongside Markdown.
    pub include_blocks: bool,
    /// Write cropped figure PNGs to `assets_dir`. When `false`, figure blocks
    /// are still recorded with their bounding box, but no directories or image
    /// files are created on disk.
    pub write_files: bool,
}

/// A figure-summary job deferred until after the walk (the caller runs these,
/// possibly hitting the network / cache).
pub struct PendingSummary {
    /// The placeholder in the page Markdown that the summary replaces.
    pub token: String,
    /// The cropped figure to summarize.
    pub image_path: std::path::PathBuf,
}

/// Result of the local (pdfminer-equivalent) parse, before summaries/fallback.
pub struct LocalParse {
    /// The page Markdown, holding one placeholder token per pending summary.
    pub markdown: String,
    /// Figures cropped and awaiting a summary.
    pub pending_summaries: Vec<PendingSummary>,
    /// Chars of prose and table text extracted, for [`is_scanned_candidate`].
    pub local_text_len: usize,
    /// Tables detected.
    pub num_tables: usize,
    /// Raster images placed on the page, before filtering.
    pub num_images: usize,
    /// Figures detected, raster and vector, after merging.
    pub num_figures: usize,
    /// Figures actually cropped and saved.
    pub image_count: usize,
    /// The full-page render, present when the walk needed one to crop figures.
    /// Handed to the caller so a scanned-page OCR fallback reuses it instead of
    /// rendering the same page a second time.
    pub page_bitmap: Option<DynamicImage>,
    /// Structured blocks extracted in reading order.
    pub blocks: Vec<DocumentBlock>,
}

/// Determine whether a box is a full-page decoration (border frame or separator
/// rule) that should be ignored for figure detection. Port of `is_page_decoration`.
fn is_page_decoration(b: &BBox, page_width: f64, page_height: f64) -> bool {
    let w = b.width();
    let h = b.height();
    if w > page_width - 150.0 && h > page_height - 150.0 {
        return true;
    }
    if w > page_width - 150.0 && h < 5.0 {
        return true;
    }
    if h > page_height - 150.0 && w < 5.0 {
        return true;
    }
    false
}

/// Find every figure region on the page: raster images (tiny ones dropped, tiles
/// merged, overlaps deduped) plus vector-graphic clusters. Port of the image and
/// figure halves of `process_page_worker`; unchanged except that it no longer
/// sorts, since [`reading_order`] now decides placement.
fn find_figures(geom: &PageGeometry, tables: &[DetectedTable], chars: &[Char]) -> Vec<BBox> {
    let page_width = geom.width;
    let page_height = geom.height;
    let table_bboxes: Vec<BBox> = tables.iter().map(|t| t.bbox).collect();

    // --- Images: filter tiny + inside-table, merge tiles, dedup. ---
    let mut filtered_images: Vec<BBox> = Vec::new();
    for img in &geom.images {
        let b = img.bbox;
        if b.width() < 15.0 || b.height() < 15.0 {
            continue;
        }
        if table_bboxes.iter().any(|tb| is_inside(&b, tb)) {
            continue;
        }
        filtered_images.push(b);
    }
    let filtered_images =
        merge_tiled_image_slices(&filtered_images, IMAGE_TILE_EDGE_TOL, IMAGE_TILE_GAP_TOL);
    // Then collapse near-neighbours, which is what turns a grid of image patches
    // into the one figure it depicts rather than one figure per patch. See
    // [`IMAGE_CLUSTER_TOL`].
    let filtered_images = merge_nearby_boxes(&filtered_images, IMAGE_CLUSTER_TOL);
    let deduped_images = dedup_overlapping(&filtered_images);
    let mut figures: Vec<BBox> = deduped_images.clone();

    // --- Vector figures. ---
    let mut significant: Vec<VectorElement> = Vec::new();
    for item in geom.vector_items() {
        if table_bboxes.iter().any(|tb| is_inside(&item.bbox, tb)) {
            continue;
        }
        if is_page_decoration(&item.bbox, page_width, page_height) {
            continue;
        }
        significant.push(VectorElement {
            bbox: item.bbox,
            kind: item.kind,
        });
    }
    if significant.is_empty() {
        return figures;
    }

    for cluster in geometry::cluster_bboxes(&significant, 50.0) {
        let c = cluster.bbox;
        if c.width() < 50.0 || c.height() < 50.0 {
            continue;
        }
        let has_substantial =
            cluster.curve_count > 0 || cluster.line_count >= 5 || cluster.has_large_element;
        if !has_substantial {
            continue;
        }

        // Text-density veto for rect-only clusters.
        if VECTOR_FIGURE_TEXT_VETO_CHARS > 0 && cluster.curve_count == 0 && cluster.line_count < 5 {
            let veto_bbox = BBox::new(
                c.x0.max(0.0).min(page_width),
                c.top.max(0.0).min(page_height),
                c.x1.max(0.0).min(page_width),
                c.bottom.max(0.0).min(page_height),
            );
            let region_chars = chars_in_bbox(chars, &veto_bbox);
            let region_text = extract_text(&region_chars, TextTolerance::default());
            if region_text.trim().chars().count() >= VECTOR_FIGURE_TEXT_VETO_CHARS {
                continue; // treat as text
            }
        }

        // Pad by 5pt, clamp to page.
        let pad = 5.0;
        let padded = BBox::new(
            (c.x0 - pad).max(0.0),
            (c.top - pad).max(0.0),
            (c.x1 + pad).min(page_width),
            (c.bottom + pad).min(page_height),
        );

        // Dedup vs known raster images (>80% overlap).
        let is_dup = deduped_images.iter().any(|dup| {
            let inter = intersection_area(&padded, dup);
            let min_area = padded.area().min(dup.area());
            inter > 0.0 && min_area > 0.0 && inter / min_area > 0.8
        });
        if !is_dup {
            figures.push(padded);
        }
    }
    figures
}

/// One piece of the page, in reading order. Prose arrives already rendered;
/// tables and figures arrive as indices, because rendering them needs the
/// `PdfPage` and the assets directory that only `parse_page_local` holds.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
enum Emitted {
    Text(String),
    /// A table already rendered to Markdown. Rendered in `page_elements` because
    /// that is where a table has to prove it recovers the text it claims -- see
    /// [`TABLE_TEXT_RECOVERY`] -- and rendering it twice would be waste.
    Table(String),
    Figure(usize),
}

/// Whether a fragment belongs to a region that renders itself. A table's cells
/// are emitted by [`table_to_markdown`], and a figure's interior labels (chart
/// axes, legends) are part of the cropped image, so in both cases the fragment
/// must not also appear as prose. Tested on the fragment's centre, matching
/// [`chars_in_bbox`]'s convention, so a glyph overhanging an edge belongs to
/// exactly one owner.
///
/// A figure only earns ownership if it holds little text -- see
/// [`text_bearing_regions`].
fn owned_by_point(x: f64, y: f64, regions: &[BBox]) -> bool {
    regions
        .iter()
        .any(|r| x >= r.x0 && x < r.x1 && y >= r.top && y < r.bottom)
}

fn owned_by(frag: &Fragment, regions: &[BBox]) -> bool {
    let cx = (frag.x0 + frag.x1) / 2.0;
    let cy = (frag.top + frag.bottom) / 2.0;
    owned_by_point(cx, cy, regions)
}

fn char_owned_by(ch: &Char, regions: &[BBox]) -> bool {
    let cx = (ch.x0 + ch.x1) / 2.0;
    let cy = (ch.top + ch.bottom) / 2.0;
    owned_by_point(cx, cy, regions)
}

type RenderedTable = (String, Option<Box<DocumentBlock>>, usize);

#[derive(Debug, Clone)]
enum Assembled {
    Text(String, Vec<DocumentBlock>),
    Table(String, Option<Box<DocumentBlock>>, usize),
    Figure(usize),
}

fn spanned_plain_text(spanned: &crate::tables::SpannedTable) -> String {
    let mut lines = Vec::new();
    for row in &spanned.grid_text {
        let cells: Vec<&str> = row
            .iter()
            .filter_map(|c| c.as_deref().map(str::trim))
            .filter(|s| !s.is_empty())
            .collect();
        if !cells.is_empty() {
            lines.push(cells.join(" | "));
        }
    }
    lines.join("\n")
}

fn make_table_block(
    bbox: BBox,
    md: String,
    spanned: &crate::tables::SpannedTable,
) -> DocumentBlock {
    DocumentBlock {
        page: 0,
        kind: "table".to_string(),
        bbox: [bbox.x0, bbox.top, bbox.x1, bbox.bottom],
        text: spanned_plain_text(spanned),
        markdown: md,
        level: None,
        ordered: None,
        table: Some(TableBlockData {
            num_rows: spanned.num_rows,
            num_cols: spanned.num_cols,
            rows: spanned.grid_text.clone(),
            cells: spanned.cells.clone(),
            has_spans: spanned.has_spans,
            html: crate::markdown::table_to_html(spanned),
        }),
        image_path: None,
    }
}

fn prose_to_document_blocks(pblocks: Vec<crate::structure::ProseBlock>) -> Vec<DocumentBlock> {
    pblocks
        .into_iter()
        .map(|pb| DocumentBlock {
            page: 0,
            kind: match pb.kind {
                crate::structure::ProseKind::Heading => "heading",
                crate::structure::ProseKind::Paragraph => "paragraph",
                crate::structure::ProseKind::ListItem => "list_item",
            }
            .to_string(),
            bbox: [pb.bbox.x0, pb.bbox.top, pb.bbox.x1, pb.bbox.bottom],
            text: pb.text,
            markdown: pb.markdown,
            level: pb.level,
            ordered: pb.ordered,
            table: None,
            image_path: None,
        })
        .collect()
}

#[cfg(test)]
fn page_elements(
    chars: &[Char],
    tables: &[DetectedTable],
    figures: &[BBox],
    style: BodyStyle,
    plain: bool,
) -> Vec<Emitted> {
    page_assembled(chars, tables, figures, style, plain, false)
        .into_iter()
        .map(|a| match a {
            Assembled::Text(s, _) => Emitted::Text(s),
            Assembled::Table(s, _, _) => Emitted::Table(s),
            Assembled::Figure(i) => Emitted::Figure(i),
        })
        .collect()
}

/// Order a page's content and render its prose, leaving tables and figures as
/// indices to be rendered in place.
///
/// `style` is measured over the whole page rather than per region: heading ratios
/// are relative to the page's dominant type size, which an individual column or
/// band cannot see.
#[cfg(test)]
fn page_assembled(
    chars: &[Char],
    tables: &[DetectedTable],
    figures: &[BBox],
    style: BodyStyle,
    plain: bool,
    include_blocks: bool,
) -> Vec<Assembled> {
    page_assembled_with_geom(chars, tables, figures, None, style, plain, include_blocks)
}

fn page_assembled_with_geom(
    chars: &[Char],
    tables: &[DetectedTable],
    figures: &[BBox],
    geom: Option<&PageGeometry>,
    style: BodyStyle,
    plain: bool,
    include_blocks: bool,
) -> Vec<Assembled> {
    let tol = TextTolerance::default();

    // Render each table once, here rather than in the caller's walk, which also
    // removes the second `extract_table_cells` pass that walk used to make. A table
    // whose grid comes out empty is dropped: it renders nothing, so it can only
    // displace prose.
    let mut by_mid: Option<Vec<&Char>> = None;
    let mut rendered: Vec<Option<RenderedTable>> = Vec::with_capacity(tables.len());
    for t in tables {
        let sorted = by_mid.get_or_insert_with(|| sort_by_vertical_mid(chars));
        let spanned = extract_spanned_table(t, sorted);
        let md = table_to_markdown_or_html(&spanned);
        if md.trim().is_empty() {
            rendered.push(None);
        } else {
            let content_len: usize = spanned.cells.iter().map(|c| c.text.chars().count()).sum();
            let blk =
                include_blocks.then(|| Box::new(make_table_block(t.bbox, md.clone(), &spanned)));
            rendered.push(Some((md, blk, content_len)));
        }
    }
    let table_boxes: Vec<BBox> = tables
        .iter()
        .zip(&rendered)
        .filter(|(_, md)| md.is_some())
        .map(|(t, _)| t.bbox)
        .collect();

    let has_rotated = chars.iter().any(|c| c.rotated_bbox.is_some());
    let (upright_chars, rotated_indices): (Vec<Char>, Vec<usize>) = if has_rotated {
        let mut up = Vec::new();
        let mut rot = Vec::new();
        for (idx, c) in chars.iter().enumerate() {
            if c.rotated_bbox.is_some() {
                rot.push(idx);
            } else {
                up.push(c.clone());
            }
        }
        (up, rot)
    } else {
        (Vec::new(), Vec::new())
    };
    let active_upright: &[Char] = if has_rotated { &upright_chars } else { chars };

    // Fragments, not lines, are what reading order is decided over: clustering
    // chars by `top` merges a two-column page's left and right columns into one
    // line, so a line-level analysis would never see the columns at all.
    // Two passes, because one row cannot always tell a gutter from its own word
    // spacing: the second finds gutters that hold across the whole page.
    let frags = split_at_global_gutters(extract_fragments(active_upright, tol), active_upright);

    let stream_in = |region: &BBox| -> Option<usize> {
        let mut best: Option<usize> = frags
            .iter()
            .filter(|f| owned_by(f, std::slice::from_ref(region)))
            .map(|f| f.stream_first)
            .min();
        for &idx in &rotated_indices {
            if char_owned_by(&chars[idx], std::slice::from_ref(region)) {
                best = Some(best.map_or(idx, |b| b.min(idx)));
            }
        }
        best
    };

    // Figure text-majority check across all ink on the page (upright + rotated).
    let rot_page_ink = rotated_indices
        .iter()
        .filter(|&&i| !chars[i].text.is_whitespace())
        .count();
    let rot_fig_ink = rotated_indices
        .iter()
        .filter(|&&i| !chars[i].text.is_whitespace() && char_owned_by(&chars[i], figures))
        .count();
    let page_ink: usize = frags.iter().map(|f| f.ink).sum::<usize>() + rot_page_ink;
    let figure_ink: usize = frags
        .iter()
        .filter(|fr| owned_by(fr, figures))
        .map(|fr| fr.ink)
        .sum::<usize>()
        + rot_fig_ink;
    let figures_swallow_page =
        page_ink > 0 && figure_ink as f64 >= page_ink as f64 * FIGURE_TEXT_MAJORITY;
    let owning_figures: &[BBox] = if figures_swallow_page { &[] } else { figures };

    let mut pre_rendered: Vec<(String, BBox)> = Vec::new();
    let mut all_table_boxes = table_boxes.clone();
    let mut borderless_items: Vec<(BBox, usize)> = Vec::new();

    if let Some(g) = geom {
        let booktabs_frags: Vec<&Fragment> = frags
            .iter()
            .filter(|f| !owned_by(f, &all_table_boxes) && !owned_by(f, owning_figures))
            .collect();
        let booktabs_tables =
            find_booktabs_tables(g, &booktabs_frags, active_upright, &all_table_boxes);
        for bt in &booktabs_tables {
            let sorted = by_mid.get_or_insert_with(|| sort_by_vertical_mid(active_upright));
            let spanned = extract_spanned_table(bt, sorted);
            let md = table_to_markdown_or_html(&spanned);
            if !md.trim().is_empty() {
                let idx = rendered.len();
                let content_len: usize = spanned.cells.iter().map(|c| c.text.chars().count()).sum();
                let blk = include_blocks
                    .then(|| Box::new(make_table_block(bt.bbox, md.clone(), &spanned)));
                rendered.push(Some((md, blk, content_len)));
                all_table_boxes.push(bt.bbox);
                borderless_items.push((bt.bbox, idx));
            }
        }
    }

    let unowned_frags: Vec<&Fragment> = frags
        .iter()
        .filter(|f| !owned_by(f, &all_table_boxes) && !owned_by(f, owning_figures))
        .collect();
    let borderless_tables = find_borderless_tables(&unowned_frags, active_upright);
    for bt in &borderless_tables {
        let sorted = by_mid.get_or_insert_with(|| sort_by_vertical_mid(active_upright));
        let spanned = extract_spanned_table(bt, sorted);
        let md = table_to_markdown_or_html(&spanned);
        if !md.trim().is_empty() {
            let idx = rendered.len();
            let content_len: usize = spanned.cells.iter().map(|c| c.text.chars().count()).sum();
            let blk =
                include_blocks.then(|| Box::new(make_table_block(bt.bbox, md.clone(), &spanned)));
            rendered.push(Some((md, blk, content_len)));
            all_table_boxes.push(bt.bbox);
            borderless_items.push((bt.bbox, idx));
        }
    }

    let mut items: Vec<Item> =
        Vec::with_capacity(frags.len() + tables.len() + borderless_items.len() + figures.len());
    for (i, frag) in frags.iter().enumerate() {
        if owned_by(frag, &all_table_boxes) || owned_by(frag, owning_figures) {
            continue;
        }
        items.push(Item::text(i, frag));
    }

    if !rotated_indices.is_empty() {
        let mut by_angle: std::collections::BTreeMap<i32, Vec<usize>> =
            std::collections::BTreeMap::new();
        for &idx in &rotated_indices {
            let c = &chars[idx];
            if char_owned_by(c, &all_table_boxes) || char_owned_by(c, owning_figures) {
                continue;
            }
            let bucket = crate::geometry::angle_bucket(c.angle_deg);
            by_angle.entry(bucket).or_default().push(idx);
        }
        let sole_content_page = upright_chars.is_empty()
            && tables.is_empty()
            && figures.is_empty()
            && by_angle.len() == 1;

        for (_, indices) in by_angle {
            let mut min_rtop = f64::INFINITY;
            let mut max_rbot = f64::NEG_INFINITY;
            for &idx in &indices {
                if let Some(rb) = chars[idx].rotated_bbox {
                    min_rtop = min_rtop.min(rb.top);
                    max_rbot = max_rbot.max(rb.bottom);
                }
            }
            if !min_rtop.is_finite() || !max_rbot.is_finite() {
                continue;
            }
            let top_shift = 80.0 - min_rtop;
            let rot_chars: Vec<Char> = indices
                .iter()
                .map(|&idx| {
                    let c = &chars[idx];
                    let rb = c
                        .rotated_bbox
                        .unwrap_or_else(|| BBox::new(c.x0, c.top, c.x1, c.bottom));
                    Char {
                        text: c.text,
                        x0: rb.x0,
                        x1: rb.x1,
                        top: rb.top + top_shift,
                        bottom: rb.bottom + top_shift,
                        upright: true,
                        size: c.size,
                        angle_deg: 0.0,
                        rotated_bbox: None,
                        bold: c.bold,
                        forced_word_start: c.forced_word_start,
                        line_break_hyphen: c.line_break_hyphen,
                    }
                })
                .collect();
            let rot_height = if sole_content_page {
                (max_rbot - min_rtop) + 160.0
            } else {
                0.0
            };
            let mut rot_style = BodyStyle::from_page(&rot_chars, rot_height);
            if rot_style.size <= 0.0 {
                rot_style.size = style.size;
            }

            let rot_frags = split_at_global_gutters(extract_fragments(&rot_chars, tol), &rot_chars);
            let rot_items: Vec<Item> = rot_frags
                .iter()
                .enumerate()
                .map(|(i, f)| Item::text(i, f))
                .collect();

            for block in reading_order(&rot_items, &rot_frags) {
                let mut block_char_indices: Vec<usize> = Vec::new();
                for it in block {
                    if let ItemKind::Text(fi) = it.kind {
                        block_char_indices.extend_from_slice(&rot_frags[fi].chars);
                    }
                }
                if block_char_indices.is_empty() {
                    continue;
                }
                block_char_indices.sort_unstable();
                let block_chars: Vec<&Char> =
                    block_char_indices.iter().map(|&k| &rot_chars[k]).collect();
                let text = lines_to_markdown(&extract_lines(&block_chars, tol), rot_style);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let mut page_bbox: Option<BBox> = None;
                let mut stream_first = usize::MAX;
                for &k in &block_char_indices {
                    let orig_idx = indices[k];
                    stream_first = stream_first.min(orig_idx);
                    let oc = &chars[orig_idx];
                    let b = BBox::new(oc.x0, oc.top, oc.x1, oc.bottom);
                    page_bbox = Some(match page_bbox {
                        Some(acc) => acc.union(&b),
                        None => b,
                    });
                }
                if let Some(bbox) = page_bbox {
                    let pr_idx = pre_rendered.len();
                    pre_rendered.push((trimmed.to_string(), bbox));
                    items.push(Item::opaque(
                        ItemKind::PreRendered(pr_idx),
                        bbox,
                        Some(stream_first),
                    ));
                }
            }
        }
    }

    for (i, t) in tables.iter().enumerate() {
        if rendered[i].is_none() {
            continue;
        }
        items.push(Item::opaque(ItemKind::Table(i), t.bbox, stream_in(&t.bbox)));
    }
    for (bbox, idx) in borderless_items {
        items.push(Item::opaque(ItemKind::Table(idx), bbox, stream_in(&bbox)));
    }
    for (i, f) in figures.iter().enumerate() {
        items.push(Item::opaque(ItemKind::Figure(i), *f, stream_in(f)));
    }
    if items.is_empty() {
        return Vec::new();
    }

    // Prose renders one run at a time. A run's chars are re-clustered into lines
    // *here*, once the region is known to be a single column, which is what makes
    // `top` clustering safe again. A table or figure ends the run, and so does the
    // end of a block: a block boundary is a column or band boundary, where the
    // next line sits *above* the previous one, and rendering them together would
    // read that negative gap as no paragraph break at all.
    let mut out: Vec<Assembled> = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    let flush = |run: &mut Vec<usize>, out: &mut Vec<Assembled>| {
        if run.is_empty() {
            return;
        }
        run.sort_unstable();
        let region_chars: Vec<&Char> = run.iter().map(|&i| &active_upright[i]).collect();
        run.clear();
        let lines = extract_lines(&region_chars, tol);
        let text = lines_to_markdown(&lines, style);
        if !text.trim().is_empty() {
            let blocks = if include_blocks {
                prose_to_document_blocks(crate::structure::lines_to_blocks(&lines, style))
            } else {
                Vec::new()
            };
            out.push(Assembled::Text(text.trim().to_string(), blocks));
        }
    };
    for block in reading_order(&items, &frags) {
        for item in block {
            match item.kind {
                // Char indices, not the fragment's own geometry: word splitting
                // and de-hyphenation are `extract_lines`' business, and it needs
                // the chars.
                ItemKind::Text(i) => run.extend_from_slice(&frags[i].chars),
                ItemKind::PreRendered(i) => {
                    flush(&mut run, &mut out);
                    let (ref text, bbox) = pre_rendered[i];
                    let blocks = if include_blocks {
                        vec![DocumentBlock {
                            page: 0,
                            kind: if text.starts_with('#') {
                                "heading"
                            } else {
                                "paragraph"
                            }
                            .to_string(),
                            bbox: [bbox.x0, bbox.top, bbox.x1, bbox.bottom],
                            text: text.trim_start_matches('#').trim().to_string(),
                            markdown: text.clone(),
                            level: text
                                .starts_with('#')
                                .then(|| text.bytes().take_while(|&b| b == b'#').count()),
                            ordered: None,
                            table: None,
                            image_path: None,
                        }]
                    } else {
                        Vec::new()
                    };
                    out.push(Assembled::Text(text.clone(), blocks));
                }
                ItemKind::Table(i) => {
                    flush(&mut run, &mut out);
                    if let Some((md, blk, content_len)) = rendered[i].clone() {
                        out.push(Assembled::Table(md, blk, content_len));
                    }
                }
                // Plain mode emits document content only, so a figure
                // contributes nothing at all -- and because no crop is produced,
                // `parse_page_local` never reaches the page render that crop
                // needs. On a figure-heavy document that render *is* the per-page
                // cost, so plain mode is markedly faster as well as quieter.
                // It also does not break the prose run: a figure between two
                // paragraphs stops being a block boundary.
                ItemKind::Figure(_) if plain => {}
                ItemKind::Figure(i) => {
                    flush(&mut run, &mut out);
                    out.push(Assembled::Figure(i));
                }
            }
        }
        flush(&mut run, &mut out);
    }
    out
}

/// Maximum pixel count allowed when pre-rendering a full page bitmap for
/// figure cropping (~64 MB RGBA). US Letter / A4 at 300 DPI are ~8.4–8.7 MP, so
/// normal pages render at full requested DPI; giant posters/blueprints (e.g.
/// 24×36 in at 300 DPI = 77.8 MP / 311 MB) scale down instead of spiking RSS.
const MAX_PAGE_RENDER_PIXELS: f64 = 16_000_000.0;

fn effective_render_scale(page_width: f64, page_height: f64, requested_scale: f32) -> f32 {
    if !page_width.is_finite()
        || !page_height.is_finite()
        || page_width <= 0.0
        || page_height <= 0.0
        || !requested_scale.is_finite()
        || requested_scale <= 0.0
    {
        return requested_scale.max(0.01);
    }
    let s = requested_scale as f64;
    let pixels = page_width * s * page_height * s;
    if pixels <= MAX_PAGE_RENDER_PIXELS {
        requested_scale
    } else {
        (s * (MAX_PAGE_RENDER_PIXELS / pixels).sqrt()) as f32
    }
}

/// Pixel clip rectangle covering every figure on the page, padded by a pixel so
/// rounding cannot shave an edge. `None` when the figures already cover
/// essentially the whole page, in which case clipping buys nothing and would only
/// cost the form-data rendering that `PdfRenderConfig::clip` switches off.
fn figure_clip(
    figures: &[BBox],
    page_width: f64,
    page_height: f64,
    scale: f32,
) -> Option<(i32, i32, i32, i32)> {
    // Past this share of the page there is nothing left to skip.
    const WHOLE_PAGE_AREA_SHARE: f64 = 0.9;
    let union = figures
        .iter()
        .copied()
        .reduce(|a, b| a.union(&b))
        .map(|u| clip_bbox(&u, page_width, page_height))?;
    let page_area = page_width * page_height;
    if page_area <= 0.0 || union.area() >= page_area * WHOLE_PAGE_AREA_SHARE {
        return None;
    }
    let s = scale as f64;
    let px = |v: f64| (v * s).round() as i32;
    Some((
        (px(union.x0) - 1).max(0),
        (px(union.top) - 1).max(0),
        (px(union.x1) + 1).min(px(page_width)),
        (px(union.bottom) + 1).min(px(page_height)),
    ))
}

/// Run the local parse for a single page. Renders figure PNGs into `assets_dir`
/// and returns markdown with `\x00SUMMARY_..\x00` placeholder tokens for each
/// figure (filled in later by the summary step).
///
/// # Errors
///
/// When PDFium cannot load the page's text layer. Everything after that
/// degrades per element instead: a figure that fails to render or crop becomes
/// a comment in the Markdown.
pub(crate) fn parse_page_local(
    page: &PdfPage,
    page_num: usize,
    opts: &PageOptions,
) -> anyhow::Result<LocalParse> {
    let geom = extract_page_geometry(page);
    let page_width = geom.width;
    let page_height = geom.height;
    let text = page
        .text()
        .map_err(|e| anyhow::anyhow!("text page: {e:?}"))?;
    let is_rotated = page.rotation().ok().is_some_and(|r| {
        matches!(
            r,
            PdfPageRenderRotation::Degrees90
                | PdfPageRenderRotation::Degrees180
                | PdfPageRenderRotation::Degrees270
        )
    });
    // For rotated pages, `page.boundaries().crop()` returns unrotated PDF user
    // space while `loose_bounds()` returns rotated display coordinates matching
    // `(page_width, page_height)`. Use the display-space box when rotated.
    let visible_box = if is_rotated {
        (page_width.is_finite() && page_width > 0.0 && page_height.is_finite() && page_height > 0.0)
            .then_some((0.0, 0.0, page_width, page_height))
    } else {
        page.boundaries()
            .crop()
            .or_else(|_| page.boundaries().media())
            .ok()
            .map(|b| {
                let r = b.bounds;
                (
                    r.left().value as f64,
                    r.bottom().value as f64,
                    r.right().value as f64,
                    r.top().value as f64,
                )
            })
            .or_else(|| {
                (page_width.is_finite()
                    && page_width > 0.0
                    && page_height.is_finite()
                    && page_height > 0.0)
                    .then_some((0.0, 0.0, page_width, page_height))
            })
    };
    let chars = extract_chars_in_box(&text, page_height, visible_box);
    let style = BodyStyle::from_page(&chars, page_height);

    let plain = opts.plain || plain_output();
    let tables = find_tables(&geom);
    let figures = find_figures(&geom, &tables, &chars);
    let num_images = geom.images.len();
    let num_figures = figures.len();

    // Pre-render the full page once at DPI, so each figure is a crop of it
    // (matches pdfplumber's render-then-crop). Lazily rendered on first figure.
    let mut page_bitmap: Option<DynamicImage> = None;
    let requested_scale = opts.resolution as f32 / crate::pdf::PDF_POINTS_PER_INCH as f32;
    let scale = effective_render_scale(page_width, page_height, requested_scale);

    let mut elements: Vec<String> = Vec::new();
    let mut doc_blocks: Vec<DocumentBlock> = Vec::new();
    // Built on the first table the walk reaches; a page with no table never pays.
    let mut img_counter = 1usize;
    let mut image_count = 0usize;
    let mut local_text_len = 0usize;
    let mut pending: Vec<PendingSummary> = Vec::new();

    for element in page_assembled_with_geom(
        &chars,
        &tables,
        &figures,
        Some(&geom),
        style,
        plain,
        opts.include_blocks,
    ) {
        match element {
            Assembled::Text(text, mut sub_blocks) => {
                local_text_len += text.chars().count();
                elements.push(text);
                if opts.include_blocks {
                    for b in &mut sub_blocks {
                        b.page = page_num;
                    }
                    doc_blocks.extend(sub_blocks);
                }
            }
            Assembled::Table(md, tbl_blk, content_len) => {
                let stripped = md.trim().to_string();
                if !stripped.is_empty() {
                    local_text_len += content_len;
                    elements.push(stripped);
                    if opts.include_blocks {
                        if let Some(mut tb) = tbl_blk {
                            tb.page = page_num;
                            doc_blocks.push(*tb);
                        }
                    }
                }
            }
            Assembled::Figure(i) => {
                let bbox = clip_bbox(&figures[i], page_width, page_height);
                if !opts.write_files {
                    image_count += 1;
                    let fig_md = format!(
                        "<!-- Figure on Page {page_num} (not saved: write_files=false) -->"
                    );
                    if opts.include_blocks {
                        doc_blocks.push(DocumentBlock {
                            page: page_num,
                            kind: "figure".to_string(),
                            bbox: [bbox.x0, bbox.top, bbox.x1, bbox.bottom],
                            text: String::new(),
                            markdown: fig_md.clone(),
                            level: None,
                            ordered: None,
                            table: None,
                            image_path: None,
                        });
                    }
                    elements.push(fig_md);
                    continue;
                }
                let filename = format!("page_{page_num}_img_{img_counter}.png");
                img_counter += 1;
                let full_path = opts.assets_dir.join(&filename);
                if let Err(e) = std::fs::create_dir_all(opts.assets_dir) {
                    elements.push(format!(
                        "<!-- Failed to prepare assets dir on Page {page_num}: {e} -->"
                    ));
                    continue;
                }

                let img: &DynamicImage = match page_bitmap {
                    Some(ref img) => img,
                    None => {
                        // Rasterize only the band the figures actually occupy. The
                        // bitmap stays page-sized, so every crop coordinate below is
                        // unchanged, but PDFium skips shading the rest of the page --
                        // and that rasterization is what the per-page cost is made of.
                        // Measured on corpus doc C (a regulatory summary-figures
                        // volume, 273 pages, ~1 figure each), the whole-page render cost
                        // 395 ms/page at -r 300 against 33 ms/page at -r 72, scaling
                        // as DPI^2.
                        let cfg = PdfRenderConfig::new().scale_page_by_factor(scale);
                        let clip = if opts.has_form_data {
                            None
                        } else {
                            figure_clip(&figures, page_width, page_height, scale)
                        };
                        let cfg = match clip {
                            Some((l, t, r, b)) => cfg.clip(l, t, r, b),
                            None => cfg,
                        };
                        // NOTE: `clear_before_rendering(false)` looks like a free win
                        // here -- it skips a white fill of the whole page bitmap -- and
                        // it is not. Measured: it saved only 6 ms/page and changed all
                        // 273 crops on the figures document, because the clip stops
                        // PDFium *painting* outside the content but the figure's own
                        // background is the cleared colour. The fill is load-bearing.
                        match page.render_with_config(&cfg) {
                            Ok(bmp) => page_bitmap.insert(bmp.as_image()),
                            Err(e) => {
                                elements.push(format!(
                                    "<!-- Failed to render page {page_num} for crop: {e:?} -->"
                                ));
                                continue;
                            }
                        }
                    }
                };
                let px = |v: f64| (v * scale as f64).round().max(0.0) as u32;
                let cx = px(bbox.x0).min(img.width().saturating_sub(1));
                let cy = px(bbox.top).min(img.height().saturating_sub(1));
                let cw = px(bbox.width()).min(img.width() - cx).max(1);
                let ch = px(bbox.height()).min(img.height() - cy).max(1);
                match img.crop_imm(cx, cy, cw, ch).save(&full_path) {
                    Ok(()) => {
                        let rel = format!("extracted_assets/{filename}");
                        let token = format!("\x00SUMMARY_{page_num}_{img_counter}\x00");
                        image_count += 1;
                        pending.push(PendingSummary {
                            token: token.clone(),
                            image_path: full_path.clone(),
                        });
                        let fig_md =
                            format!("![Extracted Asset from Page {page_num}]({rel})\n\n{token}");
                        if opts.include_blocks {
                            doc_blocks.push(DocumentBlock {
                                page: page_num,
                                kind: "figure".to_string(),
                                bbox: [bbox.x0, bbox.top, bbox.x1, bbox.bottom],
                                text: String::new(),
                                markdown: fig_md.clone(),
                                level: None,
                                ordered: None,
                                table: None,
                                image_path: Some(rel),
                            });
                        }
                        elements.push(fig_md);
                    }
                    Err(e) => {
                        elements.push(format!(
                            "<!-- Failed to visual-crop illustration on Page {} at {:?}: {} -->",
                            page_num,
                            bbox.as_tuple(),
                            e
                        ));
                    }
                }
            }
        }
    }

    let markdown = if !elements.is_empty() {
        elements.join("\n\n")
    } else if plain {
        // A blank page's content is nothing. The marker is a diagnostic, and in
        // plain mode diagnostics are not content.
        String::new()
    } else {
        format!("<!-- Blank Page {page_num} -->")
    };

    Ok(LocalParse {
        markdown,
        pending_summaries: pending,
        local_text_len,
        num_tables: tables.len(),
        num_images,
        num_figures,
        image_count,
        page_bitmap,
        blocks: doc_blocks,
    })
}

/// Scanned-page heuristic: little text but visuals present. Port of
/// `is_scanned_candidate`.
///
/// `local_text_len` now counts the `#` and space of each heading marker, so a
/// near-empty page reads 2-4 chars longer per heading against the 80-char
/// threshold. Negligible: a page with a heading on it is not a scanned page.
pub fn is_scanned_candidate(local: &LocalParse) -> bool {
    local.local_text_len < 80
        && (local.num_tables > 0 || local.num_images > 0 || local.num_figures > 0)
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod tests;
