//! Bullet and ordered list recovery.
//!
//! Lists are the one block-level structure the geometry signals in
//! [`crate::structure`] cannot see. Their giveaway is not the vertical gap --
//! measured inter-item gaps are 1.30x the line pitch in corpus doc A p5 and
//! 1.40x in "fallback_test_doc.pdf" p1, both under the 1.45x paragraph
//! threshold, which
//! is exactly why every item used to glue into one paragraph. It is the marker
//! glyph at the left edge, plus the hanging indent of the lines that continue it.
//!
//! PDFium hands the bullet over as its own text item (measured: `•` at x=84.96,
//! the body margin, with the item's text at x=106.32 and its continuations
//! hanging there too), so the marker is reliably word 0 of the line.

use crate::text::Line;
use std::collections::BTreeMap;

/// Glyphs that open a bulleted item. Matched only as a whole word, so `-5.2`
/// and an em-dash inside a sentence cannot trigger one.
const BULLETS: &[char] = &[
    '\u{2022}', // • bullet
    '\u{25CF}', // ● black circle
    '\u{25CB}', // ○ white circle
    '\u{25E6}', // ◦ white bullet
    '\u{25AA}', // ▪ black small square
    '\u{25AB}', // ▫ white small square
    '\u{2023}', // ‣ triangular bullet
    '\u{2043}', // ⁃ hyphen bullet
    '\u{2219}', // ∙ bullet operator
    '\u{00B7}', // · middle dot
    '\u{2013}', // – en dash
    '\u{2014}', // — em dash
    '-', '*',
];

/// The Unicode Private Use Area. Word sets its default bullet in the Symbol font,
/// whose glyphs have no real codepoints: PDFium reports the bullet on
/// corpus doc A p5 as `U+F0B7`, and the square bullet
/// of a nested level as `U+F0A7`. Any *standalone single-glyph word* from this
/// range at the head of a line is a dingbat, and a dingbat there is a bullet --
/// which is a far better rule than guessing at each font's private mapping.
///
/// (`pdf_inspector` normalises these to `U+2022`; PDFium hands over the raw
/// codepoint, so matching only `U+2022` found no bullets at all in this corpus.)
const PUA: std::ops::RangeInclusive<char> = '\u{E000}'..='\u{F8FF}';

/// Left edges within this many points are the same edge: real files wobble `x0`
/// by a fraction of a point, and the same value is used for the "does the next
/// line hang to the right" test so a jittering continuation is not read as one.
const X_EPS: f64 = 1.0;

/// Confirmed marker left edges within this many points share a nesting level,
/// so proportional right-aligned numerals ("1.", "7." vs "2.", "8.") do not
/// spawn phantom sub-items.
const NEST_TOL: f64 = 4.0;

/// Nesting levels emitted. Deeper markers all render at the third level: past
/// three, indent-derived depth is guesswork and a wrong level reads worse than a
/// flat one.
const MAX_LIST_DEPTH: usize = 3;

/// Spaces of indent per nesting level.
const INDENT_PER_LEVEL: usize = 2;

/// What a line's leading word marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Marker {
    /// A bullet glyph. Rendered as `-`, whichever glyph the file used.
    Bullet,
    /// An ordered marker, kept verbatim (`3.`, `b)`, `(iv)`) rather than
    /// renumbered, so a list that starts at 3 or continues across a page break
    /// still reads the way the document does.
    Ordered(String),
}

impl Marker {
    /// The Markdown marker to emit.
    pub(crate) fn render(&self) -> &str {
        match self {
            Marker::Bullet => "-",
            Marker::Ordered(m) => m,
        }
    }
}

/// One stretch of a block: either ordinary prose, or a single list item. Both
/// hold a contiguous, inclusive range of line indices, the invariant
/// [`crate::inline::join_lines_with`] needs to judge hyphenation across a pair.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Segment {
    Prose {
        start: usize,
        end: usize,
    },
    Item {
        start: usize,
        end: usize,
        level: usize,
        marker: Marker,
    },
}

/// Whether this text opens with a bullet glyph. Used by [`crate::structure`] to
/// keep a short, wholly bold bullet item from being read as a heading.
pub(crate) fn starts_with_bullet(text: &str) -> bool {
    matches!(
        text.split_whitespace().next().and_then(parse_marker),
        Some(Marker::Bullet)
    )
}

