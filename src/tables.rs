//! pdfplumber-style table detection (default "lines" strategy), reimplemented
//! on the geometry PDFium gives us. Ported from pdfplumber/table.py +
//! utils/geometry.py. The pipeline:
//!
//!   lines/rects -> edges  (rect -> 4 edges; line -> 1 edge)
//!   -> merge_edges (snap within 3pt, join collinear within 3pt)
//!   -> filter_edges (min_length 3)
//!   -> edges_to_intersections (tol 3)
//!   -> intersections_to_cells
//!   -> cells_to_tables
//!
//! Each detected table is then a set of cell rects; cell text is filled by the
//! caller using the ported `text::extract_text` over chars whose center falls
//! in each cell (matching `Table.extract`).

use crate::geometry::{BBox, Coverage};
use crate::lists;
use crate::pdf::PageGeometry;
use crate::text::{cluster_by, Char, Fragment};
use std::collections::BTreeMap;

const SNAP_TOLERANCE: f64 = 3.0;
const JOIN_TOLERANCE: f64 = 3.0;
const EDGE_MIN_LENGTH: f64 = 3.0;
const INTERSECTION_TOLERANCE: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Which way an edge runs.
pub enum Orientation {
    /// Horizontal.
    H,
    /// Vertical.
    V,
}

#[derive(Debug, Clone)]
/// A ruling edge, pdfplumber's `edge`: a horizontal or vertical segment, as a box of
/// zero height or width.
pub struct Edge {
    /// Left extent.
    pub x0: f64,
    /// Right extent.
    pub x1: f64,
    /// Top extent.
    pub top: f64,
    /// Bottom extent.
    pub bottom: f64,
    /// Which way it runs.
    pub orientation: Orientation,
}

impl Edge {
    fn width(&self) -> f64 {
        self.x1 - self.x0
    }
    fn height(&self) -> f64 {
        self.bottom - self.top
    }
    /// The length along the edge's own axis (used by filter_edges/min_length).
    fn length(&self) -> f64 {
        match self.orientation {
            Orientation::H => self.width(),
            Orientation::V => self.height(),
        }
    }
    /// Canonical bbox tuple used for edge identity in intersections_to_cells.
    fn key(&self) -> (u64, u64, u64, u64) {
        (
            self.x0.to_bits(),
            self.top.to_bits(),
            self.x1.to_bits(),
            self.bottom.to_bits(),
        )
    }
}

/// A detected table: its cell rectangles (from intersections_to_cells) plus the
/// row/column structure needed to emit a grid.
#[derive(Debug, Clone)]
pub struct DetectedTable {
    /// The table's cell rectangles.
    pub cells: Vec<BBox>,
    /// The union of its cells.
    pub bbox: BBox,
}

/// Edges between a curve's consecutive points. Port of `curve_to_edges`.
///
/// Only axis-aligned pairs are kept. pdfplumber emits a diagonal pair too, with
/// `orientation: None`, but everything downstream of here -- edge merging,
/// intersection finding -- is defined per axis, and [`Orientation`] has no third
/// value to put a diagonal in. Dropping them is what pdfplumber's own strategies
/// effectively do when they filter edges by orientation.
fn curve_to_edges(pts: &[(f64, f64)]) -> Vec<Edge> {
    pts.windows(2)
        .filter_map(|w| {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            let horizontal = (y0 - y1).abs() < f64::EPSILON;
            let vertical = (x0 - x1).abs() < f64::EPSILON;
            // A zero-length pair is both; `filter_edges` drops it on length anyway,
            // but classifying it as H here keeps the orientation meaningful.
            let orientation = if horizontal {
                Orientation::H
            } else if vertical {
                Orientation::V
            } else {
                return None;
            };
            Some(Edge {
                x0: x0.min(x1),
                x1: x0.max(x1),
                top: y0.min(y1),
                bottom: y0.max(y1),
                orientation,
            })
        })
        .collect()
}

/// Convert a rect VectorItem to its 4 border edges. Port of `rect_to_edges`.
fn rect_to_edges(r: &BBox) -> Vec<Edge> {
    vec![
        // top: horizontal at top
        Edge {
            x0: r.x0,
            x1: r.x1,
            top: r.top,
            bottom: r.top,
            orientation: Orientation::H,
        },
        // bottom: horizontal at bottom
        Edge {
            x0: r.x0,
            x1: r.x1,
            top: r.bottom,
            bottom: r.bottom,
            orientation: Orientation::H,
        },
        // left: vertical at x0
        Edge {
            x0: r.x0,
            x1: r.x0,
            top: r.top,
            bottom: r.bottom,
            orientation: Orientation::V,
        },
        // right: vertical at x1
        Edge {
            x0: r.x1,
            x1: r.x1,
            top: r.top,
            bottom: r.bottom,
            orientation: Orientation::V,
        },
    ]
}

/// Convert a line VectorItem to an edge. Port of `line_to_edge`, tolerant of
/// float32 transform jitter / stroke-padded bounds (e.g. `1.5–3pt` thick rules).
fn line_to_edge(l: &BBox) -> Edge {
    let w = l.width();
    let h = l.height();
    if h <= 3.5 && h < w {
        let y = (l.top + l.bottom) * 0.5;
        Edge {
            x0: l.x0,
            x1: l.x1,
            top: y,
            bottom: y,
            orientation: Orientation::H,
        }
    } else if w <= 3.5 && w < h {
        let x = (l.x0 + l.x1) * 0.5;
        Edge {
            x0: x,
            x1: x,
            top: l.top,
            bottom: l.bottom,
            orientation: Orientation::V,
        }
    } else if h < f64::EPSILON {
        Edge {
            x0: l.x0,
            x1: l.x1,
            top: l.top,
            bottom: l.bottom,
            orientation: Orientation::H,
        }
    } else {
        Edge {
            x0: l.x0,
            x1: l.x1,
            top: l.top,
            bottom: l.bottom,
            orientation: Orientation::V,
        }
    }
}

/// Filter out rects that cannot be genuine table cell boundaries:
/// - invisible rects (`!stroked && !filled`, or alpha 0)
/// - unstroked page-background fills (white full-width bands, or full-page plates)
/// - redundant same-color opaque filled rects strictly contained inside another
///   unstroked filled rect (Word/LibreOffice/Docs line-background and padding rects)
fn filter_table_rects(geom: &PageGeometry) -> Vec<&crate::pdf::VectorItem> {
    const CONTAIN_TOL: f64 = 1.0;
    let page_w = geom.width.max(1.0);
    let page_h = geom.height.max(1.0);
    let page_area = page_w * page_h;

    let candidates: Vec<&crate::pdf::VectorItem> = geom
        .rects
        .iter()
        .filter(|r| {
            if r.style.is_invisible() {
                return false;
            }
            if r.style.is_filled_only() {
                let b = r.bbox;
                let w = b.width();
                let h = b.height();
                if r.style.is_white_fill()
                    && ((w >= page_w * 0.9 && h >= page_h * 0.35) || b.area() >= page_area * 0.5)
                {
                    return false;
                }
                if b.area() >= page_area * 0.85 {
                    return false;
                }
            }
            true
        })
        .collect();

    // Index non-huge opaque filled-only rects for containment pruning.
    let containers: Vec<(BBox, [u8; 4], f64)> = candidates
        .iter()
        .filter_map(|r| {
            if !r.style.is_filled_only() {
                return None;
            }
            let rgba = r.style.opaque_fill_rgba()?;
            let area = r.bbox.area();
            if area <= 0.0 || area >= page_area * 0.45 {
                return None;
            }
            Some((r.bbox, rgba, area))
        })
        .collect();

    candidates
        .into_iter()
        .filter(|r| {
            if !r.style.is_filled_only() {
                return true;
            }
            let Some(rgba) = r.style.opaque_fill_rgba() else {
                return true;
            };
            let b = r.bbox;
            let area = b.area();
            let contained = containers.iter().any(|&(ob, orgba, oarea)| {
                orgba == rgba
                    && oarea > area * 1.02
                    && b.x0 >= ob.x0 - CONTAIN_TOL
                    && b.x1 <= ob.x1 + CONTAIN_TOL
                    && b.top >= ob.top - CONTAIN_TOL
                    && b.bottom <= ob.bottom + CONTAIN_TOL
            });
            !contained
        })
        .collect()
}

/// Build the base edge set from a page's visible lines, filtered rects, and curves.
fn get_edges(geom: &PageGeometry) -> Vec<Edge> {
    let mut edges: Vec<Edge> = Vec::new();
    for l in &geom.lines {
        if !l.style.is_invisible() {
            edges.push(line_to_edge(&l.bbox));
        }
    }
    for r in filter_table_rects(geom) {
        edges.extend(rect_to_edges(&r.bbox));
    }
    // Curve edges, as pdfplumber's `page.edges` includes them.
    //
    // This used to be skipped. The measurement that justified skipping it was taken
    // on the clinical corpus -- 303 pages, 13,160 curves, no table that line and
    // rect edges missed -- and a *bbox*-based restore really could not have helped
    // there. But the premise was that a curve's points are unrecoverable, and they
    // are not: `VectorItem::pts` now carries them, so the faithful decomposition is
    // available. On opendataloader-bench that changes the answer -- documents
    // `01030000000178` and `01030000000180` hold tables drawn entirely as
    // polylines, where pdfplumber finds a 7x3 and a 3x4 grid and line/rect edges
    // alone find nothing at all.
    //
    // The reading-order cost is one test of 884: measured per page with curve edges
    // on and off, multi-column order passes 496 vs 497. (A 1.1-point category drop
    // observed around the same time came from elsewhere in the tree entirely -- with
    // curve edges disabled it is still there.)
    for c in &geom.curves {
        if !c.style.is_invisible() {
            edges.extend(curve_to_edges(&c.pts));
        }
    }
    edges
}

/// Snap edges within tolerance to their positional average, per orientation.
/// Port of `snap_edges` + `snap_objects`.
fn snap_edges(edges: Vec<Edge>, x_tol: f64, y_tol: f64) -> Vec<Edge> {
    let (mut v_edges, mut h_edges): (Vec<Edge>, Vec<Edge>) = edges
        .into_iter()
        .partition(|e| e.orientation == Orientation::V);

    // Vertical edges snap on x0; horizontal edges snap on top.
    snap_objects(&mut v_edges, Axis::X, x_tol);
    snap_objects(&mut h_edges, Axis::Y, y_tol);

    v_edges.into_iter().chain(h_edges).collect()
}

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

/// Snap each edge's primary coordinate to the average of its cluster. Mirrors
/// `snap_objects`: cluster by attr within tolerance, move whole object by delta.
fn snap_objects(edges: &mut [Edge], axis: Axis, tolerance: f64) {
    if edges.is_empty() {
        return;
    }
    let key = |e: &Edge| match axis {
        Axis::X => e.x0,
        Axis::Y => e.top,
    };
    // Cluster indices by value within tolerance (over unique sorted values).
    let clusters = cluster_by(edges, key, tolerance);
    for cluster in clusters {
        let avg: f64 = cluster.iter().map(|&i| key(&edges[i])).sum::<f64>() / cluster.len() as f64;
        for &i in &cluster {
            let delta = avg - key(&edges[i]);
            match axis {
                Axis::X => {
                    edges[i].x0 += delta;
                    edges[i].x1 += delta;
                }
                Axis::Y => {
                    edges[i].top += delta;
                    edges[i].bottom += delta;
                }
            }
        }
    }
}

/// Merge edges: snap, then join collinear edges within tolerance.
/// Port of `merge_edges`.
fn merge_edges(edges: Vec<Edge>) -> Vec<Edge> {
    let edges = if SNAP_TOLERANCE > 0.0 {
        snap_edges(edges, SNAP_TOLERANCE, SNAP_TOLERANCE)
    } else {
        edges
    };

    // Group by (orientation, position-on-perpendicular-axis): h -> top, v -> x0.
    let mut groups: BTreeMap<(u8, u64), Vec<Edge>> = BTreeMap::new();
    for e in edges {
        let gkey = match e.orientation {
            Orientation::H => (0u8, e.top.to_bits()),
            Orientation::V => (1u8, e.x0.to_bits()),
        };
        groups.entry(gkey).or_default().push(e);
    }

    let mut out = Vec::new();
    for ((_, _), group) in groups {
        let orientation = group[0].orientation;
        out.extend(join_edge_group(group, orientation, JOIN_TOLERANCE));
    }
    out
}

/// Which end of an edge to read: `x0`/`x1` for horizontal, `top`/`bottom` for
/// vertical. A plain `fn` pointer, so the two orientations share one code path.
type EdgeExtent = fn(&Edge) -> f64;

/// Join edges along the same infinite line that are within tolerance.
/// Port of `join_edge_group`.
fn join_edge_group(edges: Vec<Edge>, orientation: Orientation, tolerance: f64) -> Vec<Edge> {
    // min_prop/max_prop: h -> (x0, x1); v -> (top, bottom).
    let (get_min, get_max): (EdgeExtent, EdgeExtent) = match orientation {
        Orientation::H => (|e| e.x0, |e| e.x1),
        Orientation::V => (|e| e.top, |e| e.bottom),
    };

    let mut sorted = edges;
    sorted.sort_by(|a, b| get_min(a).total_cmp(&get_min(b)));

    let mut sorted = sorted.into_iter();
    let Some(mut current) = sorted.next() else {
        return Vec::new();
    };
    let mut joined: Vec<Edge> = Vec::new();
    for e in sorted {
        if get_min(&e) <= get_max(&current) + tolerance {
            if get_max(&e) > get_max(&current) {
                // Extend the current edge to the new extremity.
                match orientation {
                    Orientation::H => current.x1 = e.x1,
                    Orientation::V => current.bottom = e.bottom,
                }
            }
        } else {
            joined.push(std::mem::replace(&mut current, e));
        }
    }
    joined.push(current);
    joined
}

/// Keep only edges at least `min_length` long. Port of `filter_edges`.
fn filter_edges(edges: Vec<Edge>, min_length: f64) -> Vec<Edge> {
    edges
        .into_iter()
        .filter(|e| e.length() >= min_length)
        .collect()
}

/// Intersection vertex key.
type Vertex = (u64, u64);

struct Intersection {
    v_edges: Vec<Edge>,
    h_edges: Vec<Edge>,
}

/// Find intersection points of v and h edges within tolerance.
/// Port of `edges_to_intersections`.
fn edges_to_intersections(
    edges: &[Edge],
    x_tol: f64,
    y_tol: f64,
) -> std::collections::BTreeMap<Vertex, Intersection> {
    let v_edges: Vec<&Edge> = edges
        .iter()
        .filter(|e| e.orientation == Orientation::V)
        .collect();
    let h_edges: Vec<&Edge> = edges
        .iter()
        .filter(|e| e.orientation == Orientation::H)
        .collect();

    // Sort to match pdfplumber (v by x0,top; h by top,x0). Order affects which
    // duplicate edges land first but not the resulting cell set.
    let mut vs: Vec<&Edge> = v_edges;
    vs.sort_by(|a, b| a.x0.total_cmp(&b.x0).then(a.top.total_cmp(&b.top)));
    let mut hs: Vec<&Edge> = h_edges;
    hs.sort_by(|a, b| a.top.total_cmp(&b.top).then(a.x0.total_cmp(&b.x0)));

    let mut intersections: std::collections::BTreeMap<Vertex, Intersection> =
        std::collections::BTreeMap::new();

    for v in &vs {
        let lo = hs.partition_point(|h| h.top < v.top - y_tol);
        let y_hi = v.bottom + y_tol;
        let x_lo = v.x0 - x_tol;
        let x_hi = v.x0 + x_tol;
        for h in &hs[lo..] {
            if h.top > y_hi {
                break;
            }
            if h.x0 <= x_hi && h.x1 >= x_lo {
                let vertex = (v.x0.to_bits(), h.top.to_bits());
                let entry = intersections.entry(vertex).or_insert(Intersection {
                    v_edges: Vec::new(),
                    h_edges: Vec::new(),
                });
                entry.v_edges.push((*v).clone());
                entry.h_edges.push((*h).clone());
            }
        }
    }
    intersections
}

/// Derive rectangular cells from intersection points.
/// Port of `intersections_to_cells`.
fn intersections_to_cells(
    intersections: &std::collections::BTreeMap<Vertex, Intersection>,
) -> Vec<BBox> {
    // Sorted list of points, as (x, y) f64.
    let mut points: Vec<(f64, f64)> = intersections
        .keys()
        .map(|(xb, yb)| (f64::from_bits(*xb), f64::from_bits(*yb)))
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let n = points.len();

    // Both edge lists hold 1-3 entries, so a nested scan beats building two
    // HashSets — which is what this did, per call, inside the triple loop below.
    let shares_edge =
        |a: &[Edge], b: &[Edge]| a.iter().any(|x| b.iter().any(|y| x.key() == y.key()));

    let edge_connects = |p1: (f64, f64), p2: (f64, f64)| -> bool {
        let k1 = (p1.0.to_bits(), p1.1.to_bits());
        let k2 = (p2.0.to_bits(), p2.1.to_bits());
        if p1.0 == p2.0 {
            // same x -> share a vertical edge
            if let (Some(i1), Some(i2)) = (intersections.get(&k1), intersections.get(&k2)) {
                if shares_edge(&i1.v_edges, &i2.v_edges) {
                    return true;
                }
            }
        }
        if p1.1 == p2.1 {
            // same y -> share a horizontal edge
            if let (Some(i1), Some(i2)) = (intersections.get(&k1), intersections.get(&k2)) {
                if shares_edge(&i1.h_edges, &i2.h_edges) {
                    return true;
                }
            }
        }
        false
    };

    let contains = |p: (f64, f64)| intersections.contains_key(&(p.0.to_bits(), p.1.to_bits()));

    let mut cells = Vec::new();
    for i in 0..n {
        if i == n - 1 {
            break;
        }
        let pt = points[i];
        let rest = &points[i + 1..];
        let below: Vec<(f64, f64)> = rest.iter().copied().filter(|x| x.0 == pt.0).collect();
        let right: Vec<(f64, f64)> = rest.iter().copied().filter(|x| x.1 == pt.1).collect();

        'outer: for &below_pt in &below {
            if !edge_connects(pt, below_pt) {
                continue;
            }
            for &right_pt in &right {
                if !edge_connects(pt, right_pt) {
                    continue;
                }
                let bottom_right = (right_pt.0, below_pt.1);
                if contains(bottom_right)
                    && edge_connects(bottom_right, right_pt)
                    && edge_connects(bottom_right, below_pt)
                {
                    // cell = (pt.x, pt.y, br.x, br.y)
                    cells.push(BBox::new(pt.0, pt.1, bottom_right.0, bottom_right.1));
                    break 'outer;
                }
            }
        }
    }
    cells
}

/// Group cells into contiguous tables (touching on >=1 corner).
/// Port of `cells_to_tables`. Returns tables with >1 cell, sorted top-left.
fn cells_to_tables(cells: &[BBox]) -> Vec<Vec<BBox>> {
    fn corners(c: &BBox) -> [(u64, u64); 4] {
        [
            (c.x0.to_bits(), c.top.to_bits()),
            (c.x0.to_bits(), c.bottom.to_bits()),
            (c.x1.to_bits(), c.top.to_bits()),
            (c.x1.to_bits(), c.bottom.to_bits()),
        ]
    }

    let mut alive = vec![true; cells.len()];
    let mut alive_count = cells.len();
    let mut tables: Vec<Vec<BBox>> = Vec::new();

    let mut current_corners: std::collections::HashSet<(u64, u64)> =
        std::collections::HashSet::new();
    let mut current_cells: Vec<BBox> = Vec::new();

    while alive_count > 0 {
        let initial = current_cells.len();
        for (i, cell) in cells.iter().enumerate() {
            if !alive[i] {
                continue;
            }
            let cs = corners(cell);
            if current_cells.is_empty() || cs.iter().any(|c| current_corners.contains(c)) {
                for c in cs {
                    current_corners.insert(c);
                }
                current_cells.push(*cell);
                alive[i] = false;
                alive_count -= 1;
            }
        }
        if current_cells.len() == initial {
            // No growth this pass -> close current table, start fresh.
            tables.push(std::mem::take(&mut current_cells));
            current_corners.clear();
        }
    }
    if !current_cells.is_empty() {
        tables.push(current_cells);
    }

    // Sort tables top-to-bottom-left-to-right by min (top, x0) corner.
    // `total_cmp` throughout: a non-finite cell coordinate must not panic, and a
    // comparator that is not a total order is itself grounds for `sort_by` to panic.
    let corner = |t: &Vec<BBox>| -> (f64, f64) {
        t.iter()
            .map(|c| (c.top, c.x0))
            .min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.total_cmp(&y.1)))
            .expect("cells_to_tables never yields an empty table")
    };
    tables.sort_by(|a, b| {
        let (ka, kb) = (corner(a), corner(b));
        ka.0.total_cmp(&kb.0).then(ka.1.total_cmp(&kb.1))
    });
    tables.into_iter().filter(|t| t.len() > 1).collect()
}

/// Full table-detection pipeline. Returns detected tables (each a set of cells
/// plus overall bbox), matching pdfplumber's default `find_tables`.
pub fn find_tables(geom: &PageGeometry) -> Vec<DetectedTable> {
    let base = get_edges(geom);
    if base.is_empty() {
        return Vec::new();
    }
    let merged = merge_edges(base);
    let filtered = filter_edges(merged, EDGE_MIN_LENGTH);
    let intersections =
        edges_to_intersections(&filtered, INTERSECTION_TOLERANCE, INTERSECTION_TOLERANCE);
    let cells = intersections_to_cells(&intersections);
    let tables = cells_to_tables(&cells);

    let mut raw_tables: Vec<DetectedTable> = tables
        .into_iter()
        .map(|cells| {
            let bbox = cells
                .iter()
                .copied()
                .reduce(|a, b| a.union(&b))
                .expect("cells_to_tables never yields an empty table");
            DetectedTable { cells, bbox }
        })
        .collect();
    // Recover open-frame interior-grid tables whose outer border edges are
    // omitted (only interior horizontal and vertical lines cross, extending out
    // to frame the outer row/column bands). Never supersede a closed grid table
    // that already covers >= 60% of the same area (preserving real spans).
    let closed_bboxes: Vec<BBox> = raw_tables.iter().map(|t| t.bbox).collect();
    raw_tables.extend(find_open_frame_tables(&filtered, &closed_bboxes));
    let filtered_bg = filter_degenerate_tables(raw_tables, geom.width, geom.height);
    let deduped = dedup_nested_tables(filtered_bg);
    let extended = extend_unclosed_headers(deduped, geom);
    let extended = extend_unclosed_footers(extended, geom);
    filter_zebra_strips(extended)
}

