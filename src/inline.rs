//! Inline Markdown: bold emphasis, and the line join every block-level
//! renderer goes through.
//!
//! [`crate::text::Line`] carries a per-word bold flag, so a bold run-in lead-in
//! -- "**SoC (Arm A; control):** Platinum-based chemotherapy..." in the
//! clinical study reports -- can be recovered as `**...**`. The line's overall
//! `bold` *fraction* is what [`crate::structure`] uses to spot a heading; this
//! module is the finer-grained view of the same signal.
//!
//! Word granularity rather than char: a `**` cannot open in the middle of a word
//! without escaping, and PDFium's per-glyph weight is noisy enough inside subset
//! fonts that a char-exact run would emit `**` pairs around single letters.
//!
//! Italic is deliberately absent: it would need `FPDFText_GetFontInfo`'s flags,
//! which [`crate::pdf::extract_chars`] does not read, so [`crate::text::Char`]
//! has no italic field to work from.

use crate::geometry::LineSpan;
use crate::text::Line;
use std::borrow::Cow;

/// Join extracted lines, rejoining words split by a line-break hyphen.
///
/// A typesetter breaking "investigate" across lines emits "investi-" / "gate".
/// Naively joining with "\n" leaves the fragments separate, and once the
/// Markdown is reflowed the hyphen reads as a missing space. Where PDFium
/// flagged the trailing hyphen as a line-break hyphen (see
/// [`crate::text::Char::line_break_hyphen`]), drop it and concatenate the two
/// halves with no separator.
///
/// PDFium flags *every* trailing line-end hyphen (including literal ASCII `'-'`
/// in compounds like `"non-\nprednisone"` or `"self-\ncontained"`) as
/// `line_break_hyphen`. For unambiguously hyphenated standalone prefixes we keep
/// the hyphen and join without inserting a newline; otherwise we drop the soft
/// hyphen and concatenate the two halves into one word. A following capital or
/// digit signals a new sentence or item, so the line break is preserved.
///
/// Takes a slice so [`crate::structure`] can join a sub-range of a slice's lines
/// (one paragraph, one heading) through this same logic rather than
/// reimplementing the hyphen rule.
pub(crate) fn join_lines(lines: &[Line]) -> String {
    join_lines_with(lines, |_, l| Cow::Borrowed(&l.text))
}

/// Like [`join_lines`], also returning per-line [`LineSpan`]s with Unicode scalar
/// (`char`) offsets into the joined string.
pub(crate) fn join_lines_tracked(lines: &[Line]) -> (String, Vec<LineSpan>) {
    join_lines_with_spans(lines, |_, l| Cow::Borrowed(&l.text))
}

/// [`join_lines`] over caller-rendered line text. `text_of` receives each line's
/// index *within `lines`* so a renderer can treat the first line specially (a
/// list item drops its marker word there).
///
/// Returns [`Cow`] rather than `String` so the flat path -- table cells and the
/// vector-figure text veto, both hot -- still borrows `line.text` instead of
/// allocating a copy of every line.
pub(crate) fn join_lines_with<'a, F>(lines: &'a [Line], text_of: F) -> String
where
    F: Fn(usize, &'a Line) -> Cow<'a, str>,
{
    let mut out = String::new();
    // Whether the line just appended ended in a line-break hyphen.
    let mut prev_hyphenated = false;
    for (i, line) in lines.iter().enumerate() {
        let text = text_of(i, line);
        let next_is_lowercase = text.chars().next().is_some_and(char::is_lowercase);
        if prev_hyphenated && out.ends_with('-') && next_is_lowercase {
            // PDFium flags *every* trailing line-end hyphen (including literal ASCII
            // '-' in compounds like "non-\nprednisone" or "self-\ncontained") as
            // `line_break_hyphen`. Keep the hyphen for unambiguously hyphenated
            // standalone prefixes so compounds survive line wraps without a newline.
            // Narrow exclusion for "non-\netheless" (one word) so "non-\nethical"
            // and "non-\nethyl" retain their compound hyphen.
            let prev_word = out
                .strip_suffix('-')
                .and_then(|s| s.rsplit(|c: char| !c.is_alphabetic()).next())
                .unwrap_or("");
            let keep_compound_hyphen = (prev_word.eq_ignore_ascii_case("self")
                && text.chars().take_while(|c| c.is_lowercase()).count() >= 2)
                || (prev_word.eq_ignore_ascii_case("non")
                    && text.chars().take_while(|c| c.is_lowercase()).count() >= 4
                    && !text.starts_with("etheless"));
            if !keep_compound_hyphen {
                out.pop(); // drop the soft hyphen; the two halves become one word
            }
        } else if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&text);
        prev_hyphenated = line.hyphenated;
    }
    out
}

