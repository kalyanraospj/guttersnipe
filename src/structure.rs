//! Block structure recovery: turns the flat line list
//! [`crate::text::extract_lines`] produces into Markdown that keeps the
//! document's structure.
//!
//! The ported pdfplumber extractor joins every line with `"\n"`, so a parsed
//! document arrives with its headings indistinguishable from body text, its list
//! items glued into paragraphs, and no paragraph boundaries at all. All of it is
//! recoverable from geometry PDFium already hands us per glyph: font size,
//! weight, and where the line sits.
//!
//! This module owns headings and paragraphs, and assembles the blocks. The other
//! two pieces live next door: [`crate::lists`] finds the items,
//! [`crate::inline`] marks bold run-ins and joins each block's lines.
//!
//! Two heading signals, because neither covers the corpus alone:
//!
//! - **Font size** relative to the page's dominant size. Carries journal
//!   articles, whose subset CFF fonts report no weight at all.
//! - **Bold at body size.** Carries regulatory clinical study reports, whose
//!   headings are 12pt bold on 12pt body text -- size sees nothing there.
//!
//! Levels come from fixed size ratios rather than per-page ranking of the sizes
//! present: pages are parsed in separate worker processes, so a rank would make
//! the same 14pt heading `#` on a page whose largest type is 14pt and `##` on
//! the page that also carries the 20pt title.
//!
//! Paragraphs come from vertical gap against the slice's own median line pitch,
//! plus first-line indent for the typesetters (LaTeX, books) that mark
//! paragraphs by indent with no extra leading.

use crate::geometry::BBox;
use crate::inline::{
    defuse_block_openers, emphasized_from, escape_inline, join_lines, join_lines_with,
};
use crate::lists::{self, Marker, Segment};
use crate::text::{extract_lines, modal_size, usable_size, Char, Line, TextTolerance};
use std::borrow::{Borrow, Cow};
use std::sync::OnceLock;

// ---------------------------------------------------------------- headings
/// Title-page type. Above every *section* heading measured in this corpus (the
/// largest was 1.40x), so this tier stays reserved for real titles.
const H1_RATIO: f64 = 1.5;
/// Section headings. One bucket has to hold the clinical study report's 14/12 =
/// 1.167 *and* the same heading at 14/10 = 1.40 on a page whose modal size is
/// deflated by a borderless table, plus a journal's 11/9 = 1.222 -- otherwise
/// the same heading changes level from page to page.
const H2_RATIO: f64 = 1.15;
/// Subheadings: a journal's 10pt subhead over 9pt body = 1.111. The 0.5pt
/// rounding in [`modal_size`] is what makes a cutoff this close to 1.0 safe.
const H3_RATIO: f64 = 1.05;
/// Fraction of a line's ink that must be bold for the bold path. Real headings
/// measure 1.00; a bold run-in lead-in ("**Note.** the study was...") measures
/// 0.1-0.3, which is the false positive this rejects.
const HEADING_BOLD_FRACTION: f64 = 0.8;
/// The bold path still needs the line to be at least body size. Load-bearing:
/// it rejects the measured 10pt bold table header "Role / Investigator name,
/// affiliation, address" under 12pt body text (ratio 0.83).
const BOLD_MIN_RATIO: f64 = 0.98;
/// Bold-at-body-size is a subheading. Nothing in the geometry says how deep it
/// sits, and `###` is the least wrong guess for a run of them.
const BOLD_HEADING_LEVEL: usize = 3;
/// Deepest heading Markdown has. Section numbering can nest further than this
/// ("4.2.10.3 Adverse events of special interest" is depth 4 in this corpus);
/// past `######` there is nowhere left to put it.
const MAX_HEADING_DEPTH: usize = 6;
/// A heading may wrap, but not indefinitely. The longest wrap measured is 2
/// lines; beyond this a run of large type is a pull quote or a title block, and
/// the whole run is demoted rather than truncated into heading + orphan tail.
const MAX_HEADING_LINES: usize = 3;
/// Longest heading measured is 62 chars; a 12pt line across a 6.5in text column
/// is about 95. A whole paragraph set in large type exceeds this and stays body.
const MAX_HEADING_CHARS: usize = 120;
/// Two heading lines merge into one heading only if they sit closer than this
/// multiple of their own size. Measured: a wrapped heading's continuation sits
/// 1.15x below, two distinct headings 2.0x apart. Deliberately not a
/// "line ends full width" test -- the measured wrapped line stops 64pt short of
/// the right margin, which such a test would have read as "not wrapped".
const MAX_MERGE_PITCH_RATIO: f64 = 1.6;
/// Top and bottom fraction of the page where running heads and footers live; no
/// heading is marked there. 0.07 of a 792pt page is 55pt, which clears the
/// measured running heads at 36.7 and 48.3 and the footer at 746.
const MARGIN_BAND: f64 = 0.07;