/// Classify one whitespace-delimited word as a list marker.
///
/// ponytail: the marker has to be its own word, so a bullet set with no gap
/// after it (`•SoC`) is missed. Every bullet measured in this corpus is a
/// separate text item with a 20pt gap; revisit if a file glues them.
pub(crate) fn parse_marker(word: &str) -> Option<Marker> {
    let mut chars = word.chars();
    let first = chars.next()?;
    if chars.next().is_none() && (BULLETS.contains(&first) || PUA.contains(&first)) {
        return Some(Marker::Bullet);
    }

    // Ordered: `1.` `1)` `(1)` `a.` `b)` `(c)` `(iv)`.
    let (core, parenthesised) = match word.strip_prefix('(').and_then(|w| w.strip_suffix(')')) {
        Some(core) => (core, true),
        None => (
            word.strip_suffix('.').or_else(|| word.strip_suffix(')'))?,
            false,
        ),
    };
    if core.is_empty() {
        return None;
    }
    // Up to three digits: a list runs to 999, while a bare year ("2020.") at the
    // start of a sentence does not open one.
    let digits = core.len() <= 3 && core.bytes().all(|b| b.is_ascii_digit());
    let letter = core.len() == 1 && core.as_bytes()[0].is_ascii_alphabetic();
    // Roman numerals only inside parens: a bare `I.` is a name initial far more
    // often than it is a list marker.
    let roman =
        parenthesised && core.len() <= 5 && core.bytes().all(|b| b"ivxlcdmIVXLCDM".contains(&b));
    if digits || letter || roman {
        Some(Marker::Ordered(word.to_string()))
    } else {
        None
    }
}

/// Split one non-heading block into prose and list-item segments.
///
/// `inner` holds the block's line indices, which `structure::split_runs`
/// guarantees are consecutive. Returns `None` when nothing in the block is a
/// confirmed list item, so the caller keeps its existing paragraph path
/// untouched rather than re-deriving it here.
pub(crate) fn split_lists(lines: &[Line], inner: &[usize]) -> Option<Vec<Segment>> {
    let cand: Vec<Option<Marker>> = inner
        .iter()
        .map(|&i| {
            lines[i]
                .text
                .split_whitespace()
                .next()
                .and_then(parse_marker)
        })
        .collect();

    // A bullet glyph is unambiguous. An ordered marker needs corroboration --
    // a sibling item at the same left edge, or a continuation line hanging to
    // its right -- so that a sentence opening "1. " or "- " stays prose.
    let mut per_edge: BTreeMap<i64, usize> = BTreeMap::new();
    for (p, m) in cand.iter().enumerate() {
        if m.is_some() {
            *per_edge.entry(edge(lines[inner[p]].x0)).or_insert(0) += 1;
        }
    }
    let confirmed: Vec<bool> = cand
        .iter()
        .enumerate()
        .map(|(p, m)| match m {
            None => false,
            Some(Marker::Bullet) => true,
            Some(Marker::Ordered(_)) => {
                let x = lines[inner[p]].x0;
                per_edge.get(&edge(x)).copied().unwrap_or(0) >= 2
                    || inner.get(p + 1).is_some_and(|&j| lines[j].x0 > x + X_EPS)
            }
        })
        .collect();
    if !confirmed.iter().any(|c| *c) {
        return None;
    }

    // Nesting comes from the distinct left edges the confirmed markers sit at,
    // shallowest first, clustered within `NEST_TOL`.
    let confirmed_pos: Vec<usize> = confirmed
        .iter()
        .enumerate()
        .filter_map(|(p, c)| c.then_some(p))
        .collect();
    let edge_groups = crate::text::cluster_by(&confirmed_pos, |&p| lines[inner[p]].x0, NEST_TOL);
    let mut level_of_p = vec![0usize; inner.len()];
    for (lvl, grp) in edge_groups.iter().enumerate() {
        let clamped = lvl.min(MAX_LIST_DEPTH - 1);
        for &gi in grp {
            level_of_p[confirmed_pos[gi]] = clamped;
        }
    }

    let mut out: Vec<Segment> = Vec::new();
    let mut p = 0usize;
    while p < inner.len() {
        if !confirmed[p] {
            let start = p;
            while p < inner.len() && !confirmed[p] {
                p += 1;
            }
            out.push(Segment::Prose {
                start: inner[start],
                end: inner[p - 1],
            });
            continue;
        }
        let marker_x = lines[inner[p]].x0;
        let level = level_of_p[p];
        // The item runs on while its lines hang to the right of the marker.
        // A line back at or left of the marker ended the list; a confirmed
        // marker started the next item -- including a nested one, which is why
        // the marker test comes first.
        //
        // ponytail: an item wrapped with NO hanging indent loses its tail to the
        // following prose segment. Every wrapped item measured in this corpus
        // hangs (84.96 marker / 106.32 text); a flush-wrapped list would need
        // the slice's line pitch to tell a continuation from a new paragraph.
        let mut end = p;
        let mut q = p + 1;
        while q < inner.len() && !confirmed[q] && lines[inner[q]].x0 > marker_x + X_EPS {
            end = q;
            q += 1;
        }
        out.push(Segment::Item {
            start: inner[p],
            end: inner[end],
            level,
            marker: cand[p].clone().expect("confirmed implies a marker"),
        });
        p = q;
    }
    Some(out)
}

/// Indent for a nesting level.
pub(crate) fn indent(level: usize) -> String {
    " ".repeat(level * INDENT_PER_LEVEL)
}

/// Bucket a left edge to whole points so a fraction of a point of jitter does
/// not invent a nesting level.
fn edge(x0: f64) -> i64 {
    x0.round() as i64
}

#[cfg(test)]
#[path = "lists_tests.rs"]
mod tests;
