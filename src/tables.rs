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

/// Convert a line VectorItem to an edge. Port of `line_to_edge`: horizontal iff
/// top == bottom.
fn line_to_edge(l: &BBox) -> Edge {
    let orientation = if (l.top - l.bottom).abs() < f64::EPSILON {
        Orientation::H
    } else {
        Orientation::V
    };
    Edge {
        x0: l.x0,
        x1: l.x1,
        top: l.top,
        bottom: l.bottom,
        orientation,
    }
}

/// Build the base edge set from a page's lines + rects (the "lines" strategy
/// uses `page.edges` = line edges + rect edges + curve edges; curves rarely form
/// table borders, and pdf_parser.py strips them into figures, so we include lines
/// and rects, matching the dominant behavior).
fn get_edges(geom: &PageGeometry) -> Vec<Edge> {
    let mut edges: Vec<Edge> = Vec::new();
    // pdfplumber concatenates v then h base edges, but merge/intersection are
    // order-independent w.r.t. correctness. Keep lines then rects.
    for l in &geom.lines {
        edges.push(line_to_edge(&l.bbox));
    }
    for r in &geom.rects {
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
        edges.extend(curve_to_edges(&c.pts));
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
        for h in &hs {
            if v.top <= h.top + y_tol
                && v.bottom >= h.top - y_tol
                && v.x0 >= h.x0 - x_tol
                && v.x0 <= h.x1 + x_tol
            {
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

    let raw_tables: Vec<DetectedTable> = tables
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
    filter_zebra_strips(raw_tables)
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

    // Collect horizontal rules (both stroked lines and thin filled rects).
    let mut rules: Vec<(f64, f64, f64)> = Vec::new(); // (y, x0, x1)
    for l in &geom.lines {
        let b = l.bbox;
        if b.width() >= MIN_RULE_WIDTH && b.height() <= RULE_MAX_HEIGHT {
            rules.push(((b.top + b.bottom) * 0.5, b.x0, b.x1));
        }
    }
    for r in &geom.rects {
        let b = r.bbox;
        if b.width() >= MIN_RULE_WIDTH && b.height() <= RULE_MAX_HEIGHT {
            rules.push(((b.top + b.bottom) * 0.5, b.x0, b.x1));
        }
    }
    if rules.len() < 3 {
        return Vec::new();
    }

    // Group rules with matching [x0, x1] span.
    let mut groups: Vec<Vec<(f64, f64, f64)>> = Vec::new();
    for rule in rules {
        if let Some(g) = groups.iter_mut().find(|g| {
            let (_, gx0, gx1) = g[0];
            (rule.1 - gx0).abs() <= X_MATCH_TOL && (rule.2 - gx1).abs() <= X_MATCH_TOL
        }) {
            if !g.iter().any(|r| (r.0 - rule.0).abs() < 2.0) {
                g.push(rule);
            }
        } else {
            groups.push(vec![rule]);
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
        if g.len() < 3 {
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
            if cluster.len() < 3 {
                continue;
            }
            // If a cluster has more than 3 rules and a wide gap between two tables
            // of the same width, only consume if it forms one valid table below.
            let y_top = cluster.first().unwrap().0;
            let y_bot = cluster.last().unwrap().0;
            let x0 = cluster.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
            let x1 = cluster
                .iter()
                .map(|r| r.2)
                .fold(f64::NEG_INFINITY, f64::max);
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
            // Reject full-width prose bands: require >= 2 fragments on at least 2 rows.
            if rows.iter().filter(|r| r.2.len() >= 2).count() < 2 {
                continue;
            }
            let Some(coverage) = Coverage::project(lo, hi, inside.iter().map(|f| (f.x0, f.x1)))
            else {
                continue;
            };
            let gaps = coverage.interior_runs(0, x_gap_min);
            if gaps.is_empty() {
                continue;
            }
            let bounds: Vec<f64> = gaps.iter().map(|(a, b)| (a + b) / 2.0).collect();
            let num_cols = bounds.len() + 1;
            if num_cols < 2 {
                continue;
            }
            // Verify there is real horizontal alignment (not stacked prose sentences).
            let mut col_x0 = vec![f64::INFINITY; num_cols];
            let mut col_x1 = vec![f64::NEG_INFINITY; num_cols];
            let mut row_cols_hit = 0usize;
            for r in &rows {
                let mut hit = vec![false; num_cols];
                for f in &r.2 {
                    let mid = (f.x0 + f.x1) * 0.5;
                    let ci = bounds.iter().take_while(|&&b| mid >= b).count();
                    col_x0[ci] = col_x0[ci].min(f.x0);
                    col_x1[ci] = col_x1[ci].max(f.x1);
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
            let mut cells = Vec::with_capacity(rows.len() * col_spans.len());
            for &(rt, rb, _) in &rows {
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
    let mut has_spans = false;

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
            let text = if cell_chars.is_empty() {
                String::new()
            } else {
                extract_text(&cell_chars, TextTolerance::default())
            };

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
            if colspan > 1 || rowspan > 1 {
                has_spans = true;
            }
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

    SpannedTable {
        num_rows,
        num_cols,
        cells: cells_out,
        grid_text,
        has_spans,
    }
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
/// multi-column wrapped prose and bulleted/numbered lists.
pub fn find_borderless_tables(frags: &[&Fragment], chars: &[Char]) -> Vec<DetectedTable> {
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
        let run_end = (last_anchor + 2).min(j);
        let run = &rows[i..run_end];
        let anchor_count = run.iter().filter(|r| r.frags.len() >= 2).count();
        i = last_anchor + 1;

        if anchor_count < 3 {
            continue;
        }

        if let Some((tbl, consumed_trailing)) =
            try_build_borderless_table(run, chars, x_gap_min, line_height)
        {
            out.push(tbl);
            if consumed_trailing {
                i = run_end;
            }
        }
    }

    out
}

fn try_build_borderless_table(
    run: &[BorderlessRow<'_>],
    chars: &[Char],
    x_gap_min: f64,
    line_height: f64,
) -> Option<(DetectedTable, bool)> {
    let anchors: Vec<&BorderlessRow<'_>> = run.iter().filter(|r| r.frags.len() >= 2).collect();
    if anchors.len() < 3 {
        return None;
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

    // Tight x-bounds per column; drop any completely empty column.
    let mut col_spans: Vec<(usize, f64, f64)> = Vec::new();
    for c in 0..num_cols {
        let mut cx0 = f64::INFINITY;
        let mut cx1 = f64::NEG_INFINITY;
        let mut row_hits = 0usize;
        for row_cells in &grid_frags {
            if !row_cells[c].is_empty() {
                row_hits += 1;
                for f in &row_cells[c] {
                    cx0 = cx0.min(f.x0);
                    cx1 = cx1.max(f.x1);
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

    // Measure tabular vs wrapped-prose signals per column.
    let mut max_digit_ratio = 0.0f64;
    let mut min_col_fill = f64::INFINITY;
    let mut all_word_counts: Vec<f64> = Vec::new();
    let mut col_word_medians: Vec<f64> = Vec::new();

    for &(c, cx0, cx1) in &col_spans {
        let col_w = (cx1 - cx0).max(1.0);
        let mut ink = 0usize;
        let mut digits = 0usize;
        let mut fills: Vec<f64> = Vec::new();
        let mut wcounts: Vec<f64> = Vec::new();
        for rc in &grid_frags {
            if rc[c].is_empty() {
                continue;
            }
            for f in &rc[c] {
                ink += f.ink;
                digits += f.digits;
            }
            let fx0 = rc[c].iter().map(|f| f.x0).fold(f64::INFINITY, f64::min);
            let fx1 = rc[c].iter().map(|f| f.x1).fold(f64::NEG_INFINITY, f64::max);
            fills.push(((fx1 - fx0) / col_w).clamp(0.0, 1.0));
            let wc = cell_text_of(&rc[c]).split_whitespace().count() as f64;
            wcounts.push(wc);
            all_word_counts.push(wc);
        }
        if ink >= 6 {
            max_digit_ratio = max_digit_ratio.max(digits as f64 / ink as f64);
        }
        if let Some(mf) = median_f64(&mut fills) {
            min_col_fill = min_col_fill.min(mf);
        }
        col_word_medians.push(median_f64(&mut wcounts).unwrap_or(0.0));
    }

    let k = col_spans.len();
    let median_words = median_f64(&mut all_word_counts).unwrap_or(0.0);

    // Wrapped-prose veto: <=3 columns with long wrapped lines, substantial
    // column fill, and low digit density.
    if k <= 3 && max_digit_ratio < 0.15 && min_col_fill >= 0.65 && median_words >= 3.0 {
        return None;
    }

    // Require a positive tabular signal.
    let has_numeric_col = max_digit_ratio >= 0.35;
    let compact_multi_col = (k >= 4 && median_words <= 3.0) || (k == 3 && median_words <= 2.0);
    let two_col_short_cells = k == 2
        && num_rows >= 4
        && col_word_medians.get(1).copied().unwrap_or(9.0) <= 2.0
        && min_col_fill < 0.55;
    if !has_numeric_col && !compact_multi_col && !two_col_short_cells {
        return None;
    }

    // Merge multi-line 1-fragment continuation rows into their preceding logical row
    // when the continuation fits inside a single column gutter band.
    let mut logical_rows: Vec<(f64, f64)> = Vec::with_capacity(anchors.len());
    let mut consumed_trailing = false;
    let last_anchor_idx = run.iter().rposition(|r| r.frags.len() >= 2).unwrap_or(0);
    for (idx, r) in run.iter().enumerate() {
        if r.frags.len() >= 2 {
            logical_rows.push((r.top, r.bottom));
            continue;
        }
        let f = r.frags[0];
        let fits_one_col = col_spans.iter().position(|&(c, _, _)| {
            let left_b = if c == 0 {
                f64::NEG_INFINITY
            } else {
                bounds[c - 1]
            };
            let right_b = bounds.get(c).copied().unwrap_or(f64::INFINITY);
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

    // Build cell BBoxes with uniform column x0/x1 and logical row top/bottom
    // so `table_to_grid` produces a clean collision-free R x K grid.
    let mut cells: Vec<BBox> = Vec::with_capacity(logical_rows.len() * k);
    for &(top, bottom) in &logical_rows {
        let r_top = top - 0.2;
        let r_bot = bottom + 0.2;
        for &(_, cx0, cx1) in &col_spans {
            cells.push(BBox::new(cx0 - 0.5, r_top, cx1 + 0.5, r_bot));
        }
    }
    let bbox = cells.iter().copied().reduce(|a, b| a.union(&b))?;
    Some((DetectedTable { cells, bbox }, consumed_trailing))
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
        });
        geom.rects.push(VectorItem {
            bbox: BBox::new(0.0, 50.0, 100.0, 100.0),
            kind: VectorKind::Rect,
            pts: Vec::new(),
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
                },
                VectorItem {
                    bbox: BBox::new(72.0, 114.0, 288.0, 114.5),
                    kind: VectorKind::Line,
                    pts: Vec::new(),
                },
                VectorItem {
                    bbox: BBox::new(72.0, 128.0, 288.0, 128.5),
                    kind: VectorKind::Line,
                    pts: Vec::new(),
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
}