// -------------------------------------------------------------- paragraphs
/// Vertical gap that starts a new paragraph, as a multiple of the slice's median
/// line pitch. Measured on corpus doc A (12pt body, US Letter): body lines
/// sit at 1.0x, paragraph gaps at 1.76x. A histogram of every consecutive-line
/// delta over pages 6-60 spikes at 1.0 (1034 samples) and 1.8 (98) with a valley
/// between (each of 1.3, 1.4, 1.5 under 30 samples). 1.45 sits in that valley,
/// and clears the widest borderless-table row spacing measured (1.31x).
const PARA_GAP_RATIO: f64 = 1.45;
/// First-line indent that starts a new paragraph, as a fraction of body size.
/// A fraction rather than a flat point value for the same reason
/// [`crate::text::DEFAULT_X_TOLERANCE_RATIO`] exists: this corpus contains a
/// giant-user-space PDF whose sizes run into the thousands, where any point
/// threshold is meaningless. The journal indent measured is 11.9pt at 9pt body
/// (1.3em); 0.6em clears ordinary `x0` jitter without missing it.
const INDENT_RATIO: f64 = 0.6;
/// If more than this fraction of a slice's lines start past the indent
/// threshold, the slice is not indent-paragraphed prose -- it is a table of
/// contents or a hanging-indent list, and the indent signal is switched off for
/// the whole slice. Measured: journal prose 0.08, TOC and hanging indents ~0.5.
const MAX_INDENT_FRACTION: f64 = 0.35;

/// The page's dominant text style: what every heading ratio is measured against.
/// Computed once per page and threaded into every text slice, because a slice
/// can be a single caption line, which has no idea what the page's body size is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyStyle {
    /// Char-count-weighted modal font size of the page, rounded to 0.5pt.
    /// 0.0 (a fully rotated or sizeless page) disables structure entirely.
    pub size: f64,
    /// Page height in points, for the running-head / footer band. 0.0 disables
    /// that guard rather than rejecting every line.
    pub page_height: f64,
}

impl BodyStyle {
    /// Measure the page. `chars` should be the whole page's chars, not a slice's:
    /// the modal size of one caption is that caption.
    ///
    /// ponytail: per page, not per document -- pages are parsed in separate
    /// worker processes, so there is no document-wide view here. Upgrade path if
    /// per-page drift shows up: measure once in the orchestrator and publish it
    /// as an env var, the way `main.rs` already publishes the tolerances.
    ///
    /// ponytail: table-interior chars are not excluded, so a page of small print
    /// deflates the modal size. The table that actually does this in the corpus
    /// is *borderless*, so `find_tables` never sees it to exclude -- the local
    /// contrast gate in `demote_invalid_headings` is what covers that class.
    pub fn from_page<C: Borrow<Char>>(chars: &[C], page_height: f64) -> Self {
        BodyStyle {
            size: modal_size(chars),
            page_height,
        }
    }
}

/// Whether heading/paragraph marking is on. `--no-structure` sets
/// `PDF_NO_STRUCTURE=1`, and worker subprocesses inherit it; read once per
/// process, the same shape as [`TextTolerance::default`].
fn structure_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !crate::env_flag("PDF_NO_STRUCTURE"))
}

/// A heading candidate: its level, and which signal found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Heading {
    level: usize,
    /// Found by font size (rather than by bold). Only these need the local
    /// contrast gate; a bold heading is body-size by definition, so contrast
    /// against its neighbours says nothing about it.
    by_size: bool,
}

/// Depth of a leading section number: `5` -> 1, `5.1` -> 2, `5.1.2` -> 3, with an
/// optional trailing dot. `None` when the line does not open with one.
///
/// Requires whitespace and then an alphabetic char after the number, so a bare
/// `2020` and a figure reference `3.1)` are both rejected. `1.5 mg` does parse as
/// depth 2, which is why this only ever *refines* the level of a line already
/// classified as a heading -- body prose never reaches it.
fn numbering_depth(text: &str) -> Option<usize> {
    let (token, rest) = text.split_once(char::is_whitespace)?;
    if !rest.trim_start().starts_with(char::is_alphabetic) {
        return None;
    }
    let has_dot = token.contains('.');
    let token = token.strip_suffix('.').unwrap_or(token);
    let mut depth = 0usize;
    for part in token.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        depth += 1;
    }
    // Reject bare integers >= 100 with no dot (e.g. "2021 Edition", "1984 Orwell").
    if !has_dot && depth == 1 && token.parse::<usize>().ok().is_none_or(|n| n >= 100) {
        return None;
    }
    Some(depth)
}