/// Like [`join_lines_with`], also returning per-line [`LineSpan`]s with Unicode
/// scalar (`char`) offsets into the joined string.
pub(crate) fn join_lines_with_spans<'a, F>(lines: &'a [Line], text_of: F) -> (String, Vec<LineSpan>)
where
    F: Fn(usize, &'a Line) -> Cow<'a, str>,
{
    let mut out = String::new();
    let mut spans: Vec<LineSpan> = Vec::with_capacity(lines.len());
    let mut char_len = 0usize;
    let mut prev_hyphenated = false;
    for (i, line) in lines.iter().enumerate() {
        let text = text_of(i, line);
        let next_is_lowercase = text.chars().next().is_some_and(char::is_lowercase);
        if prev_hyphenated && out.ends_with('-') && next_is_lowercase {
            let prev_word = out
                .strip_suffix('-')
                .and_then(|s| s.rsplit(|c: char| !c.is_alphabetic()).next())
                .unwrap_or("");
            let keep_compound_hyphen = (prev_word.eq_ignore_ascii_case("self")
                && text.chars().take_while(|c| c.is_lowercase()).count() >= 2)
                || (prev_word.eq_ignore_ascii_case("non")
                    && text.chars().take_while(|c| c.is_lowercase()).count() >= 4
                    && !text.starts_with("etheless"));
            if !keep_compound_hyphen {
                out.pop();
                char_len = char_len.saturating_sub(1);
                if let Some(prev_span) = spans.last_mut() {
                    if prev_span.char_end > prev_span.char_start {
                        prev_span.char_end -= 1;
                    }
                }
            }
        } else if !out.is_empty() {
            out.push('\n');
            char_len += 1;
        }
        let char_start = char_len;
        let added_chars = text.chars().count();
        out.push_str(&text);
        char_len += added_chars;
        spans.push(LineSpan {
            bbox: [line.x0, line.top, line.x1, line.bottom],
            char_start,
            char_end: char_len,
        });
        prev_hyphenated = line.hyphenated;
    }
    (out, spans)
}

/// Characters that change meaning inside a line of Markdown.
///
/// `<` is in the list for more than autolinks: extracted text containing `<!--`
/// would otherwise forge a comment and swallow the rest of the document.
const INLINE_ACTIVE: &[char] = &['\\', '*', '_', '`', '[', ']', '<'];

/// Escape the characters that change the meaning of a *span* of Markdown.
///
/// Preserves every space, which is load-bearing: [`emphasized_from`] splits the
/// escaped line on `' '` and pairs the result with [`Line::bold_words`]
/// positionally.
///
/// Deliberately NOT applied on the flat `--no-structure` path: that mode exists to
/// emit plain text for a like-for-like diff, and backslashes would defeat it.
/// Table cells are likewise excluded -- [`crate::markdown::table_to_markdown`]
/// does its own `|` escaping, and doubling up would corrupt them.
pub(crate) fn escape_inline(text: &str) -> Cow<'_, str> {
    if !text.contains(INLINE_ACTIVE) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if INLINE_ACTIVE.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    Cow::Owned(out)
}

/// Escape a leading block-construct marker on every line of an assembled block,
/// so body text is not re-read as a heading, block quote, table, code fence or
/// list item.
///
/// This is the class that actually matters: it changes the *shape* of the output,
/// not just a span's styling. Applied once per assembled block rather than per
/// word, because whether a marker opens a block depends on it starting a line --
/// `5.` beginning a paragraph opens a list, while the same `5.` inside a `## `
/// heading is just text, and escaping it there produced `## 5\. ETHICS`.
pub(crate) fn defuse_block_openers(text: &str) -> Cow<'_, str> {
    if !text.lines().any(|l| block_marker_len(l) > 0) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let at = block_marker_len(line);
        if at == 0 {
            out.push_str(line);
            continue;
        }
        // One backslash in front of the character that opens the construct defuses
        // the whole line.
        out.push_str(&line[..at - 1]);
        out.push('\\');
        out.push_str(&line[at - 1..]);
    }
    out.into()
}

