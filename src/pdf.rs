//! PDFium-backed page primitives, exposed in pdfplumber's top-down coordinate
//! space so the ported algorithms in `geometry`/`tables`/`page` can treat them
//! exactly like pdfplumber's `page.images`, `.lines`, `.rects`, `.curves` and
//! `page.crop(bbox).extract_text()`.
//!
//! PDFium's native coordinate origin is bottom-left; pdfplumber's is top-left.
//! Every box returned here is already converted to top-down via
//! `top = page_height - pdfium_top`.
//!
//! Path classification mirrors pdfminer.six's `paint_path`: a path's operator
//! sequence ("shape") decides line vs rect vs curve. `ml`/`mlh` -> line,
//! `mlllh`/`mllll` with square coordinates -> rect, anything else -> curve.

use crate::geometry::{BBox, VectorKind};
use pdfium_render::prelude::*;

/// Points-per-inch of the PDF user space; DPI resolution scales relative to this.
pub const PDF_POINTS_PER_INCH: f64 = 72.0;

/// A raster image placed on the page (pdfplumber `page.images` entry).
#[derive(Debug, Clone)]
pub struct RasterImage {
    /// Where the image is drawn, top-down.
    pub bbox: BBox,
}

/// Paint style recorded from a PDF path object so downstream table detection
/// can distinguish real borders from invisible clips, page backgrounds, and
/// redundant same-color line-highlight fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathStyle {
    /// Whether the path's outline is stroked.
    pub stroked: bool,
    /// Whether the path's interior is filled (`fill_mode != None`).
    pub filled: bool,
    /// Fill color as `[r, g, b, a]` when filled and queryable.
    pub fill_rgba: Option<[u8; 4]>,
    /// Stroke color as `[r, g, b, a]` when stroked and queryable.
    pub stroke_rgba: Option<[u8; 4]>,
}

impl Default for PathStyle {
    fn default() -> Self {
        Self {
            stroked: true,
            filled: false,
            fill_rgba: None,
            stroke_rgba: None,
        }
    }
}

impl PathStyle {
    /// True when neither stroke nor fill paints any opaque/translucent ink.
    pub fn is_invisible(&self) -> bool {
        let stroke_vis = self.stroked && !self.stroke_rgba.is_some_and(|c| c[3] == 0);
        let fill_vis = self.filled && !self.fill_rgba.is_some_and(|c| c[3] == 0);
        !stroke_vis && !fill_vis
    }

    /// True when the path paints a visible fill with no visible stroke.
    pub fn is_filled_only(&self) -> bool {
        let stroke_vis = self.stroked && !self.stroke_rgba.is_some_and(|c| c[3] == 0);
        let fill_vis = self.filled && !self.fill_rgba.is_some_and(|c| c[3] == 0);
        fill_vis && !stroke_vis
    }

    /// True when the fill is solid near-white (alpha > 0, RGB >= 252).
    pub fn is_white_fill(&self) -> bool {
        self.fill_rgba
            .is_some_and(|c| c[3] > 0 && c[0] >= 252 && c[1] >= 252 && c[2] >= 252)
    }

    /// True when the fill is completely opaque and queryable.
    pub fn opaque_fill_rgba(&self) -> Option<[u8; 4]> {
        self.fill_rgba.filter(|c| c[3] == 255)
    }
}

/// A classified vector element (pdfplumber `page.lines`/`.rects`/`.curves`).
#[derive(Debug, Clone)]
pub struct VectorItem {
    /// Extent of the path.
    pub bbox: BBox,
    /// How it was classified.
    pub kind: VectorKind,
    /// The subpath's vertices, in page space — **curves only**, empty otherwise.
    ///
    /// A curve's bbox is not enough to recover the rules it draws: pdfplumber
    /// derives a curve's edges from consecutive *point pairs*
    /// (`utils.curve_to_edges`), and a table drawn as one polyline has every rule
    /// inside a single bbox. Kept only for curves because lines and rects need no
    /// more than their bbox, and a 16k-page document holds tens of thousands of
    /// these.
    pub pts: Vec<(f64, f64)>,
    /// Stroke/fill metadata from PDFium (defaults to stroked-only in unit tests).
    pub style: PathStyle,
}

/// Everything extracted from a single page's object tree, in top-down coords.
pub struct PageGeometry {
    /// Page width in points.
    pub width: f64,
    /// Page height in points.
    pub height: f64,
    /// Raster images placed on the page, including those inside Form XObjects.
    pub images: Vec<RasterImage>,
    /// Two-vertex paths.
    pub lines: Vec<VectorItem>,
    /// Closed axis-aligned rectangles.
    pub rects: Vec<VectorItem>,
    /// Every other path.
    pub curves: Vec<VectorItem>,
}

impl PageGeometry {
    /// All vector items (lines + rects + curves), matching the iteration order
    /// pdf_parser.py uses: curves, then lines, then rects.
    pub fn vector_items(&self) -> impl Iterator<Item = &VectorItem> {
        self.curves.iter().chain(&self.lines).chain(&self.rects)
    }
}

