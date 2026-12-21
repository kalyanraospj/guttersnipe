//! Geometry primitives and the pure spatial algorithms ported 1:1 from
//! `pdf_parser.py`. All coordinates are pdfplumber-style **top-down** points:
//! `top` is the distance from the page top, `bottom > top`.
//!
//! These functions are deterministic and independent of PDFium, so they carry
//! the bulk of the port's unit-test coverage (parity is exact here, unlike the
//! text/table extraction which depends on the engine).

/// A pdfplumber-style bounding box: `(x0, top, x1, bottom)` in top-down points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BBox {
    /// Left edge.
    pub x0: f64,
    /// Top edge, measured down from the page top.
    pub top: f64,
    /// Right edge.
    pub x1: f64,
    /// Bottom edge; below `top` for a box with height.
    pub bottom: f64,
}

impl BBox {
    /// A box from its four edges, in field order.
    pub fn new(x0: f64, top: f64, x1: f64, bottom: f64) -> Self {
        BBox {
            x0,
            top,
            x1,
            bottom,
        }
    }

    /// Horizontal extent, `x1 - x0`.
    pub fn width(&self) -> f64 {
        self.x1 - self.x0
    }

    /// Vertical extent, `bottom - top`.
    pub fn height(&self) -> f64 {
        self.bottom - self.top
    }

    /// `width() * height()`, unclamped.
    pub fn area(&self) -> f64 {
        (self.x1 - self.x0) * (self.bottom - self.top)
    }

    /// `(x0, top, x1, bottom)`, pdfplumber's bbox tuple order.
    pub fn as_tuple(&self) -> (f64, f64, f64, f64) {
        (self.x0, self.top, self.x1, self.bottom)
    }

    /// The smallest box containing both. Replaces the hand-rolled
    /// min/min/max/max fold that had been copied to three call sites.
    pub fn union(&self, other: &BBox) -> BBox {
        BBox::new(
            self.x0.min(other.x0),
            self.top.min(other.top),
            self.x1.max(other.x1),
            self.bottom.max(other.bottom),
        )
    }
}

/// Character range and top-down PDF bounding box for one extracted text line
/// inside a [`crate::page::DocumentBlock`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LineSpan {
    /// Bounding box in top-down PDF points `[x0, top, x1, bottom]`.
    pub bbox: [f64; 4],
    /// Inclusive Unicode scalar (`char`) start offset inside `DocumentBlock::text`.
    pub char_start: usize,
    /// Exclusive Unicode scalar (`char`) end offset inside `DocumentBlock::text`.
    pub char_end: usize,
}

/// Normalize a top-down PDF bounding box `[x0, top, x1, bottom]` into clamped
/// `[0.0, 1.0]` coordinates relative to `(page_width, page_height)`.
///
/// Returns `[0.0; 4]` when either page dimension is non-positive or non-finite.
pub fn normalize_bbox(bbox: [f64; 4], page_width: f64, page_height: f64) -> [f64; 4] {
    if page_width <= 0.0
        || page_height <= 0.0
        || !page_width.is_finite()
        || !page_height.is_finite()
    {
        return [0.0; 4];
    }
    let norm = |v: f64, max: f64| {
        if !v.is_finite() {
            0.0
        } else {
            (v / max).clamp(0.0, 1.0)
        }
    };
    [
        norm(bbox[0], page_width),
        norm(bbox[1], page_height),
        norm(bbox[2], page_width),
        norm(bbox[3], page_height),
    ]
}

/// Intersection area of two boxes (0 when they don't overlap).
/// Mirrors `get_intersection_area` in pdf_parser.py.
pub fn intersection_area(a: &BBox, b: &BBox) -> f64 {
    let x0 = a.x0.max(b.x0);
    let top = a.top.max(b.top);
    let x1 = a.x1.min(b.x1);
    let bottom = a.bottom.min(b.bottom);
    if x1 > x0 && bottom > top {
        (x1 - x0) * (bottom - top)
    } else {
        0.0
    }
}

/// Whether `inner` sits inside `outer` within a 1.0pt tolerance.
/// Mirrors `is_inside` in pdf_parser.py.
pub fn is_inside(inner: &BBox, outer: &BBox) -> bool {
    inner.x0 >= outer.x0 - 1.0
        && inner.top >= outer.top - 1.0
        && inner.x1 <= outer.x1 + 1.0
        && inner.bottom <= outer.bottom + 1.0
}