/// Byte length of a leading block-construct marker, or 0 when the line does not
/// open one. The returned length ends at the character that must be escaped.
fn block_marker_len(text: &str) -> usize {
    let indent = text.len() - text.trim_start_matches(' ').len();
    // More than 3 spaces is an indented code block, which this crate never emits
    // and which a leading marker cannot escape out of anyway.
    if indent > 3 {
        return 0;
    }
    let rest = &text[indent..];
    let Some(first) = rest.chars().next() else {
        return 0;
    };
    // Unconditional openers.
    if matches!(first, '#' | '>' | '|') {
        return indent + 1;
    }
    // Fences and setext underlines: a run of the same char.
    for (ch, min) in [('`', 3), ('~', 3), ('=', 3), ('-', 3)] {
        if first == ch && rest.chars().take_while(|c| *c == ch).count() >= min {
            return indent + 1;
        }
    }
    // Bullet markers only count when followed by a space.
    if matches!(first, '-' | '+' | '*') && rest[first.len_utf8()..].starts_with(' ') {
        return indent + 1;
    }
    // Ordered markers: digits then `.` or `)` then a space.
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let after = &rest[digits..];
        if (after.starts_with('.') || after.starts_with(')')) && after[1..].starts_with(' ') {
            // Escape the delimiter, not the digits: `1\. text`.
            return indent + digits + 1;
        }
    }
    0
}

/// The line's text with its first `skip_words` words dropped, Markdown-escaped.
pub(crate) fn words_from(line: &Line, skip_words: usize) -> Cow<'_, str> {
    let escaped = escape_inline(&line.text);
    if skip_words == 0 {
        return escaped;
    }
    Cow::Owned(
        escaped
            .split(' ')
            .skip(skip_words)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// The line's text with maximal runs of bold words wrapped in `**`, skipping the
/// first `skip_words` words entirely (a list item's marker).
///
/// Falls back to [`words_from`] when:
/// - the line has no *contrast* -- every word bold, or none. All-bold is not
///   emphasis: it is a heading (already marked as one, or demoted for a reason
///   `**` would not fix), or a face the document uses for a whole run, such as
///   the monospace code blocks in "wikipedia_rust_language.pdf" whose comment
///   lines PDFium reports at weight 600. Emphasis only means anything against
///   roman text on the same line.
/// - the bold flags have gone out of step with the words.
/// - the line ends in a line-break hyphen -- a closing `**` between "investi-"
///   and "gate" would stop [`join_lines_with`] rejoining the word, and keeping
///   the word intact matters more than marking it.
pub(crate) fn emphasized_from(line: &Line, skip_words: usize) -> Cow<'_, str> {
    // Escaped up front, so the `**` inserted below is the only unescaped Markdown
    // in the result. Escaping preserves spaces, so the word count -- and therefore
    // the pairing with `bold_words` -- is unchanged.
    let escaped = escape_inline(&line.text);
    let words: Vec<&str> = escaped.split(' ').collect();
    let mut marked = line.bold_words.iter().skip(skip_words);
    let contrast = marked.any(|b| *b) && line.bold_words.iter().skip(skip_words).any(|b| !*b);
    if line.hyphenated || line.bold_words.len() != words.len() || !contrast {
        return words_from(line, skip_words);
    }

    let mut out = String::with_capacity(escaped.len() + 8);
    let mut i = skip_words;
    while i < words.len() {
        let is_bold = line.bold_words[i];
        let mut j = i + 1;
        while j < words.len() && line.bold_words[j] == is_bold {
            j += 1;
        }
        if i > skip_words {
            out.push(' ');
        }
        // Never wrap standalone math/symbol/punctuation runs (e.g., TeX CMSY10
        // minus signs) in `**...**`. Runs containing at least one alphanumeric
        // character keep their punctuation inside the emphasis span.
        let wrap = is_bold
            && words[i..j]
                .iter()
                .any(|w| w.chars().any(char::is_alphanumeric));
        if wrap {
            out.push_str("**");
        }
        for (k, word) in words[i..j].iter().enumerate() {
            if k > 0 {
                out.push(' ');
            }
            out.push_str(word);
        }
        if wrap {
            out.push_str("**");
        }
        i = j;
    }
    Cow::Owned(out)
}

#[cfg(test)]
#[path = "inline_tests.rs"]
mod tests;
