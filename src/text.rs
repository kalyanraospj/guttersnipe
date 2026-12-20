//! Faithful port of pdfplumber's default (word-based) `extract_text`, operating
//! on a normalized char list. pdf_parser.py uses `extract_text()` with defaults
//! for BOTH inter-block text slices and table-cell text, so porting this one
//! algorithm well is the single biggest lever on text-similarity fidelity.
//!
//! Pipeline (matches pdfplumber/utils/text.py `WordExtractor` + `extract_text`):
//!   1. group chars by `upright`
//!   2. within each group, cluster into lines by `top` (y_tolerance = 3)
//!   3. sort each line left-to-right, split into words by intra/inter-char gaps
//!   4. join words with spaces, lines with "\n"
//!
//! `y_tolerance` matches the pdfplumber default of 3. Two things *deliberately
//! diverge* from pdfplumber:
//!
//! - **Intra-line x tolerance.** pdfplumber leaves `x_tolerance_ratio` at `None`
//!   (flat 3pt); we default it to 0.15 and fall back to the flat 3pt only when a
//!   char reports no font size. See [`TextTolerance`].
//! - **De-hyphenation.** A word split across a line break is rejoined rather than
//!   left as "investi-\ngate". See `join_lines`.
//!
//! Reading order is *not* handled here: this operates on whatever chars it is
//! given and clusters them by `top`, so a multi-column region would come back
//! with its columns interleaved into single lines. [`crate::layout`] decides
//! reading order first, over [`Fragment`]s, and calls this per single-column
//! region.

use crate::geometry::{BBox, Coverage};
use std::borrow::Borrow;
use std::sync::OnceLock;

/// Flat intra-line word-gap tolerance in points, pdfplumber's default. Used only for
/// chars with no font size; see [`TextTolerance::x`].
pub const DEFAULT_X_TOLERANCE: f64 = 3.0;
/// Inter-line tolerance in points, pdfplumber's default.
pub const DEFAULT_Y_TOLERANCE: f64 = 3.0;
/// Word-gap tolerance as a fraction of the font size, mirroring pdfplumber's
/// `x_tolerance_ratio`. A flat point value is scale-blind: many typesetters
/// (journals, LaTeX) emit no space glyphs at all and separate words by a gap of
/// roughly 0.2x the font size — about 1.85pt at 9.46pt type, which a flat 3.0pt
/// tolerance swallows, gluing whole lines into one token. 0.15 was picked
/// mid-plateau from a sweep over 21 documents; see the design doc.
pub const DEFAULT_X_TOLERANCE_RATIO: f64 = 0.15;

/// The three tolerances used by [`extract_text`], bundled so every call site
/// shares one definition. Passing these as loose scalars invited table cells and
/// inter-block text slices to drift apart, and made the argument list easy to
/// transpose.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextTolerance {
    /// Flat intra-line tolerance in points. Used only when a char reports no
    /// usable font size.
    pub x: f64,
    /// Inter-line tolerance in points. Always flat.
    pub y: f64,
    /// Intra-line tolerance as a fraction of the previous char's font size.
    pub x_ratio: f64,
}

/// Read a tolerance override, ignoring anything unusable. A malformed, negative
/// or infinite value falls back to the compiled default rather than failing the
/// run: this is a tuning knob read deep inside the parse, with no error path to
/// report on, and a silently-wrong tolerance is worse than the default. The
/// `is_finite` test also rejects `NaN`.
fn env_tolerance(var: &str, default: f64, allow_zero: bool) -> f64 {
    match std::env::var(var)
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
    {
        Some(v) if v.is_finite() && (v > 0.0 || (allow_zero && v == 0.0)) => v,
        Some(v) => {
            let want = if allow_zero {
                "non-negative"
            } else {
                "positive"
            };
            eprintln!("[!] ignoring {var}={v}: expected a finite {want} number");
            default
        }
        None => default,
    }
}

impl Default for TextTolerance {
    /// Env-overridable via `PDF_X_TOLERANCE`, `PDF_Y_TOLERANCE` and
    /// `PDF_X_TOLERANCE_RATIO` (the CLI's `--x-tolerance` etc. set these), read
    /// once per process. Env rather than threaded arguments on purpose: all six
    /// call sites take the default, and the environment already crosses the
    /// worker-subprocess boundary that a `ParseOptions` field would have to be
    /// plumbed through by hand.
    fn default() -> Self {
        static TOL: OnceLock<TextTolerance> = OnceLock::new();
        *TOL.get_or_init(|| Self {
            // 0 is rejected for these two: a 0pt tolerance splits every adjacent
            // glyph pair into its own word and every glyph onto its own line.
            x: env_tolerance("PDF_X_TOLERANCE", DEFAULT_X_TOLERANCE, false),
            y: env_tolerance("PDF_Y_TOLERANCE", DEFAULT_Y_TOLERANCE, false),
            // 0 is legal here and means "ignore font size, use the flat `x`".
            x_ratio: env_tolerance("PDF_X_TOLERANCE_RATIO", DEFAULT_X_TOLERANCE_RATIO, true),
        })
    }
}

impl TextTolerance {
    /// Falls back to the flat `x` when the size is missing or nonpositive, and
    /// also catches `NaN` for free (`NaN > 0.0` is false). What it defends is
    /// **upright** text reporting no size: there `cx - bx` is meaningfully
    /// positive between words, so a `x_ratio * 0.0 == 0.0` tolerance really
    /// would split at every inter-glyph gap. Rotated text is nearly unaffected
    /// either way -- `scaled_font_size()` is `font_size * cos θ`, so PDFium
    /// reports 0 at 90°/270°, and there the gap test is inert anyway (rotated
    /// runs advance vertically, so `cx - bx` is mostly <= 0).
    pub fn effective_x(&self, prev_size: f64) -> f64 {
        if self.x_ratio > 0.0 && prev_size > 0.0 {
            self.x_ratio * prev_size
        } else {
            self.x
        }
    }
}

/// A single character with the geometry pdfplumber needs. Coordinates are
/// top-down points (same convention as everything else in this crate).
#[derive(Debug, Clone)]
pub struct Char {
    /// The glyph.
    pub text: char,
    /// Left edge.
    pub x0: f64,
    /// Right edge.
    pub x1: f64,
    /// Top edge.
    pub top: f64,
    /// Bottom edge.
    pub bottom: f64,
    /// pdfplumber "upright": true for non-rotated glyphs.
    pub upright: bool,
    /// Font size in points, equivalent to pdfplumber's `char["size"]`. Drives
    /// the font-relative word gap tolerance. 0.0 when PDFium reports no size.
    pub size: f64,
    /// Rotation angle of the baseline in degrees (`0.0` when upright).
    pub angle_deg: f64,
    /// Canonical upright-frame bounding box when the glyph is rotated
    /// (`!upright`), projecting the glyph onto its own baseline/ascender axes.
    pub rotated_bbox: Option<BBox>,
    /// PDFium reported a generated (zero-width) space immediately before this
    /// char, i.e. its own extractor considers this a word start. Trusted over
    /// the gap test, which cannot see the break when libpdfium returns a
    /// collapsed "loose" box — the `f` glyph's hood overhangs its advance width,
    /// swallowing the gap. See Task 5.5.
    pub forced_word_start: bool,
    /// The glyph's font reports a weight of 600 or more (`FPDFText_GetFontWeight`).
    /// `false` means **no evidence of bold**, not "regular": subset CFF fonts
    /// carrying no `/FontWeight` report 0 for every glyph, which is how most
    /// journal PDFs in this corpus behave. Consumed by [`crate::structure`],
    /// which needs it because whole classes of document (regulatory clinical
    /// study reports among them) set their headings in body-size bold, leaving
    /// font size with nothing to see.
    pub bold: bool,
    /// PDFium flagged this char as a hyphen via `FPDFText_IsHyphen`, i.e. it is
    /// a *line-break* hyphen splitting one word across two lines, not a real
    /// punctuation hyphen like the one in "non-prednisone". PDFium reports these
    /// with a `U+0002` codepoint rather than `'-'`; [`crate::pdf::extract_chars`]
    /// substitutes the `'-'` glyph and sets this flag so [`extract_text`] can
    /// rejoin the two halves.
    pub line_break_hyphen: bool,
}

