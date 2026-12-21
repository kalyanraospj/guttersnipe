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

use crate::geometry::{BBox, LineSpan};
use crate::inline::{
    defuse_block_openers, emphasized_from, escape_inline, join_lines, join_lines_tracked,
    join_lines_with,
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
/// Two heading lines merge into one heading only if their font sizes stay
/// within this ratio. Prevents merging a smaller unbolded breadcrumb/kicker
/// line into a larger title immediately below it (e.g. 11pt vs 17pt).
const MAX_MERGE_SIZE_RATIO: f64 = 1.15;
/// Top and bottom fraction of the page where running heads and footers live; no
/// heading is marked there. 0.07 of a 792pt page is 55pt, which clears the
/// measured running heads at 36.7 and 48.3 and the footer at 746.
const MARGIN_BAND: f64 = 0.07;
/// Minimum ink chars required outside tables/figures before switching a page's
/// [`BodyStyle`] from whole-page chars to prose-only chars. Avoids letting a
/// single short title on a table-only page become its own modal size.
pub const MIN_PROSE_BODY_INK: usize = 60;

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

/// Compact typographic metadata emitted per heading block for document-wide
/// `O(H)` heading-tier normalization in the orchestrator. Passed in worker IPC
/// alongside [`crate::page::PageResult`] without altering the public
/// [`crate::page::DocumentBlock`] JSON/PyO3 schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeadingStyleMeta {
    /// Heading level emitted by the per-page pass (`1..=6`).
    pub raw_level: u8,
    /// Dominant font size rounded to tenths of a point (`(size * 10.0).round()`).
    pub size_tenths: u32,
    /// True when the heading's ink is predominantly bold.
    pub is_bold: bool,
    /// True when classified by font size rather than bold-at-body-size.
    pub by_size: bool,
    /// Leading section-number depth (`"2."` -> `Some(1)`, `"2.1"` -> `Some(2)`).
    pub numbered_depth: Option<u8>,
}

/// A heading candidate: its level, signal, and style metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Heading {
    level: usize,
    /// Found by font size (rather than by bold). Only these need the local
    /// contrast gate; a bold heading is body-size by definition, so contrast
    /// against its neighbours says nothing about it.
    by_size: bool,
    size_tenths: u32,
    is_bold: bool,
    numbered_depth: Option<u8>,
}

fn size_to_tenths(size: f64) -> u32 {
    if !size.is_finite() || size <= 0.0 {
        return 0;
    }
    (size * 10.0).round().clamp(0.0, u32::MAX as f64) as u32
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
    if trimmed.ends_with('.') && words >= 5 && !ends_with_paren_year(trimmed) {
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

/// True when a heading ends with a parenthesized year or year span followed
/// by a period (e.g. `"... Johannes Kepler (1571–1630)."` or `"(c. 1600)."`).
/// Rejects bare numeric citations like `(1).` or `(12).` by requiring at least
/// one contiguous 4-digit year run.
fn ends_with_paren_year(trimmed: &str) -> bool {
    trimmed.ends_with(").")
        && trimmed.rfind('(').is_some_and(|open| {
            let inner = &trimmed[open + 1..trimmed.len() - 2];
            if inner.is_empty() {
                return false;
            }
            let mut digit_run = 0usize;
            let mut has_year = false;
            for c in inner.chars() {
                if c.is_ascii_digit() {
                    digit_run += 1;
                    if digit_run >= 4 {
                        has_year = true;
                    }
                } else if matches!(c, '-' | '–' | ' ' | 'c' | '.') {
                    digit_run = 0;
                } else {
                    return false;
                }
            }
            has_year
        })
}

/// True for displayed math equations promoted by slightly taller math symbol
/// fonts (e.g. `"M = + O(hp+1)."` where math punctuation sits slightly above
/// body size).
fn is_math_equation_line(text: &str) -> bool {
    let t = text.trim();
    if !t.contains(" = ") {
        return false;
    }
    let has_math_op = t.contains(" + ")
        || t.contains(" − ")
        || t.contains(" - ")
        || t.contains(" / ")
        || t.contains(" × ")
        || t.contains('∗');
    if !has_math_op {
        return false;
    }
    // Keep prose/title equations like "Cost = Revenue - Expense" that carry
    // multiple longer alphabetic words.
    let long_words = t
        .split_whitespace()
        .filter(|w| w.chars().filter(char::is_ascii_alphabetic).count() >= 4)
        .count();
    long_words <= 1
}

/// True when a line ends with a dot/ellipsis leader (or spaced dot + trailing
/// page number, e.g. `"SECTION NAME . 80"`).
fn has_toc_dot_leader(text: &str) -> bool {
    if text.contains("....") || text.contains("……") || text.matches('…').count() >= 3 {
        return true;
    }
    // Spaced dot + trailing 1..=4 digit page number (e.g. `"STATISTICS . 80"`).
    if let Some((before_num, num)) = text.trim_end().rsplit_once(char::is_whitespace) {
        if (1..=4).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()) {
            let trimmed_before = before_num.trim_end();
            if trimmed_before.ends_with(" .")
                || trimmed_before.ends_with("..")
                || trimmed_before.ends_with('…')
            {
                return true;
            }
        }
    }
    false
}

/// True when a line resembles a Table of Contents entry (dot leader, or >= 3
/// words ending in a trailing 1..=4 digit page number).
fn is_toc_like_line(text: &str) -> bool {
    let t = text.trim();
    if has_toc_dot_leader(t) {
        return true;
    }
    let mut parts = t.split_whitespace().rev();
    let Some(last) = parts.next() else {
        return false;
    };
    let word_count = 1 + parts.count();
    let is_page_num = (1..=4).contains(&last.len())
        && last.bytes().all(|b| b.is_ascii_digit())
        && !matches!(last.parse::<u16>(), Ok(1900..=2099));
    word_count >= 3 && is_page_num
}

/// True when a slice has enough TOC entries to be a Table of Contents block.
fn is_toc_dense_slice(lines: &[Line], kept: &[usize]) -> bool {
    if kept.len() < 6 {
        return false;
    }
    let toc_lines = kept
        .iter()
        .filter(|&&i| is_toc_like_line(&lines[i].text))
        .count();
    toc_lines >= 5 && (toc_lines as f64 / kept.len() as f64) >= 0.30
}

/// True when a heading text is itself a TOC/index title that should be kept
/// even inside a TOC-dense slice.
fn is_toc_title(text: &str) -> bool {
    let lower = text.trim().trim_end_matches(':').to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "contents" | "table of contents" | "index" | "list of tables" | "list of figures"
    )
}