/// True when a line looks like a figure/table/chart caption rather than a
/// section heading (e.g. `"Figure 6.1.1: ..."`, `"Table 2. ..."`, `"Source:"`).
fn is_caption_line(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.starts_with("source:") || lower.starts_with("sources:") {
        return true;
    }
    for prefix in ["figure ", "fig. ", "fig ", "table ", "chart ", "listing "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let rest = rest.trim_start();
            if rest.starts_with(|c: char| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// True when a heading candidate's text reads like body prose rather than a
/// title (lowercase start, trailing comma/semicolon, long sentence ending in a
/// period, or a lead-in split mid-sentence after `". "`).
fn looks_like_prose_sentence(text: &str) -> bool {
    let trimmed = text.trim();
    if let Some(first_alpha) = trimmed.chars().find(|c| c.is_alphabetic()) {
        if first_alpha.is_ascii_lowercase() {
            return true;
        }
    }
    if trimmed.ends_with(',') || trimmed.ends_with(';') {
        return true;
    }
    let words = trimmed.split_whitespace().count();
    if trimmed.ends_with('.') && words >= 5 {
        return true;
    }
    // Lead-in sentence glued onto the start of the following sentence, e.g.
    // "Ablation on different merge methods. From". Do not trigger on leading
    // section numbering like "5.1. Ethics and Governance".
    if words >= 4 && trimmed.contains(". ") {
        if let Some((before, after)) = trimmed.split_once(". ") {
            if before.split_whitespace().count() >= 2
                && before.chars().any(|c| c.is_ascii_lowercase())
                && after
                    .trim_start()
                    .starts_with(|c: char| c.is_ascii_uppercase())
            {
                return true;
            }
        }
    }
    false
}

/// Classify one line, before the run-level checks (length, merge, contrast).
///
/// ponytail: no `font_name()` fallback for the weight-0 subset-font documents;
/// it would construct a `PdfFont` per glyph, and their headings are carried by
/// the size path anyway (measured).
fn heading_level(line: &Line, style: BodyStyle) -> Option<Heading> {
    if !line.upright || !usable_size(line.size) {
        return None;
    }
    let text = line.text.trim();
    if !text.chars().any(char::is_alphanumeric) {
        return None;
    }
    // Dot leaders: a table-of-contents entry, not a heading, however it is set.
    if text.contains("....") {
        return None;
    }
    // A bulleted item is a list item even when it is short and wholly bold, which
    // would otherwise score as a heading. Ordered markers are deliberately NOT
    // rejected here: "5. ETHICS" is a numbered heading, not a list.
    if lists::starts_with_bullet(text) {
        return None;
    }
    let ratio = line.size / style.size;
    // Running heads and footers repeat the document title in the margins; they
    // are structurally noise even when they are set in bold. The band applies
    // only at or near body size, because a page-top *title* also lives there:
    // measured, "sample_doc.pdf"'s 20pt title sits at top 46 on a 792pt page,
    // inside the 55.4pt band, while the clinical study report's running head and
    // footer are body-size (ratio 1.00) and stay rejected.
    if style.page_height > 0.0 && ratio < H2_RATIO {
        let band = MARGIN_BAND * style.page_height;
        // Skip negative `top` (non-zero CropBox origin where the glyph is already
        // verified inside the visible CropBox by `extract_chars_in_box`).
        if (line.top >= 0.0 && line.top <= band) || line.bottom >= style.page_height - band {
            return None;
        }
    }
    let (level, by_size) = if ratio >= H1_RATIO {
        (1, true)
    } else if ratio >= H2_RATIO {
        (2, true)
    } else if ratio >= H3_RATIO {
        if is_caption_line(text) {
            return None;
        }
        (3, true)
    } else if line.bold >= HEADING_BOLD_FRACTION && ratio >= BOLD_MIN_RATIO {
        if is_caption_line(text) {
            return None;
        }
        (BOLD_HEADING_LEVEL, false)
    } else {
        return None;
    };
    // Section numbering refinement happens once per *merged* heading block in
    // `demote_invalid_headings`, not per line: otherwise line 2 of a wrapped
    // heading (e.g. "2021 Edition" or "2 Overview") would get a different level
    // and split a single heading into two.
    Some(Heading { level, by_size })
}

/// Slice-wide measurements the paragraph rules are judged against. Per slice
/// rather than per paragraph: a two-line paragraph has no median of its own.
///
/// ponytail: per slice, not per run. A slice mixing 15.8pt prose leading with
/// 13.2pt borderless-table rows lands between the two, which still separates at
/// 1.45; go per-run if a mixed-leading page misbehaves.
struct SliceStats {
    /// Median consecutive-line pitch, or 0.0 when the slice has too few lines
    /// to have one (which switches the gap signal off, leaving indent).
    pitch: f64,
    /// Modal left edge: the text column's margin.
    base_x0: f64,
    /// Left edge past which a line counts as indented.
    indent_limit: f64,
    /// Whether the indent signal applies to this slice at all.
    indent_on: bool,
}

impl SliceStats {
    fn new(lines: &[Line], kept: &[usize], style: BodyStyle) -> Self {
        // Deltas below 0.3x body size are not line pitch: they are a superscript
        // or footnote marker that clustered onto its own `top` (measured at
        // 2.3pt in "Amelink 2014.pdf"), and including them halves the median.
        let floor = 0.3 * style.size;
        let mut deltas: Vec<f64> = kept
            .windows(2)
            .map(|w| lines[w[1]].top - lines[w[0]].top)
            .filter(|d| *d > floor)
            .collect();
        deltas.sort_by(f64::total_cmp);
        let pitch = if deltas.is_empty() {
            0.0
        } else {
            deltas[deltas.len() / 2]
        };

        // Modal x0 in 1pt buckets, ties to the leftmost, so a page whose lines
        // wobble by a fraction of a point still has one margin.
        let mut counts: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
        for &i in kept {
            *counts.entry(lines[i].x0.round() as i64).or_insert(0) += 1;
        }
        let base_x0 = counts
            .iter()
            .rev()
            .max_by_key(|(_, n)| **n)
            .map_or(0.0, |(b, _)| *b as f64);

        let indent_limit = base_x0 + INDENT_RATIO * style.size;
        let indented = kept.iter().filter(|&&i| lines[i].x0 > indent_limit).count();
        let indent_on =
            kept.is_empty() || (indented as f64 / kept.len() as f64) <= MAX_INDENT_FRACTION;

        SliceStats {
            pitch,
            base_x0,
            indent_limit,
            indent_on,
        }
    }

    /// Whether `curr` starts a new paragraph after `prev`.
    ///
    /// List items are not this function's problem: [`crate::lists`] has already
    /// pulled them out into their own blocks by the time paragraphs are split,
    /// which is what it takes to separate items whose gap (measured 1.30x and
    /// 1.40x the pitch) sits below [`PARA_GAP_RATIO`].
    fn starts_paragraph(&self, prev: &Line, curr: &Line) -> bool {
        // A word split across the break was rejoined by `join_lines`; a
        // paragraph break here would tear it back apart.
        if prev.hyphenated {
            return false;
        }
        if self.pitch > 0.0 && curr.top - prev.top > PARA_GAP_RATIO * self.pitch {
            return true;
        }
        // Indent marks a *first* line, so the previous line must be at the
        // margin. Without that clause a wholly indented block quote or list
        // would break on every one of its lines.
        self.indent_on
            && curr.x0 > self.indent_limit
            && prev.x0 <= self.indent_limit
            && curr.x0 >= self.base_x0
    }
}

/// What a block renders as.
#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Heading(Heading),
    Paragraph,
    /// One list item, its marker already stripped from the text at render time.
    Item {
        level: usize,
        marker: Marker,
    },
}

/// One emitted Markdown block.
struct Block {
    /// Range into the original `lines`, always contiguous, so `join_lines` sees
    /// the line pairs it needs to judge hyphenation.
    start: usize,
    end: usize,
    kind: Kind,
}

impl Block {
    fn heading(&self) -> Option<Heading> {
        match self.kind {
            Kind::Heading(h) => Some(h),
            _ => None,
        }
    }
}

/// The slice of `kept` covering line indices `start..=end`.
///
/// `kept` is built ascending, so this is two binary searches rather than a scan of
/// the whole slice per block.
fn kept_range(kept: &[usize], start: usize, end: usize) -> &[usize] {
    let lo = kept.partition_point(|&i| i < start);
    let hi = kept.partition_point(|&i| i <= end);
    &kept[lo..hi]
}

/// Structural role of a recovered prose block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProseKind {
    /// A section or document heading.
    Heading,
    /// An ordinary body paragraph.
    Paragraph,
    /// A bullet or ordered list item.
    ListItem,
}

/// One structured prose block with its bounding box and metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ProseBlock {
    /// Structural role of the block.
    pub kind: ProseKind,
    /// Bounding box enclosing the block's non-whitespace lines (PDF points).
    pub bbox: BBox,
    /// Heading depth (`1..=6`) or list nesting level (`0..`).
    pub level: Option<usize>,
    /// Whether a list item is ordered (`Some(true)`) or bulleted (`Some(false)`).
    pub ordered: Option<bool>,
    /// Plain extracted text for this block.
    pub text: String,
    /// Rendered Markdown for this block.
    pub markdown: String,
}