/// One classified subpath: what it is, where it is, and — for curves only — the
/// vertices [`VectorItem::pts`] carries onward.
pub struct ClassifiedPath {
    /// What the subpath is.
    pub kind: VectorKind,
    /// Its extent.
    pub bbox: BBox,
    /// Its vertices, for curves only; see [`VectorItem::pts`].
    pub pts: Vec<(f64, f64)>,
}

/// Classify a path object into pdfplumber-equivalent line/rect/curve items,
/// returning one `VectorItem` per subpath (a path with multiple `m` operators
/// yields several).
///
/// `shape` is the operator string built by the caller: `m` (move), `l` (line),
/// `c` (bézier), and a trailing `h` immediately after the op it closes.
///
/// pdfminer.six matches the exact operator strings `ml`/`mlh` (line) and
/// `mlllh`/`mllll` (rectangle candidate). PDFium's segment reporting differs —
/// it emits a rectangle as `m l l l l(close)` (an explicit 4th line back to the
/// origin plus a close flag) rather than pdfminer's `mlllh`. So we classify
/// **geometrically** (representation-independent), which matches pdfplumber's
/// intent: 2 vertices -> line; a closed 4-corner axis-aligned loop -> rect;
/// anything else (including béziers and multi-segment polylines) -> curve.
/// Bbox conventions match pdfminer (rect uses opposite corners; line/curve use
/// the min/max of all points — identical for a true rectangle).
pub fn classify_path(shape: &str, pts: &[(f64, f64)]) -> Vec<ClassifiedPath> {
    let mut out = Vec::new();
    if !shape.starts_with('m') {
        return out;
    }

    // Split into subpaths at each 'm'. Track (op, has_bezier, vertices) so each
    // subpath can be classified independently. 'h' carries no vertex.
    let ops: Vec<char> = shape.chars().collect();
    let mut pt_idx = 0usize;
    let mut subpaths: Vec<Subpath> = Vec::new();
    let mut cur = Subpath::default();

    for &op in &ops {
        match op {
            'm' => {
                if !cur.verts.is_empty() {
                    subpaths.push(std::mem::take(&mut cur));
                }
                if pt_idx < pts.len() {
                    cur.verts.push(pts[pt_idx]);
                }
                pt_idx += 1;
            }
            'l' => {
                if pt_idx < pts.len() {
                    cur.verts.push(pts[pt_idx]);
                }
                pt_idx += 1;
            }
            'c' => {
                cur.has_bezier = true;
                if pt_idx < pts.len() {
                    cur.verts.push(pts[pt_idx]);
                }
                pt_idx += 1;
            }
            'h' => {
                cur.closed = true;
            }
            _ => {
                pt_idx += 1;
            }
        }
    }
    if !cur.verts.is_empty() {
        subpaths.push(cur);
    }

    for sp in subpaths {
        if let Some(item) = classify_subpath(&sp) {
            out.push(item);
        }
    }
    out
}

#[derive(Default)]
struct Subpath {
    verts: Vec<(f64, f64)>,
    has_bezier: bool,
    closed: bool,
}

fn bbox_of(pts: &[(f64, f64)]) -> BBox {
    let x0 = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let x1 = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let top = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let bottom = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    BBox::new(x0, top, x1, bottom)
}

/// True if four corners (in order) trace an axis-aligned rectangle: each
/// consecutive edge is either purely horizontal or purely vertical, alternating.
/// Matches pdfminer's `has_square_coordinates` test.
fn is_axis_aligned_rect(c: &[(f64, f64)]) -> bool {
    if c.len() != 4 {
        return false;
    }
    let (x0, y0) = c[0];
    let (x1, y1) = c[1];
    let (x2, y2) = c[2];
    let (x3, y3) = c[3];
    (x0 == x1 && y1 == y2 && x2 == x3 && y3 == y0) || (y0 == y1 && x1 == x2 && y2 == y3 && x3 == x0)
}

fn classify_subpath(sp: &Subpath) -> Option<ClassifiedPath> {
    if sp.verts.is_empty() {
        return None;
    }

    // Drop a trailing vertex that duplicates the start (explicit close-to-origin),
    // so PDFium's `m l l l l(->origin)` collapses to 4 distinct corners.
    let mut verts: Vec<(f64, f64)> = sp.verts.clone();
    if let [first, .., last] = verts[..] {
        if (first.0 - last.0).abs() < f64::EPSILON && (first.1 - last.1).abs() < f64::EPSILON {
            verts.pop();
        }
    }

    if sp.has_bezier {
        // Points are kept for Bezier subpaths too. Withholding them looked like the
        // obvious guard against a chart's outline fabricating a table grid, and
        // measurement said otherwise: it moved TEDS, table_tests and multi-column
        // reading order by exactly nothing, and cost 1.1 points of long_tiny_text.
        // Whatever the reading-order cost of curve edges is, it is not this.
        return Some(ClassifiedPath {
            kind: VectorKind::Curve,
            bbox: bbox_of(&sp.verts),
            pts: sp.verts.clone(),
        });
    }

    match verts.len() {
        0 | 1 => None,
        2 => Some(ClassifiedPath {
            kind: VectorKind::Line,
            bbox: bbox_of(&verts),
            pts: Vec::new(),
        }),
        4 if is_axis_aligned_rect(&verts) => {
            // pdfminer rect bbox = opposite corners (verts[0], verts[2]).
            let (x0, y0) = verts[0];
            let (x2, y2) = verts[2];
            Some(ClassifiedPath {
                kind: VectorKind::Rect,
                bbox: BBox::new(x0.min(x2), y0.min(y2), x0.max(x2), y0.max(y2)),
                pts: Vec::new(),
            })
        }
        _ => Some(ClassifiedPath {
            kind: VectorKind::Curve,
            bbox: bbox_of(&sp.verts),
            pts: sp.verts.clone(),
        }),
    }
}

