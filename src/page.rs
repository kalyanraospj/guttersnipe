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
//!   6. walk the ordered items: prose runs through [`crate::structure::lines_to_markdown`], tables
//!      through [`table_to_markdown_or_html`], figures cropped to PNG + a summary token
//!   7. scanned-page heuristic (local_text_len < 80 with visuals present)
//!
//! Step 4-5 replace the slice walk. Slices were full page width, so text beside
//! a half-width figure fell into no slice at all and was silently dropped; and a
//! column could only be recovered by partitioning a slice's width, which broke
//! down the moment anything full-width sat between the columns.

pub use crate::geometry::LineSpan;
use crate::geometry::{
    self, clip_bbox, dedup_overlapping, intersection_area, is_inside, merge_nearby_boxes,
    merge_tiled_image_slices, BBox, VectorElement, IMAGE_CLUSTER_TOL, IMAGE_TILE_EDGE_TOL,
    IMAGE_TILE_GAP_TOL,
};
use crate::layout::{reading_order, Item, ItemKind};
use crate::markdown::table_to_markdown_or_html;
use crate::pdf::{extract_chars_in_box, extract_page_geometry, PageGeometry};
use crate::structure::{
    lines_to_blocks_with_styles, BodyStyle, HeadingStyleMeta, MIN_PROSE_BODY_INK,
};
use crate::tables::{
    extend_open_frame_headers, extend_table_headers_above_selected, extract_spanned_table,
    find_booktabs_tables, find_borderless_tables_with_headers, find_tables,
    merge_vertical_table_bands, sort_by_vertical_mid, table_row_count, try_merge_header_strip,
    DetectedTable,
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

/// Minimum share of a text fragment's bbox area (or non-whitespace char centers
/// when the bbox is degenerate) that must lie inside a non-prose figure before
/// that figure may swallow the fragment.
const FIGURE_CONTAINMENT_RATIO: f64 = 0.60;

/// Fraction of page area at or above which a figure on a page with text or
/// tables is treated as a decorative backdrop rather than a standalone figure.
const BACKDROP_PAGE_AREA_RATIO: f64 = 0.60;

/// Fraction of page area at or above which `find_figures` drops a raster image
/// as decorative wallpaper when the page also carries text or tables.
const WALLPAPER_PAGE_AREA_RATIO: f64 = 0.85;

/// Fraction of a table's bbox area enclosed by a figure at or above which the
/// figure is treated as a table backdrop/shadow rather than a standalone figure.
const TABLE_BACKDROP_OVERLAP_RATIO: f64 = 0.70;

/// Minimum non-whitespace chars required to treat a page as having real text
/// (so a full-page scanned image with zero/near-zero text is never discarded as
/// wallpaper or a backdrop).
const MIN_TEXT_CHARS_FOR_BACKDROP: usize = 10;

/// Maximum vertical gap (in points) for pairing a figure with the horizontally
/// overlapping block (e.g. its caption) directly below it.
const FIGURE_CAPTION_GAP_PT: f64 = 40.0;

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
    /// Per-line bounding boxes and Unicode `char` offsets inside `text` (prose blocks only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<LineSpan>,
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
    /// Compact heading metadata in reading order for document-wide heading-tier
    /// normalization in the orchestrator. Internal worker-IPC field; not part
    /// of the public `DocumentBlock` or JSON document schema.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heading_styles: Vec<HeadingStyleMeta>,
    /// Internal byte ranges of LLM-injected figure summaries inside `markdown`
    /// so document-wide heading normalization never rewrites `#` lines inside
    /// summaries. Internal worker-IPC field; not part of the public
    /// `DocumentBlock` or JSON document schema.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub summary_spans: Vec<(usize, usize)>,
    /// Page width in PDF points.
    #[serde(default)]
    pub page_width: f64,
    /// Page height in PDF points.
    #[serde(default)]
    pub page_height: f64,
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
    /// Compact heading metadata in reading order for orchestrator normalization.
    pub heading_styles: Vec<HeadingStyleMeta>,
    /// Page width in PDF points.
    pub page_width: f64,
    /// Page height in PDF points.
    pub page_height: f64,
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

/// Euclidean gap distance between two boxes (0 when overlapping or touching).
/// Mirrors the private `geometry::distance_between_boxes` helper.
fn box_distance(a: &BBox, b: &BBox) -> f64 {
    let dx = (a.x0.max(b.x0) - a.x1.min(b.x1)).max(0.0);
    let dy = (a.top.max(b.top) - a.bottom.min(b.bottom)).max(0.0);
    dx.hypot(dy)
}

/// Like [`geometry::merge_nearby_boxes`], except two boxes are not merged when
/// their union would trap `>= 2` non-whitespace text chars lying outside every
/// unmerged box (e.g. staggered charts with a prose word sitting in the empty
/// corner).
fn merge_nearby_images_avoiding_text(boxes: &[BBox], threshold: f64, chars: &[Char]) -> Vec<BBox> {
    if boxes.len() < 2 {
        return boxes.to_vec();
    }
    let mut uncontained_centers: Vec<(f64, f64)> = chars
        .iter()
        .filter(|c| !c.text.is_whitespace())
        .map(|c| ((c.x0 + c.x1) / 2.0, (c.top + c.bottom) / 2.0))
        .filter(|&(cx, cy)| !boxes.iter().any(|b| point_in_bbox(cx, cy, b)))
        .collect();
    if uncontained_centers.len() < 2 {
        return merge_nearby_boxes(boxes, threshold);
    }
    uncontained_centers.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

    let traps_text = |u: &BBox| -> bool {
        let start = uncontained_centers.partition_point(|&(cx, _)| cx < u.x0);
        let mut count = 0usize;
        for &(cx, cy) in &uncontained_centers[start..] {
            if cx >= u.x1 {
                break;
            }
            if cy >= u.top && cy < u.bottom {
                count += 1;
                if count >= 2 {
                    return true;
                }
            }
        }
        false
    };
    let mut merged: Vec<BBox> = boxes.to_vec();
    let mut alive = vec![true; merged.len()];
    let mut merged_any = true;
    while merged_any {
        merged_any = false;
        for i in 0..merged.len() {
            if !alive[i] {
                continue;
            }
            for j in (i + 1)..merged.len() {
                if !alive[j] || box_distance(&merged[i], &merged[j]) > threshold {
                    continue;
                }
                let candidate = merged[i].union(&merged[j]);
                if traps_text(&candidate) {
                    continue;
                }
                merged[i] = candidate;
                alive[j] = false;
                merged_any = true;
            }
        }
    }
    merged
        .into_iter()
        .zip(alive)
        .filter_map(|(b, keep)| keep.then_some(b))
        .collect()
}

/// Find every figure region on the page: raster images (tiny ones dropped, tiles
/// merged, overlaps deduped) plus vector-graphic clusters. Port of the image and
/// figure halves of `process_page_worker`; unchanged except that it no longer
/// sorts, since [`reading_order`] now decides placement.
fn find_figures(geom: &PageGeometry, tables: &[DetectedTable], chars: &[Char]) -> Vec<BBox> {
    let page_width = geom.width;
    let page_height = geom.height;
    let page_area = if page_width > 0.0 && page_height > 0.0 {
        page_width * page_height
    } else {
        0.0
    };
    let non_ws_chars = chars.iter().filter(|c| !c.text.is_whitespace()).count();
    let has_content_over_wallpaper = non_ws_chars >= MIN_TEXT_CHARS_FOR_BACKDROP
        || tables.iter().any(|t| {
            table_row_count(t) >= 2
                && chars
                    .iter()
                    .filter(|c| {
                        !c.text.is_whitespace()
                            && point_in_bbox((c.x0 + c.x1) / 2.0, (c.top + c.bottom) / 2.0, &t.bbox)
                    })
                    .take(3)
                    .count()
                    >= 3
        });
    let table_bboxes: Vec<BBox> = tables.iter().map(|t| t.bbox).collect();

    // --- Images: filter tiny + inside-table + full-page wallpaper, merge tiles, dedup. ---
    let mut filtered_images: Vec<BBox> = Vec::new();
    for img in &geom.images {
        let b = img.bbox;
        if b.width() < 15.0 || b.height() < 15.0 {
            continue;
        }
        if table_bboxes.iter().any(|tb| is_inside(&b, tb)) {
            continue;
        }
        if has_content_over_wallpaper && page_area > 0.0 {
            let clipped = clip_bbox(&b, page_width, page_height);
            if clipped.area() >= page_area * WALLPAPER_PAGE_AREA_RATIO {
                continue;
            }
        }
        filtered_images.push(b);
    }
    let filtered_images =
        merge_tiled_image_slices(&filtered_images, IMAGE_TILE_EDGE_TOL, IMAGE_TILE_GAP_TOL);
    // Then collapse near-neighbours, which is what turns a grid of image patches
    // into the one figure it depicts rather than one figure per patch. See
    // [`IMAGE_CLUSTER_TOL`].
    let filtered_images =
        merge_nearby_images_avoiding_text(&filtered_images, IMAGE_CLUSTER_TOL, chars);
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

    // 25pt merges multi-part vector charts (bars, axes, legends) without
    // bridging vertical section gaps into neighbouring prose callout boxes.
    for cluster in geometry::cluster_bboxes(&significant, 25.0) {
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
fn point_in_bbox(x: f64, y: f64, r: &BBox) -> bool {
    x >= r.x0 && x < r.x1 && y >= r.top && y < r.bottom
}

fn owned_by_point(x: f64, y: f64, regions: &[BBox]) -> bool {
    regions.iter().any(|r| point_in_bbox(x, y, r))
}

fn owned_by(frag: &Fragment, regions: &[BBox]) -> bool {
    let cx = (frag.x0 + frag.x1) / 2.0;
    let cy = (frag.top + frag.bottom) / 2.0;
    owned_by_point(cx, cy, regions)
}

fn owned_by_bbox_majority(bbox: &BBox, regions: &[BBox]) -> bool {
    let area = bbox.area();
    if area <= 0.0 {
        return false;
    }
    regions
        .iter()
        .any(|r| intersection_area(bbox, r) >= area * FIGURE_CONTAINMENT_RATIO)
}

fn owned_by_chars_majority(char_slice: &[&Char], regions: &[BBox]) -> bool {
    let non_ws_len = char_slice
        .iter()
        .filter(|c| !c.text.is_whitespace())
        .count();
    if non_ws_len == 0 {
        return false;
    }
    // Integer equivalent of `inside / non_ws_len >= 0.60` (FIGURE_CONTAINMENT_RATIO).
    regions.iter().any(|r| {
        let inside = char_slice
            .iter()
            .filter(|c| {
                !c.text.is_whitespace()
                    && point_in_bbox((c.x0 + c.x1) / 2.0, (c.top + c.bottom) / 2.0, r)
            })
            .count();
        inside * 5 >= non_ws_len * 3
    })
}

/// Whether a fragment's text is majority-contained (`>= 60%`) inside any figure
/// region. Uses bbox intersection area when the fragment has positive area, and
/// falls back to non-whitespace char-center majority for degenerate zero-size
/// fragments.
fn frag_owned_by_figures(frag: &Fragment, chars: &[Char], regions: &[BBox]) -> bool {
    if regions.is_empty() {
        return false;
    }
    let bbox = BBox::new(frag.x0, frag.top, frag.x1, frag.bottom);
    if bbox.area() > 0.0 {
        owned_by_bbox_majority(&bbox, regions)
    } else {
        let refs: Vec<&Char> = frag.chars.iter().map(|&i| &chars[i]).collect();
        owned_by_chars_majority(&refs, regions)
    }
}

/// Whether a rotated fragment's page-space bbox (or non-whitespace chars when
/// degenerate) is majority-contained (`>= 60%`) inside any figure region.
fn rotated_frag_owned_by_figures(page_bbox: &BBox, orig_chars: &[&Char], regions: &[BBox]) -> bool {
    if regions.is_empty() {
        return false;
    }
    if page_bbox.area() > 0.0 {
        owned_by_bbox_majority(page_bbox, regions)
    } else {
        owned_by_chars_majority(orig_chars, regions)
    }
}

/// Minimum overlap (in points) on both axes before an active figure is treated
/// as overlapping surviving text or tables and decoupled from `reading_order`.
/// Ignores hairline/em-box touches (`<= 1.0pt`) so clean charts directly above
/// their captions stay in `reading_order`.
const FIGURE_OVERLAP_MIN_PT: f64 = 1.0;

fn boxes_overlap_interior(a: &BBox, b: &BBox, min_overlap: f64) -> bool {
    let ox = a.x1.min(b.x1) - a.x0.max(b.x0);
    let oy = a.bottom.min(b.bottom) - a.top.max(b.top);
    ox > min_overlap && oy > min_overlap
}

/// Whether `fig` is a decorative backdrop rather than a standalone figure:
/// either its clipped area covers `>= 60%` of the page area on a page with text
/// or tables, or it substantially encloses (`>= 70%`) any validated table's bbox.
fn is_backdrop_figure(
    fig: &BBox,
    page_size: Option<(f64, f64)>,
    has_page_content: bool,
    table_boxes: &[BBox],
) -> bool {
    if has_page_content {
        if let Some((pw, ph)) = page_size {
            let pa = pw * ph;
            if pa > 0.0 {
                let clipped = clip_bbox(fig, pw, ph);
                if clipped.area() >= pa * BACKDROP_PAGE_AREA_RATIO {
                    return true;
                }
            }
        }
    }
    table_boxes.iter().any(|tb| {
        let ta = tb.area();
        ta > 0.0 && intersection_area(fig, tb) >= ta * TABLE_BACKDROP_OVERLAP_RATIO
    })
}

/// Compute a rotated fragment's page-space bbox from non-whitespace chars
/// (falling back to all chars if the fragment is whitespace-only).
fn rotated_frag_page_bbox(frag: &Fragment, indices: &[usize], chars: &[Char]) -> Option<BBox> {
    let mut non_ws: Option<BBox> = None;
    let mut all: Option<BBox> = None;
    for &k in &frag.chars {
        let oc = &chars[indices[k]];
        let b = BBox::new(oc.x0, oc.top, oc.x1, oc.bottom);
        all = Some(match all {
            Some(acc) => acc.union(&b),
            None => b,
        });
        if !oc.text.is_whitespace() {
            non_ws = Some(match non_ws {
                Some(acc) => acc.union(&b),
                None => b,
            });
        }
    }
    non_ws.or(all)
}

struct RotatedGroup {
    indices: Vec<usize>,
    rot_chars: Vec<Char>,
    rot_frags: Vec<Fragment>,
    frag_bboxes: Vec<Option<BBox>>,
    rot_style: BodyStyle,
}

struct PlacedSlot {
    assembled: Assembled,
    bbox: BBox,
    run_id: Option<usize>,
}

fn horizontal_overlap(a: &BBox, b: &BBox) -> f64 {
    (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0)
}

/// Choose where to insert `fig` into `slots` (which contains all text/table
/// slots in reading order, plus any previously inserted figures).
///
/// Prefers placing a figure directly before the earliest non-figure block
/// sitting just below it with horizontal overlap (its caption or body).
/// Otherwise falls back to reading-order Y-anchor, using left-to-right `x0`
/// order for vertically overlapping side-by-side items.
fn figure_insert_index(slots: &[PlacedSlot], fig: &BBox) -> usize {
    let caption_target = slots.iter().enumerate().find_map(|(idx, slot)| {
        if matches!(slot.assembled, Assembled::Figure(_)) {
            return None;
        }
        let b = &slot.bbox;
        let gap = b.top - fig.bottom;
        let below = (-5.0..=FIGURE_CAPTION_GAP_PT).contains(&gap);
        (below && horizontal_overlap(fig, b) > 0.0).then_some(idx)
    });
    if let Some(target_idx) = caption_target {
        return target_idx;
    }

    for (idx, slot) in slots.iter().enumerate() {
        if matches!(slot.assembled, Assembled::Figure(_)) {
            continue;
        }
        let b = &slot.bbox;
        let v_overlap = fig.top < b.bottom && b.top < fig.bottom;
        if b.top > fig.top && !(v_overlap && b.x0 < fig.x0) {
            return idx;
        }
        if v_overlap && fig.x0 < b.x0 {
            return idx;
        }
    }
    slots.len()
}

type RenderedTable = (String, Option<Box<DocumentBlock>>, usize);

#[derive(Debug, Clone)]
enum Assembled {
    Text(String, Vec<DocumentBlock>, Vec<HeadingStyleMeta>),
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
        lines: Vec::new(),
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
            lines: pb.lines,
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
            Assembled::Text(s, _, _) => Emitted::Text(s),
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

#[cfg(test)]
fn page_assembled_with_geom(
    chars: &[Char],
    tables: &[DetectedTable],
    figures: &[BBox],
    geom: Option<&PageGeometry>,
    style: BodyStyle,
    plain: bool,
    include_blocks: bool,
) -> Vec<Assembled> {
    page_assembled_with_active_figures(chars, tables, figures, geom, style, plain, include_blocks).0
}

/// Compute a page's [`BodyStyle`] strictly from non-table, non-figure prose
/// fragments so small print inside tables cannot deflate `style.size`. Falls
/// back to `fallback` on table-only / sparse-prose pages so a lone title never
/// becomes its own modal body size.
fn prose_body_style(
    prose_frags: &[Fragment],
    active_upright: &[Char],
    fallback: BodyStyle,
) -> BodyStyle {
    let prose_ink: usize = prose_frags.iter().map(|f| f.ink).sum();
    if prose_ink < MIN_PROSE_BODY_INK {
        return fallback;
    }
    let prose_chars: Vec<&Char> = prose_frags
        .iter()
        .flat_map(|f| f.chars.iter().map(|&ci| &active_upright[ci]))
        .collect();
    let candidate = BodyStyle::from_page(&prose_chars, fallback.page_height);
    if candidate.size <= 0.0 {
        return fallback;
    }
    if candidate.size > fallback.size && prose_ink < 150 {
        let has_larger = prose_chars.iter().any(|c| c.size > candidate.size + 0.5);
        if !has_larger {
            return fallback;
        }
    }
    candidate
}

fn page_assembled_with_active_figures(
    chars: &[Char],
    tables: &[DetectedTable],
    figures: &[BBox],
    geom: Option<&PageGeometry>,
    style: BodyStyle,
    plain: bool,
    include_blocks: bool,
) -> (Vec<Assembled>, Vec<BBox>) {
    let tol = TextTolerance::default();

    // Separate multi-row ruled tables from isolated 1-row strips (e.g. a shaded
    // header bar above a borderless table, or a highlighted row inside a booktabs
    // table) so 1-row strips do not carve holes out of enclosing booktabs tables
    // and can be merged onto the top of the table directly below them.
    let mut multi_tables: Vec<DetectedTable> = Vec::new();
    let mut single_strips: Vec<DetectedTable> = Vec::new();
    for t in tables {
        if table_row_count(t) == 1 {
            single_strips.push(t.clone());
        } else {
            multi_tables.push(t.clone());
        }
    }

    let mut by_mid: Option<Vec<&Char>> = None;
    let mut rendered: Vec<Option<RenderedTable>> = Vec::new();
    let mut table_boxes: Vec<BBox> = Vec::new();
    let mut extra_table_items: Vec<(BBox, usize)> = Vec::new();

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
            let c = &chars[idx];
            if point_in_bbox((c.x0 + c.x1) / 2.0, (c.top + c.bottom) / 2.0, region) {
                best = Some(best.map_or(idx, |b| b.min(idx)));
            }
        }
        best
    };

    // Group rotated characters into orientation-aligned fragments FIRST so figure
    // ownership is decided per fragment/label rather than per character (never
    // chopping off the last digit of a rotated axis label).
    let mut rotated_groups: Vec<RotatedGroup> = Vec::new();
    if !rotated_indices.is_empty() {
        let mut by_angle: std::collections::BTreeMap<i32, Vec<usize>> =
            std::collections::BTreeMap::new();
        for &idx in &rotated_indices {
            let bucket = crate::geometry::angle_bucket(chars[idx].angle_deg);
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
            let frag_bboxes: Vec<Option<BBox>> = rot_frags
                .iter()
                .map(|rf| rotated_frag_page_bbox(rf, &indices, chars))
                .collect();
            rotated_groups.push(RotatedGroup {
                indices,
                rot_chars,
                rot_frags,
                frag_bboxes,
                rot_style,
            });
        }
    }

    let is_bar_chart_grid = |spanned: &crate::tables::SpannedTable| -> bool {
        let total = spanned.num_rows.saturating_mul(spanned.num_cols);
        if total < 4 || spanned.num_rows < 2 || spanned.num_cols < 2 {
            return false;
        }
        let mut nonempty = 0usize;
        let mut numeric = 0usize;
        let mut has_alpha_cell = false;
        for c in &spanned.cells {
            let t = c.text.trim();
            if t.is_empty() {
                continue;
            }
            nonempty += 1;
            let alphas = t.chars().filter(|ch| ch.is_alphabetic()).count();
            if alphas >= 2 {
                has_alpha_cell = true;
            }
            let is_num = t.chars().any(|ch| ch.is_ascii_digit())
                && t.chars().all(|ch| {
                    ch.is_ascii_digit()
                        || ch.is_whitespace()
                        || matches!(ch, '.' | ',' | '%' | '+' | '-' | '−')
                });
            if is_num {
                numeric += 1;
            }
        }
        nonempty >= 3
            && !has_alpha_cell
            && (nonempty as f64 / total as f64) < 0.45
            && (numeric as f64 / nonempty as f64) >= 0.90
    };

    // Recover unbordered header rows sitting directly above open-frame or
    // top-borderless ruled tables before caching cells and claiming regions.
    if let Some(g) = geom {
        let frag_refs: Vec<&Fragment> = frags.iter().collect();
        extend_open_frame_headers(&mut multi_tables, &frag_refs, g);
    }

    // Only real multi-row ruled (or booktabs) tables may disqualify a figure as
    // a table backdrop/shadow; empty rectangles, bar-chart grids, and 1-row
    // strips inside a chart must never drop the chart that contains them.
    // Cache `(SpannedTable, markdown)` parallel to `all_detected` so each table
    // is extracted and serialized only once unless `try_merge_header_strip`
    // mutates it.
    let mut cached_tables: Vec<Option<Option<(crate::tables::SpannedTable, String)>>> =
        Vec::with_capacity(multi_tables.len());
    let mut backdrop_table_boxes: Vec<BBox> = Vec::new();
    let mut backdrop_eligible: Vec<bool> = Vec::with_capacity(multi_tables.len());
    for t in &multi_tables {
        let sorted = by_mid.get_or_insert_with(|| sort_by_vertical_mid(active_upright));
        let spanned = extract_spanned_table(t, sorted);
        if is_bar_chart_grid(&spanned) || spanned.num_rows < 2 {
            cached_tables.push(Some(None));
            backdrop_eligible.push(false);
            continue;
        }
        let md = table_to_markdown_or_html(&spanned);
        if md.trim().is_empty() {
            cached_tables.push(Some(None));
            backdrop_eligible.push(false);
        } else {
            backdrop_table_boxes.push(t.bbox);
            cached_tables.push(Some(Some((spanned, md))));
            backdrop_eligible.push(true);
        }
    }

    // Identify backdrop figures that cover >=60% (clipped) of a text-bearing
    // page or enclose >=70% of a validated multi-row table.
    let rot_page_ink: usize = rotated_indices
        .iter()
        .filter(|&&i| !chars[i].text.is_whitespace())
        .count();
    let page_ink: usize = frags.iter().map(|f| f.ink).sum::<usize>() + rot_page_ink;
    let page_size = geom
        .filter(|g| g.width > 0.0 && g.height > 0.0)
        .map(|g| (g.width, g.height));
    let has_page_content =
        page_ink >= MIN_TEXT_CHARS_FOR_BACKDROP || !backdrop_table_boxes.is_empty();
    let mut is_backdrop: Vec<bool> = figures
        .iter()
        .map(|f| is_backdrop_figure(f, page_size, has_page_content, &backdrop_table_boxes))
        .collect();

    // Per-figure ownership: never let a vector/figure region swallow substantial
    // multi-word prose or equation commentary (e.g. a diagram or callout whose
    // bounding box overlaps body paragraphs). Short axis/tick labels inside a
    // figure remain owned by the figure. Use `extract_text` per fragment so
    // gap-inferred word spaces count even when the PDF omits literal ' ' glyphs.
    let figure_has_prose = |fig: &BBox| -> bool {
        let single = std::slice::from_ref(fig);
        let mut total_ink = 0usize;
        let mut prose_frags = 0usize;
        let mut inside: Vec<&Fragment> = Vec::new();
        for fr in &frags {
            if frag_owned_by_figures(fr, active_upright, single) {
                total_ink += fr.ink;
                inside.push(fr);
            }
        }
        if total_ink < 60 {
            return false;
        }
        for fr in inside {
            // `alpha <= fr.ink`, so fragments with fewer than 20 ink chars can
            // never reach the `alpha >= 20` multi-word prose threshold.
            if fr.ink < 20 {
                continue;
            }
            let frag_chars: Vec<Char> = fr
                .chars
                .iter()
                .map(|&ci| active_upright[ci].clone())
                .collect();
            let txt = extract_text(&frag_chars, tol);
            let alpha = txt.chars().filter(|c| c.is_alphabetic()).count();
            let spaces = txt.chars().filter(|c| c.is_whitespace()).count();
            if alpha >= 20 && spaces >= 4 && alpha * 2 >= fr.ink {
                prose_frags += 1;
                if prose_frags >= 2 || total_ink >= 120 {
                    return true;
                }
            }
        }
        false
    };
    // Filter prose-bearing regions BEFORE computing `figures_swallow_page` so a
    // bordered prose callout cannot push page-wide figure ink past 50% and leak
    // axis labels from a clean chart on the same page.
    let prose_free_indices: Vec<usize> = (0..figures.len())
        .filter(|&i| !is_backdrop[i] && !figure_has_prose(&figures[i]))
        .collect();
    let prose_free_figures: Vec<BBox> = prose_free_indices.iter().map(|&i| figures[i]).collect();

    let rot_fig_ink: usize = rotated_groups
        .iter()
        .flat_map(|g| {
            g.rot_frags
                .iter()
                .zip(&g.frag_bboxes)
                .map(move |(rf, bb)| (g, rf, bb))
        })
        .filter(|(g, rf, bb)| {
            let Some(page_bbox) = bb else {
                return false;
            };
            let orig_refs: Vec<&Char> = rf.chars.iter().map(|&k| &chars[g.indices[k]]).collect();
            rotated_frag_owned_by_figures(page_bbox, &orig_refs, &prose_free_figures)
        })
        .map(|(_, rf, _)| rf.ink)
        .sum();
    let figure_ink: usize = frags
        .iter()
        .filter(|fr| frag_owned_by_figures(fr, active_upright, &prose_free_figures))
        .map(|fr| fr.ink)
        .sum::<usize>()
        + rot_fig_ink;
    let figures_swallow_page =
        page_ink > 0 && figure_ink as f64 >= page_ink as f64 * FIGURE_TEXT_MAJORITY;
    let initial_owning_indices: Vec<usize> = if figures_swallow_page {
        Vec::new()
    } else {
        prose_free_indices
    };
    let initial_owning_figures: Vec<BBox> = if figures_swallow_page {
        Vec::new()
    } else {
        prose_free_figures
    };

    let mut pre_rendered: Vec<(String, BBox, Vec<HeadingStyleMeta>, Vec<DocumentBlock>)> =
        Vec::new();
    let mut all_detected: Vec<DetectedTable> = multi_tables;
    let mut claimed_for_detect: Vec<BBox> = all_detected.iter().map(|t| t.bbox).collect();

    // Trade-off: `find_booktabs_tables` runs on non-figure-owned fragments so
    // vector chart gridlines/axis ticks are never mistaken for booktabs tables.
    // Ruled tables sitting under table-shadow figures are already captured by
    // `find_tables` and added to `backdrop_table_boxes` before figure filtering.
    if let Some(g) = geom {
        let booktabs_frags: Vec<&Fragment> = frags
            .iter()
            .filter(|f| {
                !owned_by(f, &claimed_for_detect)
                    && !frag_owned_by_figures(f, active_upright, &initial_owning_figures)
            })
            .collect();
        for bt in find_booktabs_tables(g, &booktabs_frags, active_upright, &claimed_for_detect) {
            if table_row_count(&bt) >= 2 {
                let sorted = by_mid.get_or_insert_with(|| sort_by_vertical_mid(active_upright));
                let spanned = extract_spanned_table(&bt, sorted);
                if !is_bar_chart_grid(&spanned) && spanned.num_rows >= 2 {
                    let md = table_to_markdown_or_html(&spanned);
                    if !md.trim().is_empty() {
                        backdrop_table_boxes.push(bt.bbox);
                        cached_tables.push(Some(Some((spanned, md))));
                        backdrop_eligible.push(true);
                    } else {
                        cached_tables.push(Some(None));
                        backdrop_eligible.push(false);
                    }
                } else {
                    cached_tables.push(Some(None));
                    backdrop_eligible.push(false);
                }
            } else {
                cached_tables.push(None);
                backdrop_eligible.push(false);
            }
            claimed_for_detect.push(bt.bbox);
            all_detected.push(bt);
        }
    }

    // Absorb any 1-row highlight strip sitting inside a booktabs table.
    let mut remaining_strips: Vec<DetectedTable> = Vec::new();
    for s in single_strips {
        let inside_existing = all_detected.iter().any(|t| {
            let ix = (s.bbox.x1.min(t.bbox.x1) - s.bbox.x0.max(t.bbox.x0)).max(0.0);
            let iy = (s.bbox.bottom.min(t.bbox.bottom) - s.bbox.top.max(t.bbox.top)).max(0.0);
            s.bbox.area() > 0.0 && ix * iy >= s.bbox.area() * 0.6
        });
        if !inside_existing {
            remaining_strips.push(s);
        }
    }

    // Exclude remaining standalone strips while running borderless detection so
    // their cells don't duplicate inside borderless tables.
    let mut borderless_claimed = claimed_for_detect.clone();
    for s in &remaining_strips {
        borderless_claimed.push(s.bbox);
    }
    let unowned_frags: Vec<&Fragment> = frags
        .iter()
        .filter(|f| {
            !owned_by(f, &borderless_claimed)
                && !frag_owned_by_figures(f, active_upright, &initial_owning_figures)
        })
        .collect();
    for bt in find_borderless_tables_with_headers(&unowned_frags, active_upright, &remaining_strips)
    {
        claimed_for_detect.push(bt.bbox);
        cached_tables.push(None);
        backdrop_eligible.push(false);
        all_detected.push(bt);
    }

    // Merge detached 1-row header strips directly above matching tables,
    // invalidating the cached parse whenever a target table is mutated.
    let mut unmerged_strips: Vec<DetectedTable> = Vec::new();
    for strip in remaining_strips {
        let mut merged = false;
        for (ti, tbl) in all_detected.iter_mut().enumerate() {
            let old_bbox = tbl.bbox;
            if try_merge_header_strip(&strip, tbl) {
                cached_tables[ti] = None;
                if backdrop_eligible[ti] {
                    if let Some(pos) = backdrop_table_boxes.iter().position(|&b| b == old_bbox) {
                        backdrop_table_boxes[pos] = tbl.bbox;
                    }
                }
                merged = true;
                break;
            }
        }
        if !merged {
            unmerged_strips.push(strip);
        }
    }

    // Include remaining unmerged 1-row strips (e.g. a trailing shaded row like
    // the last row of an alternating-stripe table) as candidates for vertical
    // table-band merging, then veto any strip that still remains 1 row tall so
    // boxed captions / single-token chart boxes flow back into normal prose.
    let has_band_candidates = all_detected.len() + unmerged_strips.len() >= 2;
    if has_band_candidates {
        let pre_meta: Vec<(BBox, usize, bool)> = all_detected
            .iter()
            .zip(backdrop_eligible.iter())
            .map(|(t, &e)| (t.bbox, t.cells.len(), e))
            .collect();
        for strip in unmerged_strips {
            cached_tables.push(None);
            backdrop_eligible.push(false);
            all_detected.push(strip);
        }
        let frag_refs: Vec<&Fragment> = frags.iter().collect();
        let merged_indices = merge_vertical_table_bands(&mut all_detected, &frag_refs);
        if !merged_indices.is_empty() {
            // Allow unshaded column-aligned header rows sitting directly above
            // merged striped tables even when the top band is a filled bar
            // without a stroked top rule, while preserving sibling visibility
            // in `hdr_in_other` without cloning.
            if let Some(g) = geom {
                extend_table_headers_above_selected(
                    &mut all_detected,
                    &merged_indices,
                    &frag_refs,
                    g,
                    false,
                );
            }
            // Re-extract all tables after a band merge and preserve backdrop
            // eligibility for any surviving table that encloses an originally
            // backdrop-eligible ruled/booktabs table.
            let orig_eligible_boxes: Vec<BBox> = pre_meta
                .iter()
                .filter_map(|&(bb, _, e)| e.then_some(bb))
                .collect();
            cached_tables = vec![None; all_detected.len()];
            backdrop_eligible = all_detected
                .iter()
                .map(|t| {
                    orig_eligible_boxes.iter().any(|ob| {
                        let ix = (t.bbox.x1.min(ob.x1) - t.bbox.x0.max(ob.x0)).max(0.0);
                        let iy = (t.bbox.bottom.min(ob.bottom) - t.bbox.top.max(ob.top)).max(0.0);
                        ob.area() > 0.0 && ix * iy >= ob.area() * 0.90
                    })
                })
                .collect();
            backdrop_table_boxes = all_detected
                .iter()
                .zip(backdrop_eligible.iter())
                .filter_map(|(t, &e)| e.then_some(t.bbox))
                .collect();
        }
    }

    // Veto standalone unmerged 1-row strips (e.g. `| 23 |` chart boxes or
    // `| Diagram 5 | ... |` caption frames): semantically a Markdown/HTML table
    // requires at least 2 rows (header + 1 data row).
    if all_detected.iter().any(|t| table_row_count(t) < 2) {
        let mut kept_tables = Vec::with_capacity(all_detected.len());
        let mut kept_cache = Vec::with_capacity(cached_tables.len());
        let mut kept_eligible = Vec::with_capacity(backdrop_eligible.len());
        for ((t, c), e) in all_detected
            .into_iter()
            .zip(cached_tables)
            .zip(backdrop_eligible)
        {
            if table_row_count(&t) >= 2 {
                kept_tables.push(t);
                kept_cache.push(c);
                kept_eligible.push(e);
            }
        }
        all_detected = kept_tables;
        cached_tables = kept_cache;
        backdrop_eligible = kept_eligible;
    }

    for (ti, t) in all_detected.iter().enumerate() {
        let entry = match cached_tables[ti].take() {
            Some(cached) => cached,
            None => {
                let sorted = by_mid.get_or_insert_with(|| sort_by_vertical_mid(active_upright));
                let spanned = extract_spanned_table(t, sorted);
                if is_bar_chart_grid(&spanned) || spanned.num_rows < 2 {
                    None
                } else {
                    let md = table_to_markdown_or_html(&spanned);
                    (!md.trim().is_empty()).then_some((spanned, md))
                }
            }
        };
        let Some((spanned, md)) = entry else {
            if backdrop_eligible[ti] {
                backdrop_table_boxes.retain(|&b| b != t.bbox);
            }
            rendered.push(None);
            continue;
        };
        let idx = rendered.len();
        let content_len: usize = spanned.cells.iter().map(|c| c.text.chars().count()).sum();
        let blk = include_blocks.then(|| Box::new(make_table_block(t.bbox, md.clone(), &spanned)));
        rendered.push(Some((md, blk, content_len)));
        table_boxes.push(t.bbox);
        extra_table_items.push((t.bbox, idx));
    }
    let all_table_boxes = table_boxes;

    // Re-evaluate backdrop status against validated multi-row ruled and
    // booktabs tables (never against spurious 1-row or chart-axis borderless
    // grids).
    let final_has_content =
        page_ink >= MIN_TEXT_CHARS_FOR_BACKDROP || !backdrop_table_boxes.is_empty();
    for (i, f) in figures.iter().enumerate() {
        is_backdrop[i] = is_backdrop_figure(f, page_size, final_has_content, &backdrop_table_boxes);
    }
    let owning_figures: Vec<BBox> = initial_owning_indices
        .into_iter()
        .filter(|&i| !is_backdrop[i])
        .map(|i| figures[i])
        .collect();
    let owning_figures: &[BBox] = &owning_figures;
    let mut active_figures: Vec<usize> = (0..figures.len()).filter(|&i| !is_backdrop[i]).collect();
    active_figures.sort_by(|&a, &b| {
        figures[a]
            .top
            .total_cmp(&figures[b].top)
            .then_with(|| figures[a].x0.total_cmp(&figures[b].x0))
    });
    let active_fig_bboxes: Vec<BBox> = active_figures.iter().map(|&i| figures[i]).collect();

    // Post-table prose-only global-gutter pass so multi-column tables or chart
    // labels claimed above can never pollute prose column gutters.
    let mut prose_frags: Vec<Fragment> = frags
        .iter()
        .filter(|frag| {
            !owned_by(frag, &all_table_boxes)
                && !frag_owned_by_figures(frag, active_upright, owning_figures)
        })
        .cloned()
        .collect();
    if prose_frags.len() < frags.len() {
        prose_frags = split_at_global_gutters(prose_frags, active_upright);
    }
    let style = prose_body_style(&prose_frags, active_upright, style);

    let mut items: Vec<Item> = Vec::with_capacity(prose_frags.len() + extra_table_items.len());
    let mut surviving_boxes: Vec<BBox> =
        Vec::with_capacity(prose_frags.len() + extra_table_items.len());
    for (i, frag) in prose_frags.iter().enumerate() {
        surviving_boxes.push(BBox::new(frag.x0, frag.top, frag.x1, frag.bottom));
        items.push(Item::text(i, frag));
    }

    for group in rotated_groups {
        let mut surviving_frags: Vec<Fragment> = Vec::new();
        for (rf, bb) in group.rot_frags.into_iter().zip(group.frag_bboxes) {
            let Some(page_bbox) = bb else {
                continue;
            };
            let cx = (page_bbox.x0 + page_bbox.x1) / 2.0;
            let cy = (page_bbox.top + page_bbox.bottom) / 2.0;
            if owned_by_point(cx, cy, &all_table_boxes) {
                continue;
            }
            let orig_refs: Vec<&Char> =
                rf.chars.iter().map(|&k| &chars[group.indices[k]]).collect();
            if rotated_frag_owned_by_figures(&page_bbox, &orig_refs, owning_figures) {
                continue;
            }
            surviving_frags.push(rf);
        }
        if surviving_frags.is_empty() {
            continue;
        }
        let rot_items: Vec<Item> = surviving_frags
            .iter()
            .enumerate()
            .map(|(i, f)| Item::text(i, f))
            .collect();

        for block in reading_order(&rot_items, &surviving_frags) {
            let mut block_char_indices: Vec<usize> = Vec::new();
            for it in block {
                if let ItemKind::Text(fi) = it.kind {
                    block_char_indices.extend_from_slice(&surviving_frags[fi].chars);
                }
            }
            if block_char_indices.is_empty() {
                continue;
            }
            block_char_indices.sort_unstable();
            let block_chars: Vec<&Char> = block_char_indices
                .iter()
                .map(|&k| &group.rot_chars[k])
                .collect();
            let (pblocks, rot_hstyles) =
                lines_to_blocks_with_styles(&extract_lines(&block_chars, tol), group.rot_style);
            let mut text = String::new();
            for (i, pb) in pblocks.iter().enumerate() {
                if i > 0 {
                    let tight = matches!(pb.kind, crate::structure::ProseKind::ListItem)
                        && matches!(pblocks[i - 1].kind, crate::structure::ProseKind::ListItem);
                    text.push_str(if tight { "\n" } else { "\n\n" });
                }
                text.push_str(&pb.markdown);
            }
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut page_bbox: Option<BBox> = None;
            let mut stream_first = usize::MAX;
            for &k in &block_char_indices {
                let orig_idx = group.indices[k];
                stream_first = stream_first.min(orig_idx);
                let oc = &chars[orig_idx];
                let b = BBox::new(oc.x0, oc.top, oc.x1, oc.bottom);
                page_bbox = Some(match page_bbox {
                    Some(acc) => acc.union(&b),
                    None => b,
                });
            }
            if let Some(bbox) = page_bbox {
                let doc_blocks = if include_blocks {
                    let mut dbs = prose_to_document_blocks(pblocks);
                    for db in &mut dbs {
                        db.bbox = [bbox.x0, bbox.top, bbox.x1, bbox.bottom];
                    }
                    dbs
                } else {
                    Vec::new()
                };
                let pr_idx = pre_rendered.len();
                pre_rendered.push((trimmed.to_string(), bbox, rot_hstyles, doc_blocks));
                surviving_boxes.push(bbox);
                items.push(Item::opaque(
                    ItemKind::PreRendered(pr_idx),
                    bbox,
                    Some(stream_first),
                ));
            }
        }
    }

    for (bbox, idx) in extra_table_items {
        surviving_boxes.push(bbox);
        items.push(Item::opaque(ItemKind::Table(idx), bbox, stream_in(&bbox)));
    }

    // Keep clean non-overlapping active figures inside `reading_order` so
    // side-by-side figure+caption pairs and stacked chart+caption bands stay
    // properly separated. Decouple only overlapping active figures (e.g.
    // brochure/sidebar graphics intersecting surviving text or tables) and
    // re-insert them afterwards so `-w 4` and `--plain` stay identical.
    let mut decoupled_figures: Vec<usize> = Vec::new();
    for &fig_idx in &active_figures {
        let f = figures[fig_idx];
        let overlaps = surviving_boxes
            .iter()
            .any(|b| boxes_overlap_interior(&f, b, FIGURE_OVERLAP_MIN_PT));
        if overlaps {
            decoupled_figures.push(fig_idx);
        } else {
            items.push(Item::opaque(ItemKind::Figure(fig_idx), f, stream_in(&f)));
        }
    }
    if items.is_empty() && (plain || decoupled_figures.is_empty()) {
        return (Vec::new(), active_fig_bboxes);
    }

    // Prose renders one run at a time. Both `-w 4` and `--plain` flush runs at
    // non-overlapping `ItemKind::Figure` boundaries identically (only omitting
    // the emitted placeholder in `--plain`), ensuring exact layout parity.
    let split_for_figures = !plain && !decoupled_figures.is_empty();
    let mut slots: Vec<PlacedSlot> = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    let mut next_run_id = 0usize;
    let flush = |run: &mut Vec<usize>, slots: &mut Vec<PlacedSlot>, next_run_id: &mut usize| {
        if run.is_empty() {
            return;
        }
        run.sort_unstable();
        let region_chars: Vec<&Char> = run.iter().map(|&i| &active_upright[i]).collect();
        run.clear();
        let run_bbox = region_chars
            .iter()
            .filter(|c| !c.text.is_whitespace())
            .map(|c| BBox::new(c.x0, c.top, c.x1, c.bottom))
            .reduce(|a, b| a.union(&b));
        let lines = extract_lines(&region_chars, tol);
        let (pblocks, hstyles) = lines_to_blocks_with_styles(&lines, style);
        if pblocks.is_empty() {
            return;
        }
        let run_id = *next_run_id;
        *next_run_id += 1;

        if split_for_figures && pblocks.len() > 1 {
            // Group consecutive list items so tight list newline joining is
            // preserved verbatim when no figure sits between them.
            let mut i = 0;
            let mut h_cursor = 0usize;
            while i < pblocks.len() {
                let is_list = matches!(pblocks[i].kind, crate::structure::ProseKind::ListItem);
                let mut end = i + 1;
                if is_list {
                    while end < pblocks.len()
                        && matches!(pblocks[end].kind, crate::structure::ProseKind::ListItem)
                    {
                        end += 1;
                    }
                }
                let slice = &pblocks[i..end];
                let h_count = slice
                    .iter()
                    .filter(|pb| matches!(pb.kind, crate::structure::ProseKind::Heading))
                    .count();
                let grp_hstyles = hstyles[h_cursor..h_cursor + h_count].to_vec();
                h_cursor += h_count;
                let grp_bbox = slice
                    .iter()
                    .map(|pb| pb.bbox)
                    .reduce(|a, b| a.union(&b))
                    .unwrap_or(slice[0].bbox);
                let grp_md = slice
                    .iter()
                    .map(|pb| pb.markdown.as_str())
                    .collect::<Vec<_>>()
                    .join(if is_list { "\n" } else { "\n\n" });
                let doc_blks = if include_blocks {
                    prose_to_document_blocks(slice.to_vec())
                } else {
                    Vec::new()
                };
                slots.push(PlacedSlot {
                    assembled: Assembled::Text(grp_md, doc_blks, grp_hstyles),
                    bbox: grp_bbox,
                    run_id: Some(run_id),
                });
                i = end;
            }
            return;
        }

        let mut text = String::new();
        for (i, pb) in pblocks.iter().enumerate() {
            if i > 0 {
                let tight = matches!(pb.kind, crate::structure::ProseKind::ListItem)
                    && matches!(pblocks[i - 1].kind, crate::structure::ProseKind::ListItem);
                text.push_str(if tight { "\n" } else { "\n\n" });
            }
            text.push_str(&pb.markdown);
        }
        let blocks = if include_blocks {
            prose_to_document_blocks(pblocks)
        } else {
            Vec::new()
        };
        slots.push(PlacedSlot {
            assembled: Assembled::Text(text, blocks, hstyles),
            bbox: run_bbox.unwrap_or_else(|| BBox::new(0.0, 0.0, 0.0, 0.0)),
            run_id: Some(run_id),
        });
    };

    for block in reading_order(&items, &prose_frags) {
        for item in block {
            match item.kind {
                // Char indices, not the fragment's own geometry: word splitting
                // and de-hyphenation are `extract_lines`' business, and it needs
                // the chars.
                ItemKind::Text(i) => run.extend_from_slice(&prose_frags[i].chars),
                ItemKind::PreRendered(i) => {
                    flush(&mut run, &mut slots, &mut next_run_id);
                    let (ref text, bbox, ref rot_hstyles, ref blocks) = pre_rendered[i];
                    slots.push(PlacedSlot {
                        assembled: Assembled::Text(
                            text.clone(),
                            blocks.clone(),
                            rot_hstyles.clone(),
                        ),
                        bbox,
                        run_id: None,
                    });
                }
                ItemKind::Table(i) => {
                    flush(&mut run, &mut slots, &mut next_run_id);
                    if let Some((md, blk, content_len)) = rendered[i].clone() {
                        let tb = blk.as_ref().map_or(item.bbox, |b| {
                            BBox::new(b.bbox[0], b.bbox[1], b.bbox[2], b.bbox[3])
                        });
                        slots.push(PlacedSlot {
                            assembled: Assembled::Table(md, blk, content_len),
                            bbox: tb,
                            run_id: None,
                        });
                    }
                }
                ItemKind::Figure(i) => {
                    flush(&mut run, &mut slots, &mut next_run_id);
                    if !plain {
                        slots.push(PlacedSlot {
                            assembled: Assembled::Figure(i),
                            bbox: figures[i],
                            run_id: None,
                        });
                    }
                }
            }
        }
        flush(&mut run, &mut slots, &mut next_run_id);
    }

    if split_for_figures {
        for fig_idx in decoupled_figures {
            let f = figures[fig_idx];
            let pos = figure_insert_index(&slots, &f);
            slots.insert(
                pos,
                PlacedSlot {
                    assembled: Assembled::Figure(fig_idx),
                    bbox: f,
                    run_id: None,
                },
            );
        }

        // Re-coalesce adjacent text entries that originated from the same
        // reading_order flush run when no figure landed between them.
        let mut coalesced: Vec<PlacedSlot> = Vec::with_capacity(slots.len());
        for slot in slots {
            let merge = match (coalesced.last_mut(), &slot.assembled) {
                (Some(prev), Assembled::Text(_, _, _)) => {
                    prev.run_id.is_some() && prev.run_id == slot.run_id
                }
                _ => false,
            };
            if merge {
                let prev = coalesced.last_mut().expect("checked above");
                if let (Assembled::Text(pmd, pblks, phs), Assembled::Text(cmd, cblks, chs)) =
                    (&mut prev.assembled, slot.assembled)
                {
                    pmd.push_str("\n\n");
                    pmd.push_str(&cmd);
                    pblks.extend(cblks);
                    phs.extend(chs);
                }
                prev.bbox = prev.bbox.union(&slot.bbox);
            } else {
                coalesced.push(slot);
            }
        }
        return (
            coalesced.into_iter().map(|s| s.assembled).collect(),
            active_fig_bboxes,
        );
    }

    (
        slots.into_iter().map(|s| s.assembled).collect(),
        active_fig_bboxes,
    )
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

    let (assembled, active_fig_bboxes) = page_assembled_with_active_figures(
        &chars,
        &tables,
        &figures,
        Some(&geom),
        style,
        plain,
        opts.include_blocks,
    );
    let num_figures = active_fig_bboxes.len();

    // Pre-render the full page once at DPI, so each figure is a crop of it
    // (matches pdfplumber's render-then-crop). Lazily rendered on first figure.
    let mut page_bitmap: Option<DynamicImage> = None;
    let requested_scale = opts.resolution as f32 / crate::pdf::PDF_POINTS_PER_INCH as f32;
    let scale = effective_render_scale(page_width, page_height, requested_scale);

    let mut elements: Vec<String> = Vec::new();
    let mut doc_blocks: Vec<DocumentBlock> = Vec::new();
    let mut heading_styles: Vec<HeadingStyleMeta> = Vec::new();
    // Built on the first table the walk reaches; a page with no table never pays.
    let mut img_counter = 1usize;
    let mut image_count = 0usize;
    let mut local_text_len = 0usize;
    let mut pending: Vec<PendingSummary> = Vec::new();

    for element in assembled {
        match element {
            Assembled::Text(text, mut sub_blocks, sub_hstyles) => {
                local_text_len += text.chars().count();
                elements.push(text);
                heading_styles.extend(sub_hstyles);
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
                            lines: Vec::new(),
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
                            figure_clip(&active_fig_bboxes, page_width, page_height, scale)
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
                                lines: Vec::new(),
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
        heading_styles,
        page_width,
        page_height,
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