/// How far two tiles' shared edges may disagree and still line up, in points. The
/// Python original read this and [`IMAGE_TILE_GAP_TOL`] from the environment; here
/// they are fixed.
pub const IMAGE_TILE_EDGE_TOL: f64 = 2.0;
/// Largest gap between two tiles that still counts as touching, in points.
pub const IMAGE_TILE_GAP_TOL: f64 = 2.0;

/// Merge raster image boxes that are edge-aligned tiles of one figure, via
/// union-find. Port of `_merge_tiled_image_slices`.
///
/// Two boxes are tiles of the same figure when they share matching left/right
/// edges and touch top-to-bottom, or share matching top/bottom edges and touch
/// side-to-side. A chain of 3+ slices collapses into one bounding box.
pub fn merge_tiled_image_slices(images: &[BBox], edge_tol: f64, gap_tol: f64) -> Vec<BBox> {
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }

    fn union(parent: &mut [usize], i: usize, j: usize) {
        let ri = find(parent, i);
        let rj = find(parent, j);
        if ri != rj {
            parent[ri] = rj;
        }
    }

    let n = images.len();
    if n < 2 {
        return images.to_vec();
    }

    let mut parent: Vec<usize> = (0..n).collect();

    let is_tile_adjacent = |a: &BBox, b: &BBox| -> bool {
        let same_left_right = (a.x0 - b.x0).abs() <= edge_tol && (a.x1 - b.x1).abs() <= edge_tol;
        if same_left_right
            && ((a.bottom - b.top).abs() <= gap_tol || (b.bottom - a.top).abs() <= gap_tol)
        {
            return true;
        }
        let same_top_bottom =
            (a.top - b.top).abs() <= edge_tol && (a.bottom - b.bottom).abs() <= edge_tol;
        same_top_bottom && ((a.x1 - b.x0).abs() <= gap_tol || (b.x1 - a.x0).abs() <= gap_tol)
    };

    for i in 0..n {
        for j in (i + 1)..n {
            if is_tile_adjacent(&images[i], &images[j]) {
                union(&mut parent, i, j);
            }
        }
    }

    // Group members by root, groups in first-seen root order for determinism.
    let mut slot_of_root: std::collections::HashMap<usize, usize> =
        std::collections::HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        let slot = *slot_of_root.entry(r).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[slot].push(i);
    }

    // A lone tile reduces to itself, unchanged.
    groups
        .iter()
        .filter_map(|members| {
            members
                .iter()
                .map(|&i| images[i])
                .reduce(|a, b| a.union(&b))
        })
        .collect()
}

/// Distance within which two raster images belong to the same figure.
///
/// [`merge_tiled_image_slices`] only joins *slices* of one image: strictly
/// edge-aligned and touching within 2pt. That is the right rule for a photo a
/// producer split into bands, and the wrong one for a **grid** of separate
/// images that together form one figure. Measured on "arxiv_2010.11929_vit.pdf"
/// p21, a 16x16 grid of 20.2pt image patches with 4.1pt gutters: the tile merge
/// leaves all 256 as separate figures, so the page emitted 256 crops (and would
/// have made 256 paid summary calls) for one figure.
///
/// 5pt clears those gutters while leaving genuinely distinct figures alone —
/// measured on the same document, pages 3, 8 and 18 are unchanged, and p9's strip
/// of 29 collapses to 2. Deliberately not larger: at 20pt page 8's six distinct
/// images fuse into one.
pub const IMAGE_CLUSTER_TOL: f64 = 5.0;