/// Extract page geometry (images + classified vectors) in top-down coordinates.
pub fn extract_page_geometry(page: &PdfPage) -> PageGeometry {
    let width = page.width().value as f64;
    let height = page.height().value as f64;

    let mut acc = GeomAcc::default();
    // Recurse the whole object tree, flattening Form XObjects (which pdfminer
    // flattens too). Charts/forest-plots are frequently drawn entirely inside a
    // Form XObject; without recursion their lines/curves are invisible and the
    // figure is lost. A child's page-space coordinates are the parent form's
    // matrix composed over the child's own matrix.
    walk_objects(page.objects().iter(), Ctm::default(), height, &mut acc, 0);

    PageGeometry {
        width,
        height,
        images: acc.images,
        lines: acc.lines,
        rects: acc.rects,
        curves: acc.curves,
    }
}

#[derive(Default)]
struct GeomAcc {
    images: Vec<RasterImage>,
    lines: Vec<VectorItem>,
    rects: Vec<VectorItem>,
    curves: Vec<VectorItem>,
}

/// The accumulated transform from all enclosing Form XObjects, in **both**
/// composition orders.
///
/// Two orders because the two pdfium-render APIs this module uses disagree about
/// what `PdfMatrix::multiply` means, and each was verified against a different
/// oracle:
///
/// - `fwd` (`parent.multiply(own)`) is what `path.segments().transform(m)` wants.
///   Validated by the figure count on the clinical-study-report page that hides
///   838 children in one form: 273/273 against pdfplumber.
/// - `rev` (`own.multiply(parent)`) is what `PdfMatrix::apply_to_points` wants,
///   i.e. "apply `own` first, then the enclosing forms". Validated on
///   "arxiv_2010.11929_vit.pdf" p21, where it reproduces pdfplumber's
///   `page.images` to 0.02pt while `fwd` returns coordinates thousands of points
///   off the page.
///
/// Getting this backwards is not a subtle error: the boxes land outside the page,
/// survive the 15pt size filter, and then clamp to 1pt slivers at crop time.
#[derive(Clone, Copy, Default)]
struct Ctm {
    fwd: Option<PdfMatrix>,
    rev: Option<PdfMatrix>,
}

impl Ctm {
    /// Compose `own` into both accumulations.
    fn compose(&self, own: Option<PdfMatrix>) -> Ctm {
        Ctm {
            fwd: match (self.fwd, own) {
                (Some(p), Some(o)) => Some(p.multiply(o)),
                (Some(p), None) => Some(p),
                (None, o) => o,
            },
            rev: match (self.rev, own) {
                (Some(p), Some(o)) => Some(o.multiply(p)),
                (Some(p), None) => Some(p),
                (None, o) => o,
            },
        }
    }
}

/// Maximum Form XObject nesting depth before stopping recursion to guard
/// against stack overflow on crafted or cyclic PDFs.
const MAX_FORM_DEPTH: usize = 32;