/// One extracted line: the text [`extract_text`] would emit for it, plus the
/// geometry that call throws away. [`crate::structure`] recovers headings and
/// paragraph breaks from these fields; nothing else needs them, which is why
/// `extract_text` stays the flat-text entry point.
#[derive(Debug, Clone)]
pub struct Line {
    /// Words joined by " ", exactly as [`extract_text`] emits them. May be
    /// empty: whitespace-only lines are kept, because dropping them here would
    /// change `extract_text`'s output.
    pub text: String,
    /// Left edge.
    pub x0: f64,
    /// Right edge.
    pub x1: f64,
    /// Top edge.
    pub top: f64,
    /// Bottom edge.
    pub bottom: f64,
    /// Char-count-weighted *modal* font size of the line's non-whitespace,
    /// positive-size chars, rounded to 0.5pt. Dominant rather than maximum on
    /// purpose: a maximum would flag every body line carrying one large glyph,
    /// and a mean would be dragged down by superscripts and footnote markers.
    /// 0.0 when no char qualifies (90°/270° rotated text, where PDFium reports
    /// no size -- see [`Char::size`]).
    pub size: f64,
    /// Fraction of the line's non-whitespace chars in a bold face, 0.0..=1.0.
    /// A fraction rather than a flag so a bold run-in lead-in ("**Note.** the
    /// study...") cannot pass for a heading.
    pub bold: f64,
    /// One flag per space-separated word in [`Line::text`], in order: whether
    /// that word is set in a bold face. Parallel to the words rather than the
    /// chars because word granularity is what Markdown emphasis is emitted at
    /// (see [`crate::inline`]), and because a `**` cannot open mid-word without
    /// escaping. Empty for a line with no words.
    pub bold_words: Vec<bool>,
    /// The rightmost non-whitespace char is a PDFium line-break hyphen, i.e.
    /// this line's last word continues on the next one. See
    /// [`Char::line_break_hyphen`].
    pub hyphenated: bool,
    /// pdfplumber "upright" of the chars this line was grouped from.
    pub upright: bool,
    /// Position of this line's earliest char in the slice [`extract_lines`] was
    /// given, i.e. its rank in PDFium's native content-stream order.
    ///
    /// [`crate::pdf::extract_chars`] walks `PdfPageText::chars()` in stream order
    /// and [`chars_in_bbox`] filters without reordering, so this is monotonic in
    /// the order the document's producer emitted text. That is what
    /// [`crate::layout`] uses to order a region geometry cannot cut: measured on
    /// olmOCR-bench's 884 multi-column reading-order tests, stream order passes
    /// 55.4% against 10.5% for sorting by position, so it is a far better answer
    /// than `(top, x0)` wherever the geometry is ambiguous. Only the *relative*
    /// order is meaningful -- the absolute value shifts with the input slice.
    pub stream_first: usize,
}

/// A font size that can be measured against: finite and positive. PDFium reports
/// 0.0 for rotated text, and a NaN would silently pass every `>` comparison it
/// appears in, so both are excluded here rather than at each call site.
pub(crate) fn usable_size(size: f64) -> bool {
    size.is_finite() && size > 0.0
}

/// Char-count-weighted modal font size of `chars`, rounded to 0.5pt, ignoring
/// whitespace and unusable sizes. 0.0 when nothing qualifies.
///
/// Weighted by char count so that one 24pt title cannot outvote a page of body
/// text, and *modal* rather than mean so a table of small print shifts the
/// answer only if it really is the dominant style.
///
/// Buckets are integer halves in a `BTreeMap`, and ties go to the smaller size:
/// pages are parsed in separate worker processes, so the answer has to be
/// deterministic, which the `f64::to_bits` `HashMap` in [`cluster_by`] would not
/// be. The 0.5pt rounding also absorbs the 13.9-vs-14.0 jitter real files carry:
/// 13.9/12.0 = 1.158 sits uncomfortably close to
/// [`crate::structure`]'s 1.15 heading cutoff, while 14.0/12.0 = 1.167 is clear.
pub(crate) fn modal_size<C: Borrow<Char>>(chars: &[C]) -> f64 {
    let mut counts: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
    for c in chars {
        let c = c.borrow();
        if c.text.is_whitespace() || !usable_size(c.size) {
            continue;
        }
        *counts.entry((c.size * 2.0).round() as i64).or_insert(0) += 1;
    }
    // max_by_key over a BTreeMap yields the LAST maximum; iterate reversed so
    // ties resolve to the smallest bucket instead.
    counts
        .iter()
        .rev()
        .max_by_key(|(_, n)| **n)
        .map_or(0.0, |(bucket, _)| *bucket as f64 / 2.0)
}

/// Cluster a set of numeric values into groups where consecutive sorted values
/// are within `tolerance`. Mirrors `cluster_list` semantics but returns the
/// original objects grouped. We implement the object variant directly.
pub(crate) fn cluster_by<T, F>(items: &[T], key: F, tolerance: f64) -> Vec<Vec<usize>>
where
    F: Fn(&T) -> f64,
{
    // pdfplumber clusters distinct values (via make_cluster_dict over a set),
    // then groups objects by which cluster their value falls into. We replicate
    // that: build clusters over the sorted unique values, then assign each item.
    let indexed: Vec<(usize, f64)> = items
        .iter()
        .enumerate()
        .map(|(i, it)| (i, key(it)))
        .collect();

    // Unique sorted values. `total_cmp`, not `partial_cmp().unwrap()`: a single
    // non-finite coordinate used to panic here, and the panic escapes
    // `parse_page_local`'s `Result` and unwinds out of the `thread::scope` in
    // `process_page_range`, losing every page of the chunk rather than one.
    // `unwrap_or(Equal)` would not do either -- it is not a transitive order, and
    // `sort_by` is entitled to panic on a comparator that is not a total order.
    let mut vals: Vec<f64> = indexed.iter().map(|(_, v)| *v).collect();
    vals.sort_by(f64::total_cmp);
    // By bit pattern, the same identity `cluster_of` is keyed on. Value equality
    // merges `-0.0` into `0.0`, and the dropped one then has no entry to look up.
    vals.dedup_by(|a, b| a.to_bits() == b.to_bits());

    // Cluster the unique values, numbering the clusters in ascending order. No
    // tolerance means every distinct value is its own cluster.
    let mut cluster_of: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    let mut clusters = 0usize;
    let mut last: Option<f64> = None;
    for &v in &vals {
        let joins_last = tolerance > 0.0 && last.is_some_and(|l| v <= l + tolerance);
        if !joins_last {
            clusters += 1;
        }
        cluster_of.insert(v.to_bits(), clusters - 1);
        last = Some(v);
    }

    // pdfplumber sorts (item, cluster_idx) by cluster_idx (stable), then groups:
    // clusters ascending, input order within a cluster. Bucketing gives the same
    // order without the sort.
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); clusters];
    for (i, v) in &indexed {
        groups[cluster_of[&v.to_bits()]].push(*i);
    }
    // A cluster is empty only when two NaNs share a bit pattern (the later
    // insert wins); dropping it keeps a phantom row out of every caller.
    groups.retain(|g| !g.is_empty());
    groups
}