/// Collapse boxes within `threshold` of each other into their union, to a
/// fixpoint, preserving first-seen order.
///
/// Same growing-union fixpoint as [`cluster_bboxes`], over plain boxes: that one
/// also tallies curve/line counts for the figure heuristics, which raster images
/// have nothing to say about.
pub fn merge_nearby_boxes(boxes: &[BBox], threshold: f64) -> Vec<BBox> {
    if boxes.len() < 2 {
        return boxes.to_vec();
    }
    let mut merged: Vec<BBox> = boxes.to_vec();
    // Tombstones preserve first-seen order; sweep-sorted indices prune the inner
    // loop whenever `other.x0 > cur.x1 + threshold` (near-O(n log n) on dense grids).
    let mut alive = vec![true; merged.len()];
    let mut by_x0: Vec<usize> = (0..merged.len()).collect();
    let mut merged_any = true;
    while merged_any {
        merged_any = false;
        by_x0.retain(|&idx| alive[idx]);
        by_x0.sort_by(|&a, &b| {
            merged[a]
                .x0
                .total_cmp(&merged[b].x0)
                .then_with(|| a.cmp(&b))
        });
        for pos in 0..by_x0.len() {
            let i = by_x0[pos];
            if !alive[i] {
                continue;
            }
            let x_limit = merged[i].x1 + threshold;
            for &j in &by_x0[pos + 1..] {
                if !alive[j] {
                    continue;
                }
                if merged[j].x0 > x_limit {
                    break;
                }
                if distance_between_boxes(&merged[i], &merged[j]) > threshold {
                    continue;
                }
                let (keep, drop_idx) = if i < j { (i, j) } else { (j, i) };
                let other = merged[drop_idx];
                merged[keep] = merged[keep].union(&other);
                alive[drop_idx] = false;
                merged_any = true;
                if drop_idx == i {
                    break;
                }
            }
        }
    }
    merged
        .into_iter()
        .zip(alive)
        .filter_map(|(b, keep)| keep.then_some(b))
        .collect()
}

/// Deduplicate stacked/identical boxes: if a later box overlaps an already-kept
/// box by >80% of the smaller area, drop it. Port of the dedup loop in
/// `process_page_worker`. Keeps insertion order.
pub fn dedup_overlapping(images: &[BBox]) -> Vec<BBox> {
    let mut kept: Vec<BBox> = Vec::new();
    for img in images {
        let mut is_dup = false;
        for dup in &kept {
            let inter = intersection_area(img, dup);
            if inter > 0.0 {
                let min_area = img.area().min(dup.area());
                if min_area > 0.0 && (inter / min_area) > 0.8 {
                    is_dup = true;
                    break;
                }
            }
        }
        if !is_dup {
            kept.push(*img);
        }
    }
    kept
}

/// Gap distance between two boxes (0 if they touch/overlap on both axes).
/// Mirrors `distance_between_boxes` inside `cluster_bboxes`.
fn distance_between_boxes(a: &BBox, b: &BBox) -> f64 {
    let mut dx = 0.0;
    if a.x1 < b.x0 {
        dx = b.x0 - a.x1;
    } else if b.x1 < a.x0 {
        dx = a.x0 - b.x1;
    }

    let mut dy = 0.0;
    if a.bottom < b.top {
        dy = b.top - a.bottom;
    } else if b.bottom < a.top {
        dy = a.top - b.bottom;
    }

    dx.max(dy)
}

/// A proximity cluster of vector elements, tracking its growing union bbox and
/// how many curves/lines it absorbed (needed by the figure-detection heuristics).
#[derive(Debug, Clone)]
pub struct Cluster {
    /// Union of every member's box.
    pub bbox: BBox,
    /// Members that are curves.
    pub curve_count: usize,
    /// Members that are lines.
    pub line_count: usize,
    /// True if any single member element was larger than 15x15 pt.
    pub has_large_element: bool,
}