/// Recursively walk a page-objects iterator, flattening Form XObjects.
/// `parent` is the accumulated transform from all enclosing forms (empty at the
/// page root); it is composed with each object's own matrix. See [`Ctm`].
fn walk_objects<'a>(
    iter: impl Iterator<Item = PdfPageObject<'a>>,
    parent: Ctm,
    height: f64,
    acc: &mut GeomAcc,
    depth: usize,
) {
    let at_root = parent.fwd.is_none() && parent.rev.is_none();
    for obj in iter {
        let own = obj.matrix().ok();
        let ctm = parent.compose(own);
        let effective = ctm.fwd;

        match obj.object_type() {
            PdfPageObjectType::Image => {
                // At the page root, `bounds()` is already page space, and it is the
                // battle-tested path, so it stays.
                //
                // Inside a Form XObject it is NOT: `bounds()` is form-local, which
                // is why this used to record nothing at all for a nested image.
                // That silently dropped every image drawn inside a form wrapper --
                // no figure, no crop, no summary -- and left `is_scanned_candidate`
                // undercounting visuals, so a scanned page inside a form was never
                // routed to OCR. A PDF image is drawn into the unit square, so
                // transforming that square by the composed matrix gives page space,
                // the same composition the `Path` arm below already does.
                let bbox = if at_root {
                    obj.bounds().ok().map(|b| pdfium_bounds_to_bbox(&b, height))
                } else {
                    // Nested with no matrix anywhere: nothing to place it with.
                    ctm.rev.map(|m| unit_square_to_bbox(&m, height))
                };
                if let Some(bbox) = bbox {
                    acc.images.push(RasterImage { bbox });
                }
            }
            PdfPageObjectType::Path => {
                if let Some(path) = obj.as_path_object() {
                    let stroked = path.is_stroked().unwrap_or(true);
                    let filled = path.fill_mode().is_ok_and(|m| m != PdfPathFillMode::None);
                    let fill_rgba = filled
                        .then(|| {
                            obj.fill_color()
                                .ok()
                                .map(|c| [c.red(), c.green(), c.blue(), c.alpha()])
                        })
                        .flatten();
                    let stroke_rgba = stroked
                        .then(|| {
                            obj.stroke_color()
                                .ok()
                                .map(|c| [c.red(), c.green(), c.blue(), c.alpha()])
                        })
                        .flatten();
                    let style = PathStyle {
                        stroked,
                        filled,
                        fill_rgba,
                        stroke_rgba,
                    };
                    let mut shape = String::new();
                    let mut pts: Vec<(f64, f64)> = Vec::new();
                    // Transform segment points to page space via the effective
                    // matrix (pdfminer's apply_matrix_pt with the composed CTM).
                    let segments = match effective {
                        Some(m) => path.segments().transform(m),
                        None => path.segments(),
                    };
                    for seg in segments.iter() {
                        let c = match seg.segment_type() {
                            PdfPathSegmentType::MoveTo => 'm',
                            PdfPathSegmentType::LineTo => 'l',
                            PdfPathSegmentType::BezierTo => 'c',
                            PdfPathSegmentType::Unknown => '?',
                        };
                        shape.push(c);
                        pts.push((seg.x().value as f64, height - seg.y().value as f64));
                        if seg.is_close() {
                            shape.push('h');
                        }
                    }
                    for c in classify_path(&shape, &pts) {
                        let kind = c.kind;
                        let item = VectorItem {
                            bbox: c.bbox,
                            kind,
                            pts: c.pts,
                            style,
                        };
                        match kind {
                            VectorKind::Line => acc.lines.push(item),
                            VectorKind::Rect => acc.rects.push(item),
                            VectorKind::Curve => acc.curves.push(item),
                        }
                    }
                }
            }
            PdfPageObjectType::XObjectForm => {
                if depth >= MAX_FORM_DEPTH {
                    eprintln!(
                        "[!] Form XObject nesting exceeded limit ({MAX_FORM_DEPTH}); skipping deeper subtree"
                    );
                    continue;
                }
                if let Some(form) = obj.as_x_object_form_object() {
                    walk_objects(form.iter(), ctm, height, acc, depth + 1);
                }
            }
            _ => {}
        }
    }
}

/// Page-space box of the PDF unit square under `m`, in top-down coordinates.
///
/// A PDF image XObject is painted into `[0,1] x [0,1]`, so its placement is
/// entirely carried by the CTM. All four corners are transformed, not just two,
/// because a rotated or flipped matrix maps the square to a quadrilateral whose
/// extent the diagonal alone would understate.
fn unit_square_to_bbox(m: &PdfMatrix, page_height: f64) -> BBox {
    let corners = [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|(x, y)| {
        let (px, py) = m.apply_to_points(PdfPoints::new(x), PdfPoints::new(y));
        (px.value as f64, py.value as f64)
    });
    let xs = corners.map(|c| c.0);
    let ys = corners.map(|c| c.1);
    let x0 = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let x1 = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let pdfium_bottom = ys.iter().copied().fold(f64::INFINITY, f64::min);
    let pdfium_top = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    // Same bottom-up -> top-down flip as `pdfium_bounds_to_bbox`.
    BBox::new(
        x0,
        page_height - pdfium_top,
        x1,
        page_height - pdfium_bottom,
    )
}

/// Convert a PDFium (bottom-up) bounds rect to a pdfplumber (top-down) BBox.
pub fn pdfium_bounds_to_bbox(b: &PdfQuadPoints, page_height: f64) -> BBox {
    let left = b.left().value as f64;
    let right = b.right().value as f64;
    let pdfium_top = b.top().value as f64;
    let pdfium_bottom = b.bottom().value as f64;
    BBox::new(
        left,
        page_height - pdfium_top,
        right,
        page_height - pdfium_bottom,
    )
}

/// Extract all chars on the page in top-down coordinates, for the ported
/// Margin (in PDF points) outside `[0, page_width] x [0, page_height]` within
/// which a glyph box is still considered visible on the page.
const PAGE_CLIP_TOLERANCE_PT: f64 = 2.0;

/// True when a font descriptor name clearly denotes a bold/heavy face. Used as
/// a fallback when PDFium reports weight `0` (subset fonts without `/FontWeight`)
/// or borderline `500..600` (e.g. TeX `CMBX12` reports `545`).
fn font_name_indicates_bold(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("bold")
        || lower.contains("black")
        || lower.contains("heavy")
        || lower.contains("demi")
        || lower.contains("semibold")
        || lower.contains("extrabold")
        || lower.contains("ultrabold")
        || lower.contains("cmbx")
        || lower.contains("cmb10")
        || lower.ends_with("-bd")
        || lower.ends_with("_bd")
        || lower.ends_with("+bd")
}