fn build_blocks(lines: &[Line], kept: &[usize], style: BodyStyle) -> Vec<Block> {
    let stats = SliceStats::new(lines, kept, style);
    let cand: Vec<Option<Heading>> = kept
        .iter()
        .map(|&i| heading_level(&lines[i], style))
        .collect();

    let mut blocks = split_runs(lines, kept, &cand);
    demote_invalid_headings(lines, kept, &mut blocks);
    let blocks = split_list_items(lines, kept, blocks);
    split_paragraphs(lines, kept, blocks, &stats)
}

fn lines_bbox(lines: &[Line]) -> BBox {
    let mut acc: Option<BBox> = None;
    for l in lines.iter().filter(|l| !l.text.trim().is_empty()) {
        let b = BBox::new(l.x0, l.top, l.x1, l.bottom);
        acc = Some(match acc {
            Some(prev) => prev.union(&b),
            None => b,
        });
    }
    if let Some(b) = acc {
        return b;
    }
    for l in lines {
        let b = BBox::new(l.x0, l.top, l.x1, l.bottom);
        acc = Some(match acc {
            Some(prev) => prev.union(&b),
            None => b,
        });
    }
    acc.unwrap_or_else(|| BBox::new(0.0, 0.0, 0.0, 0.0))
}

/// Extract structured prose blocks (kind, bounding box, plain text, and
/// Markdown) for the given lines.
pub fn lines_to_blocks(lines: &[Line], style: BodyStyle) -> Vec<ProseBlock> {
    if !structure_enabled() || !usable_size(style.size) {
        let joined = join_lines(lines);
        let trimmed = joined.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        return vec![ProseBlock {
            kind: ProseKind::Paragraph,
            bbox: lines_bbox(lines),
            level: None,
            ordered: None,
            text: trimmed.to_string(),
            markdown: trimmed.to_string(),
        }];
    }
    let kept: Vec<usize> = (0..lines.len())
        .filter(|&i| !lines[i].text.trim().is_empty())
        .collect();
    if kept.is_empty() {
        return Vec::new();
    }

    let blocks = build_blocks(lines, &kept, style);
    let mut out = Vec::with_capacity(blocks.len());
    for b in &blocks {
        let Some(markdown) = render(lines, b) else {
            continue;
        };
        let range = &lines[b.start..=b.end];
        let raw_text = join_lines(range);
        let (kind, level, ordered, text) = match &b.kind {
            Kind::Heading(h) => (
                ProseKind::Heading,
                Some(h.level),
                None,
                raw_text.replace('\n', " ").trim().to_string(),
            ),
            Kind::Paragraph => (
                ProseKind::Paragraph,
                None,
                None,
                raw_text.trim().to_string(),
            ),
            Kind::Item { level, marker } => (
                ProseKind::ListItem,
                Some(*level),
                Some(matches!(marker, Marker::Ordered(_))),
                raw_text.replace('\n', " ").trim().to_string(),
            ),
        };
        out.push(ProseBlock {
            kind,
            bbox: lines_bbox(range),
            level,
            ordered,
            text,
            markdown,
        });
    }
    out
}