/// True for standalone all-caps section divider labels at body size, such as
/// `"CHAPTER 1."`, `"PART II."`, `"SECTION 3."`, or `"APPENDIX A."`.
fn is_standalone_section_label(text: &str) -> bool {
    let mut it = text.split_whitespace();
    let (Some(kw), Some(num), None) = (it.next(), it.next(), it.next()) else {
        return false;
    };
    if !matches!(kw, "CHAPTER" | "PART" | "SECTION" | "APPENDIX") {
        return false;
    }
    let num = num
        .strip_suffix('.')
        .or_else(|| num.strip_suffix(':'))
        .unwrap_or(num);
    if num.is_empty() || num.len() > 8 {
        return false;
    }
    let all_digits = num.bytes().all(|b| b.is_ascii_digit());
    let all_roman = num
        .bytes()
        .all(|b| matches!(b, b'I' | b'V' | b'X' | b'L' | b'C' | b'D' | b'M'));
    let single_letter = num.len() == 1 && num.bytes().all(|b| b.is_ascii_uppercase());
    all_digits || all_roman || single_letter
}

/// True for an all-caps numbered section heading whose body text sits slightly
/// below body size (e.g. `"3. RECOLLECTION OF NATIONAL INITIATIVES"` where
/// only the leading `"3."` is larger).
fn is_numbered_all_caps_heading(text: &str) -> bool {
    let t = text.trim();
    if t.chars().count() > 80 {
        return false;
    }
    if t.ends_with(',') || t.ends_with(';') || t.ends_with('.') {
        return false;
    }
    let Some((token, rest)) = t.split_once(char::is_whitespace) else {
        return false;
    };
    if !token.ends_with('.') || !matches!(numbering_depth(t), Some(1..=3)) {
        return false;
    }
    let rest = rest.trim();
    let mut alpha = 0usize;
    for c in rest.chars() {
        if c.is_alphabetic() {
            if !c.is_uppercase() {
                return false;
            }
            alpha += 1;
        }
    }
    alpha >= 4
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
    // Dot leaders (ASCII, spaced already collapsed by `text::chars_to_words`,
    // Unicode ellipsis, or spaced dot + page number): a TOC entry, not a heading.
    if has_toc_dot_leader(text) {
        return None;
    }
    // A bulleted item is a list item even when it is short and wholly bold, which
    // would otherwise score as a heading. Ordered markers are deliberately NOT
    // rejected here: "5. ETHICS" is a numbered heading, not a list.
    if lists::starts_with_bullet(text) {
        return None;
    }
    let ratio = line.size / style.size;
    let is_bold = line.bold >= HEADING_BOLD_FRACTION;
    // Running heads and footers repeat the document title in the margins; they
    // are structurally noise even when they are set in bold or slightly larger
    // than small table/chart text.
    if style.page_height > 0.0 {
        let band = MARGIN_BAND * style.page_height;
        // Skip negative `top` (non-zero CropBox origin where the glyph is already
        // verified inside the visible CropBox by `extract_chars_in_box`).
        let in_top_band = line.top >= 0.0 && line.top <= band;
        let in_bottom_band = line.bottom >= style.page_height - band;
        if in_bottom_band && (ratio < H1_RATIO || line.top >= style.page_height - band) {
            return None;
        }
        if in_top_band && (ratio < H2_RATIO || (!is_bold && ratio < H1_RATIO)) {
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
    } else if is_bold && ratio >= BOLD_MIN_RATIO {
        if is_caption_line(text) {
            return None;
        }
        (BOLD_HEADING_LEVEL, false)
    } else if (ratio >= BOLD_MIN_RATIO && is_standalone_section_label(text))
        || (ratio >= 0.90 && is_numbered_all_caps_heading(text))
    {
        (BOLD_HEADING_LEVEL, false)
    } else {
        return None;
    };
    // Section numbering refinement happens once per *merged* heading block in
    // `demote_invalid_headings`, not per line: otherwise line 2 of a wrapped
    // heading (e.g. "2021 Edition" or "2 Overview") would get a different level
    // and split a single heading into two.
    Some(Heading {
        level,
        by_size,
        size_tenths: size_to_tenths(line.size),
        is_bold,
        numbered_depth: None,
    })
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
    /// Per-line bounding boxes and Unicode `char` offsets inside `text`.
    pub lines: Vec<LineSpan>,
}

fn build_blocks(lines: &[Line], kept: &[usize], style: BodyStyle) -> Vec<Block> {
    let stats = SliceStats::new(lines, kept, style);
    let cand: Vec<Option<Heading>> = kept
        .iter()
        .map(|&i| heading_level(&lines[i], style))
        .collect();
    let toc_dense = is_toc_dense_slice(lines, kept);

    let mut blocks = split_runs(lines, kept, &cand);
    demote_invalid_headings(lines, kept, &mut blocks, style, toc_dense);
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
    lines_to_blocks_with_styles(lines, style).0
}

/// Adjust per-line char spans from `raw` after `.trim()` (and 1-to-1 `\n -> ' '`
/// replacement), dropping any spans that become empty.
fn adjust_line_spans(raw: &str, spans: Vec<LineSpan>, final_text: &str) -> Vec<LineSpan> {
    let trim_lead = raw.chars().take_while(|c| c.is_whitespace()).count();
    let max_len = final_text.chars().count();
    spans
        .into_iter()
        .filter_map(|sp| {
            let char_start = sp.char_start.saturating_sub(trim_lead).min(max_len);
            let char_end = sp.char_end.saturating_sub(trim_lead).min(max_len);
            (char_end > char_start).then_some(LineSpan {
                bbox: sp.bbox,
                char_start,
                char_end,
            })
        })
        .collect()
}

/// Extract structured prose blocks alongside compact [`HeadingStyleMeta`] for
/// every emitted heading (in reading order).
pub(crate) fn lines_to_blocks_with_styles(
    lines: &[Line],
    style: BodyStyle,
) -> (Vec<ProseBlock>, Vec<HeadingStyleMeta>) {
    if !structure_enabled() || !usable_size(style.size) {
        let (joined, raw_spans) = join_lines_tracked(lines);
        let trimmed = joined.trim();
        if trimmed.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let line_spans = adjust_line_spans(&joined, raw_spans, trimmed);
        return (
            vec![ProseBlock {
                kind: ProseKind::Paragraph,
                bbox: lines_bbox(lines),
                level: None,
                ordered: None,
                text: trimmed.to_string(),
                markdown: trimmed.to_string(),
                lines: line_spans,
            }],
            Vec::new(),
        );
    }
    let kept: Vec<usize> = (0..lines.len())
        .filter(|&i| !lines[i].text.trim().is_empty())
        .collect();
    if kept.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let blocks = build_blocks(lines, &kept, style);
    let mut out = Vec::with_capacity(blocks.len());
    let mut heading_styles = Vec::new();
    for b in &blocks {
        let Some(markdown) = render(lines, b) else {
            continue;
        };
        let range = &lines[b.start..=b.end];
        let (raw_text, raw_spans) = join_lines_tracked(range);
        let (kind, level, ordered, text) = match &b.kind {
            Kind::Heading(h) => {
                heading_styles.push(HeadingStyleMeta {
                    raw_level: h.level.min(MAX_HEADING_DEPTH) as u8,
                    size_tenths: h.size_tenths,
                    is_bold: h.is_bold,
                    by_size: h.by_size,
                    numbered_depth: h.numbered_depth,
                });
                (
                    ProseKind::Heading,
                    Some(h.level),
                    None,
                    raw_text.replace('\n', " ").trim().to_string(),
                )
            }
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
        let line_spans = adjust_line_spans(&raw_text, raw_spans, &text);
        out.push(ProseBlock {
            kind,
            bbox: lines_bbox(range),
            level,
            ordered,
            text,
            markdown,
            lines: line_spans,
        });
    }
    (out, heading_styles)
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
/// dropped blank line, at a gap too wide for a wrapped heading, and when
/// adjacent heading lines differ materially in font size.
fn split_runs(lines: &[Line], kept: &[usize], cand: &[Option<Heading>]) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for (p, &i) in kept.iter().enumerate() {
        let same_run = out.last().is_some_and(|b| {
            let prev_p = p - 1; // `out` is nonempty, so p > 0
            let same_class = match (cand[prev_p], cand[p]) {
                (None, None) => true,
                (Some(a), Some(c)) => a.level == c.level && a.by_size == c.by_size,
                _ => false,
            };
            if !same_class || b.end + 1 != i {
                return false;
            }
            if cand[p].is_some() {
                let prev = &lines[kept[prev_p]];
                let curr = &lines[i];
                if curr.top - prev.top > MAX_MERGE_PITCH_RATIO * curr.size {
                    return false;
                }
                let (min_sz, max_sz) = (prev.size.min(curr.size), prev.size.max(curr.size));
                if min_sz > 0.0 && max_sz / min_sz > MAX_MERGE_SIZE_RATIO {
                    return false;
                }
                let bold_mismatch =
                    (prev.bold >= HEADING_BOLD_FRACTION) != (curr.bold >= HEADING_BOLD_FRACTION);
                if bold_mismatch && min_sz > 0.0 && max_sz / min_sz > 1.05 {
                    return false;
                }
            }
            true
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

/// Apply the run-level heading checks: length caps, caption/prose/TOC vetoes
/// across all levels, and local contrast for the size-based path.
fn demote_invalid_headings(
    lines: &[Line],
    kept: &[usize],
    blocks: &mut [Block],
    style: BodyStyle,
    toc_dense: bool,
) {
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
        // Single-letter drop caps ("T", "I") and bare page numbers ("4", "49", "6.")
        // are vetoed per merged heading block (not per line) so a wrapped heading
        // continuation like "(1571-1630)." stays attached to its title.
        if merged_text.chars().filter(|c| c.is_alphabetic()).count() < 2 {
            blocks[bi].kind = Kind::Paragraph;
            continue;
        }
        // Apply caption, lowercase-start, and trailing comma/semicolon vetoes
        // across ALL heading levels so table captions (`Table 16.5...`) and
        // lowercase prose fragments (`cropping.`) cannot inflate to `#` on
        // table-heavy pages. Reserve the stricter `looks_like_prose_sentence`
        // veto (trailing period at >= 5 words, mid-sentence `. `) for `h.level >= 3`
        // so textbook H1/H2 titles ending in a period (e.g. "Orion Region at
        // Different Wavelengths.") survive.
        let trimmed_merged = merged_text.trim();
        let starts_lower = trimmed_merged
            .chars()
            .find(|c| c.is_alphabetic())
            .is_some_and(|c| c.is_ascii_lowercase());
        let trailing_clause = trimmed_merged.ends_with(',') || trimmed_merged.ends_with(';');
        let is_all_caps = !trimmed_merged.chars().any(char::is_lowercase);
        let very_long_sentence = trimmed_merged.ends_with('.')
            && trimmed_merged.split_whitespace().count() >= 10
            && !ends_with_paren_year(trimmed_merged)
            && !is_all_caps;
        if is_caption_line(&merged_text)
            || starts_lower
            || trailing_clause
            || very_long_sentence
            || (h.level >= 3 && looks_like_prose_sentence(&merged_text))
        {
            blocks[bi].kind = Kind::Paragraph;
            continue;
        }
        let run_size = run.iter().map(|l| l.size).fold(0.0f64, f64::max);
        let run_bold = run.iter().map(|l| l.bold).fold(0.0f64, f64::max) >= HEADING_BOLD_FRACTION;
        if h.by_size && !run_bold && is_math_equation_line(&merged_text) {
            blocks[bi].kind = Kind::Paragraph;
            continue;
        }
        // Inside a TOC-dense slice, demote sub-title entries (`Part I. Chapter
        // One...`) while keeping genuine TOC titles (`Contents`, `Table of
        // Contents`) and large `H1_RATIO` headings.
        if toc_dense
            && !is_toc_title(&merged_text)
            && usable_size(style.size)
            && run_size / style.size < H1_RATIO
        {
            blocks[bi].kind = Kind::Paragraph;
            continue;
        }
        let num_depth = numbering_depth(first_text);
        let refined_level = num_depth
            .map_or(h.level, |depth| h.level.max(depth + 1))
            .min(MAX_HEADING_DEPTH);
        blocks[bi].kind = Kind::Heading(Heading {
            level: refined_level,
            by_size: h.by_size,
            size_tenths: size_to_tenths(run_size),
            is_bold: run_bold,
            numbered_depth: num_depth.map(|d| d.min(u8::MAX as usize) as u8),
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

/// Normalize heading levels document-wide in `O(H)` time (plus `O(K log K)` over
/// the tiny set of distinct heading sizes).
///
/// First clusters distinct `size_tenths` values descending into size bands
/// (merging consecutive sizes within `max(0.8pt, 8%)` of the band anchor).
/// Within each size band, assigns strictly monotonic sub-tiers with bold
/// before regular so a slightly smaller bold heading (e.g. 13.8pt bold) always
/// shares the bold tier with 14.0pt bold above 14.0pt regular. When numbered
/// headings share a visual tier, deeper section numbers (`2.1` vs `2.`) are
/// indented relative to the shallowest depth in that tier. All output levels
/// are clamped to `1..=6`.
pub fn normalize_heading_tiers(styles: &[HeadingStyleMeta]) -> Vec<u8> {
    use std::collections::{BTreeMap, BTreeSet};
    if styles.is_empty() {
        return Vec::new();
    }
    // 1. Cluster distinct font sizes descending into size bands.
    let distinct_sizes: BTreeSet<u32> = styles.iter().map(|s| s.size_tenths).collect();
    let mut size_to_band: BTreeMap<u32, usize> = BTreeMap::new();
    let mut band_anchor = 0u32;
    let mut band_count = 0usize;
    for sz in distinct_sizes.into_iter().rev() {
        if band_count == 0 {
            band_anchor = sz;
            band_count = 1;
        } else {
            let tol = (band_anchor.saturating_mul(8) / 100).max(8);
            if band_anchor.saturating_sub(sz) > tol {
                band_anchor = sz;
                band_count += 1;
            }
        }
        size_to_band.insert(sz, band_count - 1);
    }

    // 2. Within each band, check which weights appear and assign bold -> regular.
    let mut band_has_bold = vec![false; band_count];
    let mut band_has_reg = vec![false; band_count];
    for s in styles {
        let b = size_to_band[&s.size_tenths];
        if s.is_bold {
            band_has_bold[b] = true;
        } else {
            band_has_reg[b] = true;
        }
    }
    let mut band_bold_tier = vec![0usize; band_count];
    let mut band_reg_tier = vec![0usize; band_count];
    let mut next_tier = 1usize;
    for b in 0..band_count {
        if band_has_bold[b] {
            band_bold_tier[b] = next_tier;
            next_tier += 1;
        }
        if band_has_reg[b] {
            band_reg_tier[b] = next_tier;
            next_tier += 1;
        }
    }
    let tier_of = |s: &HeadingStyleMeta| -> usize {
        let b = size_to_band[&s.size_tenths];
        if s.is_bold {
            band_bold_tier[b]
        } else {
            band_reg_tier[b]
        }
    };

    // 3. Track the shallowest numbered depth within each visual tier so `2.` (1)
    // and `2.1` (2) sharing one visual tier preserve their relative nesting.
    let mut tier_min_depth: BTreeMap<usize, u8> = BTreeMap::new();
    for s in styles {
        if let Some(d) = s.numbered_depth {
            let t = tier_of(s);
            tier_min_depth
                .entry(t)
                .and_modify(|cur| *cur = (*cur).min(d))
                .or_insert(d);
        }
    }

    styles
        .iter()
        .map(|s| {
            let t = tier_of(s);
            let depth_offset = match (s.numbered_depth, tier_min_depth.get(&t)) {
                (Some(d), Some(&min_d)) => d.saturating_sub(min_d) as usize,
                _ => 0,
            };
            (t + depth_offset).clamp(1, MAX_HEADING_DEPTH) as u8
        })
        .collect()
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