/// Extract character boxes from a `PdfPageText` in pdfplumber's top-down
/// coordinate space (without horizontal page clipping).
pub fn extract_chars(text: &PdfPageText, page_height: f64) -> Vec<crate::text::Char> {
    extract_chars_clipped(text, f64::INFINITY, page_height)
}

/// Extract character boxes from a `PdfPageText` in pdfplumber's top-down
/// coordinate space, discarding glyphs whose boxes lie wholly outside the
/// visible page `[0, page_width] x [0, page_height]` (plus a small tolerance).
///
/// Cropped/2-up PDFs (e.g. IntechOpen book chapters) often embed neighboring
/// pages' text objects outside the visible page bounds; without clipping,
/// PDFium returns all of that off-page text as duplicates/foreign prose.
pub fn extract_chars_clipped(
    text: &PdfPageText,
    page_width: f64,
    page_height: f64,
) -> Vec<crate::text::Char> {
    let vbox = if page_width.is_finite()
        && page_width > 0.0
        && page_height.is_finite()
        && page_height > 0.0
    {
        Some((0.0, 0.0, page_width, page_height))
    } else {
        None
    };
    extract_chars_in_box(text, page_height, vbox)
}

/// Return whether an upright glyph's vertical bounds are corrupt and should be
/// normalized around its true baseline (either wildly inflated by bad
/// `/Ascent`/`/Descent` descriptors, or collapsed on a non-whitespace glyph).
fn needs_vbounds_normalization(top: f64, bottom: f64, size: f64, is_whitespace: bool) -> bool {
    if !crate::text::usable_size(size) {
        return false;
    }
    let height = bottom - top;
    height > 1.8 * size || (!is_whitespace && height < 0.5 * size)
}

/// Normalize an upright glyph's vertical bounds around its true baseline when
/// PDFium's `loose_bounds()` is corrupt — either wildly inflated by bad
/// `/Ascent`/`/Descent` descriptors (causing adjacent lines to collide) or
/// collapsed to a tiny dot/glyph height (causing dot leaders or broken glyphs
/// to fall onto a separate `top`-cluster below their baseline).
fn normalize_upright_vbounds(
    top: f64,
    bottom: f64,
    size: f64,
    is_whitespace: bool,
    baseline_y: Option<f64>,
) -> (f64, f64) {
    if !needs_vbounds_normalization(top, bottom, size, is_whitespace) {
        return (top, bottom);
    }
    let Some(by) = baseline_y.filter(|v| v.is_finite()) else {
        return (top, bottom);
    };
    let (y0, y1) = (top.min(bottom), top.max(bottom));
    if by < y0 - size || by > y1 + size {
        return (top, bottom);
    }
    let new_top = by - 0.85 * size;
    let new_bottom = by + 0.25 * size;
    if new_top.is_finite() && new_bottom.is_finite() && new_top <= new_bottom {
        (new_top, new_bottom)
    } else {
        (top, bottom)
    }
}

