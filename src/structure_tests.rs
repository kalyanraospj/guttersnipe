//! Unit tests for [`super`]'s heading and paragraph recovery. Split into its own
//! file to keep `structure.rs` under the project's 500-line limit; included via
//! `#[path]` so it still compiles as `structure::tests` and can reach private
//! items.
//!
//! Every fixture reduces a geometry actually measured in this repo's corpus; the
//! document is named in each test so a threshold change can be re-measured
//! against the same page rather than re-guessed.

use super::*;

/// A line of `n` glyphs, `0.5 * size` wide each, starting at `x` on baseline
/// `top`. `bold` is the ink fraction, applied to whole glyphs; the per-word
/// flags are laid down on the *leading* words until that fraction is covered,
/// which is the shape a real run-in lead-in measures.
fn mkline(text: &str, x: f64, top: f64, size: f64, bold: f64) -> Line {
    let n = text.chars().filter(|c| !c.is_whitespace()).count().max(1);
    let target = (bold * n as f64).round() as usize;
    let mut covered = 0usize;
    let bold_words = text
        .split(' ')
        .map(|w| {
            let ink = w.chars().filter(|c| !c.is_whitespace()).count();
            let is_bold = ink > 0 && covered + ink <= target;
            if is_bold {
                covered += ink;
            }
            is_bold
        })
        .collect();
    Line {
        text: text.to_string(),
        x0: x,
        x1: x + n as f64 * size * 0.5,
        top,
        bottom: top + size,
        size,
        bold,
        bold_words,
        hyphenated: false,
        upright: true,
        // Stream order is irrelevant to these tests; every fixture line
        // reports the same position.
        stream_first: 0,
    }
}

/// Body text at 12pt on a US-Letter page, the clinical study report's geometry.
fn csr_style() -> BodyStyle {
    BodyStyle {
        size: 12.0,
        page_height: 792.0,
    }
}

/// `n` body lines at the given pitch, starting at `top`.
fn body_run(out: &mut Vec<Line>, n: usize, x: f64, top: f64, pitch: f64, size: f64) {
    for k in 0..n {
        out.push(mkline(
            "body text line here",
            x,
            top + k as f64 * pitch,
            size,
            0.0,
        ));
    }
}

fn ch(text: char, x0: f64, top: f64, size: f64, bold: bool) -> Char {
    Char {
        text,
        x0,
        x1: x0 + size * 0.5,
        top,
        bottom: top + size,
        upright: true,
        size,
        angle_deg: 0.0,
        rotated_bbox: None,
        bold,
        forced_word_start: false,
        line_break_hyphen: false,
    }
}

#[test]
fn test_body_style_is_modal_not_mean() {
    // One 24pt title word over a run of 12pt body text: the mean would sit
    // between and make every real heading ratio too small to fire.
    let mut chars: Vec<Char> = "TITLE"
        .chars()
        .map(|c| ch(c, 100.0, 50.0, 24.0, true))
        .collect();
    for k in 0..40 {
        chars.push(ch('a', 72.0 + k as f64, 100.0, 12.0, false));
    }
    let style = BodyStyle::from_page(&chars, 792.0);
    assert_eq!(style.size, 12.0);
    assert_eq!(style.page_height, 792.0);
}