/// Detect open-frame interior-grid tables (e.g. modern slide tables drawn with
/// only internal horizontal lines extending to outer left/right edges and only
/// internal vertical lines extending to outer top/bottom edges, omitting the
/// outer box border). Synthesizes virtual outer bounding edges wherever the
/// crossing lines extend past the outermost perpendicular line.
fn find_open_frame_tables(edges: &[Edge], closed_bboxes: &[BBox]) -> Vec<DetectedTable> {
    const MIN_H_LEN: f64 = 100.0;
    const MIN_V_LEN: f64 = 60.0;
    const EXTEND_MIN: f64 = 15.0;

    let h_edges: Vec<&Edge> = edges
        .iter()
        .filter(|e| e.orientation == Orientation::H && e.width() >= MIN_H_LEN)
        .collect();
    let v_edges: Vec<&Edge> = edges
        .iter()
        .filter(|e| e.orientation == Orientation::V && e.height() >= MIN_V_LEN)
        .collect();
    if h_edges.len() < 2 || v_edges.len() < 2 {
        return Vec::new();
    }

    // Group horizontal edges that share closely matching [x0, x1] spans.
    let mut h_groups: Vec<Vec<&Edge>> = Vec::new();
    for &he in &h_edges {
        if let Some(g) = h_groups.iter_mut().find(|g| {
            let ref_e = g[0];
            let ov = (he.x1.min(ref_e.x1) - he.x0.max(ref_e.x0)).max(0.0);
            let min_w = he.width().min(ref_e.width()).max(1.0);
            ov / min_w >= 0.80
                && (he.x0 - ref_e.x0).abs() <= 12.0
                && (he.x1 - ref_e.x1).abs() <= 12.0
        }) {
            if !g.iter().any(|e| (e.top - he.top).abs() <= SNAP_TOLERANCE) {
                g.push(he);
            }
        } else {
            h_groups.push(vec![he]);
        }
    }

    let mut out = Vec::new();
    for mut hg in h_groups {
        if hg.len() < 2 {
            continue;
        }
        hg.sort_by(|a, b| a.top.total_cmp(&b.top));
        let group_x0 = hg.iter().map(|e| e.x0).fold(f64::INFINITY, f64::min);
        let group_x1 = hg.iter().map(|e| e.x1).fold(f64::NEG_INFINITY, f64::max);

        // Split `hg` into vertically connected clusters so two stacked
        // open-frame tables sharing the same [x0, x1] page margins never
        // mutually cancel each other's vertical-edge intersection check.
        let mut v_clusters: Vec<Vec<&Edge>> = Vec::new();
        let mut cur: Vec<&Edge> = vec![hg[0]];
        for &he in &hg[1..] {
            let prev_top = cur.last().unwrap().top;
            let connected = v_edges.iter().any(|ve| {
                ve.x0 >= group_x0 - INTERSECTION_TOLERANCE
                    && ve.x0 <= group_x1 + INTERSECTION_TOLERANCE
                    && ve.top <= prev_top + INTERSECTION_TOLERANCE
                    && ve.bottom >= he.top - INTERSECTION_TOLERANCE
            });
            if connected {
                cur.push(he);
            } else {
                v_clusters.push(cur);
                cur = vec![he];
            }
        }
        v_clusters.push(cur);

        for cluster in v_clusters {
            if cluster.len() < 2 {
                continue;
            }
            let h_x0 = cluster.iter().map(|e| e.x0).fold(f64::INFINITY, f64::min);
            let h_x1 = cluster
                .iter()
                .map(|e| e.x1)
                .fold(f64::NEG_INFINITY, f64::max);
            let h_top = cluster.first().unwrap().top;
            let h_bot = cluster.last().unwrap().top;

            // Find vertical edges that intersect EVERY horizontal edge in this cluster.
            let mut vg: Vec<&Edge> = v_edges
                .iter()
                .copied()
                .filter(|ve| {
                    ve.x0 >= h_x0 - INTERSECTION_TOLERANCE
                        && ve.x0 <= h_x1 + INTERSECTION_TOLERANCE
                        && ve.top <= h_top + INTERSECTION_TOLERANCE
                        && ve.bottom >= h_bot - INTERSECTION_TOLERANCE
                })
                .collect();
            if vg.len() < 2 {
                continue;
            }
            vg.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            vg.dedup_by(|a, b| (a.x0 - b.x0).abs() <= SNAP_TOLERANCE);
            if vg.len() < 2 {
                continue;
            }

            let v_left = vg.first().unwrap().x0;
            let v_right = vg.last().unwrap().x0;
            let v_top = vg.iter().map(|e| e.top).fold(f64::INFINITY, f64::min);
            let v_bot = vg
                .iter()
                .map(|e| e.bottom)
                .fold(f64::NEG_INFINITY, f64::max);

            let mut xs: Vec<f64> = Vec::with_capacity(vg.len() + 2);
            let mut extended = false;
            if h_x0 < v_left - EXTEND_MIN {
                xs.push(h_x0);
                extended = true;
            }
            for ve in &vg {
                xs.push(ve.x0);
            }
            if h_x1 > v_right + EXTEND_MIN {
                xs.push(h_x1);
                extended = true;
            }

            let mut ys: Vec<f64> = Vec::with_capacity(cluster.len() + 2);
            if v_top < h_top - EXTEND_MIN {
                ys.push(v_top);
                extended = true;
            }
            for he in &cluster {
                ys.push(he.top);
            }
            if v_bot > h_bot + EXTEND_MIN {
                ys.push(v_bot);
                extended = true;
            }

            if !extended || xs.len() < 3 || ys.len() < 3 {
                continue;
            }
            let mut cells = Vec::with_capacity((xs.len() - 1) * (ys.len() - 1));
            for yw in ys.windows(2) {
                for xw in xs.windows(2) {
                    cells.push(BBox::new(xw[0], yw[0], xw[1], yw[1]));
                }
            }
            if let Some(bbox) = cells.iter().copied().reduce(|a, b| a.union(&b)) {
                let area = bbox.area();
                let already_covered = closed_bboxes.iter().any(|cb| {
                    let ix = (bbox.x1.min(cb.x1) - bbox.x0.max(cb.x0)).max(0.0);
                    let iy = (bbox.bottom.min(cb.bottom) - bbox.top.max(cb.top)).max(0.0);
                    area > 0.0 && ix * iy >= area * 0.60
                });
                if !already_covered {
                    out.push(DetectedTable { cells, bbox });
                }
            }
        }
    }
    out
}

/// Recover an unbordered header row sitting directly above an open-frame or
/// top-borderless ruled table (e.g. `OCR | Recommendation | Product semantic search`
/// sitting above the first horizontal rule where vertical dividers stop).
///
/// Only attaches a row when `>= 2` distinct fragments sit strictly inside
/// distinct columns (zero boundary-crossing fragments, so titles/captions never
/// attach) and no horizontal rule lies directly above the candidate row or
/// strictly between the candidate row and `table.bbox.top`.
pub fn extend_open_frame_headers(
    tables: &mut [DetectedTable],
    frags: &[&Fragment],
    geom: &PageGeometry,
) {
    extend_table_headers_above(tables, frags, geom, true);
}

/// Variant of [`extend_open_frame_headers`] that optionally waives the stroked
/// top-rule requirement (used after [`merge_vertical_table_bands`] so merged
/// striped tables whose top band is a filled bar without a stroked rule can
/// still attach an unshaded column-aligned header row directly above them).
pub fn extend_table_headers_above(
    tables: &mut [DetectedTable],
    frags: &[&Fragment],
    geom: &PageGeometry,
    require_top_rule: bool,
) {
    let all: Vec<usize> = (0..tables.len()).collect();
    extend_table_headers_above_selected(tables, &all, frags, geom, require_top_rule);
}

/// Like [`extend_table_headers_above`], but attempts header attachment only for
/// table indices in `selected` while checking `hdr_in_other` against **all**
/// sibling tables in `tables` (zero cloning, `h_rules`/`rows` built once).
pub fn extend_table_headers_above_selected(
    tables: &mut [DetectedTable],
    selected: &[usize],
    frags: &[&Fragment],
    geom: &PageGeometry,
    require_top_rule: bool,
) {
    if tables.is_empty() || selected.is_empty() || frags.is_empty() {
        return;
    }
    let mut heights: Vec<f64> = frags
        .iter()
        .map(|f| f.bottom - f.top)
        .filter(|h| *h > 0.0 && h.is_finite())
        .collect();
    let line_h = median_f64(&mut heights).unwrap_or(10.0);

    // Collect horizontal rules to make sure we don't jump across an enclosing top rule.
    let h_rules: Vec<(f64, f64, f64)> = geom
        .lines
        .iter()
        .filter(|l| !l.style.is_invisible() && l.bbox.height() <= 3.0 && l.bbox.width() >= 40.0)
        .map(|l| ((l.bbox.top + l.bbox.bottom) * 0.5, l.bbox.x0, l.bbox.x1))
        .chain(
            geom.rects
                .iter()
                .filter(|r| {
                    !r.style.is_invisible()
                        && !(r.style.is_filled_only() && r.style.is_white_fill())
                        && r.bbox.height() <= 3.0
                        && r.bbox.width() >= 40.0
                })
                .map(|r| ((r.bbox.top + r.bbox.bottom) * 0.5, r.bbox.x0, r.bbox.x1)),
        )
        .collect();

    // Group fragments by visual row once.
    let mut by_row: BTreeMap<usize, Vec<&Fragment>> = BTreeMap::new();
    for &f in frags {
        by_row.entry(f.row).or_default().push(f);
    }
    let mut rows: Vec<(f64, f64, Vec<&Fragment>)> = by_row
        .into_values()
        .map(|mut rfs| {
            rfs.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let rt = rfs.iter().map(|f| f.top).fold(f64::INFINITY, f64::min);
            let rb = rfs
                .iter()
                .map(|f| f.bottom)
                .fold(f64::NEG_INFINITY, f64::max);
            (rt, rb, rfs)
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));

    let max_gap = (line_h * 2.2).max(26.0);
    let table_bboxes: Vec<BBox> = tables.iter().map(|t| t.bbox).collect();

    for &ti in selected {
        let Some(tbl) = tables.get_mut(ti) else {
            continue;
        };
        if distinct_row_count(&tbl.cells) < 2 {
            continue;
        }
        let col_bounds = clustered_col_bounds(&tbl.cells);
        if col_bounds.len() < 2 {
            continue;
        }
        let y_top = tbl.bbox.top;
        if require_top_rule {
            // Require a top horizontal rule near `y_top` separating header from row 0.
            let has_top_rule = h_rules.iter().any(|&(ry, rx0, rx1)| {
                (ry - y_top).abs() <= SNAP_TOLERANCE + 1.0
                    && rx0 <= tbl.bbox.x0 + 10.0
                    && rx1 >= tbl.bbox.x1 - 10.0
            });
            if !has_top_rule {
                continue;
            }
        }

        // Find the closest row sitting directly above `y_top` within `max_gap`.
        let Some((hdr_idx, &(hdr_top, hdr_bot, ref hdr_frags))) = rows
            .iter()
            .enumerate()
            .filter(|(_, (rt, rb, _))| {
                *rb <= y_top + 1.5 && y_top - *rb <= max_gap && *rt < y_top - 4.0
            })
            .max_by(|a, b| a.1 .1.total_cmp(&b.1 .1))
        else {
            continue;
        };
        if hdr_frags.len() < 2 {
            continue;
        }
        // Reject if any other table already owns this row's band.
        let hdr_in_other = table_bboxes.iter().enumerate().any(|(oi, ob)| {
            oi != ti
                && ob.bottom > hdr_top
                && ob.top < hdr_bot
                && (ob.x1.min(tbl.bbox.x1) - ob.x0.max(tbl.bbox.x0)) > 0.0
        });
        if hdr_in_other {
            continue;
        }
        // Reject if a horizontal rule sits strictly between the candidate header
        // and `y_top`, or directly encloses the candidate row as its own top rule.
        let rule_blocks_hdr = h_rules.iter().any(|&(ry, rx0, rx1)| {
            let covers_tbl = rx0 <= tbl.bbox.x0 + 10.0 && rx1 >= tbl.bbox.x1 - 10.0;
            let above_hdr = ry >= hdr_top - 10.0 && ry < hdr_top + 1.0;
            let between = ry > hdr_bot + 1.0 && ry < y_top - 2.0;
            covers_tbl && (above_hdr || between)
        });
        if rule_blocks_hdr {
            continue;
        }
        // Reject multi-line prose wrapping down into the candidate row: require
        // the gap above the header row to be larger than the gap to the table
        // (or no overlapping prose line right above it).
        let gap_below = (y_top - hdr_bot).max(0.0);
        if hdr_idx > 0 {
            let prev = &rows[hdr_idx - 1];
            let prev_overlaps = prev
                .2
                .iter()
                .any(|f| f.x1 > tbl.bbox.x0 - 4.0 && f.x0 < tbl.bbox.x1 + 4.0);
            let gap_above = hdr_top - prev.1;
            if prev_overlaps && gap_above < gap_below * 1.15 && gap_above <= line_h * 0.95 {
                continue;
            }
        }
        // Verify every fragment overlapping the table width belongs cleanly to
        // exactly one column (zero fragments crossing an internal column divider).
        let in_span: Vec<&Fragment> = hdr_frags
            .iter()
            .copied()
            .filter(|f| f.x1 > tbl.bbox.x0 - 4.0 && f.x0 < tbl.bbox.x1 + 4.0)
            .collect();
        if in_span.len() < 2 {
            continue;
        }
        // Use strictly non-overlapping single-column intervals (`col_x0[c]..col_x0[c+1]`)
        // so a `colspan > 1` cell in row 0 cannot widen `col_bounds[c].1` and let a
        // table caption like `"Table 1.4. Growth in ..."` impersonate column headers.
        let strict_col_intervals: Vec<(f64, f64)> = (0..col_bounds.len())
            .map(|c| {
                let x0 = col_bounds[c].0;
                let x1 = if c + 1 < col_bounds.len() {
                    col_bounds[c + 1].0
                } else {
                    tbl.bbox.x1
                };
                (x0, x1)
            })
            .collect();
        let mut cols_hit = vec![false; strict_col_intervals.len()];
        let mut all_pure = true;
        for f in &in_span {
            if f.bottom - f.top > line_h * 2.2 {
                all_pure = false;
                break;
            }
            let matching = strict_col_intervals
                .iter()
                .position(|&(cx0, cx1)| f.x0 >= cx0 - 3.0 && f.x1 <= cx1 + 3.0);
            match matching {
                Some(ci) => cols_hit[ci] = true,
                None => {
                    all_pure = false;
                    break;
                }
            }
        }
        if !all_pure || cols_hit.iter().filter(|&&h| h).count() < 2 {
            continue;
        }

        let cell_top = hdr_top - 0.5;
        if y_top <= cell_top + 1.0 {
            continue;
        }
        for &(cx0, cx1) in &strict_col_intervals {
            tbl.cells.push(BBox::new(cx0, cell_top, cx1, y_top));
        }
        tbl.bbox = tbl
            .bbox
            .union(&BBox::new(tbl.bbox.x0, cell_top, tbl.bbox.x1, y_top));
    }
}

/// Clustered `(min_x0, max_x1)` column bounds sorted left-to-right.
fn clustered_col_bounds(cells: &[BBox]) -> Vec<(f64, f64)> {
    let cols = cluster_by(cells, |c| c.x0, SNAP_TOLERANCE);
    let mut bounds: Vec<(f64, f64)> = cols
        .iter()
        .map(|g| {
            let x0 = g.iter().map(|&i| cells[i].x0).fold(f64::INFINITY, f64::min);
            let x1 = g
                .iter()
                .map(|&i| cells[i].x1)
                .fold(f64::NEG_INFINITY, f64::max);
            (x0, x1)
        })
        .collect();
    bounds.sort_by(|a, b| a.0.total_cmp(&b.0));
    bounds
}

/// Compute representative single-row height for a table (excluding tall header bands).
fn typical_cell_row_height(cells: &[BBox]) -> f64 {
    let mut hs: Vec<f64> = cells
        .iter()
        .map(BBox::height)
        .filter(|h| h.is_finite() && *h >= 4.0)
        .collect();
    median_f64(&mut hs).unwrap_or(16.0)
}

/// Merge vertically adjacent table bands that share aligned column X-intervals
/// (e.g. alternating shaded row bands separated by unshaded data rows or minor
/// rule gaps). Any aligned table rows sitting inside the gap between two bands
/// are synthesized and included; non-aligned prose or headings block merging.
///
/// Returns the sorted indices (into the updated `tables` vec) of tables that
/// were actually formed by merging `>= 2` bands. Returns empty without sorting
/// when no pair overlaps horizontally enough to merge.
pub fn merge_vertical_table_bands(
    tables: &mut Vec<DetectedTable>,
    frags: &[&Fragment],
) -> Vec<usize> {
    const COL_X_TOL: f64 = 6.0;
    if tables.len() < 2 {
        return Vec::new();
    }
    // Cheap pre-gate: avoid sorting, clustering, and grouping fragments when no
    // pair of tables even overlaps horizontally by >= 90%.
    let any_overlap = (0..tables.len()).any(|i| {
        let a = tables[i].bbox;
        (i + 1..tables.len()).any(|j| {
            let b = tables[j].bbox;
            let ov_w = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
            let min_w = a.width().min(b.width()).max(1.0);
            ov_w / min_w >= 0.90
        })
    });
    if !any_overlap {
        return Vec::new();
    }
    // Build a sorted index permutation so `tables` is left untouched (keeping
    // caller-side parallel caches synchronized) when no merge actually occurs.
    let mut order: Vec<usize> = (0..tables.len()).collect();
    order.sort_by(|&a, &b| {
        tables[a]
            .bbox
            .top
            .total_cmp(&tables[b].bbox.top)
            .then_with(|| tables[a].bbox.x0.total_cmp(&tables[b].bbox.x0))
    });

    // Pre-group fragments by visual row for fast gap validation.
    let mut by_row: BTreeMap<usize, Vec<&Fragment>> = BTreeMap::new();
    for &f in frags {
        by_row.entry(f.row).or_default().push(f);
    }
    let gap_rows_all: Vec<(f64, f64, Vec<&Fragment>)> = by_row
        .into_values()
        .map(|mut rfs| {
            rfs.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let rt = rfs.iter().map(|f| f.top).fold(f64::INFINITY, f64::min);
            let rb = rfs
                .iter()
                .map(|f| f.bottom)
                .fold(f64::NEG_INFINITY, f64::max);
            (rt, rb, rfs)
        })
        .collect();

    let mut alive = vec![true; tables.len()];
    let mut was_merged = vec![false; tables.len()];
    let mut did_merge = false;
    let mut merged_any = true;
    while merged_any {
        merged_any = false;
        let n = order.len();
        for oi in 0..n {
            let i = order[oi];
            if !alive[i] {
                continue;
            }
            let a_cols = clustered_col_bounds(&tables[i].cells);
            if a_cols.len() < 2 {
                continue;
            }
            let a_row_h = typical_cell_row_height(&tables[i].cells);
            for &j in &order {
                if i == j || !alive[j] {
                    continue;
                }
                let gap = tables[j].bbox.top - tables[i].bbox.bottom;
                if gap < -SNAP_TOLERANCE {
                    continue;
                }
                let ov_w = (tables[i].bbox.x1.min(tables[j].bbox.x1)
                    - tables[i].bbox.x0.max(tables[j].bbox.x0))
                .max(0.0);
                let min_w = tables[i].bbox.width().min(tables[j].bbox.width()).max(1.0);
                if ov_w / min_w < 0.90 {
                    continue;
                }
                let b_cols = clustered_col_bounds(&tables[j].cells);
                if b_cols.len() != a_cols.len() {
                    continue;
                }
                let b_row_h = typical_cell_row_height(&tables[j].cells);
                let row_h = a_row_h.min(b_row_h).max(10.0);
                // Allow up to ~2 unshaded rows (or a tight gap) between bands.
                if gap > (row_h * 2.3).max(30.0) {
                    continue;
                }
                let cols_match = a_cols
                    .iter()
                    .zip(b_cols.iter())
                    .all(|(ac, bc)| (ac.0 - bc.0).abs() <= COL_X_TOL);
                if !cols_match {
                    continue;
                }

                // Build unified non-overlapping column x-intervals across both
                // bands and snap every merged cell's (x0, x1) to them so slight
                // drift (3pt < |dx| <= COL_X_TOL) never spawns phantom duplicate
                // columns in `extract_spanned_table` (which clusters at 3pt).
                let k = a_cols.len();
                let col_intervals: Vec<(f64, f64)> = (0..k)
                    .map(|c| {
                        let x0 = a_cols[c].0.min(b_cols[c].0);
                        let x1 = if c + 1 < k {
                            a_cols[c + 1].0.min(b_cols[c + 1].0)
                        } else {
                            a_cols[c].1.max(b_cols[c].1)
                        };
                        (x0, x1)
                    })
                    .collect();

                let x_lo = col_intervals.first().unwrap().0 - 4.0;
                let x_hi = col_intervals.last().unwrap().1 + 4.0;
                let g_top = tables[i].bbox.bottom - 1.0;
                let g_bot = tables[j].bbox.top + 1.0;

                // Validate any text rows sitting in the vertical gap between A and B.
                let mut valid_gap = true;
                let mut synth_cells: Vec<BBox> = Vec::new();
                for &(rt, rb, ref rfs) in &gap_rows_all {
                    let cy = (rt + rb) * 0.5;
                    if cy <= g_top || cy >= g_bot {
                        continue;
                    }
                    let in_x: Vec<&Fragment> = rfs
                        .iter()
                        .copied()
                        .filter(|f| {
                            let cx = (f.x0 + f.x1) * 0.5;
                            cx >= x_lo && cx <= x_hi
                        })
                        .collect();
                    if in_x.is_empty() {
                        continue;
                    }
                    let mut hit = vec![false; col_intervals.len()];
                    for f in &in_x {
                        let ci = col_intervals
                            .iter()
                            .position(|&(cx0, cx1)| f.x0 >= cx0 - 3.0 && f.x1 <= cx1 + 3.0);
                        match ci {
                            Some(idx) => hit[idx] = true,
                            None => {
                                valid_gap = false;
                                break;
                            }
                        }
                    }
                    if !valid_gap || hit.iter().filter(|&&h| h).count() < 2 {
                        valid_gap = false;
                        break;
                    }
                    for &(cx0, cx1) in &col_intervals {
                        synth_cells.push(BBox::new(cx0, rt - 0.2, cx1, rb + 0.2));
                    }
                }
                if !valid_gap {
                    continue;
                }

                // Snap cell x0/x1 bounds of both bands onto `col_intervals`
                // while preserving multi-column spans (`colspan > 1`).
                let snap_band_cells = |cells: &mut [BBox], src_cols: &[(f64, f64)]| {
                    for cell in cells.iter_mut() {
                        if let Some((cs, _)) = src_cols.iter().enumerate().min_by(|a, b| {
                            (a.1 .0 - cell.x0)
                                .abs()
                                .total_cmp(&(b.1 .0 - cell.x0).abs())
                        }) {
                            if (src_cols[cs].0 - cell.x0).abs() <= COL_X_TOL {
                                cell.x0 = col_intervals[cs].0;
                            }
                        }
                        let snapped_right = col_intervals
                            .iter()
                            .enumerate()
                            .min_by(|a, b| {
                                (a.1 .1 - cell.x1)
                                    .abs()
                                    .total_cmp(&(b.1 .1 - cell.x1).abs())
                            })
                            .filter(|&(_, &(_, ix1))| {
                                (ix1 - cell.x1).abs() <= COL_X_TOL && ix1 > cell.x0 + 1.0
                            })
                            .map(|(_, &(_, ix1))| ix1);
                        if let Some(rx) = snapped_right {
                            cell.x1 = rx;
                        } else if let Some((cs_right, _)) = col_intervals
                            .iter()
                            .enumerate()
                            .min_by(|a, b| {
                                (a.1 .0 - cell.x1)
                                    .abs()
                                    .total_cmp(&(b.1 .0 - cell.x1).abs())
                            })
                            .filter(|&(cs_right, &(ix0, _))| {
                                cs_right > 0
                                    && (ix0 - cell.x1).abs() <= COL_X_TOL
                                    && col_intervals[cs_right - 1].1 > cell.x0 + 1.0
                            })
                        {
                            cell.x1 = col_intervals[cs_right - 1].1;
                        }
                    }
                };
                snap_band_cells(&mut tables[i].cells, &a_cols);
                let mut b_cells = std::mem::take(&mut tables[j].cells);
                snap_band_cells(&mut b_cells, &b_cols);
                tables[i].cells.extend(synth_cells);
                tables[i].cells.append(&mut b_cells);
                if let Some(ub) = tables[i].cells.iter().copied().reduce(|a, b| a.union(&b)) {
                    tables[i].bbox = ub;
                }
                alive[j] = false;
                was_merged[i] = true;
                did_merge = true;
                merged_any = true;
                break;
            }
            if merged_any {
                break;
            }
        }
    }

    if !did_merge {
        return Vec::new();
    }

    let mut slots: Vec<Option<DetectedTable>> = tables.drain(..).map(Some).collect();
    let mut kept = Vec::with_capacity(order.len());
    let mut merged_indices = Vec::new();
    for idx in order {
        if alive[idx] {
            if let Some(t) = slots[idx].take() {
                if was_merged[idx] {
                    merged_indices.push(kept.len());
                }
                kept.push(t);
            }
        }
    }
    *tables = kept;
    merged_indices
}

/// Public helper: count distinct row `top` bands in a detected table's cell list.
pub fn table_row_count(table: &DetectedTable) -> usize {
    distinct_row_count(&table.cells)
}