/// Extract character boxes clipping against an explicit PDFium bottom-up
/// `visible_box = (left, bottom, right, top)` (e.g. the page's `CropBox`).
/// Handles PDFs whose `CropBox` has a non-zero origin without falsely clipping
/// visible glyphs or misaligning them against `page.objects()`.
pub fn extract_chars_in_box(
    text: &PdfPageText,
    page_height: f64,
    visible_box: Option<(f64, f64, f64, f64)>,
) -> Vec<crate::text::Char> {
    let mut chars = Vec::new();
    let mut pending_word_start = false;
    for ch in text.chars().iter() {
        // Skip PDFium-generated characters (inserted \r\n line breaks and other
        // synthetic glyphs). pdfplumber's `page.chars` excludes these — they have
        // no real glyph bbox and would otherwise spawn spurious blank lines.
        if ch.is_generated().unwrap_or(false) {
            // PDFium inserts zero-width spaces at word breaks its own extractor
            // detected. Keep skipping the char itself (no real glyph box) but
            // carry the break forward to the next real char.
            if ch.unicode_char() == Some(' ') {
                pending_word_start = true;
            }
            continue;
        }
        let Some(glyph) = ch.unicode_char() else {
            continue;
        };
        // Also skip standalone whitespace control chars that survive as glyphs.
        if glyph == '\r' || glyph == '\n' {
            continue;
        }
        // PDFium reports a *line-break* hyphen (a word split across two lines)
        // as U+0002 rather than '-', so it would otherwise land in the output as
        // a raw control byte -- 203 of the 230 control chars measured across the
        // EXTERNAL corpus are exactly this. `is_hyphen()` identifies them
        // precisely (verified: every U+0002 hyphen is flagged, and no real '-'
        // glyph is). Substitute the visible glyph and remember that this one was
        // a line-break hyphen, so `extract_text` can rejoin "investi-\ngate".
        let line_break_hyphen = ch.is_hyphen().unwrap_or(false);
        let glyph = if line_break_hyphen { '-' } else { glyph };
        // Whatever control chars remain are unrecoverable: PDFium could not map
        // the glyph and neither can we. The two sources observed in this corpus
        // are a subset symbol font whose CFF charset uses private glyph names
        // ("C21") and whose ToUnicode CMap does not cover the charcode -- so the
        // real character (a "≥") is genuinely absent from the file's own
        // metadata; pdfplumber likewise yields "(cid:2)" there. Emitting the raw
        // byte is strictly worse than dropping it: it corrupts the Markdown and
        // could collide with the \x00SUMMARY_..\x00 placeholder tokens that
        // `page.rs` builds. Tab is kept -- it is real whitespace, and
        // `extract_text` already treats it as a word separator.
        if glyph.is_control() && glyph != '\t' {
            continue;
        }
        let Ok(bounds) = ch.loose_bounds() else {
            continue;
        };
        let left = bounds.left().value as f64;
        let right = bounds.right().value as f64;
        let pdfium_top = bounds.top().value as f64;
        let pdfium_bottom = bounds.bottom().value as f64;
        // A glyph whose box is not finite has no position, so nothing downstream
        // can place it: it would poison the `top`/`x0` clustering it lands in, and
        // the coverage projections in `text::split_at_global_gutters` and
        // `layout::plan_x_cut` size an array from the min/max of these values.
        // Rejecting it here is the one place that keeps every consumer honest.
        if ![left, right, pdfium_top, pdfium_bottom]
            .iter()
            .all(|v| v.is_finite())
        {
            continue;
        }
        let top = page_height - pdfium_top;
        let bottom = page_height - pdfium_bottom;
        if let Some((vx0, vy0, vx1, vy1)) = visible_box {
            let (gx0, gx1) = (left.min(right), left.max(right));
            let (gy0, gy1) = (pdfium_bottom.min(pdfium_top), pdfium_bottom.max(pdfium_top));
            if gx1 < vx0 - PAGE_CLIP_TOLERANCE_PT
                || gx0 > vx1 + PAGE_CLIP_TOLERANCE_PT
                || gy1 < vy0 - PAGE_CLIP_TOLERANCE_PT
                || gy0 > vy1 + PAGE_CLIP_TOLERANCE_PT
            {
                continue;
            }
        }
        let mat = ch.matrix().ok();
        let (upright, angle_deg, size, rotated_bbox) = match mat {
            Some(m) => {
                let a = m.a() as f64;
                let b = m.b() as f64;
                let c = m.c() as f64;
                let d = m.d() as f64;
                let u_len = a.hypot(b);
                let v_len = c.hypot(d);
                // Upright LTR: baseline points right (a > 0, |b| ~ 0) and ascender points up
                // (d > 0). Oblique/italic fonts carry non-zero `c` shear with b == 0, so `c` is
                // not checked here.
                let is_upright = a > 0.0 && d > 0.0 && b.abs() <= a * 0.002;
                if is_upright {
                    // pdfplumber's char["size"]. MUST be scaled_font_size(): the unscaled variant
                    // wraps FPDFText_GetFontSize, which returns 1.0 on documents that carry the
                    // real scale in the text matrix.
                    let sz = ch.scaled_font_size().value as f64;
                    (true, 0.0, sz, None)
                } else {
                    let ang = b.atan2(a).to_degrees().rem_euclid(360.0);
                    let unscaled = ch.unscaled_font_size().value as f64;
                    let true_size = if unscaled.is_finite() && unscaled > 0.0 && v_len > 0.0 {
                        unscaled * v_len
                    } else {
                        ch.scaled_font_size().value.abs() as f64
                    };
                    let rbox = if u_len > 1e-9 {
                        let ux = a / u_len;
                        let uy = b / u_len;
                        let vx = -uy;
                        let vy = ux;
                        let cx = (left + right) * 0.5;
                        let cy = (pdfium_bottom + pdfium_top) * 0.5;
                        let u_c = cx * ux + cy * uy;
                        let v_c = cx * vx + cy * vy;
                        let (half_w, half_h) = if let Ok((ox, oy)) = ch.origin() {
                            let ox = ox.value as f64;
                            let oy = oy.value as f64;
                            let u_o = ox * ux + oy * uy;
                            let v_o = ox * vx + oy * vy;
                            (
                                (u_c - u_o).abs().max(0.1),
                                (true_size * 0.55).max((v_c - v_o).abs()).max(0.5),
                            )
                        } else {
                            ((true_size * 0.25).max(0.1), (true_size * 0.55).max(0.5))
                        };
                        let rx0 = u_c - half_w;
                        let rx1 = u_c + half_w;
                        let rtop = -v_c - half_h;
                        let rbottom = -v_c + half_h;
                        if [rx0, rtop, rx1, rbottom].iter().all(|v| v.is_finite()) {
                            Some(BBox::new(rx0, rtop, rx1, rbottom))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    (false, ang, true_size, rbox)
                }
            }
            None => {
                let is_upright =
                    ch.angle_degrees().is_ok_and(|a| a.abs() < 0.1) || ch.angle_degrees().is_err();
                let sz = ch.scaled_font_size().value as f64;
                (is_upright, 0.0, sz, None)
            }
        };
        // Bold, for `structure`'s heading detection. A direct
        // FPDFText_GetFontWeight read, the same cost class as the size and angle
        // calls above -- deliberately NOT `font_name()`, which builds a `PdfFont`
        // per glyph. Measured on corpus doc A: 600 for
        // the bold headings, 350 for body text. Subset CFF fonts carrying no
        // /FontWeight report 0 for every glyph (measured on "Amelink 2014.pdf"),
        // so `false` means "no evidence of bold", never "regular"; those
        // documents' headings are carried by font size instead.
        let bold = match ch.font_weight() {
            Some(
                PdfFontWeight::Weight600
                | PdfFontWeight::Weight700Bold
                | PdfFontWeight::Weight800
                | PdfFontWeight::Weight900,
            ) => true,
            Some(PdfFontWeight::Custom(w)) if w >= 600 => true,
            Some(PdfFontWeight::Custom(w)) if (500..600).contains(&w) => {
                font_name_indicates_bold(&ch.font_name())
            }
            Some(PdfFontWeight::Custom(0)) | None => font_name_indicates_bold(&ch.font_name()),
            _ => false,
        };
        let is_ws = glyph.is_whitespace();
        let (top, bottom) = if upright
            && rotated_bbox.is_none()
            && needs_vbounds_normalization(top, bottom, size, is_ws)
        {
            let baseline_y = ch
                .origin_y()
                .ok()
                .map(|oy| page_height - oy.value as f64)
                .or_else(|| mat.map(|m| page_height - m.f() as f64));
            normalize_upright_vbounds(top, bottom, size, is_ws, baseline_y)
        } else {
            (top, bottom)
        };
        chars.push(crate::text::Char {
            text: glyph,
            x0: left,
            x1: right,
            top,
            bottom,
            upright,
            size,
            angle_deg,
            rotated_bbox,
            bold,
            forced_word_start: pending_word_start,
            line_break_hyphen,
        });
        pending_word_start = false;
    }
    chars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_line() {
        let pts = vec![(0.0, 0.0), (10.0, 0.0)];
        let out = classify_path("ml", &pts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, VectorKind::Line);
    }

    #[test]
    fn test_classify_line_closed() {
        let pts = vec![(0.0, 0.0), (10.0, 0.0)];
        let out = classify_path("mlh", &pts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, VectorKind::Line);
    }

    #[test]
    fn test_classify_rect_square_pdfium_style() {
        // PDFium reports a rect as m l l l l(close back to origin).
        // 4 corners + explicit return to origin -> collapses to a rectangle.
        let pts = vec![
            (0.0, 0.0),
            (0.0, 10.0),
            (10.0, 10.0),
            (10.0, 0.0),
            (0.0, 0.0),
        ];
        let out = classify_path("mllll", &pts); // trailing pt duplicates origin
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, VectorKind::Rect);
        assert_eq!(out[0].bbox, BBox::new(0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn test_classify_rect_pdfminer_style() {
        // pdfminer-style: m l l l h (close flag, no explicit 4th line).
        let pts = vec![(0.0, 0.0), (0.0, 10.0), (10.0, 10.0), (10.0, 0.0)];
        let out = classify_path("mlllh", &pts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, VectorKind::Rect);
        assert_eq!(out[0].bbox, BBox::new(0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn test_classify_curve_when_not_square() {
        // Four segments but not axis-aligned square -> curve.
        let pts = vec![(0.0, 0.0), (5.0, 12.0), (10.0, 3.0), (7.0, 9.0)];
        let out = classify_path("mllll", &pts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, VectorKind::Curve);
    }

    #[test]
    fn test_classify_bezier_curve() {
        let pts = vec![(0.0, 0.0), (5.0, 5.0), (10.0, 0.0)];
        let out = classify_path("mc", &pts);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, VectorKind::Curve);
    }

    /// A nested image's placement lives entirely in its composed matrix. This is
    /// the arithmetic behind recovering images inside Form XObjects, which used to
    /// be dropped on the floor.
    #[test]
    fn test_unit_square_to_bbox_places_a_nested_image() {
        let page_h = 800.0;
        // Scale 200x100, translate to (50, 600) in PDFium's bottom-up space.
        let m = PdfMatrix::new(200.0, 0.0, 0.0, 100.0, 50.0, 600.0);
        let b = unit_square_to_bbox(&m, page_h);
        assert_eq!(b.x0, 50.0);
        assert_eq!(b.x1, 250.0);
        // Bottom-up y 600..700 flips to top-down top 100, bottom 200.
        assert_eq!(b.top, 100.0);
        assert_eq!(b.bottom, 200.0);
    }

    /// A flip (negative `d`, as image matrices very often carry) must still yield a
    /// positive-height box: taking two corners rather than four would invert it.
    #[test]
    fn test_unit_square_to_bbox_handles_a_flipped_matrix() {
        let m = PdfMatrix::new(200.0, 0.0, 0.0, -100.0, 50.0, 700.0);
        let b = unit_square_to_bbox(&m, 800.0);
        assert_eq!((b.x0, b.x1), (50.0, 250.0));
        assert_eq!((b.top, b.bottom), (100.0, 200.0));
        assert!(b.height() > 0.0 && b.width() > 0.0);
    }

    /// A rotation maps the unit square to a quadrilateral; the box must span all
    /// four corners, not the diagonal's two.
    #[test]
    fn test_unit_square_to_bbox_spans_a_rotated_square() {
        // 45 degrees, scaled by 100: corners at (0,0), (70.7,70.7), (-70.7,70.7), (0,141.4).
        let s: f32 = 70.71068;
        let m = PdfMatrix::new(s, s, -s, s, 0.0, 0.0);
        let b = unit_square_to_bbox(&m, 200.0);
        let s = s as f64;
        assert!((b.x0 + s).abs() < 0.01, "x0 = {}", b.x0);
        assert!((b.x1 - s).abs() < 0.01, "x1 = {}", b.x1);
        assert!(
            (b.height() - 2.0 * s).abs() < 0.01,
            "height = {}",
            b.height()
        );
    }

    #[test]
    fn test_multi_subpath_splits() {
        // Two separate line subpaths in one path object.
        let pts = vec![(0.0, 0.0), (10.0, 0.0), (20.0, 20.0), (30.0, 20.0)];
        let out = classify_path("mlml", &pts);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].kind, VectorKind::Line);
        assert_eq!(out[1].kind, VectorKind::Line);
        assert_eq!(out[0].bbox, BBox::new(0.0, 0.0, 10.0, 0.0));
        assert_eq!(out[1].bbox, BBox::new(20.0, 20.0, 30.0, 20.0));
    }

    #[test]
    fn test_font_name_indicates_bold() {
        assert!(font_name_indicates_bold("Lato-Bold"));
        assert!(font_name_indicates_bold("CMBX12"));
        assert!(font_name_indicates_bold("ABCDEE+Calibri-BoldItalic"));
        assert!(font_name_indicates_bold("SourceSansPro-Semibold"));
        assert!(!font_name_indicates_bold("Calibri-Light"));
        assert!(!font_name_indicates_bold("AGaramondPro-Regular"));
    }

    #[test]
    fn test_normalize_upright_vbounds_inflated_font_box() {
        // Simulates odl_01030000000121: 9pt text with 50.23pt loose height.
        let (top, bottom) = normalize_upright_vbounds(423.02, 473.25, 9.0, false, Some(451.07));
        assert!((top - (451.07 - 0.85 * 9.0)).abs() < 1e-6);
        assert!((bottom - (451.07 + 0.25 * 9.0)).abs() < 1e-6);
        assert!(top < bottom);

        // Adjacent line 10.55pt above stays strictly separated in `top`.
        let (prev_top, _) = normalize_upright_vbounds(412.46, 462.69, 9.0, false, Some(440.52));
        assert!(top - prev_top > 10.0);

        // Inflated whitespace is still normalized so it doesn't bridge lines.
        let (ws_top, ws_bot) = normalize_upright_vbounds(423.02, 473.25, 9.0, true, Some(451.07));
        assert!((ws_top - top).abs() < 1e-6);
        assert!((ws_bot - bottom).abs() < 1e-6);
    }

    #[test]
    fn test_normalize_upright_vbounds_collapsed_dot_leader_box() {
        // Simulates odl_01030000000018: 10pt dot leader with 1.13pt loose height.
        let (top, bottom) = normalize_upright_vbounds(261.41, 262.54, 10.0, false, Some(262.41));
        assert!((top - 253.91).abs() < 1e-6);
        assert!((bottom - 264.91).abs() < 1e-6);

        // Collapsed/zero-height whitespace is left alone.
        assert_eq!(
            normalize_upright_vbounds(261.41, 261.41, 10.0, true, Some(261.41)),
            (261.41, 261.41)
        );
    }

    #[test]
    fn test_normalize_upright_vbounds_leaves_normal_and_invalid_alone() {
        // Normal height (1.2x em) untouched.
        assert_eq!(
            normalize_upright_vbounds(100.0, 112.0, 10.0, false, Some(109.0)),
            (100.0, 112.0)
        );
        // Missing/non-finite baseline or unusable size untouched.
        assert_eq!(
            normalize_upright_vbounds(100.0, 160.0, 10.0, false, None),
            (100.0, 160.0)
        );
        assert_eq!(
            normalize_upright_vbounds(100.0, 160.0, 10.0, false, Some(f64::NAN)),
            (100.0, 160.0)
        );
        assert_eq!(
            normalize_upright_vbounds(100.0, 160.0, 0.0, false, Some(140.0)),
            (100.0, 160.0)
        );
        // Out-of-range baseline outside [y0 - size, y1 + size] untouched.
        assert_eq!(
            normalize_upright_vbounds(100.0, 160.0, 10.0, false, Some(80.0)),
            (100.0, 160.0)
        );
        assert_eq!(
            normalize_upright_vbounds(100.0, 160.0, 10.0, false, Some(180.0)),
            (100.0, 160.0)
        );
    }
}