/// A vector element fed to the clusterer: its box and kind.
#[derive(Debug, Clone, Copy)]
pub struct VectorElement {
    /// The element's box.
    pub bbox: BBox,
    /// What the element is.
    pub kind: VectorKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// What a vector path was classified as; see [`crate::pdf::classify_path`].
pub enum VectorKind {
    /// Neither a line nor an axis-aligned rectangle, béziers included.
    Curve,
    /// A two-vertex path.
    Line,
    /// A closed, axis-aligned four-corner path.
    Rect,
}

/// Proximity-cluster vector elements to a fixpoint, merging clusters whose
/// growing union boxes are within `threshold`. Port of `cluster_bboxes`.
pub fn cluster_bboxes(elements: &[VectorElement], threshold: f64) -> Vec<Cluster> {
    let mut clusters: Vec<Cluster> = elements
        .iter()
        .map(|e| Cluster {
            bbox: e.bbox,
            curve_count: (e.kind == VectorKind::Curve) as usize,
            line_count: (e.kind == VectorKind::Line) as usize,
            has_large_element: e.bbox.width() > 15.0 && e.bbox.height() > 15.0,
        })
        .collect();

    // Absorbed clusters are tombstoned to preserve first-seen order; sweep-sorted
    // indices prune non-overlapping x-ranges (near-O(n log n) on vector-heavy pages).
    let mut alive = vec![true; clusters.len()];
    let mut by_x0: Vec<usize> = (0..clusters.len()).collect();
    let mut merged_any = true;
    while merged_any {
        merged_any = false;
        by_x0.retain(|&idx| alive[idx]);
        by_x0.sort_by(|&a, &b| {
            clusters[a]
                .bbox
                .x0
                .total_cmp(&clusters[b].bbox.x0)
                .then_with(|| a.cmp(&b))
        });
        for pos in 0..by_x0.len() {
            let i = by_x0[pos];
            if !alive[i] {
                continue;
            }
            let x_limit = clusters[i].bbox.x1 + threshold;
            for &j in &by_x0[pos + 1..] {
                if !alive[j] {
                    continue;
                }
                if clusters[j].bbox.x0 > x_limit {
                    break;
                }
                if distance_between_boxes(&clusters[i].bbox, &clusters[j].bbox) > threshold {
                    continue;
                }
                let (keep, drop_idx) = if i < j { (i, j) } else { (j, i) };
                let cj = clusters[drop_idx].clone();
                let ci = &mut clusters[keep];
                ci.bbox = ci.bbox.union(&cj.bbox);
                ci.curve_count += cj.curve_count;
                ci.line_count += cj.line_count;
                ci.has_large_element |= cj.has_large_element;
                alive[drop_idx] = false;
                merged_any = true;
                if drop_idx == i {
                    break;
                }
            }
        }
    }
    clusters
        .into_iter()
        .zip(alive)
        .filter_map(|(c, keep)| keep.then_some(c))
        .collect()
}

/// Ceiling on the buckets in a 1-D coverage projection.
///
/// [`crate::text::split_at_global_gutters`] and [`crate::layout::plan_x_cut`] both
/// size an array from the extent of PDF coordinates at one bucket per point. Those
/// coordinates come from the document, so the extent is producer-controlled: a
/// giant-user-space file (this corpus has one whose sizes run into the thousands),
/// or a single bad transformation matrix, makes `hi - lo` enormous and the array a
/// multi-gigabyte allocation that aborts the process. `1 << 16` is ~100x what a
/// 612pt page needs; past it the projection loses resolution instead of dying.
const MAX_COVERAGE_BUCKETS: usize = 1 << 16;

/// A 1-D coverage profile: how many of a set of spans cover each point of
/// `[lo, hi]`, built with a difference array so it costs O(spans + buckets)
/// rather than O(spans x buckets).
///
/// Shared by the two gutter searches, which had grown near-identical copies of
/// both the projection and the interior-run scan.
pub struct Coverage {
    lo: f64,
    /// Points per bucket. 1.0 unless the extent was too wide to project at 1pt.
    scale: f64,
    counts: Vec<i32>,
}

impl Coverage {
    /// Project `spans` onto `[lo, hi]`. `None` when the extent is degenerate or
    /// not finite. Non-finite spans are skipped rather than poisoning the profile.
    pub fn project<I: Iterator<Item = (f64, f64)>>(lo: f64, hi: f64, spans: I) -> Option<Self> {
        if !lo.is_finite() || !hi.is_finite() || hi <= lo {
            return None;
        }
        let extent = hi - lo;
        let scale = (extent / MAX_COVERAGE_BUCKETS as f64).max(1.0);
        // extent > 0 so this is at least 2, making the `n - 1` below safe.
        let n = ((extent / scale).ceil() as usize + 1).min(MAX_COVERAGE_BUCKETS);
        let mut diff = vec![0i32; n + 1];
        for (a, b) in spans {
            if !a.is_finite() || !b.is_finite() || b <= a {
                continue;
            }
            let i = (((a - lo) / scale).floor().max(0.0) as usize).min(n - 1);
            let j = (((b - lo) / scale).ceil().max(0.0) as usize).min(n);
            diff[i] += 1;
            diff[j] -= 1;
        }
        let mut counts = Vec::with_capacity(n);
        let mut acc = 0i32;
        for d in &diff[..n] {
            acc += d;
            counts.push(acc);
        }
        Some(Coverage { lo, scale, counts })
    }