/// Recover a ruled table's header row when its top horizontal rule is omitted
/// (common in Word/PDF exports where vertical dividers extend upward above the
/// first closed grid rule to separate the header cells).
fn extend_unclosed_headers(tables: Vec<DetectedTable>, geom: &PageGeometry) -> Vec<DetectedTable> {
    const MIN_HDR_H: f64 = 8.0;
    const MAX_HDR_H: f64 = 80.0;
    let v_lines: Vec<BBox> = geom
        .lines
        .iter()
        .filter(|l| {
            !l.style.is_invisible() && l.bbox.width() <= 3.0 && l.bbox.height() >= MIN_HDR_H
        })
        .map(|l| l.bbox)
        .collect();
    if v_lines.is_empty() {
        return tables;
    }

    tables
        .into_iter()
        .map(|mut tbl| {
            if distinct_row_count(&tbl.cells) < 2 {
                return tbl;
            }
            let y_top = tbl.bbox.top;
            let cols = cluster_by(&tbl.cells, |c| c.x0, SNAP_TOLERANCE);
            if cols.len() < 2 {
                return tbl;
            }
            let mut col_bounds: Vec<(f64, f64)> = cols
                .iter()
                .map(|g| {
                    let x0 = g
                        .iter()
                        .map(|&i| tbl.cells[i].x0)
                        .fold(f64::INFINITY, f64::min);
                    let x1 = g
                        .iter()
                        .map(|&i| tbl.cells[i].x1)
                        .fold(f64::NEG_INFINITY, f64::max);
                    (x0, x1)
                })
                .collect();
            col_bounds.sort_by(|a, b| a.0.total_cmp(&b.0));

            let internal_xs: Vec<f64> = col_bounds.iter().skip(1).map(|c| c.0).collect();
            let mut matched_dividers: Vec<(f64, f64)> = Vec::new(); // (x, top)
            for vl in &v_lines {
                if (vl.bottom - y_top).abs() > SNAP_TOLERANCE {
                    continue;
                }
                let h = vl.height();
                if !(MIN_HDR_H..=MAX_HDR_H).contains(&h) {
                    continue;
                }
                if let Some(&ix) = internal_xs
                    .iter()
                    .find(|&&ix| (vl.x0 - ix).abs() <= SNAP_TOLERANCE)
                {
                    matched_dividers.push((ix, vl.top));
                }
            }
            if matched_dividers.len() < 2 {
                return tbl;
            }
            let y_hdr = matched_dividers
                .iter()
                .map(|&(_, t)| t)
                .fold(f64::INFINITY, f64::min);
            if y_hdr >= y_top - MIN_HDR_H {
                return tbl;
            }
            // Only split the header row at internal boundaries where a vertical
            // divider actually exists, preserving multi-column header spans.
            let mut hdr_splits: Vec<f64> = matched_dividers.iter().map(|&(x, _)| x).collect();
            hdr_splits.sort_by(f64::total_cmp);
            hdr_splits.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOLERANCE);
            let mut prev_x = tbl.bbox.x0;
            for sx in hdr_splits {
                if sx > prev_x + SNAP_TOLERANCE && sx < tbl.bbox.x1 - SNAP_TOLERANCE {
                    tbl.cells.push(BBox::new(prev_x, y_hdr, sx, y_top));
                    prev_x = sx;
                }
            }
            if tbl.bbox.x1 > prev_x + SNAP_TOLERANCE {
                tbl.cells.push(BBox::new(prev_x, y_hdr, tbl.bbox.x1, y_top));
            }
            tbl.bbox = tbl
                .bbox
                .union(&BBox::new(tbl.bbox.x0, y_hdr, tbl.bbox.x1, y_top));
            tbl
        })
        .collect()
}

/// Recover a ruled table's bottom row when its closing bottom horizontal rule
/// is omitted (mirror of [`extend_unclosed_headers`]: vertical column dividers
/// extend downward below the last closed horizontal rule).
fn extend_unclosed_footers(tables: Vec<DetectedTable>, geom: &PageGeometry) -> Vec<DetectedTable> {
    const MIN_FTR_H: f64 = 8.0;
    const MAX_FTR_H: f64 = 45.0;
    let v_lines: Vec<BBox> = geom
        .lines
        .iter()
        .filter(|l| {
            !l.style.is_invisible() && l.bbox.width() <= 3.5 && l.bbox.height() >= MIN_FTR_H
        })
        .map(|l| l.bbox)
        .collect();
    if v_lines.is_empty() {
        return tables;
    }

    tables
        .into_iter()
        .map(|mut tbl| {
            if distinct_row_count(&tbl.cells) < 2 {
                return tbl;
            }
            let y_bot = tbl.bbox.bottom;
            let col_bounds = clustered_col_bounds(&tbl.cells);
            if col_bounds.len() < 2 {
                return tbl;
            }
            let internal_xs: Vec<f64> = col_bounds.iter().skip(1).map(|c| c.0).collect();
            let mut matched_dividers: Vec<(f64, f64)> = Vec::new(); // (x, bottom)
            for vl in &v_lines {
                let vx = (vl.x0 + vl.x1) * 0.5;
                if (vl.top - y_bot).abs() > SNAP_TOLERANCE {
                    continue;
                }
                let h = vl.height();
                if !(MIN_FTR_H..=MAX_FTR_H).contains(&h) {
                    continue;
                }
                if let Some(&ix) = internal_xs
                    .iter()
                    .find(|&&ix| (vx - ix).abs() <= SNAP_TOLERANCE)
                {
                    matched_dividers.push((ix, vl.bottom));
                }
            }
            if matched_dividers.len() < 2 {
                return tbl;
            }
            let y_ftr = matched_dividers
                .iter()
                .map(|&(_, b)| b)
                .fold(f64::NEG_INFINITY, f64::max);
            if y_ftr <= y_bot + MIN_FTR_H {
                return tbl;
            }
            let mut ftr_splits: Vec<f64> = matched_dividers.iter().map(|&(x, _)| x).collect();
            ftr_splits.sort_by(f64::total_cmp);
            ftr_splits.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOLERANCE);
            let mut prev_x = tbl.bbox.x0;
            for sx in ftr_splits {
                if sx > prev_x + SNAP_TOLERANCE && sx < tbl.bbox.x1 - SNAP_TOLERANCE {
                    tbl.cells.push(BBox::new(prev_x, y_bot, sx, y_ftr));
                    prev_x = sx;
                }
            }
            if tbl.bbox.x1 > prev_x + SNAP_TOLERANCE {
                tbl.cells.push(BBox::new(prev_x, y_bot, tbl.bbox.x1, y_ftr));
            }
            tbl.bbox = tbl
                .bbox
                .union(&BBox::new(tbl.bbox.x0, y_bot, tbl.bbox.x1, y_ftr));
            tbl
        })
        .collect()
}

/// Merge a detached 1-row table (e.g. a shaded header bar sitting just above a
/// borderless or booktabs table) into the top of `target` when x-extents align
/// and column counts match. Returns `true` if merged.
pub fn try_merge_header_strip(strip: &DetectedTable, target: &mut DetectedTable) -> bool {
    if distinct_row_count(&strip.cells) != 1 || distinct_row_count(&target.cells) < 2 {
        return false;
    }
    let gap = target.bbox.top - strip.bbox.bottom;
    let strip_h = strip.bbox.height().max(8.0);
    if gap < -SNAP_TOLERANCE || gap > (strip_h * 1.2).max(16.0) {
        return false;
    }
    let overlap_w =
        (strip.bbox.x1.min(target.bbox.x1) - strip.bbox.x0.max(target.bbox.x0)).max(0.0);
    let min_w = strip.bbox.width().min(target.bbox.width()).max(1.0);
    if overlap_w / min_w < 0.75 {
        return false;
    }
    let strip_cols = distinct_col_count(&strip.cells);
    let target_col_clusters = cluster_by(&target.cells, |c| c.x0, SNAP_TOLERANCE);
    if strip_cols != target_col_clusters.len() || strip_cols < 2 {
        return false;
    }
    // Snap each header cell to the corresponding column index of `target` by
    // unifying x-bounds across all rows in that column, so slight padding offsets
    // between filled header rects and borderless text columns never spawn extra
    // phantom columns.
    let mut s_cells = strip.cells.clone();
    s_cells.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let mut t_col_bounds: Vec<(usize, f64, f64)> = target_col_clusters
        .iter()
        .enumerate()
        .map(|(ci, g)| {
            let x0 = g
                .iter()
                .map(|&i| target.cells[i].x0)
                .fold(f64::INFINITY, f64::min);
            let x1 = g
                .iter()
                .map(|&i| target.cells[i].x1)
                .fold(f64::NEG_INFINITY, f64::max);
            (ci, x0, x1)
        })
        .collect();
    t_col_bounds.sort_by(|a, b| a.1.total_cmp(&b.1));
    let h_top = s_cells.iter().map(|c| c.top).fold(f64::INFINITY, f64::min);
    let h_bot = s_cells
        .iter()
        .map(|c| c.bottom)
        .fold(f64::NEG_INFINITY, f64::max);

    for (pos, &(ci, tx0, tx1)) in t_col_bounds.iter().enumerate() {
        let sc = s_cells[pos];
        let ux0 = sc.x0.min(tx0);
        let ux1 = sc.x1.max(tx1);
        for &idx in &target_col_clusters[ci] {
            target.cells[idx].x0 = ux0;
            target.cells[idx].x1 = ux1;
        }
        target.cells.push(BBox::new(ux0, h_top, ux1, h_bot));
    }
    target.bbox = target.bbox.union(&strip.bbox);
    true
}

/// Count distinct column `x0` bands inside a detected table's cell list.
fn distinct_col_count(cells: &[BBox]) -> usize {
    let mut xs: Vec<f64> = cells.iter().map(|c| c.x0).collect();
    xs.sort_by(f64::total_cmp);
    let mut count = 0usize;
    let mut last = f64::NEG_INFINITY;
    for x in xs {
        if count == 0 || x - last > INTERSECTION_TOLERANCE {
            count += 1;
            last = x;
        }
    }
    count
}

/// Reject single-column background frames spanning most of a page (e.g. a
/// flyer painted as two stacked full-width white rectangles).
fn filter_degenerate_tables(
    tables: Vec<DetectedTable>,
    page_width: f64,
    page_height: f64,
) -> Vec<DetectedTable> {
    let page_area = (page_width.max(1.0)) * (page_height.max(1.0));
    tables
        .into_iter()
        .filter(|t| {
            let cols = distinct_col_count(&t.cells);
            !(cols <= 1 && t.bbox.area() >= page_area * 0.45)
        })
        .collect()
}

/// Drop tables that are geometrically contained inside a larger table (e.g.
/// inner cell highlight/padding boxes whose edges did not share corners with
/// the enclosing cell border).
fn dedup_nested_tables(tables: Vec<DetectedTable>) -> Vec<DetectedTable> {
    let n = tables.len();
    if n < 2 {
        return tables;
    }
    let mut drop_mask = vec![false; n];
    for i in 0..n {
        let a = tables[i].bbox;
        let area_a = a.area();
        if area_a <= 0.0 {
            continue;
        }
        for (j, tbl_b) in tables.iter().enumerate() {
            if i == j {
                continue;
            }
            let b = tbl_b.bbox;
            let area_b = b.area();
            if area_b <= area_a * 1.05 {
                continue;
            }
            let ix = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
            let iy = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0.0);
            if ix * iy >= area_a * 0.90 {
                drop_mask[i] = true;
                break;
            }
        }
    }
    tables
        .into_iter()
        .enumerate()
        .filter_map(|(i, t)| (!drop_mask[i]).then_some(t))
        .collect()
}

/// Count distinct row `top` bands inside a detected table's cell list.
fn distinct_row_count(cells: &[BBox]) -> usize {
    let mut tops: Vec<f64> = cells.iter().map(|c| c.top).collect();
    tops.sort_by(f64::total_cmp);
    let mut count = 0usize;
    let mut last = f64::NEG_INFINITY;
    for t in tops {
        if count == 0 || t - last > INTERSECTION_TOLERANCE {
            count += 1;
            last = t;
        }
    }
    count
}

/// Drop isolated 1-row ruled strips that belong to a vertical stack of >= 2
/// horizontally aligned strips (zebra-striped tables with alternating shaded
/// rectangles and no outer vertical borders). Releasing those strips lets
/// [`find_borderless_tables`] recover both shaded and unshaded rows as one
/// cohesive table instead of fragmented 1-row tables.
fn filter_zebra_strips(tables: Vec<DetectedTable>) -> Vec<DetectedTable> {
    let n = tables.len();
    if n < 2 {
        return tables;
    }
    let is_single_row: Vec<bool> = tables
        .iter()
        .map(|t| distinct_row_count(&t.cells) == 1)
        .collect();
    let mut drop_mask = vec![false; n];
    for i in 0..n {
        if !is_single_row[i] {
            continue;
        }
        let a = tables[i].bbox;
        if a.width() < 20.0 || a.height() <= 0.0 || a.width() < a.height() * 2.0 {
            continue;
        }
        let mut stacked = false;
        for j in 0..n {
            if i == j || !is_single_row[j] {
                continue;
            }
            let b = tables[j].bbox;
            let overlap_w = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
            let min_w = a.width().min(b.width()).max(1.0);
            let v_gap = if b.top >= a.bottom {
                b.top - a.bottom
            } else if a.top >= b.bottom {
                a.top - b.bottom
            } else {
                0.0
            };
            let max_h = a.height().max(b.height());
            if overlap_w / min_w >= 0.6 && v_gap <= max_h * 4.5 {
                stacked = true;
                break;
            }
        }
        if stacked {
            drop_mask[i] = true;
        }
    }
    tables
        .into_iter()
        .enumerate()
        .filter_map(|(i, t)| (!drop_mask[i]).then_some(t))
        .collect()
}