/// Render prose lines as Markdown: `#`..`######` headings, `-` / `1.` list
/// items, `**bold**` run-ins, blank lines between paragraphs, and soft line
/// breaks inside a paragraph left as `"\n"` (Markdown renders them as spaces,
/// and flattening them would lose information the file actually carries).
///
/// Falls back to `join_lines` verbatim when structure is disabled or the page
/// reports no usable font size, so this is always safe to call.
pub fn lines_to_markdown(lines: &[Line], style: BodyStyle) -> String {
    if !structure_enabled() || !usable_size(style.size) {
        return join_lines(lines);
    }
    // Whitespace-only lines carry no text but do mark a break; dropping them
    // here and treating the gap in `kept` as a block boundary keeps every
    // emitted block a contiguous range of `lines`.
    let kept: Vec<usize> = (0..lines.len())
        .filter(|&i| !lines[i].text.trim().is_empty())
        .collect();
    if kept.is_empty() {
        return join_lines(lines);
    }

    let blocks = build_blocks(lines, &kept, style);

    let rendered: Vec<(bool, String)> = blocks
        .iter()
        .filter_map(|b| render(lines, b).map(|md| (matches!(b.kind, Kind::Item { .. }), md)))
        .collect();
    let mut out = String::new();
    for (i, (is_item, md)) in rendered.iter().enumerate() {
        if i > 0 {
            // Consecutive items are one list, so they are separated by a single
            // newline: a blank line there makes a *loose* list, which renderers
            // wrap each item of in its own paragraph.
            let tight = *is_item && rendered[i - 1].0;
            out.push_str(if tight { "\n" } else { "\n\n" });
        }
        out.push_str(md);
    }
    out
}