/// Decide whether `curr` begins a new word after `prev`, for upright ltr text.
/// Port of `char_begins_new_word` (ltr branch; we only handle horizontal ltr,
/// which covers the digital documents in scope — rotated/vertical text falls
/// back to the same test on its bbox).
///
/// `x_tol` is the **already-resolved** intra-line tolerance for this pair — the
/// caller derives it from `prev`'s font size via
/// [`TextTolerance::effective_x`], mirroring pdfplumber, which resolves
/// `x_tolerance_ratio` against `current_word[-1]["size"]` at the call site
/// rather than inside this predicate.
fn char_begins_new_word(prev: &Char, curr: &Char, x_tol: f64, y_tol: f64) -> bool {
    let ax = prev.x0;
    let bx = prev.x1;
    let cx = curr.x0;
    let ay = prev.top;
    let cy = curr.top;
    // Intraline: curr starts before prev's start, or after prev's end + x_tol.
    // Interline: curr's top is more than y_tol below prev's top.
    (cx < ax) || (cx > bx + x_tol) || (cy > ay + y_tol)
}

/// Extract text from a set of chars using pdfplumber's default word-based
/// algorithm. Returns lines joined by "\n", words by " ". Word gaps are judged
/// against a font-relative tolerance; see [`TextTolerance`].
///
/// Generic over `Borrow<Char>` so callers can pass either owned chars or the
/// `&Char` slices `chars_in_bbox` hands back, without cloning a page's char
/// array once per table row.
pub fn extract_text<C: Borrow<Char>>(chars: &[C], tol: TextTolerance) -> String {
    join_lines(&extract_lines(chars, tol))
}

/// The line-clustering half of [`extract_text`], keeping each line's geometry.
///
/// Splitting it out is what lets [`crate::structure`] see font sizes, indents
/// and line gaps; `extract_text` is `join_lines(extract_lines(..))` and its
/// output is unchanged, which matters because table cells
/// ([`crate::tables::extract_table_cells`]) and the vector-figure text-density
/// veto still go through it and must not grow Markdown syntax.
pub fn extract_lines<C: Borrow<Char>>(chars: &[C], tol: TextTolerance) -> Vec<Line> {
    if chars.is_empty() {
        return Vec::new();
    }

    // Group by upright (pdfplumber groups by (upright, *extra_attrs); we use
    // upright only, which is what matters for line/word geometry).
    // itertools.groupby groups *consecutive* equal keys, preserving order.
    let mut lines_out: Vec<Line> = Vec::new();

    // Emulate groupby over consecutive `upright`.
    let mut i = 0;
    while i < chars.len() {
        let upright = chars[i].borrow().upright;
        let mut j = i;
        while j < chars.len() && chars[j].borrow().upright == upright {
            j += 1;
        }
        let group = &chars[i..j];
        let base = i;
        i = j;

        // When a non-upright run carries canonical rotated-frame coordinates,
        // project each char into its own baseline frame (grouped by 2-deg angle
        // bucket) so line clustering and left-to-right word splitting do not
        // scramble diagonal or inverted text.
        if !upright && group.iter().any(|c| c.borrow().rotated_bbox.is_some()) {
            let mut by_angle: std::collections::BTreeMap<i32, Vec<(usize, Char)>> =
                std::collections::BTreeMap::new();
            for (k, c) in group.iter().enumerate() {
                let ch = c.borrow();
                let bucket = crate::geometry::angle_bucket(ch.angle_deg);
                let mut projected = ch.clone();
                if let Some(rb) = ch.rotated_bbox {
                    projected.x0 = rb.x0;
                    projected.x1 = rb.x1;
                    projected.top = rb.top;
                    projected.bottom = rb.bottom;
                }
                by_angle
                    .entry(bucket)
                    .or_default()
                    .push((base + k, projected));
            }
            for (_, bucket_chars) in by_angle {
                let owned: Vec<Char> = bucket_chars.iter().map(|(_, c)| c.clone()).collect();
                for line_idx in cluster_by(&owned, |c| c.top, tol.y) {
                    let stream_first = line_idx
                        .iter()
                        .map(|&idx| bucket_chars[idx].0)
                        .min()
                        .unwrap_or(base);
                    let mut line_chars_indexed: Vec<(usize, &Char)> = line_idx
                        .iter()
                        .map(|&k| (bucket_chars[k].0, &owned[k]))
                        .collect();
                    sort_line_chars(&mut line_chars_indexed);
                    let line_chars: Vec<&Char> =
                        line_chars_indexed.into_iter().map(|(_, c)| c).collect();
                    let hyphenated = line_chars
                        .iter()
                        .rev()
                        .find(|c| !c.text.is_whitespace())
                        .is_some_and(|c| c.line_break_hyphen);
                    let words = chars_to_words(&line_chars, tol);
                    lines_out.push(line_geometry(
                        &line_chars,
                        &words,
                        hyphenated,
                        upright,
                        stream_first,
                    ));
                }
            }
            continue;
        }

        // Cluster this group into lines by `top`.
        let line_clusters = cluster_by(group, |c| c.borrow().top, tol.y);
        for line_idx in line_clusters {
            // Captured before the left-to-right sort below, which destroys it:
            // `line_idx` indexes `group`, itself `chars[base..]`, so this is a
            // position in the caller's slice. See `Line::stream_first`.
            let stream_first = base + line_idx.iter().copied().min().unwrap_or(0);
            let mut line_chars_indexed: Vec<(usize, &Char)> = line_idx
                .iter()
                .map(|&k| (base + k, group[k].borrow()))
                .collect();
            // Sort left-to-right within the line, tie-breaking by stream order
            // and preserving stream order for degenerate dot-leader runs.
            sort_line_chars(&mut line_chars_indexed);
            let line_chars: Vec<&Char> = line_chars_indexed.into_iter().map(|(_, c)| c).collect();

            // Does this line end in a hyphen that PDFium identified as a
            // line-break hyphen? Checked on the rightmost non-whitespace char,
            // which is where a hyphenated word break sits.
            let hyphenated = line_chars
                .iter()
                .rev()
                .find(|c| !c.text.is_whitespace())
                .is_some_and(|c| c.line_break_hyphen);

            // Split into words.
            let words = chars_to_words(&line_chars, tol);
            lines_out.push(line_geometry(
                &line_chars,
                &words,
                hyphenated,
                upright,
                stream_first,
            ));
        }
    }

    lines_out
}