    /// Maximal stripes covered by at most `budget` spans and at least `min_width`
    /// points wide, with coverage strictly above `budget` on both sides, returned
    /// in coordinates.
    ///
    /// The interior requirement is what stops a region's own ragged margins from
    /// reading as gutters: a run touching bucket 0 is the left margin, and a run
    /// still open at the end reaches the right one.
    pub fn interior_runs(&self, budget: i32, min_width: f64) -> Vec<(f64, f64)> {
        let min_run = (min_width / self.scale).ceil().max(1.0) as usize;
        let mut runs = Vec::new();
        let mut start: Option<usize> = None;
        for (x, &c) in self.counts.iter().enumerate() {
            if c <= budget {
                if start.is_none() {
                    start = Some(x);
                }
            } else if let Some(s) = start.take() {
                if s > 0 && x - s >= min_run {
                    runs.push((self.at(s), self.at(x)));
                }
            }
        }
        runs
    }

    fn at(&self, bucket: usize) -> f64 {
        self.lo + bucket as f64 * self.scale
    }
}

/// Clamp a box to page bounds, guaranteeing positive width/height.
/// Port of `clip_bbox`.
pub fn clip_bbox(box_: &BBox, page_width: f64, page_height: f64) -> BBox {
    let x0 = box_.x0.max(0.0).min(page_width);
    let top = box_.top.max(0.0).min(page_height);
    let mut x1 = box_.x1.max(0.0).min(page_width);
    let mut bottom = box_.bottom.max(0.0).min(page_height);
    if x1 <= x0 {
        x1 = x0 + 1.0;
    }
    if bottom <= top {
        bottom = top + 1.0;
    }
    BBox::new(x0, top, x1, bottom)
}

/// Chunks planned per worker, so one slow chunk cannot leave the rest of the pool
/// idle. Measured at 8 (see `run_workers_parallel`); fixed here, where the Python
/// original read it from the environment.
pub const CHUNKS_PER_WORKER: usize = 8;
/// Smallest chunk [`plan_chunks`] plans, in pages.
pub const MIN_CHUNK: usize = 16;
/// Largest chunk [`plan_chunks`] plans, in pages.
pub const MAX_CHUNK: usize = 1024;
/// Documents smaller than this parse in one chunk, in-process. A subprocess
/// spawn plus its own PDF open costs more than a dozen pages' entire parse.
pub const PARALLEL_MIN_PAGES: usize = 16;

/// Partition pages `[1..=total_pages]` into contiguous 1-based ranges.
/// Returns inclusive `(start, end)` pairs. Port of `_plan_chunks`.
///
/// At least `num_workers` chunks are produced whenever the document is big
/// enough to bother: `MIN_CHUNK` alone used to clamp *upward*, so a 75-page
/// document with `-w 16` planned a single 256-page chunk and ran on one core.
pub fn plan_chunks(total_pages: usize, num_workers: usize) -> Vec<(usize, usize)> {
    if total_pages == 0 {
        return Vec::new();
    }
    let workers = num_workers.max(1);
    if workers == 1 || total_pages < PARALLEL_MIN_PAGES {
        return vec![(1, total_pages)];
    }
    let chunk_size = total_pages
        .div_ceil(workers * CHUNKS_PER_WORKER)
        .clamp(MIN_CHUNK, MAX_CHUNK)
        // Keep every worker fed: without this, MIN_CHUNK wins on mid-size
        // documents and the plan collapses to one chunk.
        .min(total_pages.div_ceil(workers))
        .max(1);

    let mut chunks = Vec::new();
    let mut start = 1;
    while start <= total_pages {
        let end = (start + chunk_size - 1).min(total_pages);
        chunks.push((start, end));
        start += chunk_size;
    }
    chunks
}

/// Median of `values`, or `None` when empty. Averages the middle pair on an even
/// count so the result does not jump when one item is added.
pub(crate) fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    })
}