/// Group adjacent lines that share a heading candidacy, breaking also at a
/// dropped blank line and at a gap too wide for a wrapped heading.
fn split_runs(lines: &[Line], kept: &[usize], cand: &[Option<Heading>]) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for (p, &i) in kept.iter().enumerate() {
        let same_run = out.last().is_some_and(|b| {
            let prev_p = p - 1; // `out` is nonempty, so p > 0
            cand[prev_p] == cand[p]
                // A dropped blank line between them ends the run, which is also
                // what keeps every block a contiguous range.
                && b.end + 1 == i
                && !(cand[p].is_some()
                    && lines[i].top - lines[kept[prev_p]].top
                        > MAX_MERGE_PITCH_RATIO * lines[i].size)
        });
        if same_run {
            if let Some(b) = out.last_mut() {
                b.end = i;
            }
        } else {
            out.push(Block {
                start: i,
                end: i,
                kind: match cand[p] {
                    Some(h) => Kind::Heading(h),
                    None => Kind::Paragraph,
                },
            });
        }
    }
    out
}

/// Apply the run-level heading checks: length caps, and local contrast for the
/// size-based path.
fn demote_invalid_headings(lines: &[Line], kept: &[usize], blocks: &mut [Block]) {
    // Position of each kept line within `kept`, for neighbour lookup.
    for bi in 0..blocks.len() {
        let Some(h) = blocks[bi].heading() else {
            continue;
        };
        let (start, end) = (blocks[bi].start, blocks[bi].end);
        // `kept` is ascending, so the block's slice of it is a range, not a scan.
        // Filtering all of `kept` per block made this O(blocks x kept).
        let run: Vec<&Line> = kept_range(kept, start, end)
            .iter()
            .map(|&i| &lines[i])
            .collect();
        let chars: usize = run.iter().map(|l| l.text.trim().chars().count()).sum();
        if run.len() > MAX_HEADING_LINES || chars > MAX_HEADING_CHARS {
            blocks[bi].kind = Kind::Paragraph;
            continue;
        }
        // Refine heading level downward using a leading section number on the
        // merged heading's first line only. Never upward, so a numbered
        // top-level section cannot claim the `#` that `H1_RATIO` reserves for
        // the document's own title.
        let first_text = run[0].text.trim();
        let merged_text = run
            .iter()
            .map(|l| l.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        if h.level >= 3
            && (is_caption_line(&merged_text) || looks_like_prose_sentence(&merged_text))
        {
            blocks[bi].kind = Kind::Paragraph;
            continue;
        }
        let refined_level = numbering_depth(first_text)
            .map_or(h.level, |depth| h.level.max(depth + 1))
            .min(MAX_HEADING_DEPTH);
        blocks[bi].kind = Kind::Heading(Heading {
            level: refined_level,
            by_size: h.by_size,
        });
        if !h.by_size {
            continue;
        }
        // Local contrast: a size-based heading must be larger than something
        // next to it. The page's modal size is not always its body size -- a
        // borderless table of small print deflates it -- and without this gate
        // an ordinary one-line paragraph on such a page becomes a heading.
        // Neighbours are the adjacent *blocks*, so an interior line of a
        // multi-line heading is never compared against its own siblings.
        let run_size = run.iter().map(|l| l.size).fold(0.0f64, f64::max);
        let before = bi
            .checked_sub(1)
            .and_then(|j| kept.iter().rev().find(|&&i| i <= blocks[j].end))
            .map(|&i| lines[i].size);
        let after = blocks
            .get(bi + 1)
            .and_then(|nb| kept.iter().find(|&&i| i >= nb.start))
            .map(|&i| lines[i].size);
        // Only a line boxed in on BOTH sides by type at least as large is
        // vetoed. A heading at the top or bottom of a slice has one neighbour by
        // construction (the slice boundary is usually a table or figure), and
        // demoting on that alone would lose most of them.
        let smaller_neighbour = [before, after]
            .iter()
            .flatten()
            .any(|&s| s > 0.0 && s < run_size);
        if before.is_some() && after.is_some() && !smaller_neighbour {
            blocks[bi].kind = Kind::Paragraph;
        }
    }
}

/// Pull list items out of the paragraph blocks, before paragraph splitting: an
/// item's gap to the next item is too small for [`PARA_GAP_RATIO`] to see, so
/// the split has to come from the marker instead. Heading and already-split
/// blocks pass through untouched.
fn split_list_items(lines: &[Line], kept: &[usize], blocks: Vec<Block>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for b in blocks {
        if b.kind != Kind::Paragraph {
            out.push(b);
            continue;
        }
        let inner = kept_range(kept, b.start, b.end);
        match lists::split_lists(lines, inner) {
            None => out.push(b),
            Some(segments) => out.extend(segments.into_iter().map(|s| match s {
                Segment::Prose { start, end } => Block {
                    start,
                    end,
                    kind: Kind::Paragraph,
                },
                Segment::Item {
                    start,
                    end,
                    level,
                    marker,
                } => Block {
                    start,
                    end,
                    kind: Kind::Item { level, marker },
                },
            })),
        }
    }
    out
}

/// Split every paragraph block at its paragraph boundaries. Heading and list
/// blocks pass through untouched.
fn split_paragraphs(
    lines: &[Line],
    kept: &[usize],
    blocks: Vec<Block>,
    stats: &SliceStats,
) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for b in blocks {
        if b.kind != Kind::Paragraph {
            out.push(b);
            continue;
        }
        let inner = kept_range(kept, b.start, b.end);
        let mut start = b.start;
        for w in inner.windows(2) {
            if stats.starts_paragraph(&lines[w[0]], &lines[w[1]]) {
                out.push(Block {
                    start,
                    end: w[0],
                    kind: Kind::Paragraph,
                });
                start = w[1];
            }
        }
        out.push(Block {
            start,
            end: b.end,
            kind: Kind::Paragraph,
        });
    }
    out
}