/// Aggregate one clustered line's chars into a [`Line`]. The bbox spans every
/// char (including whitespace, which carries real advance width), while `size`
/// and `bold` are measured over the ink only.
fn line_geometry(
    line_chars: &[&Char],
    words: &[(String, bool)],
    hyphenated: bool,
    upright: bool,
    stream_first: usize,
) -> Line {
    let mut x0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut top = f64::INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    let mut ink = 0usize;
    let mut bold = 0usize;
    for c in line_chars {
        x0 = x0.min(c.x0);
        x1 = x1.max(c.x1);
        top = top.min(c.top);
        bottom = bottom.max(c.bottom);
        if !c.text.is_whitespace() {
            ink += 1;
            if c.bold {
                bold += 1;
            }
        }
    }
    Line {
        text: words
            .iter()
            .map(|(w, _)| w.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        // An empty cluster cannot occur (`cluster_by` only emits nonempty
        // groups), but leave the folds' identities out of the struct rather
        // than letting an infinity escape if that ever changes.
        x0: if x0.is_finite() { x0 } else { 0.0 },
        x1: if x1.is_finite() { x1 } else { 0.0 },
        top: if top.is_finite() { top } else { 0.0 },
        bottom: if bottom.is_finite() { bottom } else { 0.0 },
        size: modal_size(line_chars),
        bold: if ink > 0 {
            bold as f64 / ink as f64
        } else {
            0.0
        },
        bold_words: words.iter().map(|(_, b)| *b).collect(),
        hyphenated,
        upright,
        stream_first,
    }
}

/// Line joining with the line-break-hyphen rule lives in [`crate::inline`],
/// which also owns the emphasis-aware variant [`crate::inline::join_lines_with`]
/// that shares the same rule. Re-exported here because this module owns [`Line`]
/// and is where every caller expects to find it.
pub(crate) use crate::inline::join_lines;

/// Sort a line's `(stream_idx, &Char)` pairs left-to-right by `x0`, tie-breaking
/// cleanly by `stream_idx`.
///
/// Fast path: lines with fewer than 4 `'.'` glyphs skip stream-order sorting
/// and dot-leader collision checks completely. When a line contains a degenerate
/// dot-leader run (4+ consecutive `.` glyphs in stream order) whose `x0` values
/// collapse/regress or collide with/jump past a trailing token (e.g., a TOC page
/// number), preserve stream order so the dot leaders remain between the entry
/// title and the trailing page number.
fn sort_line_chars(items: &mut [(usize, &Char)]) {
    if items.len() <= 1 {
        return;
    }
    if items.iter().filter(|(_, c)| c.text == '.').count() >= 4 {
        if !items.is_sorted_by_key(|(idx, _)| *idx) {
            items.sort_by_key(|(idx, _)| *idx);
        }
        if has_degenerate_dot_leader_collision(items) {
            return;
        }
    }
    items.sort_by(|a, b| a.1.x0.total_cmp(&b.1.x0).then_with(|| a.0.cmp(&b.0)));
}

/// Detect whether `items` (already ordered by ascending `stream_idx`) contains
/// a dot-leader run (`>= 4` `.` glyphs, ignoring whitespace) whose `x0` collides
/// with or jumps past trailing non-dot text, or has zero-width non-monotonic
/// coordinates that pure `x0` sorting would scramble. Allocation-free.
fn has_degenerate_dot_leader_collision(items: &[(usize, &Char)]) -> bool {
    let mut i = 0usize;
    while i < items.len() {
        let ch = items[i].1;
        if ch.text != '.' {
            i += 1;
            continue;
        }
        let mut dot_count = 1usize;
        let mut max_dot_x0 = ch.x0;
        let mut prev_dot_x0 = ch.x0;
        let mut has_zero_width = (ch.x1 - ch.x0) <= 0.01;
        let mut non_monotonic = false;
        let mut j = i + 1;
        while j < items.len() {
            let c = items[j].1;
            if c.text.is_whitespace() {
                j += 1;
                continue;
            }
            if c.text != '.' {
                break;
            }
            dot_count += 1;
            max_dot_x0 = max_dot_x0.max(c.x0);
            if c.x0 <= prev_dot_x0 {
                non_monotonic = true;
            }
            if (c.x1 - c.x0) <= 0.01 {
                has_zero_width = true;
            }
            prev_dot_x0 = c.x0;
            j += 1;
        }
        if dot_count >= 4 {
            let mut trailing_min_x0 = f64::INFINITY;
            for &(_, c) in &items[j..] {
                if !c.text.is_whitespace() {
                    trailing_min_x0 = trailing_min_x0.min(c.x0);
                }
            }
            if trailing_min_x0.is_finite() {
                let collides_with_trailing = max_dot_x0 >= trailing_min_x0 - 0.5;
                if collides_with_trailing || (has_zero_width && non_monotonic) {
                    return true;
                }
            }
        }
        i = j;
    }
    false
}

/// Word span produced by [`chars_to_words`] before de-tracking.
#[derive(Debug)]
struct WordSpan {
    text: String,
    bold: bool,
    x0: f64,
    x1: f64,
    size: f64,
}

/// Split a single line's ordered chars into words, each flagged bold when at
/// least half its glyphs are. Half rather than all so one stray roman glyph
/// inside a bold run (subset fonts do emit those) does not break the run, and
/// not `any` so a bold opening bracket cannot bold a whole word.
fn chars_to_words<C: Borrow<Char>>(line_chars: &[C], tol: TextTolerance) -> Vec<(String, bool)> {
    fn flush(current: &mut Vec<&Char>, words: &mut Vec<WordSpan>) {
        if current.is_empty() {
            return;
        }
        let bold = current.iter().filter(|c| c.bold).count() * 2 >= current.len();
        let x0 = current.first().map_or(0.0, |c| c.x0);
        let x1 = current.last().map_or(0.0, |c| c.x1);
        let size = current
            .iter()
            .map(|c| c.size)
            .find(|&s| usable_size(s))
            .unwrap_or(0.0);
        words.push(WordSpan {
            text: current.iter().map(|c| c.text).collect(),
            bold,
            x0,
            x1,
            size,
        });
        current.clear();
    }

    let mut spans: Vec<WordSpan> = Vec::new();
    let mut current: Vec<&Char> = Vec::new();

    for ch in line_chars {
        let ch = ch.borrow();
        if ch.text.is_whitespace() {
            flush(&mut current, &mut spans);
            continue;
        }
        if let Some(prev) = current.last() {
            // Resolve the gap tolerance against the PREVIOUS char's font size,
            // matching pdfplumber's `xtr * current_word[-1]["size"]`.
            let x_tol = tol.effective_x(prev.size);
            if ch.forced_word_start || char_begins_new_word(prev, ch, x_tol, tol.y) {
                flush(&mut current, &mut spans);
            }
        }
        current.push(ch);
    }
    flush(&mut current, &mut spans);
    detrack_spaced_words(&mut spans);
    let mut words: Vec<(String, bool)> = spans.into_iter().map(|w| (w.text, w.bold)).collect();
    collapse_spaced_dot_leaders(&mut words);
    words
}

/// Minimum single-letter tokens required before considering a run for
/// uniform-gap letter-spacing de-tracking.
const DETRACK_MIN_LETTERS: usize = 4;
/// Maximum coefficient of variation (`std_dev / mean`) for intra-word gaps in a
/// tracked letter-spaced run.
const DETRACK_MAX_CV: f64 = 0.25;
/// Maximum ratio from the running intra-word cluster mean for a gap to join
/// the intra-word cluster (keeps kerning jitter while rejecting non-uniform prose).
const DETRACK_INTRA_CLUSTER_RATIO: f64 = 1.35;
/// Ratio separating wider inter-word gaps from intra-word letter tracking.
const DETRACK_WORD_GAP_RATIO: f64 = 1.6;
/// Maximum plausible intra-word letter tracking as a multiple of font size.
const DETRACK_MAX_TRACKING_EMS: f64 = 0.85;
/// Maximum allowed tight-kern overlap (as a fraction of em/char width) for an
/// isolated negative gap inside a tracked word or before trailing punctuation.
const DETRACK_MAX_OVERLAP_EMS: f64 = 0.25;

fn is_single_letter(s: &str) -> bool {
    let mut chars = s.chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if c.is_alphabetic())
}