/// Snap an angle in degrees into a canonical 2°-wide bucket in `[0, 360)`.
pub(crate) fn angle_bucket(deg: f64) -> i32 {
    ((deg / 2.0).round() as i32 * 2).rem_euclid(360)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_intersection_and_area() {
        let a = BBox::new(0.0, 0.0, 10.0, 10.0);
        let b = BBox::new(5.0, 5.0, 15.0, 15.0);
        assert_eq!(intersection_area(&a, &b), 25.0);
        assert_eq!(a.area(), 100.0);
        let c = BBox::new(20.0, 20.0, 30.0, 30.0);
        assert_eq!(intersection_area(&a, &c), 0.0);
    }

    #[test]
    fn test_is_inside_tolerance() {
        let outer = BBox::new(0.0, 0.0, 100.0, 100.0);
        let inner = BBox::new(0.5, 0.5, 99.5, 99.5);
        assert!(is_inside(&inner, &outer));
        // 1.0pt tolerance: slightly outside still counts.
        let edge = BBox::new(-0.5, -0.5, 100.5, 100.5);
        assert!(is_inside(&edge, &outer));
        let way_out = BBox::new(-5.0, 0.0, 100.0, 100.0);
        assert!(!is_inside(&way_out, &outer));
    }

    #[test]
    fn test_merge_vertical_tiles() {
        // Two vertically stacked tiles sharing left/right edges, touching.
        let a = BBox::new(10.0, 10.0, 110.0, 60.0);
        let b = BBox::new(10.0, 60.5, 110.0, 110.0);
        let merged = merge_tiled_image_slices(&[a, b], IMAGE_TILE_EDGE_TOL, IMAGE_TILE_GAP_TOL);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0], BBox::new(10.0, 10.0, 110.0, 110.0));
    }

    #[test]
    fn test_merge_chain_of_three() {
        let a = BBox::new(0.0, 0.0, 100.0, 50.0);
        let b = BBox::new(0.0, 50.0, 100.0, 100.0);
        let c = BBox::new(0.0, 100.0, 100.0, 150.0);
        let merged = merge_tiled_image_slices(&[a, b, c], IMAGE_TILE_EDGE_TOL, IMAGE_TILE_GAP_TOL);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0], BBox::new(0.0, 0.0, 100.0, 150.0));
    }

    #[test]
    fn test_no_merge_unrelated() {
        let a = BBox::new(0.0, 0.0, 100.0, 50.0);
        let b = BBox::new(200.0, 200.0, 300.0, 250.0);
        let merged = merge_tiled_image_slices(&[a, b], IMAGE_TILE_EDGE_TOL, IMAGE_TILE_GAP_TOL);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn test_dedup_overlapping() {
        let big = BBox::new(0.0, 0.0, 100.0, 100.0);
        let inside = BBox::new(10.0, 10.0, 90.0, 90.0); // fully inside -> >80% of its own area
        let separate = BBox::new(200.0, 200.0, 300.0, 300.0);
        let kept = dedup_overlapping(&[big, inside, separate]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0], big);
        assert_eq!(kept[1], separate);
    }

    #[test]
    fn test_cluster_merges_near_and_keeps_far() {
        let els = vec![
            VectorElement {
                bbox: BBox::new(0.0, 0.0, 20.0, 20.0),
                kind: VectorKind::Line,
            },
            VectorElement {
                bbox: BBox::new(25.0, 0.0, 45.0, 20.0),
                kind: VectorKind::Line,
            },
            VectorElement {
                bbox: BBox::new(500.0, 500.0, 520.0, 520.0),
                kind: VectorKind::Curve,
            },
        ];
        let clusters = cluster_bboxes(&els, 50.0);
        assert_eq!(clusters.len(), 2);
        // First cluster absorbed the two nearby lines.
        assert_eq!(clusters[0].line_count, 2);
        assert_eq!(clusters[0].bbox, BBox::new(0.0, 0.0, 45.0, 20.0));
        assert_eq!(clusters[1].curve_count, 1);
    }

    #[test]
    fn test_cluster_transitive_growth() {
        // Boxes spaced 40 apart; each within threshold of the next -> one cluster
        // via growing-union absorption.
        let els: Vec<VectorElement> = (0..5)
            .map(|i| VectorElement {
                bbox: BBox::new(i as f64 * 40.0, 0.0, i as f64 * 40.0 + 10.0, 10.0),
                kind: VectorKind::Line,
            })
            .collect();
        let clusters = cluster_bboxes(&els, 50.0);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].line_count, 5);
    }

    #[test]
    fn test_clip_bbox() {
        let b = BBox::new(-10.0, -10.0, 700.0, 900.0);
        let clipped = clip_bbox(&b, 612.0, 792.0);
        assert_eq!(clipped, BBox::new(0.0, 0.0, 612.0, 792.0));
        // Degenerate box gets +1 width/height.
        let deg = BBox::new(50.0, 50.0, 50.0, 50.0);
        let c = clip_bbox(&deg, 612.0, 792.0);
        assert_eq!(c, BBox::new(50.0, 50.0, 51.0, 51.0));
    }

    #[test]
    fn test_plan_chunks_small_doc() {
        // Under PARALLEL_MIN_PAGES: one chunk, run in-process. Spawning a
        // subprocess for two pages costs more than parsing them.
        let chunks = plan_chunks(2, 4);
        assert_eq!(chunks, vec![(1, 2)]);
    }

    #[test]
    fn test_plan_chunks_large_doc() {
        // 20000 pages, 16 workers: ceil(20000/128)=157, inside [16,1024], and
        // well under ceil(20000/16)=1250, so 157-page chunks stand.
        let chunks = plan_chunks(20000, 16);
        assert_eq!(chunks[0], (1, 157));
        assert_eq!(chunks.last().unwrap().1, 20000);
        assert_eq!(chunks.len(), 20000usize.div_ceil(157));
    }

    #[test]
    fn test_plan_chunks_feeds_every_worker() {
        // The regression this replaces: 75 pages with -w 16 planned ONE
        // 256-page chunk, so "Parallel workers: 16" ran on a single core.
        for (pages, workers) in [(75usize, 16usize), (62, 16), (273, 16), (20, 16)] {
            let chunks = plan_chunks(pages, workers);
            // Every chunk small enough that all `workers` can be busy at once.
            let fair = pages.div_ceil(workers);
            assert!(
                chunks.len() > 1 && chunks.iter().all(|(s, e)| e - s < fair),
                "{pages} pages / {workers} workers planned {} chunk(s): {chunks:?}",
                chunks.len()
            );
            assert_eq!(chunks[0].0, 1);
            assert_eq!(chunks.last().expect("non-empty").1, pages);
        }
    }

    #[test]
    fn test_plan_chunks_covers_every_page_exactly_once() {
        for (pages, workers) in [(1, 1), (16, 16), (17, 3), (551, 16), (20000, 16)] {
            let chunks = plan_chunks(pages, workers);
            let mut next = 1;
            for (s, e) in &chunks {
                assert_eq!(*s, next, "gap or overlap in {pages}/{workers}");
                assert!(s <= e);
                next = e + 1;
            }
            assert_eq!(next, pages + 1, "{pages}/{workers} did not cover the tail");
        }
    }

    #[test]
    fn test_plan_chunks_empty() {
        assert!(plan_chunks(0, 4).is_empty());
    }

    /// The measured case: a grid of same-size image patches with gutters wider
    /// than the tile-slice tolerance. The tile merge leaves them all separate;
    /// this collapses each row, and the grid as a whole once rows touch.
    #[test]
    fn test_merge_nearby_boxes_collapses_a_patch_grid() {
        // 4x4 grid of 20.2pt patches on a 24.15pt pitch, i.e. 3.95pt gutters.
        let mut grid: Vec<BBox> = Vec::new();
        for r in 0..4 {
            for c in 0..4 {
                let (x, y) = (115.0 + c as f64 * 24.15, 144.3 + r as f64 * 24.15);
                grid.push(BBox::new(x, y, x + 20.2, y + 20.2));
            }
        }
        // The tile merge cannot join these: the gutter exceeds its 2pt tolerance.
        assert_eq!(
            merge_tiled_image_slices(&grid, IMAGE_TILE_EDGE_TOL, IMAGE_TILE_GAP_TOL).len(),
            16,
            "tile merge is for slices of one image, not a grid"
        );
        let merged = merge_nearby_boxes(&grid, IMAGE_CLUSTER_TOL);
        assert_eq!(merged.len(), 1, "the grid is one figure: {merged:?}");
        // The union spans the whole grid (pitch x 3 + one patch).
        let (x0, top, x1, bottom) = merged[0].as_tuple();
        for (got, want) in [(x0, 115.0), (top, 144.3), (x1, 207.65), (bottom, 236.95)] {
            assert!((got - want).abs() < 1e-9, "{:?} != expected", merged[0]);
        }
    }

    /// Distinct figures further apart than the tolerance must stay distinct —
    /// this is the collateral damage a larger threshold would cause.
    #[test]
    fn test_merge_nearby_boxes_keeps_distinct_figures_apart() {
        let a = BBox::new(50.0, 100.0, 200.0, 250.0);
        let b = BBox::new(300.0, 100.0, 450.0, 250.0); // 100pt away
        let merged = merge_nearby_boxes(&[a, b], IMAGE_CLUSTER_TOL);
        assert_eq!(merged, vec![a, b]);
        // And the degenerate inputs.
        assert_eq!(merge_nearby_boxes(&[], IMAGE_CLUSTER_TOL), vec![]);
        assert_eq!(merge_nearby_boxes(&[a], IMAGE_CLUSTER_TOL), vec![a]);
    }

    #[test]
    fn test_coverage_finds_an_interior_gutter() {
        let spans = [(72.0, 290.0), (72.0, 288.0), (310.0, 540.0), (310.0, 538.0)];
        let cov = Coverage::project(72.0, 540.0, spans.iter().copied()).expect("finite extent");
        let runs = cov.interior_runs(0, 6.0);
        assert_eq!(runs.len(), 1, "expected exactly one gutter: {runs:?}");
        let (a, b) = runs[0];
        assert!((a - 290.0).abs() <= 1.0, "gutter starts at ~290, got {a}");
        assert!((b - 310.0).abs() <= 1.0, "gutter ends at ~310, got {b}");
    }

    /// A producer-controlled coordinate extent must not size the array. At one
    /// bucket per point this span asks for ~10^12 buckets, i.e. a ~4 TB
    /// allocation, which aborted the process; reaching the assertions at all is
    /// the substance of this test.
    #[test]
    fn test_coverage_survives_a_pathological_extent() {
        let hi = 1e12;
        let spans = [(0.0, 4e11), (6e11, hi)];
        let cov = Coverage::project(0.0, hi, spans.iter().copied()).expect("finite extent");
        // Resolution is coarse now, but the gutter is still there and interior.
        let runs = cov.interior_runs(0, 1e9);
        assert_eq!(runs.len(), 1, "the gutter must survive bucketing: {runs:?}");
        let (a, b) = runs[0];
        assert!(
            a >= 3.9e11 && b <= 6.1e11,
            "gutter at ~[4e11, 6e11], got ({a}, {b})"
        );
    }

    #[test]
    fn test_coverage_rejects_a_degenerate_extent() {
        let none: [(f64, f64); 0] = [];
        assert!(
            Coverage::project(10.0, 10.0, none.iter().copied()).is_none(),
            "empty extent"
        );
        assert!(
            Coverage::project(10.0, 5.0, none.iter().copied()).is_none(),
            "inverted extent"
        );
        assert!(
            Coverage::project(f64::NAN, 5.0, none.iter().copied()).is_none(),
            "NaN lo"
        );
        assert!(
            Coverage::project(0.0, f64::INFINITY, none.iter().copied()).is_none(),
            "infinite hi"
        );
    }

    /// A non-finite span must be skipped, not fold NaN into the profile or index
    /// the difference array out of bounds.
    #[test]
    fn test_coverage_skips_non_finite_spans() {
        let spans = [
            (72.0, 290.0),
            (f64::NAN, 300.0),
            (310.0, f64::INFINITY),
            (310.0, 540.0),
        ];
        let cov = Coverage::project(72.0, 540.0, spans.iter().copied()).expect("finite extent");
        let runs = cov.interior_runs(0, 6.0);
        assert_eq!(
            runs.len(),
            1,
            "the two good spans still leave one gutter: {runs:?}"
        );
    }

    #[test]
    fn test_coverage_skips_inverted_spans() {
        let spans = [(72.0, 290.0), (400.0, 200.0), (310.0, 540.0)];
        let cov = Coverage::project(72.0, 540.0, spans.iter().copied()).expect("finite extent");
        assert!(
            cov.counts.iter().all(|&c| c >= 0),
            "inverted span produced negative counts: {:?}",
            cov.counts
        );
        let runs = cov.interior_runs(0, 6.0);
        assert_eq!(
            runs.len(),
            1,
            "inverted span must not create bogus gutters: {runs:?}"
        );
    }

    #[test]
    fn test_normalize_bbox_clamps_and_handles_degenerate_pages() {
        assert_eq!(
            normalize_bbox([100.0, 200.0, 300.0, 400.0], 500.0, 800.0),
            [0.2, 0.25, 0.6, 0.5]
        );
        assert_eq!(
            normalize_bbox([-10.0, -5.0, 700.0, 900.0], 612.0, 792.0),
            [0.0, 0.0, 1.0, 1.0]
        );
        assert_eq!(
            normalize_bbox([10.0, 20.0, 30.0, 40.0], 0.0, 792.0),
            [0.0; 4]
        );
        assert_eq!(
            normalize_bbox([10.0, 20.0, 30.0, 40.0], 612.0, f64::NAN),
            [0.0; 4]
        );
    }
}