/// Per-line renderer for a body block: runs of bold words become `**...**`, and
/// `skip_first` drops a list item's marker word from the first line.
/// [`emphasized_from`] decides on its own whether a line has contrast to mark.
fn emphasize(skip_first: usize) -> impl for<'a> Fn(usize, &'a Line) -> Cow<'a, str> {
    move |i, line| emphasized_from(line, if i == 0 { skip_first } else { 0 })
}

/// Render one block, or `None` if it is empty after trimming.
fn render(lines: &[Line], b: &Block) -> Option<String> {
    let range = &lines[b.start..=b.end];
    // A heading and a list item are each one Markdown line, so a wrapped one is
    // flattened -- but only after the join, which is what rejoins a word
    // hyphenated across the wrap.
    let flatten = |joined: String| {
        let flat = joined.replace('\n', " ").trim().to_string();
        (!flat.is_empty()).then_some(flat)
    };
    match &b.kind {
        // Escaped like any other body text: the `#` this adds is the only Markdown
        // in the result, so a heading whose own text begins `#` or `|` cannot open a
        // second construct inside it.
        // Inline-escaped only: the `#` this adds already claims the line, so a
        // leading `5.` in the heading's own text is text, not a list marker.
        Kind::Heading(h) => flatten(join_lines_with(range, |_, l| escape_inline(&l.text)))
            .map(|flat| format!("{} {}", "#".repeat(h.level), flat)),
        Kind::Paragraph => {
            let joined = join_lines_with(range, emphasize(0));
            let trimmed = joined.trim();
            // Every line of the paragraph starts a line of output, so each one can
            // open a block construct.
            (!trimmed.is_empty()).then(|| defuse_block_openers(trimmed).into_owned())
        }
        // The marker word is dropped from the first line and re-emitted as
        // Markdown, so `• text` becomes `- text` and `3. text` keeps its `3.`.
        Kind::Item { level, marker } => flatten(join_lines_with(range, emphasize(1))).map(|flat| {
            // The item is one flattened line behind the marker this re-emits, so
            // only its own content can open a nested construct.
            format!(
                "{}{} {}",
                lists::indent(*level),
                marker.render(),
                defuse_block_openers(&flat)
            )
        }),
    }
}