/// Detect classic booktabs-style tables framed by >= 3 horizontal rules with
/// matching `[x0, x1]` spans and no vertical grid lines. Supports 2-row tables
/// (e.g. header + single summary row) as well as multi-row academic tables.
pub fn find_booktabs_tables(
    geom: &PageGeometry,
    frags: &[&Fragment],
    chars: &[Char],
    claimed_boxes: &[BBox],
) -> Vec<DetectedTable> {
    const MIN_RULE_WIDTH: f64 = 40.0;
    const RULE_MAX_HEIGHT: f64 = 3.0;
    const X_MATCH_TOL: f64 = 6.0;

    if frags.len() < 4 {
        return Vec::new();
    }

    // Collect horizontal rules (both stroked lines and visible thin filled rects)
    // and filled non-white header bars (which supply a virtual mid-rule at
    // `bar.bottom` when paired with matching top and bottom rules).
    let mut all_rules: Vec<(f64, f64, f64)> = Vec::new(); // (y, x0, x1)
    let mut header_bars: Vec<BBox> = Vec::new();
    for l in &geom.lines {
        if l.style.is_invisible() {
            continue;
        }
        let b = l.bbox;
        if b.width() >= MIN_RULE_WIDTH && b.height() <= RULE_MAX_HEIGHT {
            all_rules.push(((b.top + b.bottom) * 0.5, b.x0, b.x1));
        }
    }
    for r in &geom.rects {
        if r.style.is_invisible() || (r.style.is_filled_only() && r.style.is_white_fill()) {
            continue;
        }
        let b = r.bbox;
        if b.width() >= MIN_RULE_WIDTH && b.height() <= RULE_MAX_HEIGHT {
            all_rules.push(((b.top + b.bottom) * 0.5, b.x0, b.x1));
        } else if r.style.filled
            && !r.style.is_white_fill()
            && b.width() >= MIN_RULE_WIDTH
            && b.height() > RULE_MAX_HEIGHT
            && b.height() <= 60.0
        {
            header_bars.push(b);
        }
    }
    if all_rules.len() < 2 {
        return Vec::new();
    }

    // Group full-width rules with matching [x0, x1] span.
    let mut groups: Vec<Vec<(f64, f64, f64)>> = Vec::new();
    for rule in &all_rules {
        if let Some(g) = groups.iter_mut().find(|g| {
            let (_, gx0, gx1) = g[0];
            (rule.1 - gx0).abs() <= X_MATCH_TOL && (rule.2 - gx1).abs() <= X_MATCH_TOL
        }) {
            if !g.iter().any(|r| (r.0 - rule.0).abs() < 2.0) {
                g.push(*rule);
            }
        } else {
            groups.push(vec![*rule]);
        }
    }

    let mut out: Vec<DetectedTable> = Vec::new();
    let mut sizes: Vec<f64> = frags
        .iter()
        .map(|f| f.size)
        .filter(|s| s.is_finite() && *s > 0.0)
        .collect();
    let em = median_f64(&mut sizes).unwrap_or(9.0);
    let x_gap_min = (em * 0.45).max(3.0);

    for mut g in groups {
        if g.len() < 2 {
            continue;
        }
        g.sort_by(|a, b| a.0.total_cmp(&b.0));

        // Split into contiguous table rule clusters (gap <= 220pt between adjacent rules).
        let mut start = 0usize;
        while start < g.len() {
            let mut end = start + 1;
            while end < g.len() && g[end].0 - g[end - 1].0 <= 220.0 {
                end += 1;
            }
            let cluster = &g[start..end];
            start = end;
            if cluster.len() < 2 {
                continue;
            }
            let y_top = cluster.first().unwrap().0;
            let y_bot = cluster.last().unwrap().0;
            let x0 = cluster.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
            let x1 = cluster
                .iter()
                .map(|r| r.2)
                .fold(f64::NEG_INFINITY, f64::max);

            // Include interior partial rules (`\cmidrule` segments) whose spans
            // lie inside [x0, x1] and vertically between y_top and y_bot.
            let mut y_levels: Vec<f64> = cluster.iter().map(|r| r.0).collect();
            let mut partial_interior_ys: Vec<f64> = Vec::new();
            for &(ry, rx0, rx1) in &all_rules {
                if ry > y_top + 2.0
                    && ry < y_bot - 2.0
                    && rx0 >= x0 - X_MATCH_TOL
                    && rx1 <= x1 + X_MATCH_TOL
                {
                    if !y_levels.iter().any(|&ly| (ly - ry).abs() < 2.0) {
                        y_levels.push(ry);
                    }
                    let is_partial = (rx1 - rx0) < (x1 - x0) - X_MATCH_TOL;
                    if is_partial && !partial_interior_ys.iter().any(|&iy| (iy - ry).abs() < 2.0) {
                        partial_interior_ys.push(ry);
                    }
                }
            }
            partial_interior_ys.sort_by(f64::total_cmp);
            // A filled non-white header bar matching [x0, x1] at y_top provides
            // a virtual mid-rule at `bar.bottom` when no stroked mid-rule exists.
            let shaded_hdr_bot: Option<f64> = if y_levels.len() < 3 {
                header_bars
                    .iter()
                    .find(|hb| {
                        (hb.x0 - x0).abs() <= X_MATCH_TOL
                            && (hb.x1 - x1).abs() <= X_MATCH_TOL
                            && (hb.top - y_top).abs() <= 4.0
                            && hb.bottom > y_top + RULE_MAX_HEIGHT
                            && hb.bottom < y_bot - 12.0
                    })
                    .map(|hb| hb.bottom)
            } else {
                None
            };
            let has_mid_rule = y_levels.len() >= 3 || shaded_hdr_bot.is_some();
            let tbl_box = BBox::new(x0, y_top, x1, y_bot);
            if claimed_boxes.iter().any(|cb| {
                let ix = (tbl_box.x1.min(cb.x1) - tbl_box.x0.max(cb.x0)).max(0.0);
                let iy = (tbl_box.bottom.min(cb.bottom) - tbl_box.top.max(cb.top)).max(0.0);
                ix * iy > tbl_box.area() * 0.25
            }) {
                continue;
            }

            // Gather fragments inside the framed rectangle (with tiny vertical slack).
            let inside: Vec<&Fragment> = frags
                .iter()
                .copied()
                .filter(|f| {
                    let cy = (f.top + f.bottom) * 0.5;
                    let cx = (f.x0 + f.x1) * 0.5;
                    cy >= y_top - 1.0 && cy <= y_bot + 1.0 && cx >= x0 - 4.0 && cx <= x1 + 4.0
                })
                .collect();
            if inside.len() < 4 {
                continue;
            }

            // Group fragments into visual rows.
            let mut by_row: BTreeMap<usize, Vec<&Fragment>> = BTreeMap::new();
            for &f in &inside {
                by_row.entry(f.row).or_default().push(f);
            }
            let mut rows: Vec<(f64, f64, Vec<&Fragment>)> = by_row
                .into_values()
                .map(|mut rfs| {
                    rfs.sort_by(|a, b| a.x0.total_cmp(&b.x0));
                    let rt = rfs.iter().map(|f| f.top).fold(f64::INFINITY, f64::min);
                    let rb = rfs
                        .iter()
                        .map(|f| f.bottom)
                        .fold(f64::NEG_INFINITY, f64::max);
                    (rt, rb, rfs)
                })
                .collect();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            if rows.len() < 2 {
                continue;
            }

            // Project vertical whitespace across fragments to recover column boundaries.
            let lo = inside.iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
            let hi = inside
                .iter()
                .map(|f| f.x1)
                .fold(f64::NEG_INFINITY, f64::max);
            if !lo.is_finite() || hi <= lo {
                continue;
            }

            if let Some(hdr_bot) = shaded_hdr_bot {
                // Shaded-header + 2-rule table: project columns from the body
                // rows below `hdr_bot` so a spanning title header never masks
                // the body column gutter.
                let body_rows: Vec<(f64, f64, Vec<&Fragment>)> = rows
                    .iter()
                    .filter(|r| (r.0 + r.1) * 0.5 > hdr_bot + 1.0)
                    .cloned()
                    .collect();
                let hdr_rows: Vec<(f64, f64, Vec<&Fragment>)> = rows
                    .iter()
                    .filter(|r| (r.0 + r.1) * 0.5 <= hdr_bot + 1.0)
                    .cloned()
                    .collect();
                if body_rows.len() < 2 || hdr_rows.is_empty() {
                    continue;
                }
                let b_frags: Vec<&Fragment> =
                    body_rows.iter().flat_map(|r| r.2.iter().copied()).collect();
                if b_frags.len() < 4 {
                    continue;
                }
                let blo = b_frags.iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
                let bhi = b_frags
                    .iter()
                    .map(|f| f.x1)
                    .fold(f64::NEG_INFINITY, f64::max);
                if !blo.is_finite() || bhi <= blo {
                    continue;
                }
                let Some(cov) = Coverage::project(blo, bhi, b_frags.iter().map(|f| (f.x0, f.x1)))
                else {
                    continue;
                };
                let body_gaps = cov.interior_runs(0, x_gap_min);
                if body_gaps.is_empty() {
                    continue;
                }
                let bounds: Vec<f64> = body_gaps.iter().map(|(a, b)| (a + b) / 2.0).collect();
                let num_cols = bounds.len() + 1;
                let mut col_x0 = vec![f64::INFINITY; num_cols];
                let mut col_x1 = vec![f64::NEG_INFINITY; num_cols];
                let mut body_multi_hits = 0usize;
                for r in &body_rows {
                    let mut hit = vec![false; num_cols];
                    for f in &r.2 {
                        let mid = (f.x0 + f.x1) * 0.5;
                        let ci = bounds.iter().take_while(|&&b| mid >= b).count();
                        let left_b = if ci == 0 {
                            f64::NEG_INFINITY
                        } else {
                            bounds[ci - 1] + 0.6
                        };
                        let right_b = bounds.get(ci).map_or(f64::INFINITY, |&b| b - 0.6);
                        let fx0 = f.x0.max(left_b);
                        let fx1 = f.x1.min(right_b);
                        if fx1 > fx0 {
                            col_x0[ci] = col_x0[ci].min(fx0);
                            col_x1[ci] = col_x1[ci].max(fx1);
                        }
                        hit[ci] = true;
                    }
                    if hit.iter().filter(|&&h| h).count() >= 2 {
                        body_multi_hits += 1;
                    }
                }
                if body_multi_hits < 2 || body_multi_hits * 2 < body_rows.len() {
                    continue;
                }
                let active_cols: Vec<usize> = (0..num_cols)
                    .filter(|&c| col_x0[c].is_finite() && col_x1[c] > col_x0[c])
                    .collect();
                let mut col_spans: Vec<(f64, f64)> = active_cols
                    .iter()
                    .map(|&c| (col_x0[c], col_x1[c]))
                    .collect();
                if col_spans.len() < 2 {
                    continue;
                }
                // Gutter midpoint intervals derived from the body columns so
                // slightly wider column headers above narrow numeric cells stay
                // multi-column instead of collapsing into `<th colspan="N">`.
                let gutter_mids: Vec<f64> = col_spans
                    .windows(2)
                    .map(|w| (w[0].1 + w[1].0) * 0.5)
                    .collect();
                let span_x0 = col_spans[0].0.min(blo) - 0.5;
                let span_x1 = col_spans.last().unwrap().1.max(bhi) + 0.5;
                let mut cells =
                    Vec::with_capacity((hdr_rows.len() + body_rows.len()) * col_spans.len());
                let mut hdr_row_modes: Vec<(f64, f64, bool)> = Vec::with_capacity(hdr_rows.len());
                for &(rt, rb, ref rfs) in &hdr_rows {
                    let mut hit = vec![false; col_spans.len()];
                    let mut hdr_ext = col_spans.clone();
                    let all_col_pure = rfs.iter().all(|f| {
                        let mid = (f.x0 + f.x1) * 0.5;
                        let ci = gutter_mids.iter().take_while(|&&g| mid >= g).count();
                        let left_b = if ci == 0 {
                            f64::NEG_INFINITY
                        } else {
                            gutter_mids[ci - 1]
                        };
                        let right_b = gutter_mids.get(ci).copied().unwrap_or(f64::INFINITY);
                        if f.x0 >= left_b && f.x1 <= right_b {
                            hit[ci] = true;
                            hdr_ext[ci].0 = hdr_ext[ci].0.min(f.x0.max(left_b + 0.6));
                            hdr_ext[ci].1 = hdr_ext[ci].1.max(f.x1.min(right_b - 0.6));
                            true
                        } else {
                            false
                        }
                    });
                    let multi_col = all_col_pure && hit.iter().filter(|&&h| h).count() >= 2;
                    if multi_col {
                        for c in 0..col_spans.len() {
                            col_spans[c].0 = col_spans[c].0.min(hdr_ext[c].0);
                            col_spans[c].1 = col_spans[c].1.max(hdr_ext[c].1);
                        }
                    }
                    hdr_row_modes.push((rt, rb, multi_col));
                }
                for (rt, rb, multi_col) in hdr_row_modes {
                    if multi_col {
                        for &(cx0, cx1) in &col_spans {
                            cells.push(BBox::new(cx0 - 0.5, rt - 0.2, cx1 + 0.5, rb + 0.2));
                        }
                    } else {
                        // Spanning title header across all columns.
                        let sx0 = span_x0.min(col_spans[0].0 - 0.5);
                        let sx1 = span_x1.max(col_spans.last().unwrap().1 + 0.5);
                        cells.push(BBox::new(sx0, rt - 0.2, sx1, rb + 0.2));
                    }
                }
                for &(rt, rb, _) in &body_rows {
                    for &(cx0, cx1) in &col_spans {
                        cells.push(BBox::new(cx0 - 0.5, rt - 0.2, cx1 + 0.5, rb + 0.2));
                    }
                }
                if let Some(bbox) = cells.iter().copied().reduce(|a, b| a.union(&b)) {
                    out.push(DetectedTable { cells, bbox });
                }
                continue;
            }

            if !has_mid_rule {
                // Two-rule table (top + bottom rule, no mid rule): require a
                // multi-fragment header row and short single-column body labels
                // (never a boxed paragraph).
                let table_w = (x1 - x0).max(1.0);
                let body_short = rows[1..].iter().all(|r| {
                    let rw = r.2.iter().map(|f| f.x1).fold(f64::NEG_INFINITY, f64::max)
                        - r.2.iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
                    rw < table_w * 0.55
                });
                let two_col_clean_gutter = rows.len() >= 3
                    && rows[0].2.len() >= 2
                    && rows[1..].iter().filter(|r| r.2.len() >= 2).count() * 2 >= rows.len() - 1;
                if rows.len() < 3 || rows[0].2.len() < 2 || (!body_short && !two_col_clean_gutter) {
                    continue;
                }
                let mut gaps = Coverage::project(lo, hi, inside.iter().map(|f| (f.x0, f.x1)))
                    .map(|cov| cov.interior_runs(0, x_gap_min))
                    .unwrap_or_default();
                if gaps.is_empty() && !chars.is_empty() {
                    // Fall back to character-level X-projection when a wide cell
                    // label sits just under the fragment-merge threshold of the
                    // next column (e.g. `montmorillonite/smectite` 7.3pt before `100`).
                    let char_spans = chars
                        .iter()
                        .filter(|c| {
                            let cy = (c.top + c.bottom) * 0.5;
                            let cx = (c.x0 + c.x1) * 0.5;
                            !c.text.is_whitespace()
                                && cy >= y_top - 1.0
                                && cy <= y_bot + 1.0
                                && cx >= x0 - 4.0
                                && cx <= x1 + 4.0
                        })
                        .map(|c| (c.x0, c.x1));
                    let c_gap_min = (em * 0.65).max(4.5);
                    gaps = Coverage::project(lo, hi, char_spans)
                        .map(|cov| cov.interior_runs(0, c_gap_min))
                        .unwrap_or_default();
                }
                if gaps.is_empty() {
                    continue;
                }
                let bounds: Vec<f64> = gaps.iter().map(|(a, b)| (a + b) / 2.0).collect();
                let num_cols = bounds.len() + 1;
                if num_cols < 2 {
                    continue;
                }
                let mut col_x0 = vec![f64::INFINITY; num_cols];
                let mut col_x1 = vec![f64::NEG_INFINITY; num_cols];
                for r in &rows {
                    for f in &r.2 {
                        let mid = (f.x0 + f.x1) * 0.5;
                        let ci = bounds.iter().take_while(|&&b| mid >= b).count();
                        let left_b = if ci == 0 {
                            f64::NEG_INFINITY
                        } else {
                            bounds[ci - 1] + 0.6
                        };
                        let right_b = bounds.get(ci).map_or(f64::INFINITY, |&b| b - 0.6);
                        let fx0 = f.x0.max(left_b);
                        let fx1 = f.x1.min(right_b);
                        if fx1 > fx0 {
                            col_x0[ci] = col_x0[ci].min(fx0);
                            col_x1[ci] = col_x1[ci].max(fx1);
                        }
                    }
                }
                let col_spans: Vec<(f64, f64)> = (0..num_cols)
                    .filter(|&c| col_x0[c].is_finite() && col_x1[c] > col_x0[c])
                    .map(|c| (col_x0[c], col_x1[c]))
                    .collect();
                if col_spans.len() < 2 {
                    continue;
                }
                let mut cells = Vec::with_capacity(rows.len() * col_spans.len());
                // Merge consecutive rows whose glyph boxes literally overlap
                // vertically (e.g. a vertically centered label spanning a
                // 2-line header row) so centered labels are never split into
                // separate spurious rows.
                let mut r_spans: Vec<(f64, f64)> = Vec::with_capacity(rows.len());
                for &(rt, rb, _) in &rows {
                    if let Some(prev) = r_spans.last_mut() {
                        if prev.1 > rt + 1.0 {
                            prev.1 = prev.1.max(rb);
                            continue;
                        }
                    }
                    r_spans.push((rt, rb));
                }
                for &(rt, rb) in &r_spans {
                    for &(cx0, cx1) in &col_spans {
                        cells.push(BBox::new(cx0 - 0.5, rt - 0.2, cx1 + 0.5, rb + 0.2));
                    }
                }
                if let Some(bbox) = cells.iter().copied().reduce(|a, b| a.union(&b)) {
                    out.push(DetectedTable { cells, bbox });
                }
                continue;
            }

            // Reject full-width prose bands: require >= 2 fragments on at least 2 rows.
            if rows.iter().filter(|r| r.2.len() >= 2).count() < 2 {
                continue;
            }

            // When spanning header rows (above the lowest header `\cmidrule`) mask
            // sub-column gutters, project column boundaries over the body rows below it.
            let proj_from_rows = |slice: &[(f64, f64, Vec<&Fragment>)]| -> Vec<(f64, f64)> {
                let s_frags: Vec<&Fragment> =
                    slice.iter().flat_map(|r| r.2.iter().copied()).collect();
                if s_frags.len() < 4 {
                    return Vec::new();
                }
                let slo = s_frags.iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
                let shi = s_frags
                    .iter()
                    .map(|f| f.x1)
                    .fold(f64::NEG_INFINITY, f64::max);
                if !slo.is_finite() || shi <= slo {
                    return Vec::new();
                }
                let Some(cov) = Coverage::project(slo, shi, s_frags.iter().map(|f| (f.x0, f.x1)))
                else {
                    return Vec::new();
                };
                cov.interior_runs(0, x_gap_min)
            };

            let mut gaps = proj_from_rows(&rows);
            if !partial_interior_ys.is_empty() {
                // Only exclude header rows above a real partial `\cmidrule`
                // (never drop full-width table headers).
                let mut best_gaps = gaps.clone();
                for &ry in &partial_interior_ys {
                    let body_start = rows.iter().position(|r| (r.0 + r.1) * 0.5 > ry);
                    if let Some(bi) = body_start {
                        if rows.len() - bi >= 2 {
                            let body_gaps = proj_from_rows(&rows[bi..]);
                            if body_gaps.len() > best_gaps.len() {
                                best_gaps = body_gaps;
                                break;
                            }
                        }
                    }
                }
                gaps = best_gaps;
            }
            if gaps.is_empty() {
                continue;
            }
            let bounds: Vec<f64> = gaps.iter().map(|(a, b)| (a + b) / 2.0).collect();
            let num_cols = bounds.len() + 1;
            if num_cols < 2 {
                continue;
            }
            // Verify there is real horizontal alignment (not stacked prose sentences).
            // Clamp each column's x-extent to its gutter bounds so a single wide
            // spanning header fragment cannot bleed across neighbours and force
            // spurious `colspan` on every row in `extract_spanned_table`.
            let mut col_x0 = vec![f64::INFINITY; num_cols];
            let mut col_x1 = vec![f64::NEG_INFINITY; num_cols];
            let mut row_cols_hit = 0usize;
            for r in &rows {
                let mut hit = vec![false; num_cols];
                for f in &r.2 {
                    let mid = (f.x0 + f.x1) * 0.5;
                    let ci = bounds.iter().take_while(|&&b| mid >= b).count();
                    let left_b = if ci == 0 {
                        f64::NEG_INFINITY
                    } else {
                        bounds[ci - 1] + 0.6
                    };
                    let right_b = bounds.get(ci).map_or(f64::INFINITY, |&b| b - 0.6);
                    let fx0 = f.x0.max(left_b);
                    let fx1 = f.x1.min(right_b);
                    if fx1 > fx0 {
                        col_x0[ci] = col_x0[ci].min(fx0);
                        col_x1[ci] = col_x1[ci].max(fx1);
                    }
                    hit[ci] = true;
                }
                if hit.iter().filter(|&&h| h).count() >= 2 {
                    row_cols_hit += 1;
                }
            }
            if row_cols_hit < 2 || row_cols_hit * 2 < rows.len() {
                continue;
            }
            let _ = chars; // reserved for future cell-level text veto if needed
            let col_spans: Vec<(f64, f64)> = (0..num_cols)
                .filter(|&c| col_x0[c].is_finite() && col_x1[c] > col_x0[c])
                .map(|c| (col_x0[c], col_x1[c]))
                .collect();
            if col_spans.len() < 2 {
                continue;
            }
            // When full-width horizontal rules divide the table into multiple
            // bands and every band has at most 1 visual row populating column 0,
            // those rules separate multi-line wrapped rows (e.g. slide tables)
            // rather than header/body blocks. Merge visual rows within each band.
            let mut row_spans: Vec<(f64, f64)> = if cluster.len() >= 3 && !col_spans.is_empty() {
                let first_col_right = col_spans[0].1;
                let mut bands: Vec<Vec<usize>> = vec![Vec::new(); cluster.len() - 1];
                for (ri, r) in rows.iter().enumerate() {
                    let cy = (r.0 + r.1) * 0.5;
                    let bi = cluster
                        .windows(2)
                        .position(|w| cy >= w[0].0 - 1.0 && cy <= w[1].0 + 1.0);
                    if let Some(b) = bi {
                        bands[b].push(ri);
                    }
                }
                let is_row_divider_table = bands.iter().filter(|b| !b.is_empty()).count() >= 2
                    && bands.iter().any(|b| b.len() >= 2)
                    && bands.iter().all(|b| {
                        let col0_rows = b
                            .iter()
                            .filter(|&&ri| {
                                rows[ri]
                                    .2
                                    .iter()
                                    .any(|f| (f.x0 + f.x1) * 0.5 <= first_col_right + 1.0)
                            })
                            .count();
                        col0_rows <= 1
                    });
                if is_row_divider_table {
                    let mut merged_rows: Vec<(f64, f64)> = Vec::new();
                    for b in bands {
                        if b.is_empty() {
                            continue;
                        }
                        let rt = b.iter().map(|&ri| rows[ri].0).fold(f64::INFINITY, f64::min);
                        let rb = b
                            .iter()
                            .map(|&ri| rows[ri].1)
                            .fold(f64::NEG_INFINITY, f64::max);
                        merged_rows.push((rt, rb));
                    }
                    merged_rows
                } else {
                    rows.iter().map(|&(rt, rb, _)| (rt, rb)).collect()
                }
            } else {
                rows.iter().map(|&(rt, rb, _)| (rt, rb)).collect()
            };
            // De-overlap consecutive row bands (e.g. a vertically centered
            // header label spanning a 2-line header) so characters are never
            // duplicated into two adjacent rows.
            for rw in 0..row_spans.len().saturating_sub(1) {
                if row_spans[rw].1 > row_spans[rw + 1].0 {
                    let mid = (row_spans[rw].1 + row_spans[rw + 1].0) * 0.5;
                    row_spans[rw].1 = mid;
                    row_spans[rw + 1].0 = mid;
                }
            }

            let mut cells = Vec::with_capacity(row_spans.len() * col_spans.len());
            for &(rt, rb) in &row_spans {
                for &(cx0, cx1) in &col_spans {
                    cells.push(BBox::new(cx0 - 0.5, rt - 0.2, cx1 + 0.5, rb + 0.2));
                }
            }
            if let Some(bbox) = cells.iter().copied().reduce(|a, b| a.union(&b)) {
                out.push(DetectedTable { cells, bbox });
            }
        }
    }
    out
}

/// Organize a table's cells into a row-major grid of cell rects (mirrors
/// `Table.rows`): distinct sorted `top`s are rows, distinct sorted `x0`s are
/// columns; each grid slot holds the cell whose (top, x0) matches, or None.
pub fn table_to_grid(table: &DetectedTable) -> Vec<Vec<Option<BBox>>> {
    // Rows and columns are CLUSTERED with the same tolerance every other stage
    // in this file uses. Exact `f64` equality here — while `snap_edges` ran at
    // 3 pt — spawned a phantom row or column for any cell whose top/x0 missed by
    // a hair, and every other slot in it became a `None` hole in the Markdown.
    let rows = cluster_by(&table.cells, |c| c.top, SNAP_TOLERANCE);
    let cols = cluster_by(&table.cells, |c| c.x0, SNAP_TOLERANCE);

    // Index maps, so placing a cell is O(1) instead of a linear `position()`
    // scan per cell per axis.
    let mut row_of = vec![0usize; table.cells.len()];
    let mut col_of = vec![0usize; table.cells.len()];
    for (ri, group) in rows.iter().enumerate() {
        for &i in group {
            row_of[i] = ri;
        }
    }
    for (ci, group) in cols.iter().enumerate() {
        for &i in group {
            col_of[i] = ci;
        }
    }

    // First cell wins a contested slot, and the contention is reported. Blind
    // assignment silently dropped the loser: two cells clustering to the same
    // (row, col) is not a rendering detail, it means the row/column clustering was
    // wrong for this table, and that is exactly the signal that was missing.
    let mut grid: Vec<Vec<Option<BBox>>> = vec![vec![None; cols.len()]; rows.len()];
    let mut collisions = 0usize;
    for (i, cell) in table.cells.iter().enumerate() {
        let slot = &mut grid[row_of[i]][col_of[i]];
        if slot.is_some() {
            collisions += 1;
            continue;
        }
        *slot = Some(*cell);
    }
    if collisions > 0 {
        eprintln!(
            "[!] table at {:?}: {collisions} of {} cells collided in a {}x{} grid \
             (row/column clustering is ambiguous here); keeping the first of each",
            table.bbox.as_tuple(),
            table.cells.len(),
            rows.len(),
            cols.len()
        );
    }
    grid
}

/// The page's chars ordered by vertical centre, which is what
/// [`extract_table_cells`] binary-searches. Built once per page by the caller.
pub fn sort_by_vertical_mid(chars: &[crate::text::Char]) -> Vec<&crate::text::Char> {
    let v_mid = |c: &crate::text::Char| (c.top + c.bottom) / 2.0;
    let mut by_mid: Vec<&crate::text::Char> = chars.iter().collect();
    by_mid.sort_by(|a, b| v_mid(a).total_cmp(&v_mid(b)));
    by_mid
}

/// One cell in an extracted table, carrying optional `rowspan` / `colspan`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SpannedCell {
    /// 0-based starting row index.
    pub row: usize,
    /// 0-based starting column index.
    pub col: usize,
    /// Number of vertical grid rows spanned (`>= 1`).
    pub rowspan: usize,
    /// Number of horizontal grid columns spanned (`>= 1`).
    pub colspan: usize,
    /// Trimmed text content of the cell.
    pub text: String,
}

/// Complete extracted table representation supporting both flat grids and merged spans.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SpannedTable {
    /// Number of grid rows.
    pub num_rows: usize,
    /// Number of grid columns.
    pub num_cols: usize,
    /// Anchor cells with `(row, col, rowspan, colspan, text)`.
    pub cells: Vec<SpannedCell>,
    /// Flat row-major grid of text (covered span slots beyond the anchor are `None`).
    pub grid_text: Vec<Vec<Option<String>>>,
    /// Whether any cell spans multiple rows or columns (`rowspan > 1 || colspan > 1`).
    pub has_spans: bool,
}

/// Extract table text with explicit `rowspan` / `colspan` span detection on `DetectedTable`.
pub fn extract_spanned_table(table: &DetectedTable, by_mid: &[&crate::text::Char]) -> SpannedTable {
    use crate::text::{extract_text, TextTolerance};

    if table.cells.is_empty() {
        return SpannedTable {
            num_rows: 0,
            num_cols: 0,
            cells: Vec::new(),
            grid_text: Vec::new(),
            has_spans: false,
        };
    }

    let row_clusters = cluster_by(&table.cells, |c| c.top, SNAP_TOLERANCE);
    let col_clusters = cluster_by(&table.cells, |c| c.x0, SNAP_TOLERANCE);
    let num_rows = row_clusters.len();
    let num_cols = col_clusters.len();

    let mut row_of = vec![0usize; table.cells.len()];
    let mut row_starts = Vec::with_capacity(num_rows);
    for (ri, group) in row_clusters.iter().enumerate() {
        let mut r_top = f64::INFINITY;
        for &i in group {
            row_of[i] = ri;
            r_top = r_top.min(table.cells[i].top);
        }
        row_starts.push(r_top);
    }

    let mut col_of = vec![0usize; table.cells.len()];
    let mut col_starts = Vec::with_capacity(num_cols);
    for (ci, group) in col_clusters.iter().enumerate() {
        let mut c_x0 = f64::INFINITY;
        for &i in group {
            col_of[i] = ci;
            c_x0 = c_x0.min(table.cells[i].x0);
        }
        col_starts.push(c_x0);
    }

    let mut grid_bbox: Vec<Vec<Option<BBox>>> = vec![vec![None; num_cols]; num_rows];
    let mut collisions = 0usize;
    for (i, cell) in table.cells.iter().enumerate() {
        let slot = &mut grid_bbox[row_of[i]][col_of[i]];
        if slot.is_some() {
            collisions += 1;
            continue;
        }
        *slot = Some(*cell);
    }
    if collisions > 0 {
        eprintln!(
            "[!] spanned table at {:?}: {collisions} of {} cells collided in a {}x{} grid; keeping the first of each",
            table.bbox.as_tuple(),
            table.cells.len(),
            num_rows,
            num_cols
        );
    }

    let v_mid = |c: &crate::text::Char| (c.top + c.bottom) / 2.0;
    let mut grid_text: Vec<Vec<Option<String>>> = vec![vec![None; num_cols]; num_rows];
    let mut cells_out: Vec<SpannedCell> = Vec::new();
    let mut covered = vec![vec![false; num_cols]; num_rows];

    for (r, row_boxes) in grid_bbox.iter().enumerate() {
        let present: Vec<&BBox> = row_boxes.iter().filter_map(|c| c.as_ref()).collect();
        if present.is_empty() {
            continue;
        }
        let rb_y0 = present.iter().map(|c| c.top).fold(f64::INFINITY, f64::min);
        let rb_y1 = present
            .iter()
            .map(|c| c.bottom)
            .fold(f64::NEG_INFINITY, f64::max);
        let lo = by_mid.partition_point(|c| v_mid(c) < rb_y0);
        let hi = by_mid.partition_point(|c| v_mid(c) < rb_y1);
        let band_chars: Vec<&crate::text::Char> = by_mid[lo..hi].to_vec();

        for (c, cell_opt) in row_boxes.iter().enumerate() {
            if covered[r][c] {
                continue;
            }
            let (cbox, synthetic) = match cell_opt {
                Some(b) => (*b, false),
                None => {
                    // Recover unmapped cells on rows where an intersection edge
                    // broke (e.g. a 0.75pt hairline gap on alternating rows) and
                    // no spanning cell covers `(r, c)`. Only emitted if the
                    // grid slot actually contains text.
                    let sx0 = col_starts[c];
                    let sx1 = col_starts.get(c + 1).copied().unwrap_or(table.bbox.x1);
                    let sy0 = rb_y0;
                    let sy1 = row_starts.get(r + 1).copied().unwrap_or(rb_y1).min(rb_y1);
                    if sx1 <= sx0 || sy1 <= sy0 {
                        continue;
                    }
                    (BBox::new(sx0, sy0, sx1, sy1), true)
                }
            };
            let cell_chars: Vec<&crate::text::Char> = band_chars
                .iter()
                .copied()
                .filter(|ch| {
                    let h = (ch.x0 + ch.x1) / 2.0;
                    let v = v_mid(ch);
                    h >= cbox.x0 && h < cbox.x1 && v >= cbox.top && v < cbox.bottom
                })
                .collect();
            if synthetic && cell_chars.is_empty() {
                continue;
            }
            let (colspan, rowspan) = if synthetic {
                (1usize, 1usize)
            } else {
                let mut cs = 1usize;
                while c + cs < num_cols && cbox.x1 > col_starts[c + cs] + SNAP_TOLERANCE {
                    cs += 1;
                }
                let mut rs = 1usize;
                while r + rs < num_rows && cbox.bottom > row_starts[r + rs] + SNAP_TOLERANCE {
                    rs += 1;
                }
                (cs, rs)
            };

            // Detect false `colspan > 1` merged background fills (e.g. a single
            // shaded header bar spanning two columns whose internal vertical
            // divider is only drawn in data rows below). Split only where a
            // wide full-height vertical whitespace gutter lies near the child
            // column boundary, so genuine centered spanning headers are kept
            // intact.
            if colspan > 1 && !cell_chars.is_empty() {
                let split_xs = find_colspan_internal_splits(&cell_chars, &col_starts, c, colspan);
                if !split_xs.is_empty() {
                    let mut seg_start = c;
                    let mut x_lo = f64::NEG_INFINITY;
                    let mut emitted_any = false;
                    let mut segments: Vec<(usize, usize, f64, f64)> = Vec::new();
                    for &(split_col, split_x) in &split_xs {
                        segments.push((seg_start, split_col - seg_start, x_lo, split_x));
                        seg_start = split_col;
                        x_lo = split_x;
                    }
                    segments.push((seg_start, (c + colspan) - seg_start, x_lo, f64::INFINITY));

                    // Require at least 2 child segments to hold non-whitespace text.
                    let populated_segs = segments
                        .iter()
                        .filter(|&&(_, _, slo, shi)| {
                            cell_chars.iter().any(|ch| {
                                if ch.text.is_whitespace() {
                                    return false;
                                }
                                let mid = (ch.x0 + ch.x1) * 0.5;
                                mid >= slo && mid < shi
                            })
                        })
                        .count();
                    if populated_segs >= 2 {
                        for &(sc, scs, slo, shi) in &segments {
                            let sub_chars: Vec<&crate::text::Char> = cell_chars
                                .iter()
                                .copied()
                                .filter(|ch| {
                                    let mid = (ch.x0 + ch.x1) * 0.5;
                                    mid >= slo && mid < shi
                                })
                                .collect();
                            let sub_text = if sub_chars.is_empty() {
                                String::new()
                            } else {
                                extract_text(&sub_chars, TextTolerance::default())
                            };
                            for row in covered.iter_mut().take((r + rowspan).min(num_rows)).skip(r)
                            {
                                row[sc..(sc + scs).min(num_cols)].fill(true);
                            }
                            grid_text[r][sc] = Some(sub_text.clone());
                            cells_out.push(SpannedCell {
                                row: r,
                                col: sc,
                                rowspan,
                                colspan: scs,
                                text: sub_text,
                            });
                            emitted_any = true;
                        }
                    }
                    if emitted_any {
                        continue;
                    }
                }
            }

            let text = if cell_chars.is_empty() {
                String::new()
            } else {
                extract_text(&cell_chars, TextTolerance::default())
            };
            for row in covered.iter_mut().take((r + rowspan).min(num_rows)).skip(r) {
                row[c..(c + colspan).min(num_cols)].fill(true);
            }
            grid_text[r][c] = Some(text.clone());
            cells_out.push(SpannedCell {
                row: r,
                col: c,
                rowspan,
                colspan,
                text,
            });
        }
    }

    // Collapse redundant covered rows that have zero anchor cells (e.g. when
    // a vertically centered 1-line header splits a 2-line header row and leaves
    // an empty `<tr></tr>` row spanned by every column above).
    let mut active_rows = vec![false; num_rows];
    for cell in &cells_out {
        if cell.row < num_rows {
            active_rows[cell.row] = true;
        }
    }
    if active_rows.iter().any(|&a| !a) && active_rows.iter().any(|&a| a) {
        let mut row_pref = vec![0usize; num_rows + 1];
        for (ri, &a) in active_rows.iter().enumerate() {
            row_pref[ri + 1] = row_pref[ri] + usize::from(a);
        }
        let new_num_rows = row_pref[num_rows];
        let mut new_grid: Vec<Vec<Option<String>>> = vec![vec![None; num_cols]; new_num_rows];
        for cell in &mut cells_out {
            let r_end = (cell.row + cell.rowspan).min(num_rows);
            let nr = row_pref[cell.row];
            let nr_end = row_pref[r_end];
            cell.row = nr;
            cell.rowspan = nr_end.saturating_sub(nr).max(1);
            if cell.row < new_num_rows && cell.col < num_cols {
                new_grid[cell.row][cell.col] = Some(cell.text.clone());
            }
        }
        let has_spans = cells_out.iter().any(|c| c.rowspan > 1 || c.colspan > 1);
        return SpannedTable {
            num_rows: new_num_rows,
            num_cols,
            cells: cells_out,
            grid_text: new_grid,
            has_spans,
        };
    }

    let has_spans = cells_out.iter().any(|c| c.rowspan > 1 || c.colspan > 1);
    SpannedTable {
        num_rows,
        num_cols,
        cells: cells_out,
        grid_text,
        has_spans,
    }
}