fn is_trailing_detrack_punct(s: &str) -> bool {
    matches!(s, "?" | "!" | ":" | "." | ",")
}

fn has_single_letter_run(words: &[WordSpan]) -> bool {
    let mut run = 0usize;
    for w in words {
        if is_single_letter(&w.text) {
            run += 1;
            if run >= DETRACK_MIN_LETTERS {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

/// Collapse wide-tracked letter-spaced words (e.g. `H O W C A N` -> `HOW CAN`,
/// `Y O U H E L P ?` -> `YOU HELP?`) when a run of 4+ single-letter tokens
/// shares a tight, uniform intra-word gap (`std_dev / mean < 0.25`).
fn detrack_spaced_words(words: &mut Vec<WordSpan>) {
    if words.len() < DETRACK_MIN_LETTERS || !has_single_letter_run(words) {
        return;
    }
    let mut src = std::mem::take(words);
    let mut out: Vec<WordSpan> = Vec::with_capacity(src.len());
    while !src.is_empty() {
        if !is_single_letter(&src[0].text) {
            out.push(src.remove(0));
            continue;
        }
        let mut j = 1usize;
        while j < src.len() && is_single_letter(&src[j].text) {
            j += 1;
        }
        let has_punct =
            j >= DETRACK_MIN_LETTERS && j < src.len() && is_trailing_detrack_punct(&src[j].text);
        let end_with_punct = if has_punct { j + 1 } else { j };
        if j >= DETRACK_MIN_LETTERS {
            if let Some((collapsed, consumed_punct)) =
                try_collapse_tracked_run(&src[..end_with_punct])
            {
                let consume = if consumed_punct { end_with_punct } else { j };
                src.drain(..consume);
                out.extend(collapsed);
                continue;
            }
        }
        out.extend(src.drain(..j));
    }
    *words = out;
}

/// Analyze a candidate single-letter run (with optional trailing punctuation).
/// Returns `(merged_words, consumed_trailing_punct)` when the run matches
/// uniform letter tracking.
fn try_collapse_tracked_run(run: &[WordSpan]) -> Option<(Vec<WordSpan>, bool)> {
    if run.len() < DETRACK_MIN_LETTERS {
        return None;
    }
    let has_trailing_punct = is_trailing_detrack_punct(&run.last()?.text);
    let alpha_end = if has_trailing_punct {
        run.len() - 1
    } else {
        run.len()
    };
    if alpha_end < DETRACK_MIN_LETTERS {
        return None;
    }
    let ref_em = run[..alpha_end]
        .iter()
        .map(|w| w.size)
        .find(|&s| usable_size(s));
    let scale = ref_em.unwrap_or_else(|| {
        run[..alpha_end]
            .iter()
            .map(|w| (w.x1 - w.x0).max(0.0))
            .sum::<f64>()
            / alpha_end as f64
    });
    let max_gap = match ref_em {
        Some(em) => em * DETRACK_MAX_TRACKING_EMS,
        None => scale * 1.5,
    };
    let max_overlap = scale * DETRACK_MAX_OVERLAP_EMS;

    let gaps: Vec<f64> = run[..alpha_end]
        .windows(2)
        .map(|w| w[1].x0 - w[0].x1)
        .collect();
    if gaps.iter().any(|g| !g.is_finite()) {
        return None;
    }
    // Tolerate isolated slightly overlapping tight-kern pairs (e.g. `W A`),
    // while rejecting runs dominated by overlaps or severe collisions.
    let mut non_pos = 0usize;
    let mut pos_sorted: Vec<f64> = Vec::with_capacity(gaps.len());
    for &g in &gaps {
        if g <= 0.0 {
            if g < -max_overlap {
                return None;
            }
            non_pos += 1;
        } else {
            pos_sorted.push(g);
        }
    }
    if non_pos * 2 > gaps.len() || pos_sorted.len() < 2 {
        return None;
    }
    pos_sorted.sort_by(f64::total_cmp);

    // Pick the largest tight intra-word cluster starting at index `s <= 1`
    // (allowing one tight-kern outlier such as `W A` below the uniform tracking
    // gaps, while preventing a wide inter-word cluster from masquerading as
    // intra-word tracking). Ties favor the smaller mean.
    let mut best: Option<(usize, f64)> = None;
    for s in 0..pos_sorted.len().min(2) {
        let mut cluster: Vec<f64> = vec![pos_sorted[s]];
        for &g in &pos_sorted[s + 1..] {
            let cur_mean = cluster.iter().sum::<f64>() / cluster.len() as f64;
            if g <= cur_mean * DETRACK_INTRA_CLUSTER_RATIO {
                cluster.push(g);
            } else {
                break;
            }
        }
        if cluster.len() < 2 || (cluster.len() + non_pos) * 2 < gaps.len() {
            continue;
        }
        let mean = cluster.iter().sum::<f64>() / cluster.len() as f64;
        if mean <= 0.0 || mean > max_gap {
            continue;
        }
        let var = cluster
            .iter()
            .map(|&g| (g - mean) * (g - mean))
            .sum::<f64>()
            / cluster.len() as f64;
        if var.sqrt() / mean >= DETRACK_MAX_CV {
            continue;
        }
        let better = match best {
            None => true,
            Some((best_len, best_mean)) => {
                cluster.len() > best_len || (cluster.len() == best_len && mean < best_mean)
            }
        };
        if better {
            best = Some((cluster.len(), mean));
        }
    }
    let (_, mean) = best?;

    let word_gap_threshold = mean * DETRACK_WORD_GAP_RATIO;
    let mut merged: Vec<WordSpan> = Vec::new();
    let mut cur_start = 0usize;
    for (k, &gap) in gaps.iter().enumerate() {
        if gap >= word_gap_threshold {
            merged.push(merge_word_spans(&run[cur_start..=k]));
            cur_start = k + 1;
        }
    }
    let consumed_punct = has_trailing_punct && {
        let punct_gap = run[alpha_end].x0 - run[alpha_end - 1].x1;
        punct_gap.is_finite() && punct_gap >= -max_overlap && punct_gap < word_gap_threshold
    };
    let last_slice_end = if consumed_punct { run.len() } else { alpha_end };
    merged.push(merge_word_spans(&run[cur_start..last_slice_end]));
    Some((merged, consumed_punct))
}

fn merge_word_spans(slice: &[WordSpan]) -> WordSpan {
    let text: String = slice.iter().map(|w| w.text.as_str()).collect();
    let bold = slice.iter().filter(|w| w.bold).count() * 2 >= slice.len();
    let x0 = slice.first().map_or(0.0, |w| w.x0);
    let x1 = slice.last().map_or(0.0, |w| w.x1);
    let size = slice
        .iter()
        .map(|w| w.size)
        .find(|&s| usable_size(s))
        .unwrap_or(0.0);
    WordSpan {
        text,
        bold,
        x0,
        x1,
        size,
    }
}

/// Collapse runs of 4 or more consecutive single-dot tokens (`". . . ."`)
/// produced by widely tracked TOC dot leaders into a single `"...."` token
/// while keeping ordinary ellipses (`". . ."`) intact.
fn collapse_spaced_dot_leaders(words: &mut Vec<(String, bool)>) {
    if words.len() < 4 {
        return;
    }
    let mut dot_run = 0usize;
    let mut has_leader = false;
    for (w, _) in words.iter() {
        if w == "." {
            dot_run += 1;
            if dot_run >= 4 {
                has_leader = true;
                break;
            }
        } else {
            dot_run = 0;
        }
    }
    if !has_leader {
        return;
    }
    let mut src = std::mem::take(words);
    let mut out: Vec<(String, bool)> = Vec::with_capacity(src.len());
    while !src.is_empty() {
        if src[0].0 == "." {
            let mut j = 1usize;
            let mut bold_count = usize::from(src[0].1);
            while j < src.len() && src[j].0 == "." {
                bold_count += usize::from(src[j].1);
                j += 1;
            }
            if j >= 4 {
                src.drain(..j);
                out.push((".".repeat(j), bold_count * 2 >= j));
            } else {
                out.extend(src.drain(..j));
            }
        } else {
            out.push(src.remove(0));
        }
    }
    *words = out;
}

/// Fragment split threshold as a multiple of a row's own median word gap.
///
/// Calibrating against the row rather than against the font size is what catches
/// a tight gutter. Measured on olmOCR-bench, two-column pages whose gutter is
/// narrower than one em are common enough to matter: a fixed one-em rule left
/// their fragments straddling the gutter, so no amount of layout analysis
/// downstream could find the columns. A row's word gaps cluster tightly (~2-3pt
/// at 11pt type) while its gutter is several times that, so a multiple of the
/// median separates them without knowing either in advance.
const FRAGMENT_GAP_WORD_GAPS: f64 = 2.5;

/// Floor and fallback for the split threshold, in ems. The floor keeps a row of
/// unusually tight word spacing from splitting at every space; the fallback
/// applies when a row has too few word gaps to take a median of.
const FRAGMENT_GAP_MIN_EMS: f64 = 0.5;
const FRAGMENT_GAP_FALLBACK_EMS: f64 = 1.0;

/// Word gaps needed before a row's median is worth trusting.
const MIN_WORD_GAPS_FOR_MEDIAN: usize = 3;

/// A run of chars on one baseline with no wide internal gap: the unit
/// [`crate::layout`] reasons about.
///
/// [`Line`] is the wrong unit for layout, because clustering by `top` merges the
/// left and right columns of a two-column page into a single line before any
/// analysis can see them — which is the whole defect layout analysis exists to
/// fix. A fragment breaks at every gap of at least `FRAGMENT_GAP_EMS`, so it
/// can never cross a column gutter, while staying coarse enough that a title or a
/// wrapped body line is one item rather than a bag of words.
///
/// Fragments are for *ordering* only. Once a region is known to be one column,
/// the caller re-runs [`extract_lines`] over that region's chars to render it, so
/// no fragment-level decision reaches the Markdown.
#[derive(Debug, Clone)]
pub struct Fragment {
    /// Left edge.
    pub x0: f64,
    /// Right edge.
    pub x1: f64,
    /// Top edge.
    pub top: f64,
    /// Bottom edge.
    pub bottom: f64,
    /// Index of the `top`-cluster this fragment belongs to, ascending down the
    /// page. Two fragments sharing a row sit on one visual baseline, which is how
    /// [`crate::layout`] tells a genuine gutter from a gap inside a centred title.
    pub row: usize,
    /// Rank of the fragment's earliest char in stream order. See
    /// [`Line::stream_first`].
    pub stream_first: usize,
    /// Non-whitespace char count, and how many of those are ASCII digits. Both
    /// feed the borderless-table veto in [`crate::layout`], which needs the
    /// numbers but has no business handling chars.
    pub ink: usize,
    /// How many of `ink` are ASCII digits.
    pub digits: usize,
    /// Char-count-weighted modal font size of the fragment's ink, as
    /// [`Line::size`] measures it. 0.0 when no char reports one.
    pub size: f64,
    /// Indices into the slice this fragment was extracted from, ascending, so the
    /// caller can rebuild lines for a region. Whitespace is included: it carries
    /// real advance width that word splitting depends on.
    pub chars: Vec<usize>,
}

impl Fragment {
    /// Horizontal extent, `x1 - x0`.
    pub fn width(&self) -> f64 {
        self.x1 - self.x0
    }
}

/// Split `chars` into [`Fragment`]s: cluster into rows by `top`, then break each
/// row at every gap that stands out against that row's own word spacing.
pub fn extract_fragments<C: Borrow<Char>>(chars: &[C], tol: TextTolerance) -> Vec<Fragment> {
    let mut out: Vec<Fragment> = Vec::new();
    for (row, group) in cluster_by(chars, |c| c.borrow().top, tol.y)
        .into_iter()
        .enumerate()
    {
        // Ink drives the split: whitespace has advance width and would otherwise
        // paper over a gutter, which is the same reason the previous
        // implementation excluded it from its projection.
        let mut ink_idx: Vec<usize> = group
            .iter()
            .copied()
            .filter(|&i| !chars[i].borrow().text.is_whitespace())
            .collect();
        if ink_idx.is_empty() {
            continue;
        }
        ink_idx.sort_by(|&a, &b| chars[a].borrow().x0.total_cmp(&chars[b].borrow().x0));

        // Every inter-glyph gap in the row, left to right, paired with the em to
        // measure it against (the preceding glyph's size, as pdfplumber's word
        // splitting does).
        let mut gaps: Vec<(f64, f64)> = Vec::with_capacity(ink_idx.len());
        let mut reach = f64::NEG_INFINITY;
        let mut prev_size = 0.0f64;
        for &i in &ink_idx {
            let c = chars[i].borrow();
            let em = if usable_size(prev_size) {
                prev_size
            } else {
                // No font size (PDFium reports none for rotated text): the glyph's
                // own advance width is the only scale available.
                (c.x1 - c.x0).max(1.0)
            };
            gaps.push((if reach.is_finite() { c.x0 - reach } else { 0.0 }, em));
            reach = reach.max(c.x1);
            prev_size = c.size;
        }

        // A row's own word gaps set the split threshold. Word gaps are the ones
        // wide enough to break a word yet no wider than 1 em (wider gaps are
        // already inter-column gutters and would otherwise inflate the median on
        // multi-column table rows).
        let word_gaps: Vec<f64> = gaps
            .iter()
            .filter(|(g, em)| *g > tol.effective_x(*em) && *g <= *em)
            .map(|(g, _)| *g)
            .collect();
        let typical = if word_gaps.len() >= MIN_WORD_GAPS_FOR_MEDIAN {
            let mut w = word_gaps.clone();
            w.sort_by(f64::total_cmp);
            Some(w[w.len() / 2])
        } else {
            None
        };

        let mut runs: Vec<Vec<usize>> = vec![Vec::new()];
        for (k, &i) in ink_idx.iter().enumerate() {
            let (gap, em) = gaps[k];
            let threshold = match typical {
                Some(t) => (t * FRAGMENT_GAP_WORD_GAPS).max(em * FRAGMENT_GAP_MIN_EMS),
                None => em * FRAGMENT_GAP_FALLBACK_EMS,
            };
            if k > 0 && gap >= threshold {
                runs.push(Vec::new());
            }
            runs.last_mut().expect("runs is never empty").push(i);
        }

        // Geometry from ink, then hand every char of the row -- whitespace
        // included -- to whichever fragment its centre is nearest.
        let mut frags: Vec<Fragment> = runs
            .into_iter()
            .filter(|r| !r.is_empty())
            .map(|r| {
                let mut f = Fragment {
                    x0: f64::INFINITY,
                    x1: f64::NEG_INFINITY,
                    top: f64::INFINITY,
                    bottom: f64::NEG_INFINITY,
                    row,
                    stream_first: r.iter().copied().min().unwrap_or(0),
                    ink: r.len(),
                    digits: 0,
                    size: modal_size(&r.iter().map(|&i| chars[i].borrow()).collect::<Vec<_>>()),
                    chars: Vec::with_capacity(r.len()),
                };
                for &i in &r {
                    let c = chars[i].borrow();
                    f.x0 = f.x0.min(c.x0);
                    f.x1 = f.x1.max(c.x1);
                    f.top = f.top.min(c.top);
                    f.bottom = f.bottom.max(c.bottom);
                    if c.text.is_ascii_digit() {
                        f.digits += 1;
                    }
                }
                f
            })
            .collect();

        for &i in &group {
            let c = chars[i].borrow();
            let mid = (c.x0 + c.x1) / 2.0;
            let nearest = frags
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    distance_to_span(mid, a.x0, a.x1).total_cmp(&distance_to_span(mid, b.x0, b.x1))
                })
                .map(|(k, _)| k);
            if let Some(k) = nearest {
                frags[k].chars.push(i);
            }
        }
        for f in &mut frags {
            f.chars.sort_unstable();
            f.stream_first = f.chars.first().copied().unwrap_or(f.stream_first);
        }
        out.extend(frags);
    }
    out
}

/// Chars that may cross a stripe before it stops looking like a gutter. A running
/// head, a footer or a title crossing one contributes only a glyph or two per row.
const GLOBAL_GUTTER_MAX_BUDGET: i32 = 8;

/// Minimum global gutter width, in ems of the page's modal font size. Matches
/// [`crate::layout`]'s own gutter floor.
const GLOBAL_GUTTER_MIN_EMS: f64 = 0.6;

/// Maximum fraction of visual rows that may cross a global gutter (e.g. a
/// full-width title, section heading, or caption) when the raw char budget is
/// exceeded on a dense multi-column page.
const GLOBAL_GUTTER_MAX_ROW_FRAC: f64 = 0.20;
const GLOBAL_GUTTER_MIN_ROWS: usize = 8;

/// Find interior vertical gutters at least `min_width` wide where no more than
/// a small fraction of visual rows have ink crossing the stripe, and at least
/// two fragments can actually be cleanly split at the gutter (skipping empty
/// margins beside lone page numbers). Merging each row's ink spans across gaps
/// smaller than `min_width` prevents a single wide full-width title (dozens of
/// chars on 1 row) from exhausting a fixed char budget.
fn find_row_fraction_gutters<C: Borrow<Char>>(
    frags: &[Fragment],
    chars: &[C],
    lo: f64,
    hi: f64,
    min_width: f64,
) -> Vec<(f64, f64)> {
    let mut by_row: std::collections::BTreeMap<usize, Vec<(f64, f64)>> =
        std::collections::BTreeMap::new();
    for f in frags {
        for &ci in &f.chars {
            let c = chars[ci].borrow();
            if !c.text.is_whitespace() {
                by_row.entry(f.row).or_default().push((c.x0, c.x1));
            }
        }
    }
    let num_rows = by_row.len();
    if num_rows < GLOBAL_GUTTER_MIN_ROWS {
        return Vec::new();
    }
    let mut merged_spans: Vec<(f64, f64)> = Vec::new();
    for mut spans in by_row.into_values() {
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut cur = spans[0];
        for &(x0, x1) in &spans[1..] {
            if x0 - cur.1 < min_width {
                cur.1 = cur.1.max(x1);
            } else {
                merged_spans.push(cur);
                cur = (x0, x1);
            }
        }
        merged_spans.push(cur);
    }
    let Some(row_cov) = Coverage::project(lo, hi, merged_spans.into_iter()) else {
        return Vec::new();
    };
    let max_cross_rows = ((num_rows as f64 * GLOBAL_GUTTER_MAX_ROW_FRAC).floor() as i32).max(1);
    for budget in 0..=max_cross_rows {
        let runs: Vec<(f64, f64)> = row_cov
            .interior_runs(budget, min_width)
            .into_iter()
            .filter(|&(ga, gb)| count_splittable_frags(frags, chars, ga, gb) >= 2)
            .collect();
        if !runs.is_empty() {
            return runs;
        }
    }
    Vec::new()
}

/// True when `frag` spans `(ga, gb)` while its own non-whitespace ink leaves
/// that stripe completely clear.
fn frag_leaves_gap_clear<C: Borrow<Char>>(frag: &Fragment, chars: &[C], ga: f64, gb: f64) -> bool {
    frag.x0 < gb
        && frag.x1 > ga
        && !frag.chars.iter().any(|&i| {
            let c = chars[i].borrow();
            !c.text.is_whitespace() && c.x0 < gb && c.x1 > ga
        })
}

/// Count how many fragments span `(ga, gb)` while leaving `(ga, gb)` clear of ink.
fn count_splittable_frags<C: Borrow<Char>>(
    frags: &[Fragment],
    chars: &[C],
    ga: f64,
    gb: f64,
) -> usize {
    frags
        .iter()
        .filter(|frag| frag_leaves_gap_clear(frag, chars, ga, gb))
        .count()
}

/// Split fragments at gutters found from **char** coverage across the whole page.
///
/// [`extract_fragments`] splits a row by comparing its gaps to its own word
/// spacing, which is the best any single row can do — and it is not always
/// enough. Measured on olmOCR-bench: a document that emits no space glyphs at all
/// separates words by gaps of up to 9.8pt at 11pt type, which is *wider* than many
/// real gutters. Within one row those two are indistinguishable.
///
/// Across the page they are not. A gutter sits at the same x on every row, while
/// word gaps fall wherever the line breaks, so the gutter is the only stripe that
/// stays clear all the way down. This projects every ink char and looks for such a
/// stripe, then splits the fragments that span it.
///
/// A fragment is only split where its own ink leaves the stripe **completely
/// clear**. One whose glyphs genuinely cross — a title, a running head — is left
/// whole, so [`crate::layout`] still sees it as a band separator instead of
/// tearing it in half and filing each half under a different column.
pub fn split_at_global_gutters<C: Borrow<Char>>(
    frags: Vec<Fragment>,
    chars: &[C],
) -> Vec<Fragment> {
    if frags.is_empty() {
        return frags;
    }
    // Project strictly the ink chars referenced by `frags` (so post-table calls
    // over unowned prose fragments cannot be polluted by table or figure text).
    let mut ink: Vec<(f64, f64)> = Vec::new();
    let mut frag_chars: Vec<&Char> = Vec::new();
    for frag in &frags {
        for &i in &frag.chars {
            let c = chars[i].borrow();
            if !c.text.is_whitespace() {
                ink.push((c.x0, c.x1));
                frag_chars.push(c);
            }
        }
    }
    if ink.len() < 2 {
        return frags;
    }
    let lo = ink.iter().map(|s| s.0).fold(f64::INFINITY, f64::min);
    let hi = ink.iter().map(|s| s.1).fold(f64::NEG_INFINITY, f64::max);
    if !lo.is_finite() || hi <= lo {
        return frags;
    }
    let em = modal_size(&frag_chars);
    let min_width = if usable_size(em) {
        em * GLOBAL_GUTTER_MIN_EMS
    } else {
        return frags;
    };

    // Interior-only runs, so the page's own margins never read as a gutter. The
    // projection is capped in bucket count (see [`Coverage`]), which is what keeps
    // a giant-user-space document from sizing a multi-gigabyte array here.
    let Some(coverage) = Coverage::project(lo, hi, ink.iter().copied()) else {
        return frags;
    };
    let mut gutters: Vec<(f64, f64)> = Vec::new();
    for budget in 0..=GLOBAL_GUTTER_MAX_BUDGET {
        let runs: Vec<(f64, f64)> = coverage
            .interior_runs(budget, min_width)
            .into_iter()
            .filter(|&(ga, gb)| count_splittable_frags(&frags, chars, ga, gb) >= 1)
            .collect();
        if !runs.is_empty() {
            gutters = runs;
            break;
        }
    }
    if gutters.is_empty() {
        gutters = find_row_fraction_gutters(&frags, chars, lo, hi, min_width);
    }
    if gutters.is_empty() {
        return frags;
    }

    let mut out: Vec<Fragment> = Vec::with_capacity(frags.len() + gutters.len());
    for frag in frags {
        // Split across *all* crossed gutters that this fragment's own ink leaves
        // completely clear, so a 3-column row spanning two gutters splits in one pass.
        let clear_mids: Vec<f64> = gutters
            .iter()
            .copied()
            .filter(|&(ga, gb)| frag_leaves_gap_clear(&frag, chars, ga, gb))
            .map(|(ga, gb)| (ga + gb) / 2.0)
            .collect();
        if clear_mids.is_empty() {
            out.push(frag);
            continue;
        }
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); clear_mids.len() + 1];
        for &i in &frag.chars {
            let c = chars[i].borrow();
            let cx = (c.x0 + c.x1) / 2.0;
            let idx = clear_mids.iter().take_while(|&&m| cx >= m).count();
            buckets[idx].push(i);
        }
        let mut rebuilt: Vec<Fragment> = Vec::with_capacity(buckets.len());
        for b in &buckets {
            if let Some(f) = rebuild(&frag, b, chars) {
                rebuilt.push(f);
            }
        }
        if rebuilt.len() >= 2 {
            out.extend(rebuilt);
        } else {
            out.push(frag);
        }
    }
    out
}