#[test]
fn test_bold_body_size_line_is_a_heading() {
    // Corpus doc A p34: headings are 12pt BOLD on
    // 12pt body text, ratio 1.00. Font size sees nothing here, so without the
    // bold signal this document yields zero headings.
    let mut lines = vec![mkline("Disease Background", 72.0, 200.0, 12.0, 1.0)];
    body_run(&mut lines, 4, 72.0, 216.0, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(md.starts_with("### Disease Background\n\n"), "got {md:?}");
}

#[test]
fn test_bold_line_smaller_than_body_is_not_a_heading() {
    // Measured in the same document: a 10pt bold table header under 12pt body
    // text. Bold, but smaller than body, so it is a label -- not a heading.
    // This is what BOLD_MIN_RATIO defends.
    let mut lines = vec![mkline("Role Investigator name", 72.0, 200.0, 10.0, 1.0)];
    body_run(&mut lines, 3, 72.0, 214.0, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_size_ratio_levels_are_stable_across_pages() {
    // The SAME 14pt heading, on p29 where the page modal is 12pt (ratio 1.167)
    // and on p30 where a borderless table deflates the modal to 10pt
    // (ratio 1.40). Both must land on the same level, or a section heading
    // changes depth from one page to the next.
    let heading = |style: BodyStyle| {
        let mut lines = vec![mkline("5. ETHICS", 72.0, 200.0, 14.0, 0.0)];
        body_run(&mut lines, 3, 72.0, 220.0, 15.8, style.size);
        lines_to_markdown(&lines, style)
    };
    assert!(heading(csr_style()).starts_with("## 5. ETHICS"));
    assert!(heading(BodyStyle {
        size: 10.0,
        page_height: 792.0
    })
    .starts_with("## 5. ETHICS"));
}

#[test]
fn test_wrapped_heading_merges_into_one_line() {
    // "6. INVESTIGATORS AND STUDY ADMINISTRATIVE" / "STRUCTURE": measured 16.1pt
    // apart at 14pt type (1.15x), i.e. one heading that wrapped. Note the first
    // line stops 64pt short of the right margin in the real file, so a
    // "line ends full width" test would have split these.
    let mut lines = vec![
        mkline("6. INVESTIGATORS AND", 72.0, 200.0, 14.0, 0.0),
        mkline("STRUCTURE", 72.0, 216.1, 14.0, 0.0),
    ];
    body_run(&mut lines, 3, 72.0, 240.0, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(
        md.starts_with("## 6. INVESTIGATORS AND STRUCTURE\n\n"),
        "got {md:?}"
    );
}

#[test]
fn test_adjacent_distinct_headings_are_not_merged() {
    // "5. ETHICS" / "5.1 Ethics Review": measured 28.1pt apart at 14pt (2.0x).
    // 1.15 vs 2.0 straddles MAX_MERGE_PITCH_RATIO from both sides. Both are one
    // size in the file, so the section number is the only thing that says the
    // second nests inside the first -- see `numbering_depth`.
    let mut lines = vec![
        mkline("5. ETHICS", 72.0, 200.0, 14.0, 0.0),
        mkline("5.1 Ethics Review", 72.0, 228.1, 14.0, 0.0),
    ];
    body_run(&mut lines, 3, 72.0, 250.0, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(
        md.starts_with("## 5. ETHICS\n\n### 5.1 Ethics Review\n\n"),
        "got {md:?}"
    );
}

#[test]
fn test_numbering_depth_sets_heading_level() {
    // Corpus doc B (statistical methods appendix) numbers sections
    // four deep ("4.2.10.3 Adverse events of special interest"). One 14pt size
    // carries all of them, so only the number distinguishes the depths.
    let level = |text: &str| {
        let mut lines = vec![mkline(text, 72.0, 200.0, 14.0, 0.0)];
        body_run(&mut lines, 3, 72.0, 220.0, 15.8, 12.0);
        let md = lines_to_markdown(&lines, csr_style());
        md.chars().take_while(|c| *c == '#').count()
    };
    assert_eq!(level("5. ETHICS"), 2);
    assert_eq!(level("5.1 Ethics Review"), 3);
    assert_eq!(level("5.1.2 Independent Ethics Committee"), 4);
    assert_eq!(level("4.2.10.3 Adverse events of special interest"), 5);
    // Unnumbered headings keep their size-derived level.
    assert_eq!(level("ETHICS"), 2);
}

#[test]
fn test_numbering_never_promotes_above_the_size_tier() {
    // A numbered section set at title size stays a section: `#` is reserved for
    // the document's own title (see H1_RATIO), so depth 1 puts this on `##`.
    let mut lines = vec![mkline("1. INTRODUCTION", 72.0, 200.0, 20.0, 0.0)];
    body_run(&mut lines, 3, 72.0, 230.0, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(md.starts_with("## 1. INTRODUCTION"), "got {md:?}");
}

#[test]
fn test_measurement_is_not_a_heading() {
    // `numbering_depth("1.5 mg of drug...")` is Some(2), which is why it only
    // ever refines a line that is already a heading. At body size this is prose.
    let mut lines = vec![mkline(
        "1.5 mg of drug was administered daily",
        72.0,
        200.0,
        12.0,
        0.0,
    )];
    body_run(&mut lines, 3, 72.0, 215.8, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_page_top_title_is_a_heading() {
    // "sample_doc.pdf" p1: a 20pt title over 11pt body, sitting at top 46 on a
    // 792pt page -- inside the 55.4pt MARGIN_BAND. The band exists for running
    // heads, which are body-size; large type in it is a title.
    let style = BodyStyle {
        size: 11.0,
        page_height: 792.0,
    };
    let mut lines = vec![mkline(
        "Product Benchmark Overview & Performance Analysis",
        46.0,
        46.0,
        20.0,
        1.0,
    )];
    body_run(&mut lines, 4, 46.0, 112.0, 14.0, 11.0);
    let md = lines_to_markdown(&lines, style);
    assert!(
        md.starts_with("# Product Benchmark Overview & Performance Analysis\n\n"),
        "got {md:?}"
    );
}

#[test]
fn test_footer_at_page_bottom_is_still_not_a_heading() {
    // The other half of the band, at body size: measured footer at top 746 on a
    // 792pt page. Bold, so only the band rejects it.
    let lines = vec![
        mkline("body text here", 72.0, 300.0, 12.0, 0.0),
        mkline("Page 29 of 140", 72.0, 746.0, 12.0, 1.0),
    ];
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_bullet_list_becomes_markdown() {
    // Corpus doc A p5: bullets at x=84.96, item text
    // at 106.32, continuations hanging there. The inter-item gap is 1.30x the
    // pitch -- under PARA_GAP_RATIO -- so before list handling all three arms
    // glued into a single paragraph.
    let lines = vec![
        mkline(
            "\u{2022} SoC (Arm A; control): Platinum-based chemotherapy",
            84.96,
            100.0,
            12.0,
            0.0,
        ),
        mkline(
            "every 3 weeks for a maximum of 6 cycles.",
            106.32,
            113.7,
            12.0,
            0.0,
        ),
        mkline(
            "\u{2022} SoC + D (Arm B): Platinum-based chemotherapy Q3W",
            84.96,
            131.5,
            12.0,
            0.0,
        ),
        mkline("with 1120 mg durvalumab.", 106.32, 145.2, 12.0, 0.0),
    ];
    let md = lines_to_markdown(&lines, csr_style());
    assert_eq!(
        md,
        "- SoC (Arm A; control): Platinum-based chemotherapy every 3 weeks for a maximum of 6 cycles.\n\
         - SoC + D (Arm B): Platinum-based chemotherapy Q3W with 1120 mg durvalumab.",
        "got {md:?}"
    );
}

#[test]
fn test_ordered_list_keeps_its_numbers() {
    // "fallback_test_doc.pdf" p1: items flush at x=46, 21pt apart on a 15pt
    // pitch (1.40x) -- also under PARA_GAP_RATIO.
    let style = BodyStyle {
        size: 11.0,
        page_height: 792.0,
    };
    let lines = vec![
        mkline(
            "1. Fast execution using local pdfplumber extraction.",
            46.0,
            190.0,
            11.0,
            0.0,
        ),
        mkline(
            "2. Extraction of paragraphs based on block flow.",
            46.0,
            211.0,
            11.0,
            0.0,
        ),
        mkline(
            "3. Low latency and extremely low cost execution.",
            46.0,
            232.0,
            11.0,
            0.0,
        ),
    ];
    let md = lines_to_markdown(&lines, style);
    assert_eq!(
        md,
        "1. Fast execution using local pdfplumber extraction.\n\
         2. Extraction of paragraphs based on block flow.\n\
         3. Low latency and extremely low cost execution.",
        "got {md:?}"
    );
}

#[test]
fn test_nested_bullets_are_indented() {
    let lines = vec![
        mkline("\u{2022} Change from baseline in:", 336.0, 100.0, 10.0, 0.0),
        mkline(
            "\u{2022} Physical functioning score of the EORTC QLQ-C30",
            354.0,
            112.0,
            10.0,
            0.0,
        ),
        mkline(
            "\u{2022} Role functioning score of the EORTC QLQ-C30",
            354.0,
            124.0,
            10.0,
            0.0,
        ),
    ];
    let md = lines_to_markdown(
        &lines,
        BodyStyle {
            size: 10.0,
            page_height: 792.0,
        },
    );
    assert_eq!(
        md,
        "- Change from baseline in:\n\
         \u{20}\u{20}- Physical functioning score of the EORTC QLQ-C30\n\
         \u{20}\u{20}- Role functioning score of the EORTC QLQ-C30",
        "got {md:?}"
    );
}

#[test]
fn test_bold_run_in_becomes_emphasis() {
    // The lead-in this module's HEADING_BOLD_FRACTION comment names: bold label,
    // roman body. `mkline` lays the ink fraction on the leading words.
    let mut lines = vec![mkline(
        "Note. The study was conducted at 30 sites",
        72.0,
        200.0,
        12.0,
        0.15,
    )];
    body_run(&mut lines, 3, 72.0, 215.8, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(
        md.starts_with("**Note.** The study was conducted"),
        "got {md:?}"
    );
}

#[test]
fn test_all_bold_block_gets_no_emphasis() {
    // A wholly bold paragraph carries no contrast to mark, and it has already
    // been judged (and demoted) by the heading path.
    let long = "Every word of this block is set in bold face which makes the emphasis meaningless \
                and it runs past the heading length cap so it is demoted to prose"
        .to_string();
    let lines = vec![mkline(&long, 72.0, 200.0, 12.0, 1.0)];
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains("**"), "got {md:?}");
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_heading_gets_no_emphasis() {
    let mut lines = vec![mkline("Disease Background", 72.0, 200.0, 12.0, 1.0)];
    body_run(&mut lines, 4, 72.0, 216.0, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert_eq!(
        md.lines().next(),
        Some("### Disease Background"),
        "got {md:?}"
    );
}

#[test]
fn test_bold_bullet_item_is_not_a_heading() {
    // A short, wholly bold bullet scores as a bold-at-body-size heading unless
    // the marker guard in `heading_level` rejects it first.
    let lines = vec![
        mkline("\u{2022} Primary endpoint", 84.96, 200.0, 12.0, 1.0),
        mkline("\u{2022} Secondary endpoint", 84.96, 215.8, 12.0, 1.0),
    ];
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
    assert!(md.starts_with("- Primary endpoint"), "got {md:?}");
}

#[test]
fn test_local_contrast_vetoes_prose_on_a_deflated_page() {
    // Corpus doc A p30: a borderless table of 10pt
    // print deflates the page modal to 10pt, so this ordinary 12pt sentence
    // scores ratio 1.2 and would become a heading. Its neighbours are 12pt and
    // 14pt -- nothing smaller on either side -- which is the veto.
    let lines = vec![
        mkline("preceding sentence at body size", 72.0, 180.0, 12.0, 0.0),
        mkline(
            "Refer to Appendix 16.1.3 for the sample ICFs.",
            72.0,
            200.0,
            12.0,
            0.0,
        ),
        mkline("6. INVESTIGATORS", 72.0, 240.0, 14.0, 0.0),
    ];
    let md = lines_to_markdown(
        &lines,
        BodyStyle {
            size: 10.0,
            page_height: 792.0,
        },
    );
    assert!(!md.contains("# Refer to Appendix"), "got {md:?}");
    // The genuine 14pt heading below it still survives: it has a 12pt neighbour.
    assert!(md.contains("## 6. INVESTIGATORS"), "got {md:?}");
}

#[test]
fn test_long_large_type_run_is_not_a_heading() {
    // Four consecutive lines of large type is a pull quote or a title block, not
    // a heading -- and MAX_HEADING_LINES demotes the whole run rather than
    // marking the first three lines and orphaning the fourth.
    let mut lines = Vec::new();
    body_run(&mut lines, 4, 72.0, 200.0, 18.0, 14.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_long_single_large_line_is_not_a_heading() {
    // One line of large type, but 130 chars of it: past MAX_HEADING_CHARS, so a
    // large-type paragraph opener cannot pass for a heading.
    let long = "a".repeat(130);
    let lines = vec![
        mkline("body above", 72.0, 180.0, 12.0, 0.0),
        mkline(&long, 72.0, 200.0, 14.0, 0.0),
    ];
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_bold_run_in_lead_in_is_not_a_heading() {
    // "Note. The study was..." with only the lead-in bold: 0.2 of the line's
    // ink, well under HEADING_BOLD_FRACTION.
    let mut lines = vec![mkline(
        "Note. The study was conducted",
        72.0,
        200.0,
        12.0,
        0.2,
    )];
    body_run(&mut lines, 3, 72.0, 215.8, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_paragraph_break_from_gap() {
    // Measured: 15.8pt body pitch, 27.8pt paragraph gap (1.76x). A 1.25x gap is
    // inside the histogram's body spike and must NOT break.
    let breaks = |gap: f64| {
        let mut lines = Vec::new();
        body_run(&mut lines, 3, 72.0, 100.0, 15.8, 12.0);
        body_run(&mut lines, 3, 72.0, 100.0 + 2.0 * 15.8 + gap, 15.8, 12.0);
        lines_to_markdown(&lines, csr_style())
            .matches("\n\n")
            .count()
    };
    assert_eq!(breaks(27.8), 1, "1.76x paragraph gap did not break");
    assert_eq!(
        breaks(19.75),
        0,
        "1.25x line gap was treated as a paragraph"
    );
}

#[test]
fn test_paragraph_break_from_first_line_indent() {
    // Journal geometry ("Amelink 2014.pdf"): 9pt body, paragraphs marked by an
    // 11.9pt first-line indent with NO extra leading, so the gap signal is blind
    // to them.
    let style = BodyStyle {
        size: 9.0,
        page_height: 792.0,
    };
    let mut lines = Vec::new();
    body_run(&mut lines, 3, 40.0, 100.0, 11.0, 9.0);
    lines.push(mkline("indented first line", 51.9, 133.0, 9.0, 0.0));
    body_run(&mut lines, 2, 40.0, 144.0, 11.0, 9.0);
    let md = lines_to_markdown(&lines, style);
    assert_eq!(md.matches("\n\n").count(), 1, "got {md:?}");
    assert!(md.contains("\n\nindented first line\n"), "got {md:?}");
}

#[test]
fn test_hanging_indent_slice_does_not_break_every_line() {
    // A table of contents / hanging-indent list: about half the lines start past
    // the indent threshold (measured ~0.5 vs 0.08 for journal prose), so the
    // indent signal is switched off for the whole slice.
    let mut lines = Vec::new();
    for k in 0..6 {
        let top = 100.0 + k as f64 * 15.8;
        lines.push(mkline("item head", 72.0, top, 12.0, 0.0));
        lines.push(mkline("continuation", 100.0, top + 7.9, 12.0, 0.0));
    }
    let md = lines_to_markdown(&lines, csr_style());
    assert_eq!(md.matches("\n\n").count(), 0, "got {md:?}");
}

#[test]
fn test_no_paragraph_break_across_line_break_hyphen() {
    // "investi-" / "gate" was rejoined by `join_lines`; a paragraph break here
    // would tear the word back in half. The gap is deliberately 2x pitch, so
    // only the hyphen check can stop it.
    let mut first = mkline("we investi-", 72.0, 100.0, 12.0, 0.0);
    first.hyphenated = true;
    let lines = vec![first, mkline("gate the prevalence", 72.0, 131.6, 12.0, 0.0)];
    let md = lines_to_markdown(&lines, csr_style());
    assert_eq!(md, "we investigate the prevalence", "got {md:?}");
}

#[test]
fn test_dot_leader_line_is_not_a_heading() {
    // A contents entry set in the heading's own size: the dot leader is what
    // distinguishes it from the heading it points at.
    let mut lines = vec![mkline("5. ETHICS ....... 29", 72.0, 200.0, 14.0, 1.0)];
    body_run(&mut lines, 3, 72.0, 220.0, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_running_head_in_margin_band_is_not_a_heading() {
    // Measured running head at top 36.7 and footer at 746 on a 792pt page, both
    // inside the 55pt band. Bold and body-size, so only the band rejects them.
    let lines = vec![
        mkline("Clinical Study Report  Sponsor Name", 72.0, 36.7, 12.0, 1.0),
        mkline("body text here", 72.0, 300.0, 12.0, 0.0),
        mkline("Page 29 of 140", 72.0, 746.0, 12.0, 1.0),
    ];
    let md = lines_to_markdown(&lines, csr_style());
    assert!(!md.contains('#'), "got {md:?}");
}

#[test]
fn test_zero_size_page_falls_back_to_join_lines() {
    // A fully rotated page: PDFium reports no font size for 90/270 degree text,
    // so there is no ratio to take and nothing to measure a gap against.
    let lines = vec![
        mkline("rotated one", 72.0, 100.0, 0.0, 0.0),
        mkline("rotated two", 72.0, 200.0, 0.0, 0.0),
    ];
    let style = BodyStyle {
        size: 0.0,
        page_height: 792.0,
    };
    assert_eq!(lines_to_markdown(&lines, style), join_lines(&lines));
}

#[test]
fn test_single_line_slice_is_marked() {
    // The commonest heading site in the corpus: one caption line between two
    // tables. No neighbours at all, so the contrast gate must not veto it.
    let lines = vec![mkline(
        "Table 14.1.4.1a Demographics",
        72.0,
        300.0,
        14.0,
        0.0,
    )];
    let md = lines_to_markdown(&lines, csr_style());
    assert_eq!(md, "## Table 14.1.4.1a Demographics");
}

#[test]
fn test_blank_line_ends_a_block() {
    // A whitespace-only cluster carries no text but is a real break; dropping it
    // must not glue the lines either side into one paragraph.
    let lines = vec![
        mkline("first paragraph", 72.0, 100.0, 12.0, 0.0),
        mkline("   ", 72.0, 115.8, 12.0, 0.0),
        mkline("second paragraph", 72.0, 131.6, 12.0, 0.0),
    ];
    let md = lines_to_markdown(&lines, csr_style());
    assert_eq!(md, "first paragraph\n\nsecond paragraph");
}

#[test]
fn test_soft_line_breaks_survive_inside_a_paragraph() {
    // Intra-paragraph line breaks stay "\n" (Markdown renders them as spaces).
    // Only paragraph boundaries become blank lines.
    let mut lines = Vec::new();
    body_run(&mut lines, 3, 72.0, 100.0, 15.8, 12.0);
    let md = lines_to_markdown(&lines, csr_style());
    assert_eq!(md.matches('\n').count(), 2, "got {md:?}");
    assert!(!md.contains("\n\n"), "got {md:?}");
}