/// Find `(child_col_idx, split_x)` pairs inside a `colspan > 1` cell where a
/// wide full-height vertical whitespace gap aligns close to an internal child
/// column boundary `col_starts[col + k]`.
fn find_colspan_internal_splits(
    cell_chars: &[&crate::text::Char],
    col_starts: &[f64],
    col: usize,
    colspan: usize,
) -> Vec<(usize, f64)> {
    let mut non_ws_lo = f64::INFINITY;
    let mut non_ws_hi = f64::NEG_INFINITY;
    let mut sizes: Vec<f64> = Vec::with_capacity(cell_chars.len());
    let mut spans: Vec<(f64, f64)> = Vec::with_capacity(cell_chars.len());
    for ch in cell_chars {
        if ch.text.is_whitespace() {
            continue;
        }
        non_ws_lo = non_ws_lo.min(ch.x0);
        non_ws_hi = non_ws_hi.max(ch.x1);
        spans.push((ch.x0, ch.x1));
        if ch.size.is_finite() && ch.size > 0.0 {
            sizes.push(ch.size);
        }
    }
    if spans.len() < 2 || !non_ws_lo.is_finite() || non_ws_hi <= non_ws_lo {
        return Vec::new();
    }
    let em = median_f64(&mut sizes).unwrap_or(10.0);
    let min_gap = (em * 1.1).max(8.0);
    let Some(cov) = Coverage::project(non_ws_lo, non_ws_hi, spans.into_iter()) else {
        return Vec::new();
    };
    let gaps = cov.interior_runs(0, min_gap);
    if gaps.is_empty() {
        return Vec::new();
    }
    let mut splits = Vec::new();
    for k in 1..colspan {
        let bx = col_starts[col + k];
        // Allow small padding/alignment offset (e.g. text shifted ~4-6pt left of border).
        if let Some(&(ga, gb)) = gaps
            .iter()
            .filter(|&&(ga, gb)| ga <= bx + 6.0 && gb >= bx - 6.0)
            .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
        {
            splits.push((col + k, (ga + gb) * 0.5));
        }
    }
    splits
}

/// Extract a table's cell text into a grid of `Option<String>`, mirroring
/// pdfplumber `Table.extract`: for each row (grouped by cell top), take chars
/// whose center falls in the row bbox, then per cell take the chars in that
/// cell and run the ported word-based `extract_text`. Empty cells -> Some("");
/// grid holes (no cell) -> None.
pub fn extract_table_cells(
    table: &DetectedTable,
    by_mid: &[&crate::text::Char],
) -> Vec<Vec<Option<String>>> {
    use crate::text::{extract_text, TextTolerance};

    let grid = table_to_grid(table);
    let mut out: Vec<Vec<Option<String>>> = Vec::with_capacity(grid.len());

    // `by_mid` is the page's chars pre-sorted by vertical centre (see
    // [`sort_by_vertical_mid`]), so each row binary-searches its own band instead
    // of rescanning the page. The sort itself is the caller's, hoisted out of here:
    // done per table it was an O(page_chars log page_chars) sort per table, and a
    // page of stacked tables paid it once each.
    let v_mid = |c: &crate::text::Char| (c.top + c.bottom) / 2.0;

    for row in &grid {
        // Row bbox = union of the row's present cells.
        let present: Vec<&BBox> = row.iter().filter_map(|c| c.as_ref()).collect();
        if present.is_empty() {
            out.push(row.iter().map(|_| None).collect());
            continue;
        }
        let row_bbox = present
            .iter()
            .map(|c| **c)
            .reduce(|a, b| a.union(&b))
            .expect("checked non-empty above");
        let (rb_x0, rb_top, rb_x1, rb_bottom) = row_bbox.as_tuple();
        // Half-open on the far edges, matching pdfplumber's `char_in_bbox`.
        let lo = by_mid.partition_point(|c| v_mid(c) < rb_top);
        let hi = by_mid.partition_point(|c| v_mid(c) < rb_bottom);
        let row_chars: Vec<&crate::text::Char> = by_mid[lo..hi]
            .iter()
            .copied()
            .filter(|c| {
                let h = (c.x0 + c.x1) / 2.0;
                h >= rb_x0 && h < rb_x1
            })
            .collect();

        let mut arr: Vec<Option<String>> = Vec::with_capacity(row.len());
        for cell in row {
            match cell {
                None => arr.push(None),
                Some(cbox) => {
                    let cell_chars: Vec<&crate::text::Char> = row_chars
                        .iter()
                        .copied()
                        .filter(|c| {
                            let h = (c.x0 + c.x1) / 2.0;
                            let v = v_mid(c);
                            h >= cbox.x0 && h < cbox.x1 && v >= cbox.top && v < cbox.bottom
                        })
                        .collect();
                    if cell_chars.is_empty() {
                        arr.push(Some(String::new()));
                    } else {
                        arr.push(Some(extract_text(&cell_chars, TextTolerance::default())));
                    }
                }
            }
        }
        out.push(arr);
    }
    out
}

struct BorderlessRow<'a> {
    frags: Vec<&'a Fragment>,
    top: f64,
    bottom: f64,
}

/// Detect borderless (whitespace-aligned) tables from unowned text fragments.
///
/// Finds maximal vertical runs of multi-fragment rows whose x-projections
/// partition cleanly into `K >= 2` non-overlapping columns, while vetoing
/// multi-column wrapped prose, bar charts, and bulleted/numbered lists.
///
/// `header_strips` supplies any detached 1-row ruled/shaded header strips
/// sitting on the page so a pure-numeric data body directly beneath a header
/// bar is not mistaken for bar-chart axis labels.
pub fn find_borderless_tables(frags: &[&Fragment], chars: &[Char]) -> Vec<DetectedTable> {
    find_borderless_tables_with_headers(frags, chars, &[])
}