/// A fragment restricted to `keep`, or `None` when that leaves no ink.
fn rebuild<C: Borrow<Char>>(from: &Fragment, keep: &[usize], chars: &[C]) -> Option<Fragment> {
    let ink: Vec<&Char> = keep
        .iter()
        .map(|&i| chars[i].borrow())
        .filter(|c| !c.text.is_whitespace())
        .collect();
    if ink.is_empty() {
        return None;
    }
    Some(Fragment {
        x0: ink.iter().map(|c| c.x0).fold(f64::INFINITY, f64::min),
        x1: ink.iter().map(|c| c.x1).fold(f64::NEG_INFINITY, f64::max),
        top: ink.iter().map(|c| c.top).fold(f64::INFINITY, f64::min),
        bottom: ink
            .iter()
            .map(|c| c.bottom)
            .fold(f64::NEG_INFINITY, f64::max),
        row: from.row,
        stream_first: keep.iter().copied().min().unwrap_or(from.stream_first),
        ink: ink.len(),
        digits: ink.iter().filter(|c| c.text.is_ascii_digit()).count(),
        size: modal_size(&ink),
        chars: keep.to_vec(),
    })
}

/// Distance from `x` to the span `[lo, hi]`, zero inside it.
fn distance_to_span(x: f64, lo: f64, hi: f64) -> f64 {
    if x < lo {
        lo - x
    } else if x > hi {
        x - hi
    } else {
        0.0
    }
}

/// Filter chars whose center lies within `bbox` (pdfplumber `char_in_bbox`:
/// half-open on the far edges). Used for both text slices and table cells.
/// Returns borrows: the page's char array outlives every crop taken from it, and
/// cloning it per table row was the dominant allocation on table-heavy documents.
pub fn chars_in_bbox<'a, C: Borrow<Char>>(chars: &'a [C], bbox: &BBox) -> Vec<&'a Char> {
    chars
        .iter()
        .map(Borrow::borrow)
        .filter(|c| {
            let h_mid = (c.x0 + c.x1) / 2.0;
            let v_mid = (c.top + c.bottom) / 2.0;
            h_mid >= bbox.x0 && h_mid < bbox.x1 && v_mid >= bbox.top && v_mid < bbox.bottom
        })
        .collect()
}

/// Convenience: extract text from the chars whose center falls in `bbox`, using
/// default tolerances. Mirrors `page.crop(bbox).extract_text()`.
pub fn extract_text_in_bbox<C: Borrow<Char>>(chars: &[C], bbox: &BBox) -> String {
    let inside = chars_in_bbox(chars, bbox);
    extract_text(&inside, TextTolerance::default())
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