/// Extract text with structure: the drop-in replacement for
/// [`crate::text::extract_text`] at prose call sites.
pub fn structured_text<C: Borrow<Char>>(
    chars: &[C],
    tol: TextTolerance,
    style: BodyStyle,
) -> String {
    lines_to_markdown(&extract_lines(chars, tol), style)
}

#[cfg(test)]
#[path = "structure_tests.rs"]
mod tests;

#[cfg(test)]
mod block_tests {
    use super::*;

    fn mk_line(text: &str, top: f64, size: f64, bold: f64) -> Line {
        Line {
            text: text.to_string(),
            x0: 72.0,
            x1: 300.0,
            top,
            bottom: top + size,
            size,
            bold,
            bold_words: vec![bold >= 0.99; text.split_whitespace().count()],
            hyphenated: false,
            upright: true,
            stream_first: 0,
        }
    }

    #[test]
    fn lines_to_blocks_emits_typed_blocks_with_bboxes() {
        let lines = vec![
            mk_line("Introduction", 72.0, 18.0, 1.0),
            mk_line("First body sentence here.", 110.0, 10.0, 0.0),
            mk_line("• Bullet point one", 140.0, 10.0, 0.0),
            mk_line("1. Ordered item", 156.0, 10.0, 0.0),
        ];
        let style = BodyStyle {
            size: 10.0,
            page_height: 800.0,
        };
        let blocks = lines_to_blocks(&lines, style);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].kind, ProseKind::Heading);
        assert_eq!(blocks[0].level, Some(1));
        assert_eq!(blocks[0].bbox, BBox::new(72.0, 72.0, 300.0, 90.0));
        assert_eq!(blocks[1].kind, ProseKind::Paragraph);
        assert_eq!(blocks[2].kind, ProseKind::ListItem);
        assert_eq!(blocks[2].ordered, Some(false));
        assert_eq!(blocks[3].kind, ProseKind::ListItem);
        assert_eq!(blocks[3].ordered, Some(true));
    }

    #[test]
    fn wrapped_heading_starting_with_year_stays_one_h1() {
        let lines = vec![
            mk_line("Author's Note to the", 134.0, 24.0, 1.0),
            mk_line("2021 Edition", 160.0, 24.0, 1.0),
            mk_line(
                "Body paragraph starts here with regular text.",
                227.0,
                11.0,
                0.0,
            ),
        ];
        let style = BodyStyle {
            size: 11.0,
            page_height: 663.0,
        };
        let blocks = lines_to_blocks(&lines, style);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].kind, ProseKind::Heading);
        assert_eq!(blocks[0].level, Some(1));
        assert_eq!(blocks[0].markdown, "# Author's Note to the 2021 Edition");
    }

    #[test]
    fn subheading_vetoes_prose_and_captions_but_keeps_numbered_headings() {
        let lines = vec![
            mk_line("5.1. Ethics and Governance", 100.0, 11.0, 1.0),
            mk_line("Figure 6.1.1: Survey phases (%)", 140.0, 11.0, 1.0),
            mk_line("below.", 180.0, 12.0, 0.0),
            mk_line("had to be:", 220.0, 12.0, 0.0),
            mk_line(
                "Ablation on different merge methods. From",
                260.0,
                11.0,
                1.0,
            ),
            mk_line("Plain body sentence filler line here.", 300.0, 11.0, 0.0),
        ];
        let style = BodyStyle {
            size: 11.0,
            page_height: 800.0,
        };
        let blocks = lines_to_blocks(&lines, style);
        assert_eq!(blocks[0].kind, ProseKind::Heading);
        assert_eq!(blocks[0].markdown, "### 5.1. Ethics and Governance");
        for b in &blocks[1..] {
            assert_eq!(
                b.kind,
                ProseKind::Paragraph,
                "should not be heading: {:?}",
                b.markdown
            );
        }
    }
}