/// Variant of [`find_borderless_tables`] that accounts for detached 1-row
/// header strips positioned directly above candidate numeric table bodies.
pub fn find_borderless_tables_with_headers(
    frags: &[&Fragment],
    chars: &[Char],
    header_strips: &[DetectedTable],
) -> Vec<DetectedTable> {
    if frags.len() < 6 {
        return Vec::new();
    }

    // Group fragments by their `top`-clustered row id, then order top-to-bottom.
    let mut by_row: BTreeMap<usize, Vec<&Fragment>> = BTreeMap::new();
    for &f in frags {
        by_row.entry(f.row).or_default().push(f);
    }

    let mut rows: Vec<BorderlessRow<'_>> = by_row
        .into_values()
        .map(|mut rfs| {
            rfs.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let top = rfs.iter().map(|f| f.top).fold(f64::INFINITY, f64::min);
            let bottom = rfs
                .iter()
                .map(|f| f.bottom)
                .fold(f64::NEG_INFINITY, f64::max);
            BorderlessRow {
                frags: rfs,
                top,
                bottom,
            }
        })
        .collect();
    rows.sort_by(|a, b| a.top.total_cmp(&b.top));

    if rows.len() < 3 {
        return Vec::new();
    }

    let mut heights: Vec<f64> = frags
        .iter()
        .map(|f| f.bottom - f.top)
        .filter(|h| *h > 0.0 && h.is_finite())
        .collect();
    let line_height = median_f64(&mut heights).unwrap_or(10.0);
    let mut sizes: Vec<f64> = frags
        .iter()
        .map(|f| f.size)
        .filter(|s| s.is_finite() && *s > 0.0)
        .collect();
    let em = median_f64(&mut sizes).unwrap_or(line_height);
    let x_gap_min = (em * 0.8).max(4.0);

    // Compute typical row-to-row pitch across multi-fragment pairs.
    let mut pitches: Vec<f64> = Vec::new();
    for w in rows.windows(2) {
        if w[0].frags.len() >= 2 && w[1].frags.len() >= 2 {
            let dp = w[1].top - w[0].top;
            if dp > 0.0 && dp <= line_height * 4.0 {
                pitches.push(dp);
            }
        }
    }
    let typical_pitch = median_f64(&mut pitches).unwrap_or(line_height * 1.4);
    let max_row_gap = (typical_pitch * 2.2).max(line_height * 2.8);

    // Partition into maximal runs of >=2-fragment anchor rows, allowing tightly
    // wrapped 1-fragment continuation lines to stay attached so multi-line
    // borderless table cells stay grouped with their logical row.
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut consumed_end = 0usize;
    while i < rows.len() {
        if rows[i].frags.len() < 2 {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let mut last_anchor = i;
        while j < rows.len() {
            let gap_from_prev = rows[j].top - rows[j - 1].top;
            if gap_from_prev > max_row_gap {
                break;
            }
            if rows[j].frags.len() >= 2 {
                last_anchor = j;
                j += 1;
                continue;
            }
            let wrap_gap = rows[j].top - rows[j - 1].bottom;
            if wrap_gap <= line_height * 0.95 {
                j += 1;
            } else {
                break;
            }
        }
        // Include at most one trailing continuation candidate directly after `last_anchor`.
        let run_start = i;
        let run_end = (last_anchor + 2).min(j);
        let run = &rows[run_start..run_end];
        let anchor_count = run.iter().filter(|r| r.frags.len() >= 2).count();
        let prev_row = (run_start > consumed_end).then(|| &rows[run_start - 1]);
        i = last_anchor + 1;

        if anchor_count == 1 {
            // Recover a 2-row borderless table (1 aligned header row + 1
            // multi-column numeric/unit data row with >= 3 aligned columns).
            if let Some(hdr) = prev_row {
                if let Some(tbl) = try_build_two_row_borderless_table(
                    hdr,
                    &run[0],
                    chars,
                    typical_pitch,
                    line_height,
                ) {
                    out.push(tbl);
                    consumed_end = run_start + 1;
                    i = run_start + 1;
                }
            }
            continue;
        }

        if anchor_count < 3 {
            continue;
        }

        if let Some((tbl, next_i)) = try_build_borderless_table(
            run,
            prev_row,
            chars,
            x_gap_min,
            typical_pitch,
            line_height,
            header_strips,
        ) {
            out.push(tbl);
            i = run_start + next_i;
            consumed_end = i;
        }
    }

    out
}

/// Extract word-level `(x0, x1, text)` spans from a row's fragments using the
/// raw character stream (splitting at whitespace or inter-word gaps).
fn row_word_boxes(row: &BorderlessRow<'_>, chars: &[Char]) -> Vec<(f64, f64, String)> {
    let mut idxs: Vec<usize> = row
        .frags
        .iter()
        .flat_map(|f| f.chars.iter().copied())
        .collect();
    idxs.sort_unstable();
    idxs.dedup();
    let mut row_chars: Vec<&Char> = idxs.into_iter().map(|i| &chars[i]).collect();
    row_chars.sort_by(|a, b| a.x0.total_cmp(&b.x0));

    let mut words: Vec<(f64, f64, String)> = Vec::new();
    let mut cur_x0 = 0.0;
    let mut cur_x1 = 0.0;
    let mut cur_txt = String::new();
    let mut prev_x1: Option<f64> = None;
    let mut prev_size = 10.0;

    for ch in row_chars {
        if ch.text.is_whitespace() {
            if !cur_txt.is_empty() {
                words.push((cur_x0, cur_x1, std::mem::take(&mut cur_txt)));
            }
            prev_x1 = None;
            continue;
        }
        let gap_split = prev_x1.is_some_and(|px1| {
            let sz = if ch.size.is_finite() && ch.size > 0.0 {
                ch.size
            } else {
                prev_size
            };
            ch.forced_word_start || (ch.x0 - px1) >= (sz * 0.18).max(1.5)
        });
        if gap_split && !cur_txt.is_empty() {
            words.push((cur_x0, cur_x1, std::mem::take(&mut cur_txt)));
        }
        if cur_txt.is_empty() {
            cur_x0 = ch.x0;
        }
        cur_x1 = ch.x1;
        cur_txt.push(ch.text);
        prev_x1 = Some(ch.x1);
        if ch.size.is_finite() && ch.size > 0.0 {
            prev_size = ch.size;
        }
    }
    if !cur_txt.is_empty() {
        words.push((cur_x0, cur_x1, cur_txt));
    }
    words
}

/// Check whether `hdr` directly above a borderless table aligns as its column
/// header row (supporting left-edge-aligned headers even when inter-column
/// spaces in the header are narrow, like `Saccharometer DI Water ...`).
/// Returns `Some(updated_col_x_spans)` if matched.
fn match_header_above_borderless(
    hdr: &BorderlessRow<'_>,
    body_top: f64,
    col_spans: &[(usize, f64, f64)],
    chars: &[Char],
    typical_pitch: f64,
    line_height: f64,
) -> Option<Vec<(f64, f64)>> {
    let k = col_spans.len();
    if k < 2 {
        return None;
    }
    let gap = body_top - hdr.bottom;
    let max_hdr_gap = (typical_pitch * 1.8).max(line_height * 2.4);
    if gap < -2.0 || gap > max_hdr_gap {
        return None;
    }
    let words = row_word_boxes(hdr, chars);
    if words.len() < 2 {
        return None;
    }
    let body_lo = col_spans[0].1;
    let body_hi = col_spans[k - 1].2;
    let hdr_lo = words.first().unwrap().0;
    let hdr_hi = words.last().unwrap().1;
    let ov = (hdr_hi.min(body_hi) - hdr_lo.max(body_lo)).max(0.0);
    let min_w = (hdr_hi - hdr_lo).min(body_hi - body_lo).max(1.0);
    if ov / min_w < 0.70 || hdr_lo < body_lo - 30.0 {
        return None;
    }

    // Strategy 1: left-edge-aligned header words (`|word.x0 - col_x0[c]| <= 3pt`).
    // Every word must fall strictly inside `[col_x0[c] - 3, col_x0[c+1] - 0.5]`
    // with zero boundary-crossing words and at least 60% of columns anchored.
    let col_x0s: Vec<f64> = col_spans.iter().map(|c| c.1).collect();
    let mut left_anchored = vec![false; k];
    let mut col_hx0: Vec<f64> = col_spans.iter().map(|c| c.1).collect();
    let mut col_hx1: Vec<f64> = col_spans.iter().map(|c| c.2).collect();
    let mut left_ok = true;
    for &(wx0, wx1, _) in &words {
        // Assign to the last column whose `col_x0 <= wx0 + 3.0`.
        let ci = col_x0s.iter().rposition(|&cx0| wx0 >= cx0 - 3.0);
        let Some(c) = ci else {
            left_ok = false;
            break;
        };
        if c + 1 < k && wx1 > col_x0s[c + 1] + 0.5 {
            left_ok = false;
            break;
        }
        if (wx0 - col_x0s[c]).abs() <= 3.0 {
            left_anchored[c] = true;
        }
        col_hx0[c] = col_hx0[c].min(wx0);
        col_hx1[c] = col_hx1[c].max(wx1);
    }
    let anchored_count = left_anchored.iter().filter(|&&a| a).count();
    if left_ok && anchored_count >= 2 && anchored_count * 5 >= k * 3 {
        let mut unified = Vec::with_capacity(k);
        for c in 0..k {
            let ux0 = col_hx0[c];
            let max_x1 = if c + 1 < k {
                col_hx0[c + 1] - 0.5
            } else {
                f64::INFINITY
            };
            let ux1 = col_hx1[c].min(max_x1).max(ux0 + 1.0);
            unified.push((ux0, ux1));
        }
        return Some(unified);
    }
    None
}

/// Recover a 2-row borderless table consisting of 1 left-edge-aligned header
/// row directly above 1 multi-column data row (`>= 3` columns, at least 1
/// numeric/unit cell, and header words anchored tightly to data column x0s).
fn try_build_two_row_borderless_table(
    hdr: &BorderlessRow<'_>,
    data: &BorderlessRow<'_>,
    chars: &[Char],
    typical_pitch: f64,
    line_height: f64,
) -> Option<DetectedTable> {
    if data.frags.len() < 3 {
        return None;
    }
    let gap = data.top - hdr.bottom;
    if gap < -2.0 || gap > (typical_pitch * 1.6).max(line_height * 2.0) {
        return None;
    }
    let k = data.frags.len();
    let numeric_cols = data.frags.iter().filter(|f| f.digits > 0).count();
    if numeric_cols == 0 {
        return None;
    }
    let col_spans: Vec<(usize, f64, f64)> = data
        .frags
        .iter()
        .enumerate()
        .map(|(i, f)| (i, f.x0, f.x1))
        .collect();
    let unified = match_header_above_borderless(
        hdr,
        data.top,
        &col_spans,
        chars,
        typical_pitch,
        line_height,
    )?;
    // Require ALL columns to carry short header labels (1..=4 words).
    let hdr_words = row_word_boxes(hdr, chars);
    let mut hits = vec![0usize; k];
    for &(wx0, _, _) in &hdr_words {
        if let Some(ci) = unified.iter().rposition(|&(ux0, _)| wx0 >= ux0 - 3.0) {
            hits[ci] += 1;
        }
    }
    if hits.iter().any(|&h| h == 0 || h > 4) {
        return None;
    }
    let mut cells = Vec::with_capacity(2 * k);
    for &(ux0, ux1) in &unified {
        cells.push(BBox::new(
            ux0 - 0.5,
            hdr.top - 0.2,
            ux1 + 0.5,
            hdr.bottom + 0.2,
        ));
    }
    for &(ux0, ux1) in &unified {
        cells.push(BBox::new(
            ux0 - 0.5,
            data.top - 0.2,
            ux1 + 0.5,
            data.bottom + 0.2,
        ));
    }
    let bbox = cells.iter().copied().reduce(|a, b| a.union(&b))?;
    Some(DetectedTable { cells, bbox })
}

fn try_build_borderless_table(
    run: &[BorderlessRow<'_>],
    prev_row: Option<&BorderlessRow<'_>>,
    chars: &[Char],
    x_gap_min: f64,
    typical_pitch: f64,
    line_height: f64,
    header_strips: &[DetectedTable],
) -> Option<(DetectedTable, usize)> {
    let anchors: Vec<&BorderlessRow<'_>> = run.iter().filter(|r| r.frags.len() >= 2).collect();
    if anchors.len() < 3 {
        return None;
    }

    // Split before any interior 1-fragment row that spans across the table width
    // (e.g. a footnote or a full-width header line separating two stacked
    // borderless tables), so footnotes never vanish and two tables never merge.
    let last_anchor_pos = run.iter().rposition(|r| r.frags.len() >= 2).unwrap_or(0);
    let anchors_lo = anchors
        .iter()
        .flat_map(|r| r.frags.iter().map(|f| f.x0))
        .fold(f64::INFINITY, f64::min);
    let anchors_hi = anchors
        .iter()
        .flat_map(|r| r.frags.iter().map(|f| f.x1))
        .fold(f64::NEG_INFINITY, f64::max);
    let anchors_w = (anchors_hi - anchors_lo).max(1.0);
    if let Some(sp) = run
        .iter()
        .enumerate()
        .skip(1)
        .take(last_anchor_pos.saturating_sub(1))
        .find(|(_, r)| {
            if r.frags.len() != 1 {
                return false;
            }
            let f = r.frags[0];
            (f.x1 - f.x0) > anchors_w * 0.85 && f.ink >= 25
        })
        .map(|(idx, _)| idx)
    {
        if let Some((tbl, _)) = try_build_borderless_table(
            &run[..sp],
            prev_row,
            chars,
            x_gap_min,
            typical_pitch,
            line_height,
            header_strips,
        ) {
            return Some((tbl, sp + 1));
        }
        // Prefix failed (e.g. noise rows before a footnote); retry on the
        // trailing slice so a valid table below the footnote is never dropped.
        let (tbl, sub_next) = try_build_borderless_table(
            &run[sp + 1..],
            None,
            chars,
            x_gap_min,
            typical_pitch,
            line_height,
            header_strips,
        )?;
        return Some((tbl, sp + 1 + sub_next));
    }

    // Split before any interior row that repeats the header row verbatim
    // (handles two stacked identical-header tables without a wide gap).
    let norm_row = |r: &BorderlessRow<'_>| -> String {
        let mut idxs: Vec<usize> = r
            .frags
            .iter()
            .flat_map(|f| f.chars.iter().copied())
            .collect();
        idxs.sort_unstable();
        idxs.dedup();
        let slice: Vec<&Char> = idxs.into_iter().map(|i| &chars[i]).collect();
        crate::text::extract_text(&slice, crate::text::TextTolerance::default())
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let head_sig = norm_row(anchors[0]);
    if !head_sig.is_empty() {
        if let Some(sp) = run
            .iter()
            .enumerate()
            .skip(2)
            .find(|(_, r)| r.frags.len() >= 2 && norm_row(r) == head_sig)
            .map(|(idx, _)| idx)
        {
            if let Some((tbl, _)) = try_build_borderless_table(
                &run[..sp],
                prev_row,
                chars,
                x_gap_min,
                typical_pitch,
                line_height,
                header_strips,
            ) {
                return Some((tbl, sp));
            }
            let (tbl, sub_next) = try_build_borderless_table(
                &run[sp..],
                None,
                chars,
                x_gap_min,
                typical_pitch,
                line_height,
                header_strips,
            )?;
            return Some((tbl, sp + sub_next));
        }
    }
    let all_frags: Vec<&Fragment> = anchors
        .iter()
        .flat_map(|r| r.frags.iter().copied())
        .collect();
    let lo = all_frags.iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
    let hi = all_frags
        .iter()
        .map(|f| f.x1)
        .fold(f64::NEG_INFINITY, f64::max);
    if !lo.is_finite() || hi <= lo {
        return None;
    }

    let coverage = Coverage::project(lo, hi, all_frags.iter().map(|f| (f.x0, f.x1)))?;
    let gaps = coverage.interior_runs(0, x_gap_min);
    if gaps.is_empty() {
        return None;
    }

    let mut bounds: Vec<f64> = gaps.iter().map(|(a, b)| (a + b) / 2.0).collect();

    // A spanning group header in row 0 (e.g. "SHIPCALLS" centered over
    // "Foreign | Domestic") can mask a clean sub-column gutter across every
    // data row below. Re-project wide multi-fragment columns over `anchors[1..]`.
    if anchors.len() >= 4 {
        let initial_cols = bounds.len() + 1;
        let sub_gap_min = (x_gap_min * 0.6).max(3.0);
        let data_rows = &anchors[1..];
        let mut extra_bounds: Vec<f64> = Vec::new();
        for ci in 0..initial_cols {
            let left_b = if ci == 0 {
                f64::NEG_INFINITY
            } else {
                bounds[ci - 1]
            };
            let right_b = bounds.get(ci).copied().unwrap_or(f64::INFINITY);
            let mut multi_rows = 0usize;
            let mut sub_frags: Vec<&Fragment> = Vec::new();
            for r in data_rows {
                let in_col: Vec<&Fragment> = r
                    .frags
                    .iter()
                    .copied()
                    .filter(|f| {
                        let mid = (f.x0 + f.x1) * 0.5;
                        mid >= left_b && mid < right_b
                    })
                    .collect();
                if in_col.len() >= 2 {
                    multi_rows += 1;
                }
                sub_frags.extend(in_col);
            }
            if multi_rows * 5 >= data_rows.len() * 3 && sub_frags.len() >= 4 {
                let slo = sub_frags.iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
                let shi = sub_frags
                    .iter()
                    .map(|f| f.x1)
                    .fold(f64::NEG_INFINITY, f64::max);
                if slo.is_finite() && shi > slo {
                    if let Some(sub_cov) =
                        Coverage::project(slo, shi, sub_frags.iter().map(|f| (f.x0, f.x1)))
                    {
                        for (ga, gb) in sub_cov.interior_runs(0, sub_gap_min) {
                            let split = (ga + gb) * 0.5;
                            if split > left_b + 1.0 && split < right_b - 1.0 {
                                extra_bounds.push(split);
                            }
                        }
                    }
                }
            }
        }
        if !extra_bounds.is_empty() {
            bounds.extend(extra_bounds);
            bounds.sort_by(f64::total_cmp);
        }
    }

    let num_cols = bounds.len() + 1;
    if num_cols < 2 {
        return None;
    }

    let col_of = |f: &Fragment| -> usize {
        let mid = (f.x0 + f.x1) / 2.0;
        bounds.iter().take_while(|&&b| mid >= b).count()
    };

    // Map each anchor row's fragments into columns and verify multi-column coverage.
    let num_rows = anchors.len();
    let mut grid_frags: Vec<Vec<Vec<&Fragment>>> = vec![vec![Vec::new(); num_cols]; num_rows];
    let mut multi_col_rows = 0usize;
    for (ri, r) in anchors.iter().enumerate() {
        let mut cols_hit = vec![false; num_cols];
        for &f in &r.frags {
            let ci = col_of(f);
            grid_frags[ri][ci].push(f);
            cols_hit[ci] = true;
        }
        if cols_hit.iter().filter(|&&h| h).count() >= 2 {
            multi_col_rows += 1;
        }
    }
    if multi_col_rows < 3 || multi_col_rows * 4 < num_rows * 3 {
        return None;
    }

    // Tight x-bounds per column clamped to gutter boundaries (so a wide
    // spanning group header like `SHIPCALLS` over `Foreign | Domestic` never
    // bleeds across into the adjacent column and triggers a false `colspan`
    // that swallows the neighbour's data). Drop completely empty columns.
    let mut col_spans: Vec<(usize, f64, f64)> = Vec::new();
    for c in 0..num_cols {
        let left_b = if c == 0 {
            f64::NEG_INFINITY
        } else {
            bounds[c - 1] + 0.6
        };
        let right_b = bounds.get(c).map_or(f64::INFINITY, |&b| b - 0.6);
        let mut cx0 = f64::INFINITY;
        let mut cx1 = f64::NEG_INFINITY;
        let mut row_hits = 0usize;
        for row_cells in &grid_frags {
            if !row_cells[c].is_empty() {
                row_hits += 1;
                for f in &row_cells[c] {
                    let fx0 = f.x0.max(left_b);
                    let fx1 = f.x1.min(right_b);
                    if fx1 > fx0 {
                        cx0 = cx0.min(fx0);
                        cx1 = cx1.max(fx1);
                    }
                }
            }
        }
        if cx0.is_finite() && cx1 > cx0 && row_hits > 0 {
            col_spans.push((c, cx0, cx1));
        }
    }
    if col_spans.len() < 2 {
        return None;
    }

    // Collapse phantom shifted-header column pairs `(c, c+1)` where one column
    // holds ONLY the row-0 header text (zero data rows) and its neighbour holds
    // ONLY data rows (zero row-0 text), with a modest horizontal gap between them.
    if num_rows >= 3 {
        let mut idx = 0usize;
        while idx + 1 < col_spans.len() {
            let (c0, x0_a, x1_a) = col_spans[idx];
            let (c1, x0_b, x1_b) = col_spans[idx + 1];
            let a_r0 = !grid_frags[0][c0].is_empty();
            let b_r0 = !grid_frags[0][c1].is_empty();
            let a_body = grid_frags[1..]
                .iter()
                .filter(|rc| !rc[c0].is_empty())
                .count();
            let b_body = grid_frags[1..]
                .iter()
                .filter(|rc| !rc[c1].is_empty())
                .count();
            let gap_x = (x0_b - x1_a).max(0.0);
            let complementary = (!a_r0 && a_body >= 2 && b_r0 && b_body == 0)
                || (a_r0 && a_body == 0 && !b_r0 && b_body >= 2);
            if complementary && gap_x <= 30.0 {
                // Merge into the first slot and splice out the phantom neighbour.
                for row_cells in grid_frags.iter_mut().take(num_rows) {
                    let moved = std::mem::take(&mut row_cells[c1]);
                    row_cells[c0].extend(moved);
                }
                col_spans[idx] = (c0, x0_a.min(x0_b), x1_a.max(x1_b));
                col_spans.remove(idx + 1);
                continue;
            }
            idx += 1;
        }
    }
    if col_spans.len() < 2 {
        return None;
    }
    // Require at least 2 columns to participate in >=60% of rows.
    let strong_cols = col_spans
        .iter()
        .filter(|&&(c, _, _)| {
            let hits = grid_frags.iter().filter(|rc| !rc[c].is_empty()).count();
            hits * 5 >= num_rows * 3
        })
        .count();
    if strong_cols < 2 {
        return None;
    }

    // Helper: reconstruct trimmed cell text for a column slice using the
    // canonical word-based extractor (font-relative tolerance & forced starts).
    let cell_text_of = |fs: &[&Fragment]| -> String {
        let mut idxs: Vec<usize> = fs.iter().flat_map(|f| f.chars.iter().copied()).collect();
        idxs.sort_unstable();
        idxs.dedup();
        let slice: Vec<&Char> = idxs.into_iter().map(|i| &chars[i]).collect();
        crate::text::extract_text(&slice, crate::text::TextTolerance::default())
            .trim()
            .to_string()
    };

    // Veto list-marker first columns (e.g. "•" or "1." separated from text).
    let first_col_idx = col_spans[0].0;
    let mut marker_hits = 0usize;
    let mut first_nonempty = 0usize;
    for rc in &grid_frags {
        if rc[first_col_idx].is_empty() {
            continue;
        }
        let txt = cell_text_of(&rc[first_col_idx]);
        if txt.is_empty() {
            continue;
        }
        first_nonempty += 1;
        if lists::parse_marker(&txt).is_some() {
            marker_hits += 1;
        }
    }
    if first_nonempty > 0 && marker_hits * 2 >= first_nonempty {
        return None;
    }

    // Measure tabular vs wrapped-prose vs bar-chart signals per column.
    let mut max_digit_ratio = 0.0f64;
    let mut min_col_fill = f64::INFINITY;
    let mut all_word_counts: Vec<f64> = Vec::new();
    let mut col_word_medians: Vec<f64> = Vec::new();
    let mut nonempty_cells = 0usize;
    let mut numeric_cells = 0usize;
    let mut has_text_label_col = false;

    for &(c, cx0, cx1) in &col_spans {
        let col_w = (cx1 - cx0).max(1.0);
        let mut ink = 0usize;
        let mut digits = 0usize;
        let mut alphas = 0usize;
        let mut fills: Vec<f64> = Vec::new();
        let mut wcounts: Vec<f64> = Vec::new();
        let mut col_rows_hit = 0usize;
        for rc in &grid_frags {
            if rc[c].is_empty() {
                continue;
            }
            col_rows_hit += 1;
            nonempty_cells += 1;
            for f in &rc[c] {
                ink += f.ink;
                digits += f.digits;
            }
            let ctxt = cell_text_of(&rc[c]);
            let calpha = ctxt.chars().filter(|ch| ch.is_alphabetic()).count();
            alphas += calpha;
            let c_is_num = !ctxt.is_empty()
                && ctxt.chars().any(|ch| ch.is_ascii_digit())
                && ctxt.chars().all(|ch| {
                    ch.is_ascii_digit()
                        || ch.is_whitespace()
                        || matches!(
                            ch,
                            '.' | ',' | '%' | '+' | '-' | '$' | '€' | '£' | '¥' | '(' | ')' | '−'
                        )
                });
            if c_is_num {
                numeric_cells += 1;
            }
            let fx0 = rc[c].iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
            let fx1 = rc[c].iter().map(|f| f.x1).fold(f64::NEG_INFINITY, f64::max);
            fills.push(((fx1 - fx0) / col_w).clamp(0.0, 1.0));
            let wc = ctxt.split_whitespace().count() as f64;
            wcounts.push(wc);
            all_word_counts.push(wc);
        }
        if ink >= 6 {
            max_digit_ratio = max_digit_ratio.max(digits as f64 / ink as f64);
        }
        if col_rows_hit * 2 >= num_rows && ink >= 6 && alphas * 2 >= ink {
            has_text_label_col = true;
        }
        if let Some(mf) = median_f64(&mut fills) {
            min_col_fill = min_col_fill.min(mf);
        }
        col_word_medians.push(median_f64(&mut wcounts).unwrap_or(0.0));
    }

    let k = col_spans.len();
    let median_words = median_f64(&mut all_word_counts).unwrap_or(0.0);
    let fill_density = nonempty_cells as f64 / (num_rows * k).max(1) as f64;
    let all_numeric_ratio = numeric_cells as f64 / nonempty_cells.max(1) as f64;

    let run_top = anchors.first().map_or(0.0, |r| r.top);
    let has_header_strip_above = header_strips.iter().any(|s| {
        let gap = run_top - s.bbox.bottom;
        let strip_h = s.bbox.height().max(8.0);
        let overlap_w = (s.bbox.x1.min(hi) - s.bbox.x0.max(lo)).max(0.0);
        let min_w = s.bbox.width().min(hi - lo).max(1.0);
        gap >= -SNAP_TOLERANCE
            && gap <= (strip_h * 1.2).max(16.0)
            && overlap_w / min_w >= 0.75
            && distinct_col_count(&s.cells) == k
    });

    // Bar-chart veto: sparse floating numeric labels or sparse pure-numeric
    // axis-tick grids with no text label column and no header strip above.
    if (fill_density < 0.50 && all_numeric_ratio >= 0.75)
        || (all_numeric_ratio >= 0.90
            && k >= 2
            && !has_text_label_col
            && !has_header_strip_above
            && fill_density < 0.85)
    {
        return None;
    }

    // Wrapped-prose veto: <=3 columns with long wrapped lines, substantial
    // column fill, and low digit density.
    if k <= 3 && max_digit_ratio < 0.15 && min_col_fill >= 0.65 && median_words >= 3.0 {
        return None;
    }

    // Require a positive tabular signal.
    let has_numeric_col = max_digit_ratio >= 0.35;
    let compact_multi_col = (k >= 4 && median_words <= 3.0)
        || (k >= 4 && strong_cols >= k.saturating_sub(1) && fill_density >= 0.55)
        || (k == 3 && median_words <= 2.0);
    let two_col_short_cells = k == 2
        && num_rows >= 4
        && col_word_medians.get(1).copied().unwrap_or(9.0) <= 2.0
        && min_col_fill < 0.55;
    if !has_numeric_col && !compact_multi_col && !two_col_short_cells {
        return None;
    }

    // Rebuild merged gutter midpoints directly from `col_spans` so any
    // collapsed shifted-header pair `(c0, c1)` shares one contiguous interval
    // for continuation-line attachment and col-0 label detection below.
    let merged_bounds: Vec<f64> = col_spans
        .windows(2)
        .map(|w| (w[0].2 + w[1].1) * 0.5)
        .collect();
    let merged_col_of = |f: &Fragment| -> usize {
        let mid = (f.x0 + f.x1) * 0.5;
        merged_bounds.iter().take_while(|&&b| mid >= b).count()
    };

    // Merge multi-line continuation rows into their preceding logical row:
    // - 1-fragment wrapped lines fitting inside one column, OR
    // - multi-fragment wrapped lines on tight intra-cell leading where at most
    //   one of (prev, curr) carries a col-0 row label (handles vertically
    //   centered row labels like "Pack" spanning multi-line descriptions).
    let mut logical_rows: Vec<(f64, f64)> = Vec::with_capacity(anchors.len());
    let mut logical_has_col0: Vec<bool> = Vec::with_capacity(anchors.len());
    let mut consumed_trailing = false;
    let last_anchor_idx = run.iter().rposition(|r| r.frags.len() >= 2).unwrap_or(0);
    for (idx, r) in run.iter().enumerate() {
        if r.frags.len() >= 2 {
            let r_has_col0 = r.frags.iter().any(|f| merged_col_of(f) == 0);
            let r_has_num = r
                .frags
                .iter()
                .any(|f| f.digits > 0 && f.digits * 2 >= f.ink);
            let prev_has_col0 = logical_has_col0.last().copied().unwrap_or(false);
            let tight_gap = logical_rows
                .last()
                .is_some_and(|prev| r.top - prev.1 <= line_height * 0.65);
            let normal_wrap_gap = logical_rows
                .last()
                .is_some_and(|prev| r.top - prev.1 <= line_height * 0.95);
            let can_merge_wrapped = !r_has_num
                && ((prev_has_col0 && !r_has_col0 && normal_wrap_gap)
                    || (!prev_has_col0 && tight_gap && !has_numeric_col));
            if can_merge_wrapped {
                if let Some(prev) = logical_rows.last_mut() {
                    prev.1 = prev.1.max(r.bottom);
                }
                if let Some(flag) = logical_has_col0.last_mut() {
                    *flag |= r_has_col0;
                }
            } else {
                logical_rows.push((r.top, r.bottom));
                logical_has_col0.push(r_has_col0);
            }
            continue;
        }
        let f = r.frags[0];
        let fits_one_col = (0..col_spans.len()).position(|pos| {
            let left_b = if pos == 0 {
                f64::NEG_INFINITY
            } else {
                merged_bounds[pos - 1]
            };
            let right_b = merged_bounds.get(pos).copied().unwrap_or(f64::INFINITY);
            f.x0 >= left_b - 2.0 && f.x1 <= right_b + 2.0
        });
        if let (Some(pos), Some(prev)) = (fits_one_col, logical_rows.last_mut()) {
            if r.top - prev.1 <= line_height * 0.95 {
                prev.1 = prev.1.max(r.bottom);
                col_spans[pos].1 = col_spans[pos].1.min(f.x0);
                col_spans[pos].2 = col_spans[pos].2.max(f.x1);
                if idx > last_anchor_idx {
                    consumed_trailing = true;
                }
            }
        }
    }

    // If an immediately preceding row aligns as the table's column header row
    // (e.g. narrow inter-column spaces caused `extract_fragments` to merge the
    // header into 1 fragment), prepend it and widen column boxes cleanly without
    // creating overlaps.
    let attached_hdr = prev_row.and_then(|hdr| {
        let unified = match_header_above_borderless(
            hdr,
            logical_rows.first()?.0,
            &col_spans,
            chars,
            typical_pitch,
            line_height,
        )?;
        Some((hdr.top, hdr.bottom, unified))
    });

    // Build cell BBoxes with uniform column x0/x1 and logical row top/bottom
    // so `table_to_grid` produces a clean collision-free R x K grid.
    let mut cells: Vec<BBox> =
        Vec::with_capacity((logical_rows.len() + usize::from(attached_hdr.is_some())) * k);
    let final_x_spans: Vec<(f64, f64)> = if let Some((htop, hbot, ref unified)) = attached_hdr {
        for &(ux0, ux1) in unified {
            cells.push(BBox::new(ux0 - 0.5, htop - 0.2, ux1 + 0.5, hbot + 0.2));
        }
        unified.clone()
    } else {
        col_spans.iter().map(|&(_, cx0, cx1)| (cx0, cx1)).collect()
    };
    for rw in 0..logical_rows.len().saturating_sub(1) {
        if logical_rows[rw].1 > logical_rows[rw + 1].0 {
            let mid = (logical_rows[rw].1 + logical_rows[rw + 1].0) * 0.5;
            logical_rows[rw].1 = mid;
            logical_rows[rw + 1].0 = mid;
        }
    }
    for &(top, bottom) in &logical_rows {
        let r_top = top - 0.2;
        let r_bot = bottom + 0.2;
        for &(cx0, cx1) in &final_x_spans {
            cells.push(BBox::new(cx0 - 0.5, r_top, cx1 + 0.5, r_bot));
        }
    }
    let bbox = cells.iter().copied().reduce(|a, b| a.union(&b))?;
    let next_idx = if consumed_trailing {
        run.len()
    } else {
        last_anchor_idx + 1
    };
    Some((DetectedTable { cells, bbox }, next_idx))
}

fn median_f64(vals: &mut [f64]) -> Option<f64> {
    crate::geometry::median(vals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::VectorKind;
    use crate::pdf::{PageGeometry, VectorItem};

    fn line(x0: f64, top: f64, x1: f64, bottom: f64) -> VectorItem {
        VectorItem {
            bbox: BBox::new(x0, top, x1, bottom),
            kind: VectorKind::Line,
            pts: Vec::new(),
            style: crate::pdf::PathStyle::default(),
        }
    }

    fn empty_geom() -> PageGeometry {
        PageGeometry {
            width: 600.0,
            height: 800.0,
            images: vec![],
            lines: vec![],
            rects: vec![],
            curves: vec![],
        }
    }

    #[test]
    fn test_simple_2x2_grid_from_lines() {
        // A 2x2 grid: 3 horizontal + 3 vertical lines forming 4 cells.
        // x: 0,50,100 ; y(top): 0,50,100
        let mut geom = empty_geom();
        for &y in &[0.0, 50.0, 100.0] {
            geom.lines.push(line(0.0, y, 100.0, y)); // horizontal
        }
        for &x in &[0.0, 50.0, 100.0] {
            geom.lines.push(line(x, 0.0, x, 100.0)); // vertical
        }
        let tables = find_tables(&geom);
        assert_eq!(tables.len(), 1, "expected one table");
        assert_eq!(tables[0].cells.len(), 4, "expected 4 cells");
        let grid = table_to_grid(&tables[0]);
        assert_eq!(grid.len(), 2, "2 rows");
        assert_eq!(grid[0].len(), 2, "2 cols");
    }

    #[test]
    fn test_no_tables_when_no_edges() {
        let geom = empty_geom();
        assert!(find_tables(&geom).is_empty());
    }

    #[test]
    fn test_rect_borders_form_cells() {
        // Two stacked rects sharing an edge -> a 2-row, 1-col table (2 cells).
        let mut geom = empty_geom();
        geom.rects.push(VectorItem {
            bbox: BBox::new(0.0, 0.0, 100.0, 50.0),
            kind: VectorKind::Rect,
            pts: Vec::new(),
            style: crate::pdf::PathStyle::default(),
        });
        geom.rects.push(VectorItem {
            bbox: BBox::new(0.0, 50.0, 100.0, 100.0),
            kind: VectorKind::Rect,
            pts: Vec::new(),
            style: crate::pdf::PathStyle::default(),
        });
        let tables = find_tables(&geom);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].cells.len(), 2);
    }

    fn mk_cell_chars(out: &mut Vec<Char>, text: &str, x0: f64, top: f64, advance: f64) {
        for (i, ch) in text.chars().enumerate() {
            let cx0 = x0 + i as f64 * advance;
            out.push(Char {
                text: ch,
                x0: cx0,
                x1: cx0 + advance * 0.9,
                top,
                bottom: top + 10.0,
                upright: true,
                size: 10.0,
                angle_deg: 0.0,
                rotated_bbox: None,
                bold: false,
                forced_word_start: false,
                line_break_hyphen: false,
            });
        }
    }

    #[test]
    fn test_borderless_four_col_table_detected() {
        use crate::text::{extract_fragments, split_at_global_gutters, TextTolerance};
        let mut chars = Vec::new();
        let rows = [
            ["Region", "Q1 Revenue", "Q2 Revenue", "Growth"],
            ["North", "1240", "1390", "+12.1%"],
            ["South", "980", "1045", "+6.6%"],
            ["East", "1510", "1680", "+11.3%"],
        ];
        let xs = [54.0, 174.0, 294.0, 414.0];
        for (r_idx, row) in rows.iter().enumerate() {
            let top = 100.0 + r_idx as f64 * 18.0;
            for (&x, &val) in xs.iter().zip(row.iter()) {
                mk_cell_chars(&mut chars, val, x, top, 5.5);
            }
        }
        let frags =
            split_at_global_gutters(extract_fragments(&chars, TextTolerance::default()), &chars);
        let frag_refs: Vec<&Fragment> = frags.iter().collect();
        let tables = find_borderless_tables(&frag_refs, &chars);
        assert_eq!(tables.len(), 1, "expected 1 borderless table");
        let by_mid = sort_by_vertical_mid(&chars);
        let cells = extract_table_cells(&tables[0], &by_mid);
        assert_eq!(cells.len(), 4);
        assert_eq!(cells[0].len(), 4);
        assert_eq!(cells[1][1].as_deref(), Some("1240"));
        assert_eq!(cells[3][3].as_deref(), Some("+11.3%"));
    }

    #[test]
    fn test_borderless_vetoes_bullet_list_and_prose() {
        use crate::text::{extract_fragments, split_at_global_gutters, TextTolerance};
        // Bulleted list with bullet separated from text must not become a table.
        let mut list_chars = Vec::new();
        for i in 0..4 {
            let top = 50.0 + i as f64 * 16.0;
            mk_cell_chars(&mut list_chars, "•", 54.0, top, 5.0);
            mk_cell_chars(
                &mut list_chars,
                "Verification checkpoint confirming ordered list emission",
                72.0,
                top,
                5.0,
            );
        }
        let list_frags = split_at_global_gutters(
            extract_fragments(&list_chars, TextTolerance::default()),
            &list_chars,
        );
        let list_refs: Vec<&Fragment> = list_frags.iter().collect();
        assert!(find_borderless_tables(&list_refs, &list_chars).is_empty());

        // Wrapped 2-column prose must not become a table.
        let mut prose_chars = Vec::new();
        for i in 0..5 {
            let top = 50.0 + i as f64 * 14.0;
            mk_cell_chars(
                &mut prose_chars,
                "Left column wrapped prose line filling width",
                54.0,
                top,
                5.0,
            );
            mk_cell_chars(
                &mut prose_chars,
                "Right column wrapped prose line filling width",
                315.0,
                top,
                5.0,
            );
        }
        let prose_frags = split_at_global_gutters(
            extract_fragments(&prose_chars, TextTolerance::default()),
            &prose_chars,
        );
        let prose_refs: Vec<&Fragment> = prose_frags.iter().collect();
        assert!(find_borderless_tables(&prose_refs, &prose_chars).is_empty());

        // Narrow 3-column wrapped prose (e.g. financial fact sheet commentary) must not become a table.
        let mut prose3_chars = Vec::new();
        let col3_rows = [
            (
                "The fund invests in quality",
                "Active limits restrict sector",
                "Distributions are paid quarterly",
            ),
            (
                "equities across global",
                "exposure below twenty",
                "from organic operating free",
            ),
            ("developed markets.", "two percent.", "cash flow."),
        ];
        for (i, (a, b, c)) in col3_rows.iter().enumerate() {
            let top = 120.0 + i as f64 * 14.0;
            mk_cell_chars(&mut prose3_chars, a, 54.0, top, 5.0);
            mk_cell_chars(&mut prose3_chars, b, 228.0, top, 5.0);
            mk_cell_chars(&mut prose3_chars, c, 402.0, top, 5.0);
        }
        let prose3_frags = split_at_global_gutters(
            extract_fragments(&prose3_chars, TextTolerance::default()),
            &prose3_chars,
        );
        let prose3_refs: Vec<&Fragment> = prose3_frags.iter().collect();
        assert!(find_borderless_tables(&prose3_refs, &prose3_chars).is_empty());
    }

    #[test]
    fn test_borderless_multiline_cell_merges_with_row() {
        use crate::text::{extract_fragments, split_at_global_gutters, TextTolerance};
        let mut chars = Vec::new();
        // Row 0 (header)
        mk_cell_chars(&mut chars, "SKU", 54.0, 50.0, 5.0);
        mk_cell_chars(&mut chars, "Description", 160.0, 50.0, 5.0);
        mk_cell_chars(&mut chars, "Total", 440.0, 50.0, 5.0);
        // Row 1 (2-line wrapped description)
        mk_cell_chars(&mut chars, "SKU-10", 54.0, 68.0, 5.0);
        mk_cell_chars(&mut chars, "Thermal Label", 160.0, 68.0, 5.0);
        mk_cell_chars(&mut chars, "$245.00", 440.0, 68.0, 5.0);
        mk_cell_chars(&mut chars, "Printer", 160.0, 80.0, 5.0);
        // Row 2
        mk_cell_chars(&mut chars, "SKU-20", 54.0, 98.0, 5.0);
        mk_cell_chars(&mut chars, "Barcode Scanner", 160.0, 98.0, 5.0);
        mk_cell_chars(&mut chars, "$118.00", 440.0, 98.0, 5.0);

        let frags =
            split_at_global_gutters(extract_fragments(&chars, TextTolerance::default()), &chars);
        let refs: Vec<&Fragment> = frags.iter().collect();
        let tables = find_borderless_tables(&refs, &chars);
        assert_eq!(tables.len(), 1);
        let by_mid = sort_by_vertical_mid(&chars);
        let cells = extract_table_cells(&tables[0], &by_mid);
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[1][1].as_deref(), Some("Thermal Label\nPrinter"));
    }

    #[test]
    fn test_spanned_table_detects_colspan_and_rowspan() {
        let mut chars = Vec::new();
        mk_cell_chars(&mut chars, "Quarterly Financials", 54.0, 56.0, 5.0);
        mk_cell_chars(&mut chars, "North", 54.0, 82.0, 5.0);
        mk_cell_chars(&mut chars, "Q1", 154.0, 82.0, 5.0);
        mk_cell_chars(&mut chars, "1200", 254.0, 82.0, 5.0);
        mk_cell_chars(&mut chars, "Q2", 154.0, 106.0, 5.0);
        mk_cell_chars(&mut chars, "1350", 254.0, 106.0, 5.0);

        // 3x3 grid: (0,0) spans 3 cols; (1,0) spans 2 rows
        let cells = vec![
            BBox::new(50.0, 50.0, 350.0, 74.0),
            BBox::new(50.0, 74.0, 150.0, 122.0),
            BBox::new(150.0, 74.0, 250.0, 98.0),
            BBox::new(250.0, 74.0, 350.0, 98.0),
            BBox::new(150.0, 98.0, 250.0, 122.0),
            BBox::new(250.0, 98.0, 350.0, 122.0),
        ];
        let tbl = DetectedTable {
            cells,
            bbox: BBox::new(50.0, 50.0, 350.0, 122.0),
        };
        let by_mid = sort_by_vertical_mid(&chars);
        let spanned = extract_spanned_table(&tbl, &by_mid);
        assert!(spanned.has_spans);
        assert_eq!(spanned.num_rows, 3);
        assert_eq!(spanned.num_cols, 3);
        assert_eq!(spanned.cells[0].colspan, 3);
        assert_eq!(spanned.cells[1].rowspan, 2);
        let html = crate::markdown::table_to_html(&spanned);
        assert!(html.contains(r#"colspan="3""#), "{html}");
        assert!(html.contains(r#"rowspan="2""#), "{html}");
    }

    #[test]
    fn test_filter_zebra_strips_releases_stacked_rows() {
        let strip = |top: f64| DetectedTable {
            cells: vec![
                BBox::new(50.0, top, 150.0, top + 16.0),
                BBox::new(150.0, top, 250.0, top + 16.0),
            ],
            bbox: BBox::new(50.0, top, 250.0, top + 16.0),
        };
        let kept = filter_zebra_strips(vec![strip(100.0), strip(132.0)]);
        assert!(kept.is_empty(), "stacked zebra strips should be released");

        let standalone = filter_zebra_strips(vec![strip(100.0)]);
        assert_eq!(standalone.len(), 1, "standalone 1-row box stays intact");
    }

    #[test]
    fn test_find_booktabs_tables_detects_two_row_three_rule_table() {
        use crate::geometry::VectorKind;
        use crate::pdf::VectorItem;
        let geom = PageGeometry {
            width: 600.0,
            height: 800.0,
            images: Vec::new(),
            lines: vec![
                VectorItem {
                    bbox: BBox::new(72.0, 100.0, 288.0, 100.5),
                    kind: VectorKind::Line,
                    pts: Vec::new(),
                    style: crate::pdf::PathStyle::default(),
                },
                VectorItem {
                    bbox: BBox::new(72.0, 114.0, 288.0, 114.5),
                    kind: VectorKind::Line,
                    pts: Vec::new(),
                    style: crate::pdf::PathStyle::default(),
                },
                VectorItem {
                    bbox: BBox::new(72.0, 128.0, 288.0, 128.5),
                    kind: VectorKind::Line,
                    pts: Vec::new(),
                    style: crate::pdf::PathStyle::default(),
                },
            ],
            rects: Vec::new(),
            curves: Vec::new(),
        };
        let frags = [
            Fragment {
                x0: 78.0,
                x1: 110.0,
                top: 103.0,
                bottom: 111.0,
                size: 8.0,
                row: 0,
                ink: 3,
                digits: 0,
                chars: vec![],
                stream_first: 0,
            },
            Fragment {
                x0: 150.0,
                x1: 190.0,
                top: 103.0,
                bottom: 111.0,
                size: 8.0,
                row: 0,
                ink: 4,
                digits: 0,
                chars: vec![],
                stream_first: 1,
            },
            Fragment {
                x0: 230.0,
                x1: 270.0,
                top: 103.0,
                bottom: 111.0,
                size: 8.0,
                row: 0,
                ink: 4,
                digits: 0,
                chars: vec![],
                stream_first: 2,
            },
            Fragment {
                x0: 78.0,
                x1: 100.0,
                top: 117.0,
                bottom: 125.0,
                size: 8.0,
                row: 1,
                ink: 4,
                digits: 3,
                chars: vec![],
                stream_first: 3,
            },
            Fragment {
                x0: 150.0,
                x1: 175.0,
                top: 117.0,
                bottom: 125.0,
                size: 8.0,
                row: 1,
                ink: 3,
                digits: 0,
                chars: vec![],
                stream_first: 4,
            },
            Fragment {
                x0: 230.0,
                x1: 255.0,
                top: 117.0,
                bottom: 125.0,
                size: 8.0,
                row: 1,
                ink: 4,
                digits: 3,
                chars: vec![],
                stream_first: 5,
            },
        ];
        let refs: Vec<&Fragment> = frags.iter().collect();
        let found = find_booktabs_tables(&geom, &refs, &[], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].cells.len(), 6);
    }

    #[test]
    fn test_extract_spanned_table_recovers_missing_unspanned_slot() {
        let mut chars = Vec::new();
        mk_cell_chars(&mut chars, "1", 55.0, 55.0, 5.0);
        mk_cell_chars(&mut chars, "A", 120.0, 55.0, 5.0);
        mk_cell_chars(&mut chars, "9", 220.0, 55.0, 5.0);
        mk_cell_chars(&mut chars, "2", 55.0, 75.0, 5.0);
        mk_cell_chars(&mut chars, "B", 120.0, 75.0, 5.0);
        mk_cell_chars(&mut chars, "8", 220.0, 75.0, 5.0);
        // Row 0 intentionally omits col 0 and col 2 cell boxes (simulating a
        // broken hairline border); row 1 supplies all three column bounds.
        let tbl = DetectedTable {
            cells: vec![
                BBox::new(100.0, 48.0, 200.0, 68.0),
                BBox::new(40.0, 68.0, 100.0, 88.0),
                BBox::new(100.0, 68.0, 200.0, 88.0),
                BBox::new(200.0, 68.0, 260.0, 88.0),
            ],
            bbox: BBox::new(40.0, 48.0, 260.0, 88.0),
        };
        let by_mid = sort_by_vertical_mid(&chars);
        let spanned = extract_spanned_table(&tbl, &by_mid);
        assert_eq!(spanned.grid_text[0][0].as_deref(), Some("1"));
        assert_eq!(spanned.grid_text[0][1].as_deref(), Some("A"));
        assert_eq!(spanned.grid_text[0][2].as_deref(), Some("9"));
    }

    #[test]
    fn test_filter_table_rects_drops_white_page_bg_and_nested_same_color_fill() {
        use crate::geometry::VectorKind;
        use crate::pdf::{PathStyle, VectorItem};
        let fill_only = |rgba: [u8; 4]| PathStyle {
            stroked: false,
            filled: true,
            fill_rgba: Some(rgba),
            stroke_rgba: None,
        };
        let green = [112, 173, 71, 255];
        let geom = PageGeometry {
            width: 600.0,
            height: 800.0,
            images: vec![],
            lines: vec![],
            curves: vec![],
            rects: vec![
                // Full-width white page background half -> dropped.
                VectorItem {
                    bbox: BBox::new(0.0, 0.0, 600.0, 400.0),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: fill_only([255, 255, 255, 255]),
                },
                // Outer colored cell fill -> kept.
                VectorItem {
                    bbox: BBox::new(50.0, 50.0, 200.0, 100.0),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: fill_only(green),
                },
                // Inner same-color opaque line-highlight rect -> dropped.
                VectorItem {
                    bbox: BBox::new(55.0, 55.0, 195.0, 70.0),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: fill_only(green),
                },
                // Inner contrasting fill rect -> kept.
                VectorItem {
                    bbox: BBox::new(55.0, 75.0, 195.0, 90.0),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: fill_only([20, 20, 20, 255]),
                },
            ],
        };
        let kept = filter_table_rects(&geom);
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn test_try_merge_header_strip_snaps_columns_without_phantom_splits() {
        let strip = DetectedTable {
            cells: vec![
                BBox::new(50.0, 100.0, 100.0, 120.0),
                BBox::new(100.0, 100.0, 250.0, 120.0),
                BBox::new(250.0, 100.0, 400.0, 120.0),
            ],
            bbox: BBox::new(50.0, 100.0, 400.0, 120.0),
        };
        let mut body = DetectedTable {
            cells: vec![
                BBox::new(56.0, 123.5, 92.0, 140.0),
                BBox::new(140.0, 123.5, 210.0, 140.0),
                BBox::new(300.0, 123.5, 360.0, 140.0),
                BBox::new(56.0, 140.0, 92.0, 156.0),
                BBox::new(140.0, 140.0, 210.0, 156.0),
                BBox::new(300.0, 140.0, 360.0, 156.0),
            ],
            bbox: BBox::new(56.0, 123.5, 360.0, 156.0),
        };
        assert!(try_merge_header_strip(&strip, &mut body));
        assert_eq!(distinct_row_count(&body.cells), 3);
        assert_eq!(distinct_col_count(&body.cells), 3);
    }

    #[test]
    fn test_find_booktabs_tables_supports_cmidrule_subheaders() {
        use crate::geometry::VectorKind;
        use crate::pdf::VectorItem;
        let geom = PageGeometry {
            width: 600.0,
            height: 800.0,
            images: vec![],
            rects: vec![],
            curves: vec![],
            lines: vec![
                VectorItem {
                    bbox: BBox::new(70.0, 70.0, 400.0, 70.5),
                    kind: VectorKind::Line,
                    pts: vec![],
                    style: crate::pdf::PathStyle::default(),
                },
                // Partial `\cmidrule` between spanning header and body.
                VectorItem {
                    bbox: BBox::new(160.0, 90.0, 270.0, 90.5),
                    kind: VectorKind::Line,
                    pts: vec![],
                    style: crate::pdf::PathStyle::default(),
                },
                VectorItem {
                    bbox: BBox::new(280.0, 90.0, 395.0, 90.5),
                    kind: VectorKind::Line,
                    pts: vec![],
                    style: crate::pdf::PathStyle::default(),
                },
                VectorItem {
                    bbox: BBox::new(70.0, 130.0, 400.0, 130.5),
                    kind: VectorKind::Line,
                    pts: vec![],
                    style: crate::pdf::PathStyle::default(),
                },
            ],
        };
        let frag = |x0: f64, x1: f64, top: f64, row: usize| Fragment {
            x0,
            x1,
            top,
            bottom: top + 8.0,
            size: 8.0,
            row,
            ink: 4,
            digits: 0,
            chars: vec![],
            stream_first: row,
        };
        let frags = [
            frag(80.0, 120.0, 75.0, 0),
            frag(180.0, 350.0, 75.0, 0),
            frag(80.0, 120.0, 96.0, 1),
            frag(170.0, 200.0, 96.0, 1),
            frag(230.0, 260.0, 96.0, 1),
            frag(300.0, 340.0, 96.0, 1),
            frag(80.0, 120.0, 112.0, 2),
            frag(170.0, 200.0, 112.0, 2),
            frag(230.0, 260.0, 112.0, 2),
            frag(300.0, 340.0, 112.0, 2),
        ];
        let refs: Vec<&Fragment> = frags.iter().collect();
        let found = find_booktabs_tables(&geom, &refs, &[], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(distinct_col_count(&found[0].cells), 4);
    }

    #[test]
    fn test_open_frame_interior_grid_table_and_header_extension() {
        // Stroke-padded interior horizontal & vertical rules (missing outer border).
        let mut geom = PageGeometry {
            width: 960.0,
            height: 540.0,
            images: vec![],
            rects: vec![],
            curves: vec![],
            lines: vec![
                line(30.0, 172.3, 930.0, 175.3), // 3pt thick H rule
                line(30.0, 260.8, 930.0, 262.3), // 1.5pt thick H rule
                line(30.0, 370.5, 930.0, 372.0),
                line(123.0, 174.0, 124.5, 493.0),
                line(382.0, 174.0, 383.5, 509.0),
                line(651.3, 172.0, 652.8, 512.0),
            ],
        };
        let mut tables = find_tables(&geom);
        assert_eq!(tables.len(), 1);
        assert_eq!(distinct_row_count(&tables[0].cells), 3);
        assert_eq!(distinct_col_count(&tables[0].cells), 4);

        let frag = |x0: f64, x1: f64, top: f64, row: usize| Fragment {
            x0,
            x1,
            top,
            bottom: top + 12.0,
            size: 12.0,
            row,
            ink: 8,
            digits: 0,
            chars: vec![],
            stream_first: row,
        };
        // Header fragments strictly inside cols 1, 2, 3 directly above y=173.8.
        let hdr_frags = [
            frag(235.0, 270.0, 156.0, 0),
            frag(460.0, 560.0, 156.0, 0),
            frag(710.0, 850.0, 156.0, 0),
        ];
        let frefs: Vec<&Fragment> = hdr_frags.iter().collect();
        extend_open_frame_headers(&mut tables, &frefs, &geom);
        assert_eq!(distinct_row_count(&tables[0].cells), 4);

        // Guard: if a real closed grid already covers >=60% of the same area,
        // `find_open_frame_tables` must not emit a duplicate flat grid over it.
        let closed = vec![BBox::new(30.0, 173.8, 930.0, 512.0)];
        let edges = filter_edges(merge_edges(get_edges(&geom)), EDGE_MIN_LENGTH);
        assert!(find_open_frame_tables(&edges, &closed).is_empty());
        let _ = &mut geom;
    }

    #[test]
    fn test_extend_unclosed_footers_recovers_bottom_row() {
        let mut geom = empty_geom();
        // Closed 2x3 grid + vertical dividers extending 16pt downward.
        for &y in &[50.0, 70.0, 90.0] {
            geom.lines.push(line(50.0, y, 350.0, y));
        }
        for &x in &[50.0, 150.0, 250.0, 350.0] {
            geom.lines.push(line(x, 50.0, x, 90.0));
        }
        geom.lines.push(line(150.0, 90.0, 150.0, 106.0));
        geom.lines.push(line(250.0, 90.0, 250.0, 106.0));
        let tables = find_tables(&geom);
        assert_eq!(tables.len(), 1);
        assert_eq!(distinct_row_count(&tables[0].cells), 3);
        assert_eq!(distinct_col_count(&tables[0].cells), 3);
        assert!((tables[0].bbox.bottom - 106.0).abs() < 1.0);
    }

    #[test]
    fn test_find_booktabs_tables_shaded_header_two_rule_spanning_title() {
        use crate::pdf::PathStyle;
        let geom = PageGeometry {
            width: 576.0,
            height: 720.0,
            images: vec![],
            lines: vec![],
            curves: vec![],
            rects: vec![
                VectorItem {
                    bbox: BBox::new(56.7, 56.7, 228.1, 73.6),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: PathStyle {
                        stroked: false,
                        filled: true,
                        fill_rgba: Some([44, 53, 39, 255]),
                        stroke_rgba: None,
                    },
                },
                VectorItem {
                    bbox: BBox::new(56.7, 56.7, 228.1, 57.4),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: PathStyle {
                        stroked: false,
                        filled: true,
                        fill_rgba: Some([0, 0, 0, 255]),
                        stroke_rgba: None,
                    },
                },
                VectorItem {
                    bbox: BBox::new(56.7, 138.9, 228.1, 139.6),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: PathStyle {
                        stroked: false,
                        filled: true,
                        fill_rgba: Some([0, 0, 0, 255]),
                        stroke_rgba: None,
                    },
                },
            ],
        };
        let frag = |x0: f64, x1: f64, top: f64, row: usize| Fragment {
            x0,
            x1,
            top,
            bottom: top + 8.0,
            size: 8.0,
            row,
            ink: 10,
            digits: 0,
            chars: vec![],
            stream_first: row,
        };
        let frags = [
            // Spanning header inside dark bar crossing body column gutter [124.5, 131.8]
            frag(60.3, 175.7, 62.6, 0),
            frag(60.3, 114.1, 78.9, 1),
            frag(131.8, 206.8, 78.9, 1),
            frag(60.3, 124.5, 95.2, 2),
            frag(131.8, 224.4, 95.2, 2),
            frag(60.3, 123.0, 111.5, 3),
            frag(131.8, 194.2, 111.5, 3),
        ];
        let refs: Vec<&Fragment> = frags.iter().collect();
        let found = find_booktabs_tables(&geom, &refs, &[], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(distinct_row_count(&found[0].cells), 4);
        assert_eq!(distinct_col_count(&found[0].cells), 2);
        // Header row should be a single spanning cell across both columns.
        let hdr_cells: Vec<&BBox> = found[0].cells.iter().filter(|c| c.top < 70.0).collect();
        assert_eq!(hdr_cells.len(), 1);
        assert!(hdr_cells[0].width() > 120.0);
    }

    #[test]
    fn test_find_booktabs_tables_two_rule_char_gutter_and_overlap_merge() {
        let geom = PageGeometry {
            width: 612.0,
            height: 792.0,
            images: vec![],
            lines: vec![
                line(56.7, 94.6, 555.3, 95.3),
                line(56.7, 200.0, 555.3, 200.7),
            ],
            rects: vec![],
            curves: vec![],
        };
        let frag = |x0: f64, x1: f64, top: f64, row: usize| Fragment {
            x0,
            x1,
            top,
            bottom: top + 8.1,
            size: 8.1,
            row,
            ink: 6,
            digits: 0,
            chars: vec![],
            stream_first: row,
        };
        // Vertically centered label (row 1, y=105..113.1) overlapping rows 0 & 2.
        let frags = [
            frag(213.8, 260.0, 100.5, 0),
            frag(320.0, 380.0, 100.5, 0),
            frag(132.5, 198.9, 105.0, 1),
            frag(213.8, 260.0, 109.4, 2),
            frag(320.0, 380.0, 109.4, 2),
            frag(132.5, 180.0, 130.0, 3),
            frag(213.8, 250.0, 130.0, 3),
            frag(320.0, 360.0, 130.0, 3),
            frag(132.5, 180.0, 150.0, 4),
            frag(213.8, 250.0, 150.0, 4),
            frag(320.0, 360.0, 150.0, 4),
        ];
        let refs: Vec<&Fragment> = frags.iter().collect();
        let found = find_booktabs_tables(&geom, &refs, &[], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(
            distinct_row_count(&found[0].cells),
            3,
            "overlapping vertically centered header lines must merge into 1 row"
        );
    }

    #[test]
    fn test_merge_vertical_table_bands_with_gap_row_and_prose_guard() {
        let mk_band = |top: f64, rows: usize| {
            let mut cells = Vec::new();
            for r in 0..rows {
                let y0 = top + r as f64 * 16.0;
                let y1 = y0 + 16.0;
                cells.push(BBox::new(100.0, y0, 160.0, y1));
                cells.push(BBox::new(160.0, y0, 220.0, y1));
                cells.push(BBox::new(220.0, y0, 300.0, y1));
            }
            let bbox = cells.iter().copied().reduce(|a, b| a.union(&b)).unwrap();
            DetectedTable { cells, bbox }
        };
        let frag = |x0: f64, x1: f64, top: f64, row: usize| Fragment {
            x0,
            x1,
            top,
            bottom: top + 10.0,
            size: 10.0,
            row,
            ink: 5,
            digits: 0,
            chars: vec![],
            stream_first: row,
        };
        // Aligned unshaded gap row between band 0 (rows 0..2) and band 1 (rows 3..5) + trailing 1-row strip.
        let mut tables = vec![mk_band(100.0, 2), mk_band(148.0, 2), mk_band(180.0, 1)];
        let aligned = [
            frag(104.0, 145.0, 134.0, 10),
            frag(166.0, 195.0, 134.0, 10),
            frag(228.0, 260.0, 134.0, 10),
        ];
        let refs: Vec<&Fragment> = aligned.iter().collect();
        merge_vertical_table_bands(&mut tables, &refs);
        assert_eq!(tables.len(), 1);
        assert_eq!(distinct_row_count(&tables[0].cells), 6);

        // Guard: prose crossing column boundaries in the gap blocks merging.
        let mut blocked = vec![mk_band(100.0, 2), mk_band(148.0, 2)];
        let prose = [frag(104.0, 290.0, 134.0, 20)];
        let prefs: Vec<&Fragment> = prose.iter().collect();
        merge_vertical_table_bands(&mut blocked, &prefs);
        assert_eq!(blocked.len(), 2);
    }

    #[test]
    fn test_extract_spanned_table_splits_false_colspan_and_keeps_real_span() {
        // False colspan header fill with 23.7pt vertical gutter near col 2 border (446.6).
        let mut chars = Vec::new();
        mk_cell_chars(&mut chars, "Mitosis", 278.3, 168.8, 5.5);
        mk_cell_chars(&mut chars, "Meiosis", 442.0, 168.8, 5.5);
        mk_cell_chars(&mut chars, "(begins with a single cell)", 278.3, 184.7, 5.2);
        mk_cell_chars(&mut chars, "(begins with a single cell)", 442.0, 184.7, 5.2);
        mk_cell_chars(&mut chars, "row1", 110.0, 220.0, 5.0);
        let tbl = DetectedTable {
            cells: vec![
                BBox::new(102.0, 163.0, 274.0, 208.0),
                BBox::new(274.0, 163.0, 612.0, 208.0), // merged header fill
                BBox::new(102.0, 208.0, 274.0, 240.0),
                BBox::new(274.0, 208.0, 446.6, 240.0),
                BBox::new(446.6, 208.0, 612.0, 240.0),
            ],
            bbox: BBox::new(102.0, 163.0, 612.0, 240.0),
        };
        let by_mid = sort_by_vertical_mid(&chars);
        let spanned = extract_spanned_table(&tbl, &by_mid);
        assert!(!spanned.has_spans, "false colspan header fill must split");
        assert_eq!(
            spanned.grid_text[0][1].as_deref(),
            Some("Mitosis\n(begins with a single cell)")
        );
        assert_eq!(
            spanned.grid_text[0][2].as_deref(),
            Some("Meiosis\n(begins with a single cell)")
        );

        // Guard: genuine continuous centered spanning header must NOT split.
        let mut real_chars = Vec::new();
        mk_cell_chars(
            &mut real_chars,
            "Provisional registration result on 7 March",
            285.0,
            175.0,
            5.0,
        );
        let real_by_mid = sort_by_vertical_mid(&real_chars);
        let real_spanned = extract_spanned_table(&tbl, &real_by_mid);
        assert!(
            real_spanned.has_spans,
            "genuine spanning header must stay colspan=2"
        );
        assert_eq!(real_spanned.cells[1].colspan, 2);
    }

    #[test]
    fn test_borderless_shifted_header_and_wide_group_header_clamp() {
        use crate::text::{extract_fragments, split_at_global_gutters, TextTolerance};
        // Shifted header (`Saccharometer` at x=94.2 over `1..4` at x=74.3) must collapse to 4 cols.
        let mut chars = Vec::new();
        mk_cell_chars(&mut chars, "Saccharometer", 94.2, 100.0, 5.8);
        mk_cell_chars(&mut chars, "DI Water", 206.9, 100.0, 5.8);
        mk_cell_chars(&mut chars, "Glucose Solution", 292.9, 100.0, 5.8);
        mk_cell_chars(&mut chars, "Yeast Suspension", 426.2, 100.0, 5.8);
        for (ri, vals) in [
            ["1", "*8 ml", "*6 ml", "0 ml"],
            ["2", "*12 ml", "0 ml", "*2 ml"],
            ["3", "*6 ml", "*6 ml", "*2 ml"],
        ]
        .iter()
        .enumerate()
        {
            let y = 117.0 + ri as f64 * 17.0;
            for (&x, &v) in [74.3, 194.4, 271.4, 403.8].iter().zip(vals.iter()) {
                mk_cell_chars(&mut chars, v, x, y, 5.5);
            }
        }
        let frags =
            split_at_global_gutters(extract_fragments(&chars, TextTolerance::default()), &chars);
        let refs: Vec<&Fragment> = frags.iter().collect();
        let tables = find_borderless_tables(&refs, &chars);
        assert_eq!(tables.len(), 1);
        let by_mid = sort_by_vertical_mid(&chars);
        let cells = extract_table_cells(&tables[0], &by_mid);
        assert_eq!(cells.len(), 4);
        assert_eq!(cells[0].len(), 4);
        assert_eq!(cells[0][0].as_deref(), Some("Saccharometer"));
        assert_eq!(cells[1][0].as_deref(), Some("1"));
        assert_eq!(cells[1][1].as_deref(), Some("*8 ml"));

        // Wide group header (`SHIPCALLS`) must not bleed into col 2 and swallow `Domestic`.
        let mut g_chars = Vec::new();
        mk_cell_chars(&mut g_chars, "PORT", 77.4, 184.0, 5.5);
        mk_cell_chars(&mut g_chars, "SHIPCALLS", 210.0, 184.0, 5.5);
        mk_cell_chars(&mut g_chars, "Foreign", 178.5, 199.6, 5.5);
        mk_cell_chars(&mut g_chars, "Domestic", 240.0, 199.6, 5.5);
        for (ri, (a, b, c)) in [
            ("MANILA", "2454", "6,125"),
            ("CEBU", "1138", "79,500"),
            ("BATANGAS", "958", "13,196"),
        ]
        .iter()
        .enumerate()
        {
            let y = 215.0 + ri as f64 * 15.0;
            mk_cell_chars(&mut g_chars, a, 77.4, y, 5.5);
            mk_cell_chars(&mut g_chars, b, 178.5, y, 5.5);
            mk_cell_chars(&mut g_chars, c, 240.0, y, 5.5);
        }
        let g_frags = split_at_global_gutters(
            extract_fragments(&g_chars, TextTolerance::default()),
            &g_chars,
        );
        let g_refs: Vec<&Fragment> = g_frags.iter().collect();
        let g_tables = find_borderless_tables(&g_refs, &g_chars);
        assert_eq!(g_tables.len(), 1);
        let g_by_mid = sort_by_vertical_mid(&g_chars);
        let g_sp = extract_spanned_table(&g_tables[0], &g_by_mid);
        assert_eq!(g_sp.num_cols, 3);
        assert_eq!(g_sp.grid_text[1][2].as_deref(), Some("6,125"));
        assert_eq!(g_sp.grid_text[2][2].as_deref(), Some("79,500"));
    }

    #[test]
    fn test_borderless_attaches_tight_header_and_detects_two_row_after_footnote() {
        use crate::text::{extract_fragments, split_at_global_gutters, TextTolerance};
        let mut chars = Vec::new();
        // Helper: emit a tight-spaced header row with realistic 3pt inter-column gaps
        // so `extract_fragments` keeps it as a single fragment (matching Word/PDF exports).
        let push_tight_header = |out: &mut Vec<Char>, top: f64| {
            let mut x = 74.3;
            for (lbl, next_x) in [
                ("Saccharometer", 154.6),
                ("DI Water", 206.5),
                ("Glucose Solution", 295.9),
                ("Yeast Suspension", 390.0),
            ] {
                let n_chars = lbl.len();
                let adv = (next_x - x - 3.0) / n_chars as f64;
                for (i, c) in lbl.chars().enumerate() {
                    let cx0 = x + i as f64 * adv;
                    out.push(Char {
                        text: c,
                        x0: cx0,
                        x1: cx0 + adv,
                        top,
                        bottom: top + 12.0,
                        upright: true,
                        size: 12.0,
                        angle_deg: 0.0,
                        rotated_bbox: None,
                        bold: true,
                        forced_word_start: false,
                        line_break_hyphen: false,
                    });
                }
                x = next_x;
            }
        };
        let push_data_row = |out: &mut Vec<Char>, top: f64, vals: [&str; 4]| {
            for (&cx, &v) in [74.3, 154.6, 206.5, 295.9].iter().zip(vals.iter()) {
                for (i, c) in v.chars().enumerate() {
                    let cx0 = cx + i as f64 * 5.8;
                    out.push(Char {
                        text: c,
                        x0: cx0,
                        x1: cx0 + 5.5,
                        top,
                        bottom: top + 12.0,
                        upright: true,
                        size: 12.0,
                        angle_deg: 0.0,
                        rotated_bbox: None,
                        bold: false,
                        forced_word_start: false,
                        line_break_hyphen: false,
                    });
                }
            }
        };

        // Table 0: 3 data rows with tight-spaced header directly above (3pt gaps).
        push_tight_header(&mut chars, 77.4);
        for (ri, vals) in [
            ["2", "24 ml", "0 ml", "4 ml"],
            ["3", "12 ml", "12 ml", "4 ml"],
            ["4", "4 ml", "12 ml", "12 ml"],
        ]
        .iter()
        .enumerate()
        {
            push_data_row(&mut chars, 94.0 + ri as f64 * 16.8, *vals);
        }
        // Full-width footnote line separating Table 0 from a 2-row Table 1.
        mk_cell_chars(
            &mut chars,
            "*Double these amounts if using saccharometers that have a taller tube.",
            72.0,
            162.0,
            5.0,
        );
        // Table 1: tight-spaced header + 1 numeric data row.
        push_tight_header(&mut chars, 185.0);
        push_data_row(&mut chars, 202.0, ["1", "16 ml", "12 ml", "0 ml"]);

        let frags =
            split_at_global_gutters(extract_fragments(&chars, TextTolerance::default()), &chars);
        let refs: Vec<&Fragment> = frags.iter().collect();
        let tables = find_borderless_tables(&refs, &chars);
        assert_eq!(tables.len(), 2, "expected Table 0 (4x4) and Table 1 (2x4)");
        let by_mid = sort_by_vertical_mid(&chars);
        let c0 = extract_table_cells(&tables[0], &by_mid);
        assert_eq!(c0.len(), 4);
        assert_eq!(c0[0][0].as_deref(), Some("Saccharometer"));
        assert_eq!(c0[0][3].as_deref(), Some("Yeast Suspension"));
        let c1 = extract_table_cells(&tables[1], &by_mid);
        assert_eq!(c1.len(), 2);
        assert_eq!(c1[1][1].as_deref(), Some("16 ml"));
    }

    #[test]
    fn test_borderless_shifted_header_with_continuation_in_merged_col() {
        use crate::text::{extract_fragments, split_at_global_gutters, TextTolerance};
        let mut chars = Vec::new();
        // Header shifted right (`Item Name` at x=104..156) over col-0 values (`1`, `2`, `3` at x=74..80),
        // so collapse merges (c0, c1) into [74, 156].
        mk_cell_chars(&mut chars, "Item Name", 104.0, 100.0, 5.5);
        mk_cell_chars(&mut chars, "Qty", 210.0, 100.0, 5.5);
        mk_cell_chars(&mut chars, "Price", 290.0, 100.0, 5.5);
        for (ri, (id, qty, price)) in [
            ("1", "10", "$5.00"),
            ("2", "20", "$8.00"),
            ("3", "15", "$6.50"),
        ]
        .iter()
        .enumerate()
        {
            let y = 118.0 + ri as f64 * 26.0;
            mk_cell_chars(&mut chars, id, 74.0, y, 5.5);
            mk_cell_chars(&mut chars, qty, 210.0, y, 5.5);
            mk_cell_chars(&mut chars, price, 290.0, y, 5.5);
            if ri == 1 {
                // Wrapped 1-fragment continuation line sitting in the `c1` half
                // [104..148] of the merged col-0 span!
                mk_cell_chars(&mut chars, "contLine", 104.0, y + 12.0, 5.5);
            }
        }
        let frags =
            split_at_global_gutters(extract_fragments(&chars, TextTolerance::default()), &chars);
        let refs: Vec<&Fragment> = frags.iter().collect();
        let tables = find_borderless_tables(&refs, &chars);
        assert_eq!(tables.len(), 1);
        let by_mid = sort_by_vertical_mid(&chars);
        let cells = extract_table_cells(&tables[0], &by_mid);
        assert_eq!(cells.len(), 4);
        assert_eq!(cells[0].len(), 3);
        assert_eq!(cells[0][0].as_deref(), Some("Item Name"));
        assert_eq!(
            cells[2][0].as_deref(),
            Some("2\ncontLine"),
            "continuation line in merged c1 half must attach to row 2 col 0"
        );
    }

    #[test]
    fn test_merge_vertical_table_bands_snaps_drifting_columns() {
        let mk_band = |x_shift: f64, top: f64, rows: usize| {
            let mut cells = Vec::new();
            for r in 0..rows {
                let y0 = top + r as f64 * 16.0;
                let y1 = y0 + 16.0;
                cells.push(BBox::new(100.0 + x_shift, y0, 160.0 + x_shift, y1));
                cells.push(BBox::new(160.0 + x_shift, y0, 220.0 + x_shift, y1));
                cells.push(BBox::new(220.0 + x_shift, y0, 300.0 + x_shift, y1));
            }
            let bbox = cells.iter().copied().reduce(|a, b| a.union(&b)).unwrap();
            DetectedTable { cells, bbox }
        };
        // 4.5pt horizontal drift (> SNAP_TOLERANCE=3.0, <= COL_X_TOL=6.0).
        let mut tables = vec![mk_band(0.0, 100.0, 2), mk_band(4.5, 134.0, 2)];
        merge_vertical_table_bands(&mut tables, &[]);
        assert_eq!(tables.len(), 1);
        let by_mid = sort_by_vertical_mid(&[]);
        let spanned = extract_spanned_table(&tables[0], &by_mid);
        assert_eq!(spanned.num_rows, 4);
        assert_eq!(
            spanned.num_cols, 3,
            "4.5pt band drift must snap cleanly without spawning phantom duplicate columns"
        );
    }

    #[test]
    fn test_extend_table_headers_above_without_top_rule_and_blocks_intervening_rule() {
        let mut geom = empty_geom();
        let mk_tbl = || DetectedTable {
            cells: vec![
                BBox::new(100.0, 120.0, 200.0, 136.0),
                BBox::new(200.0, 120.0, 300.0, 136.0),
                BBox::new(100.0, 136.0, 200.0, 152.0),
                BBox::new(200.0, 136.0, 300.0, 152.0),
            ],
            bbox: BBox::new(100.0, 120.0, 300.0, 152.0),
        };
        let frag = |x0: f64, x1: f64, top: f64, row: usize| Fragment {
            x0,
            x1,
            top,
            bottom: top + 10.0,
            size: 10.0,
            row,
            ink: 6,
            digits: 0,
            chars: vec![],
            stream_first: row,
        };
        let hdr = [frag(110.0, 160.0, 102.0, 0), frag(215.0, 265.0, 102.0, 0)];
        let refs: Vec<&Fragment> = hdr.iter().collect();

        // No stroked top rule: `require_top_rule = true` skips; `false` attaches.
        let mut t_req = vec![mk_tbl()];
        extend_open_frame_headers(&mut t_req, &refs, &geom);
        assert_eq!(distinct_row_count(&t_req[0].cells), 2);

        let mut t_waived = vec![mk_tbl()];
        extend_table_headers_above(&mut t_waived, &refs, &geom, false);
        assert_eq!(distinct_row_count(&t_waived[0].cells), 3);

        // Guard: a horizontal rule strictly between `hdr_bot` (112) and `y_top` (120) blocks attachment.
        geom.lines.push(line(100.0, 115.5, 300.0, 115.5));
        let mut t_blocked = vec![mk_tbl()];
        extend_table_headers_above(&mut t_blocked, &refs, &geom, false);
        assert_eq!(distinct_row_count(&t_blocked[0].cells), 2);
    }

    #[test]
    fn test_find_booktabs_tables_shaded_header_keeps_wider_multi_col_headers_split() {
        use crate::pdf::PathStyle;
        let geom = PageGeometry {
            width: 576.0,
            height: 720.0,
            images: vec![],
            lines: vec![],
            curves: vec![],
            rects: vec![
                // Dark filled header bar covering [56, 228, y=56..74]
                VectorItem {
                    bbox: BBox::new(56.0, 56.0, 228.0, 74.0),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: PathStyle {
                        stroked: false,
                        filled: true,
                        fill_rgba: Some([44, 53, 39, 255]),
                        stroke_rgba: None,
                    },
                },
                VectorItem {
                    bbox: BBox::new(56.0, 56.0, 228.0, 56.8),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: PathStyle {
                        stroked: false,
                        filled: true,
                        fill_rgba: Some([0, 0, 0, 255]),
                        stroke_rgba: None,
                    },
                },
                VectorItem {
                    bbox: BBox::new(56.0, 130.0, 228.0, 130.8),
                    kind: VectorKind::Rect,
                    pts: vec![],
                    style: PathStyle {
                        stroked: false,
                        filled: true,
                        fill_rgba: Some([0, 0, 0, 255]),
                        stroke_rgba: None,
                    },
                },
            ],
        };
        let frag = |x0: f64, x1: f64, top: f64, row: usize| Fragment {
            x0,
            x1,
            top,
            bottom: top + 8.0,
            size: 8.0,
            row,
            ink: 6,
            digits: 0,
            chars: vec![],
            stream_first: row,
        };
        // Body cells are narrow numeric values [80..95] and [170..185] (gutter mid = 132.5).
        // Header labels [60..124] and [140..215] are much wider than the body cells,
        // yet each stays strictly inside its own gutter midpoint interval.
        let frags = [
            frag(60.0, 124.0, 62.0, 0),
            frag(140.0, 215.0, 62.0, 0),
            frag(80.0, 95.0, 82.0, 1),
            frag(170.0, 185.0, 82.0, 1),
            frag(80.0, 95.0, 102.0, 2),
            frag(170.0, 185.0, 102.0, 2),
        ];
        let refs: Vec<&Fragment> = frags.iter().collect();
        let found = find_booktabs_tables(&geom, &refs, &[], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(distinct_row_count(&found[0].cells), 3);
        assert_eq!(distinct_col_count(&found[0].cells), 2);
        let hdr_cells: Vec<&BBox> = found[0].cells.iter().filter(|c| c.top < 70.0).collect();
        assert_eq!(
            hdr_cells.len(),
            2,
            "wider multi-col headers inside gutter midpoints must stay split"
        );
    }

    #[test]
    fn test_find_open_frame_tables_splits_vertically_stacked_tables() {
        let geom = PageGeometry {
            width: 600.0,
            height: 800.0,
            images: vec![],
            rects: vec![],
            curves: vec![],
            lines: vec![
                // Table 1 (y=100..220), exact same [x0, x1] = [40, 560]
                line(40.0, 100.0, 560.0, 100.0),
                line(40.0, 150.0, 560.0, 150.0),
                line(180.0, 100.0, 180.0, 220.0),
                line(360.0, 100.0, 360.0, 220.0),
                // Table 2 (y=300..420), exact same [x0, x1] = [40, 560]
                line(40.0, 300.0, 560.0, 300.0),
                line(40.0, 350.0, 560.0, 350.0),
                line(180.0, 300.0, 180.0, 420.0),
                line(360.0, 300.0, 360.0, 420.0),
            ],
        };
        let tables = find_tables(&geom);
        assert_eq!(
            tables.len(),
            2,
            "two stacked open-frame tables sharing [x0, x1] must both be detected"
        );
        assert_eq!(distinct_col_count(&tables[0].cells), 3);
        assert_eq!(distinct_col_count(&tables[1].cells), 3);
    }

    #[test]
    fn test_borderless_noise_prefix_and_footnote_keeps_trailing_table() {
        use crate::text::{extract_fragments, split_at_global_gutters, TextTolerance};
        let mut chars = Vec::new();
        // 2-row noise prefix (fails `anchors.len() >= 3`).
        for (ri, (a, b)) in [("alpha", "beta"), ("gamma", "delta")].iter().enumerate() {
            let y = 60.0 + ri as f64 * 16.0;
            mk_cell_chars(&mut chars, a, 54.0, y, 5.5);
            mk_cell_chars(&mut chars, b, 200.0, y, 5.5);
        }
        // Full-width footnote separating noise prefix from the valid 3-row table.
        mk_cell_chars(
            &mut chars,
            "*Footnote spanning across the entire table width before real data.",
            54.0,
            92.0,
            5.0,
        );
        // Valid 3-row numeric borderless table below the footnote.
        let rows = [
            ["Region", "Q1", "Q2", "Growth"],
            ["North", "1240", "1390", "+12.1%"],
            ["South", "980", "1045", "+6.6%"],
        ];
        let xs = [54.0, 174.0, 264.0, 354.0];
        for (ri, row) in rows.iter().enumerate() {
            let y = 114.0 + ri as f64 * 16.0;
            for (&cx, &v) in xs.iter().zip(row.iter()) {
                mk_cell_chars(&mut chars, v, cx, y, 5.5);
            }
        }
        let frags =
            split_at_global_gutters(extract_fragments(&chars, TextTolerance::default()), &chars);
        let refs: Vec<&Fragment> = frags.iter().collect();
        let tables = find_borderless_tables(&refs, &chars);
        assert_eq!(
            tables.len(),
            1,
            "noise prefix + footnote must not drop the valid trailing borderless table"
        );
        let by_mid = sort_by_vertical_mid(&chars);
        let cells = extract_table_cells(&tables[0], &by_mid);
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0][0].as_deref(), Some("Region"));
        assert_eq!(cells[2][3].as_deref(), Some("+6.6%"));
    }

    #[test]
    fn test_find_booktabs_tables_two_rule_char_gutter_fallback() {
        let geom = PageGeometry {
            width: 612.0,
            height: 792.0,
            images: vec![],
            lines: vec![
                line(56.7, 408.0, 245.0, 408.7),
                line(56.7, 522.1, 245.0, 522.9),
            ],
            rects: vec![],
            curves: vec![],
        };
        let mut chars = Vec::new();
        let add = |chars: &mut Vec<Char>, s: &str, x0: f64, top: f64, adv: f64| -> Vec<usize> {
            let start = chars.len();
            for (i, ch) in s.chars().enumerate() {
                let cx0 = x0 + i as f64 * adv;
                chars.push(Char {
                    text: ch,
                    x0: cx0,
                    x1: cx0 + adv * 0.9,
                    top,
                    bottom: top + 8.0,
                    upright: true,
                    size: 8.0,
                    angle_deg: 0.0,
                    rotated_bbox: None,
                    bold: false,
                    forced_word_start: false,
                    line_break_hyphen: false,
                });
            }
            (start..chars.len()).collect()
        };
        let mk_frag = |chars: &[Char], idxs: Vec<usize>, row: usize| Fragment {
            x0: idxs
                .iter()
                .map(|&i| chars[i].x0)
                .fold(f64::INFINITY, f64::min),
            x1: idxs
                .iter()
                .map(|&i| chars[i].x1)
                .fold(f64::NEG_INFINITY, f64::max),
            top: idxs
                .iter()
                .map(|&i| chars[i].top)
                .fold(f64::INFINITY, f64::min),
            bottom: idxs
                .iter()
                .map(|&i| chars[i].bottom)
                .fold(f64::NEG_INFINITY, f64::max),
            size: 8.0,
            row,
            ink: idxs.len(),
            digits: idxs
                .iter()
                .filter(|&&i| chars[i].text.is_ascii_digit())
                .count(),
            chars: idxs,
            stream_first: row,
        };
        // Header row: 2 fragments. Wide row 1 (`montmorillonite/smectite` + `100`
        // with a 7.3pt gap [160.0, 167.3]) is intentionally passed as 1 merged
        // fragment spanning across the column gutter so fragment projection
        // finds 0 gaps and the char-level gutter fallback must split it.
        let h0 = add(&mut chars, "Mineral", 60.3, 413.9, 5.0);
        let h1 = add(&mut chars, "CEC", 167.3, 413.9, 5.0);
        let r1a = add(&mut chars, "montmorillonite/smectite", 60.3, 446.3, 4.15);
        let r1b = add(&mut chars, "100", 167.3, 446.3, 4.5);
        let mut r1 = r1a;
        r1.extend(r1b);
        let r2a = add(&mut chars, "kaolinite", 60.3, 462.5, 4.5);
        let r2b = add(&mut chars, "10", 167.3, 462.5, 4.5);
        let r3a = add(&mut chars, "illite", 60.3, 478.7, 4.5);
        let r3b = add(&mut chars, "30", 167.3, 478.7, 4.5);

        let frags = [
            mk_frag(&chars, h0, 0),
            mk_frag(&chars, h1, 0),
            mk_frag(&chars, r1, 1),
            mk_frag(&chars, r2a, 2),
            mk_frag(&chars, r2b, 2),
            mk_frag(&chars, r3a, 3),
            mk_frag(&chars, r3b, 3),
        ];
        let refs: Vec<&Fragment> = frags.iter().collect();
        let found = find_booktabs_tables(&geom, &refs, &chars, &[]);
        assert_eq!(
            found.len(),
            1,
            "char-level gutter fallback must detect 2-col table"
        );
        assert_eq!(distinct_col_count(&found[0].cells), 2);
        assert_eq!(distinct_row_count(&found[0].cells), 4);
    }

    #[test]
    fn test_extend_table_headers_above_selected_respects_sibling_table() {
        let geom = empty_geom();
        // Sibling table owns y=96..114 directly above the merged table y=120..152.
        let sibling = DetectedTable {
            cells: vec![
                BBox::new(100.0, 96.0, 200.0, 114.0),
                BBox::new(200.0, 96.0, 300.0, 114.0),
            ],
            bbox: BBox::new(100.0, 96.0, 300.0, 114.0),
        };
        let merged = DetectedTable {
            cells: vec![
                BBox::new(100.0, 120.0, 200.0, 136.0),
                BBox::new(200.0, 120.0, 300.0, 136.0),
                BBox::new(100.0, 136.0, 200.0, 152.0),
                BBox::new(200.0, 136.0, 300.0, 152.0),
            ],
            bbox: BBox::new(100.0, 120.0, 300.0, 152.0),
        };
        let frag = |x0: f64, x1: f64, top: f64, row: usize| Fragment {
            x0,
            x1,
            top,
            bottom: top + 10.0,
            size: 10.0,
            row,
            ink: 6,
            digits: 0,
            chars: vec![],
            stream_first: row,
        };
        let frags = [frag(110.0, 160.0, 100.0, 0), frag(215.0, 265.0, 100.0, 0)];
        let refs: Vec<&Fragment> = frags.iter().collect();

        let mut tables = vec![sibling, merged];
        extend_table_headers_above_selected(&mut tables, &[1], &refs, &geom, false);
        assert_eq!(
            distinct_row_count(&tables[1].cells),
            2,
            "merged table must not steal a row owned by a sibling table above it"
        );
    }
}
