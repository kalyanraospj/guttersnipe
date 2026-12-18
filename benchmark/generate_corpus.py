#!/usr/bin/env python3
"""Generate deterministic Tier A synthetic PDF corpus with exact ground truth.

All documents use standard PDF Type-1 fonts (Helvetica / Helvetica-Bold /
Times-Roman) and deterministic Pillow-generated PNG images so the corpus
reproduces identically across machines without network access.
"""

from __future__ import annotations

import json
import math
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw
from reportlab.lib.pagesizes import letter
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

CORPUS_DIR = Path(__file__).resolve().parent / "datasets" / "tier_a"
PAGE_W, PAGE_H = letter  # 612 x 792 pt


def ty(y_from_top: float) -> float:
    """Convert top-down coordinate (pt from top) to ReportLab bottom-up y."""
    return PAGE_H - y_from_top


def draw_wrapped_lines(
    c: canvas.Canvas,
    text: str,
    x: float,
    y_top: float,
    max_width: float,
    font: str = "Helvetica",
    size: float = 10.5,
    leading: float = 14.0,
) -> tuple[float, list[str]]:
    """Word-wrap `text` to `max_width` and draw line-by-line top-down."""
    words = text.split(" ")
    lines: list[str] = []
    cur: list[str] = []
    for w in words:
        trial = " ".join([*cur, w])
        if cur and c.stringWidth(trial, font, size) > max_width:
            lines.append(" ".join(cur))
            cur = [w]
        else:
            cur.append(w)
    if cur:
        lines.append(" ".join(cur))

    c.setFont(font, size)
    y = y_top
    for line in lines:
        c.drawString(x, ty(y), line)
        y += leading
    return y, lines


def draw_ruled_table(
    c: canvas.Canvas,
    rows: list[list[str]],
    x: float,
    y_top: float,
    col_widths: list[float],
    font: str = "Helvetica",
    header_font: str = "Helvetica-Bold",
    size: float = 9.5,
    leading: float = 12.0,
    pad_x: float = 6.0,
    pad_y: float = 5.0,
) -> float:
    """Draw a ruled grid table with optional multi-line wrapped cells."""
    c.setLineWidth(0.8)
    y = y_top
    total_w = sum(col_widths)

    # Precompute wrapped lines and row heights
    row_layouts: list[tuple[float, list[list[str]]]] = []
    for r_idx, row in enumerate(rows):
        f = header_font if r_idx == 0 else font
        wrapped_cells: list[list[str]] = []
        max_lines = 1
        for col_idx, cell_text in enumerate(row):
            max_w = col_widths[col_idx] - 2 * pad_x
            if not cell_text:
                wrapped_cells.append([""])
                continue
            words = cell_text.split(" ")
            clines: list[str] = []
            cur: list[str] = []
            for w in words:
                trial = " ".join([*cur, w])
                if cur and c.stringWidth(trial, f, size) > max_w:
                    clines.append(" ".join(cur))
                    cur = [w]
                else:
                    cur.append(w)
            if cur:
                clines.append(" ".join(cur))
            wrapped_cells.append(clines)
            max_lines = max(max_lines, len(clines))
        row_h = max_lines * leading + 2 * pad_y
        row_layouts.append((row_h, wrapped_cells))

    # Draw horizontal lines + cell text
    c.line(x, ty(y), x + total_w, ty(y))
    cur_y = y
    for r_idx, (row_h, wrapped_cells) in enumerate(row_layouts):
        f = header_font if r_idx == 0 else font
        c.setFont(f, size)
        cur_x = x
        for col_idx, clines in enumerate(wrapped_cells):
            text_y = cur_y + pad_y + size * 0.85
            for line in clines:
                if line:
                    c.drawString(cur_x + pad_x, ty(text_y), line)
                text_y += leading
            cur_x += col_widths[col_idx]
        cur_y += row_h
        c.line(x, ty(cur_y), x + total_w, ty(cur_y))

    # Draw vertical lines
    cur_x = x
    c.line(cur_x, ty(y), cur_x, ty(cur_y))
    for w in col_widths:
        cur_x += w
        c.line(cur_x, ty(y), cur_x, ty(cur_y))

    return cur_y


def make_raster_chart_png(path: Path, width: int = 360, height: int = 240) -> None:
    """Create a deterministic PNG bar chart image."""
    img = Image.new("RGB", (width, height), (250, 250, 252))
    draw = ImageDraw.Draw(img)
    draw.rectangle([10, 10, width - 10, height - 10], outline=(40, 60, 90), width=2)
    # Axes
    draw.line([45, height - 35, width - 25, height - 35], fill=(20, 20, 20), width=2)
    draw.line([45, 25, 45, height - 35], fill=(20, 20, 20), width=2)
    bars = [70, 125, 95, 160, 140]
    colors = [(52, 120, 198), (72, 155, 120), (218, 130, 50), (130, 90, 185), (195, 70, 80)]
    for i, (bh, col) in enumerate(zip(bars, colors)):
        bx0 = 65 + i * 52
        bx1 = bx0 + 34
        by1 = height - 36
        by0 = by1 - bh
        draw.rectangle([bx0, by0, bx1, by1], fill=col, outline=(25, 25, 25))
    img.save(path, format="PNG")


def make_scanned_text_png(path: Path, lines: list[str], width: int = 1200, height: int = 1600) -> None:
    """Render a scanned-looking full-page PNG with text pixels (no PDF text stream)."""
    img = Image.new("RGB", (width, height), (246, 245, 240))
    draw = ImageDraw.Draw(img)
    y = 140
    for idx, line in enumerate(lines):
        # Draw high-contrast pseudo-document blocks/bars + default bitmap font text
        draw.text((100, y), line, fill=(20, 20, 20))
        y += 60 if idx == 0 else 42
    # Add a small graphic box so image-presence & pixel entropy are non-trivial
    draw.rectangle([100, y + 30, 620, y + 230], outline=(30, 30, 30), width=4)
    draw.line([120, y + 190, 320, y + 90, 580, y + 150], fill=(40, 80, 160), width=5)
    img.save(path, format="PNG")


def doc_01_single_col_structure(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "01_single_col_structure.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Document Architecture Specification"
    h2_1 = "1. Executive Summary"
    p1 = (
        "Modern document processing systems must preserve semantic hierarchy across "
        "headings, paragraphs, and inline emphasis without dropping content or merging "
        "unrelated blocks together during extraction."
    )
    h3_1 = "1.1 Design Goals"
    p2 = (
        "Consistent typography signals enable deterministic recovery of document outline "
        "levels. Larger display fonts denote primary sections while bold body-sized leads "
        "indicate inline callouts."
    )
    h3_bold_body = "Clinical Overview"
    runin_lead = "Note:"
    runin_rest = "All measurements were validated under offline deterministic execution."
    h2_2 = "2. Evaluation Methodology"
    p3 = (
        "Each parser is evaluated in an isolated subprocess to measure wall time, resident "
        "memory footprint, and structural Markdown fidelity across representative layouts."
    )

    y = 72.0
    c.setFont("Helvetica-Bold", 22.0)
    c.drawString(54, ty(y), title)
    y += 38.0

    c.setFont("Helvetica-Bold", 14.0)
    c.drawString(54, ty(y), h2_1)
    y += 24.0

    y, _ = draw_wrapped_lines(c, p1, 54, y, 504, "Helvetica", 10.5, 14.5)
    y += 14.0

    c.setFont("Helvetica-Bold", 12.0)
    c.drawString(54, ty(y), h3_1)
    y += 20.0

    y, _ = draw_wrapped_lines(c, p2, 54, y, 504, "Helvetica", 10.5, 14.5)
    y += 16.0

    c.setFont("Helvetica-Bold", 10.5)
    c.drawString(54, ty(y), h3_bold_body)
    y += 20.0

    c.setFont("Helvetica-Bold", 10.5)
    c.drawString(54, ty(y), runin_lead)
    lead_w = c.stringWidth(runin_lead + " ", "Helvetica-Bold", 10.5)
    c.setFont("Helvetica", 10.5)
    c.drawString(54 + lead_w, ty(y), runin_rest)
    c.showPage()

    # Page 2
    y = 72.0
    c.setFont("Helvetica-Bold", 14.0)
    c.drawString(54, ty(y), h2_2)
    y += 24.0
    y, _ = draw_wrapped_lines(c, p3, 54, y, 504, "Helvetica", 10.5, 14.5)
    c.showPage()
    c.save()

    chunks = [title, h2_1, p1, h3_1, p2, h3_bold_body, f"{runin_lead} {runin_rest}", h2_2, p3]
    return {
        "doc_id": "01_single_col_structure",
        "category": "structure",
        "pages": 2,
        "plain_text": "\n\n".join(chunks),
        "ordered_chunks": chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h2_1},
            {"level": 3, "text": h3_1},
            {"level": 3, "text": h3_bold_body},
            {"level": 2, "text": h2_2},
        ],
        "list_items": [],
        "bold_run_ins": ["Note:"],
        "tables": [],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_02_two_column_academic(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "02_two_column_academic.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Layout-Aware Document Parsing at Scale"
    abstract = (
        "Abstract: Multi-column scientific articles combine full-width titles and abstracts "
        "with narrow dual-column prose. Naive line-by-line extraction interleaves columns "
        "and destroys reading order."
    )
    p1_left = (
        "Left column first paragraph explains geometric XY-cut partitioning. By projecting "
        "bounding boxes onto the horizontal axis, vertical gutters separate independent "
        "reading streams cleanly before block recovery runs."
    )
    p1_right = (
        "Right column second paragraph describes empirical evaluation metrics. Normalized "
        "indel distance measures sequence distortion caused by interleaved column lines "
        "across multi-column layouts."
    )
    mid_banner = "Section 2: Experimental Benchmarks and Cross-Column Results"
    p1_low_left = (
        "Lower left column covers table boundary ownership. Cells inside ruled borders must "
        "be excluded from prose fragments to avoid duplicate emission."
    )
    p1_low_right = (
        "Lower right column discusses worker process isolation. Because native PDFium "
        "instances are not thread-safe, page ranges run in separate worker processes."
    )
    p2_left = (
        "Page two left column continues the analysis of throughput scaling across CPU "
        "cores on large multi-page regulatory and academic PDF files."
    )
    p2_right = (
        "Page two right column summarizes future work including borderless table heuristics "
        "and confidence-calibrated fallback routing."
    )

    y = 66.0
    c.setFont("Helvetica-Bold", 19.0)
    c.drawString(54, ty(y), title)
    y += 28.0
    y, _ = draw_wrapped_lines(c, abstract, 54, y, 504, "Helvetica", 10.0, 13.5)
    y += 18.0

    # Upper two columns (gutter = 315 - 285 = 30pt)
    y_l, _ = draw_wrapped_lines(c, p1_left, 54, y, 231, "Helvetica", 10.0, 13.5)
    y_r, _ = draw_wrapped_lines(c, p1_right, 315, y, 243, "Helvetica", 10.0, 13.5)
    y = max(y_l, y_r) + 22.0

    # Full-width separator banner
    c.setFont("Helvetica-Bold", 13.0)
    c.drawString(54, ty(y), mid_banner)
    y += 24.0

    # Lower two columns
    draw_wrapped_lines(c, p1_low_left, 54, y, 231, "Helvetica", 10.0, 13.5)
    draw_wrapped_lines(c, p1_low_right, 315, y, 243, "Helvetica", 10.0, 13.5)
    c.showPage()

    # Page 2
    y = 72.0
    draw_wrapped_lines(c, p2_left, 54, y, 231, "Helvetica", 10.0, 13.5)
    draw_wrapped_lines(c, p2_right, 315, y, 243, "Helvetica", 10.0, 13.5)
    c.showPage()
    c.save()

    chunks = [
        title,
        abstract,
        p1_left,
        p1_right,
        mid_banner,
        p1_low_left,
        p1_low_right,
        p2_left,
        p2_right,
    ]
    return {
        "doc_id": "02_two_column_academic",
        "category": "reading_order",
        "pages": 2,
        "plain_text": "\n\n".join(chunks),
        "ordered_chunks": chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": mid_banner},
        ],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_03_three_column_newsletter(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "03_three_column_newsletter.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    header = "Quarterly Technical Digest — Issue 14"
    footer = "Copyright 2026 Open Benchmark Suite — Page 1"
    title = "Three-Column Layout Stress Test"
    col1 = (
        "Column one introduces parallel document ingestion pipelines. Each segment "
        "contains concise prose that must stay strictly grouped within its left column "
        "before advancing to the middle column."
    )
    col2 = (
        "Column two examines spatial gutter detection thresholds. Narrow three-column "
        "newsletters often use eighteen-point gutters between adjacent text columns."
    )
    col3 = (
        "Column three evaluates running header and footer resilience. Margin annotations "
        "near the page edges should not be misclassified as primary section headings."
    )

    c.setFont("Helvetica", 8.5)
    c.drawString(45, ty(28), header)
    c.drawString(45, ty(768), footer)

    c.setFont("Helvetica-Bold", 18.0)
    c.drawString(45, ty(80), title)

    y = 116.0
    draw_wrapped_lines(c, col1, 45, y, 152, "Helvetica", 9.5, 13.0)
    draw_wrapped_lines(c, col2, 225, y, 152, "Helvetica", 9.5, 13.0)
    draw_wrapped_lines(c, col3, 405, y, 152, "Helvetica", 9.5, 13.0)
    c.showPage()
    c.save()

    chunks = [title, col1, col2, col3]
    return {
        "doc_id": "03_three_column_newsletter",
        "category": "reading_order",
        "pages": 1,
        "plain_text": "\n\n".join(chunks),
        "ordered_chunks": chunks,
        "headings": [{"level": 1, "text": title}],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [header, footer],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_04_ruled_tables(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "04_ruled_tables.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    intro = "Table 1 summarizes latency and fidelity metrics across quarterly releases."
    table1 = [
        ["Module", "Category", "Latency (ms)", "Notes"],
        ["parser", "core", "12.4", "Alpha | Beta"],
        ["tables", "grid", "8.1", ""],
        ["layout", "xy-cut", "3.7", "Multi-column"],
    ]
    outro1 = "Observations after Table 1 confirm zero duplication with prose blocks."

    h2 = "Wrapped Multi-Line Cell Verification"
    table2 = [
        ["Component", "Responsibility", "Status"],
        [
            "text.rs",
            "Word extraction over PDFium glyph bounding boxes with scaled tolerances",
            "Verified",
        ],
        [
            "markdown.rs",
            "Aligned GitHub-flavored Markdown tables with escaped pipe characters",
            "Verified",
        ],
    ]
    outro2 = "End of ruled table verification suite."

    y = 72.0
    y, _ = draw_wrapped_lines(c, intro, 54, y, 504, "Helvetica", 10.5, 14.0)
    y += 12.0
    y = draw_ruled_table(c, table1, 54, y, [110, 100, 110, 160])
    y += 20.0
    draw_wrapped_lines(c, outro1, 54, y, 504, "Helvetica", 10.5, 14.0)
    c.showPage()

    y = 72.0
    c.setFont("Helvetica-Bold", 14.0)
    c.drawString(54, ty(y), h2)
    y += 22.0
    y = draw_ruled_table(c, table2, 54, y, [100, 300, 90])
    y += 20.0
    draw_wrapped_lines(c, outro2, 54, y, 504, "Helvetica", 10.5, 14.0)
    c.showPage()
    c.save()

    chunks = [intro, outro1, h2, outro2]
    return {
        "doc_id": "04_ruled_tables",
        "category": "tables",
        "pages": 2,
        "plain_text": "\n\n".join(
            [
                intro,
                "\n".join(" ".join(r) for r in table1),
                outro1,
                h2,
                "\n".join(" ".join(r) for r in table2),
                outro2,
            ]
        ),
        "ordered_chunks": chunks,
        "headings": [{"level": 2, "text": h2}],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [
            {"ruled": True, "rows": table1},
            {"ruled": True, "rows": table2},
        ],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_05_borderless_table(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "05_borderless_table.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    intro = "Borderless tabular layouts rely purely on whitespace column alignment."
    rows = [
        ["Region", "Q1 Revenue", "Q2 Revenue", "Growth"],
        ["North", "1240", "1390", "+12.1%"],
        ["South", "980", "1045", "+6.6%"],
        ["East", "1510", "1680", "+11.3%"],
        ["West", "870", "910", "+4.6%"],
    ]
    outro = "Parsers using ruling-line detection alone treat borderless tables as text."

    y = 72.0
    y, _ = draw_wrapped_lines(c, intro, 54, y, 504, "Helvetica", 10.5, 14.0)
    y += 18.0
    xs = [54, 174, 294, 414]
    for r_idx, row in enumerate(rows):
        c.setFont("Helvetica-Bold" if r_idx == 0 else "Helvetica", 10.0)
        for col_x, val in zip(xs, row):
            c.drawString(col_x, ty(y), val)
        y += 18.0
    y += 16.0
    draw_wrapped_lines(c, outro, 54, y, 504, "Helvetica", 10.5, 14.0)
    c.showPage()
    c.save()

    return {
        "doc_id": "05_borderless_table",
        "category": "tables_borderless",
        "pages": 1,
        "plain_text": "\n\n".join([intro, "\n".join(" ".join(r) for r in rows), outro]),
        "ordered_chunks": [intro, outro],
        "headings": [],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [{"ruled": False, "rows": rows}],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_06_lists_nested(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "06_lists_nested.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    h2 = "Supported List Constructs"
    items_spec = [
        ("•", 54, 72, "First top-level bullet item spanning multiple wrapped lines so hanging indentation is exercised."),
        ("-", 76, 92, "Nested child bullet item positioned twenty-two points inward."),
        ("-", 76, 92, "Second nested child bullet item at the same level."),
        ("•", 54, 72, "Second top-level bullet item returning to the outer margin."),
        ("1.", 54, 74, "First ordered step with detailed multi-line instructions to verify continuation joining."),
        ("2.", 54, 74, "Second ordered step closing the numbered list."),
    ]

    y = 72.0
    c.setFont("Helvetica-Bold", 14.0)
    c.drawString(54, ty(y), h2)
    y += 26.0

    list_items: list[dict[str, Any]] = []
    for marker, mx, tx_x, body in items_spec:
        c.setFont("Helvetica", 10.5)
        c.drawString(mx, ty(y), marker)
        y_next, _ = draw_wrapped_lines(c, body, tx_x, y, 540 - tx_x, "Helvetica", 10.5, 13.5)
        y = y_next + 4.0
        list_items.append({"ordered": marker[0].isdigit(), "text": body})

    c.showPage()
    c.save()

    plain_lines = [h2, *[f"{m} {b}" for m, _, _, b in items_spec]]
    return {
        "doc_id": "06_lists_nested",
        "category": "lists",
        "pages": 1,
        "plain_text": "\n".join(plain_lines),
        "ordered_chunks": [h2, *[b for _, _, _, b in items_spec]],
        "headings": [{"level": 2, "text": h2}],
        "list_items": list_items,
        "bold_run_ins": [],
        "tables": [],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_07_hyphen_and_spacing(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "07_hyphen_and_spacing.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    # 1. Soft-hyphen line break (U+00AD) and real compound hyphen at line break
    c.setFont("Helvetica", 10.5)
    y = 72.0
    c.drawString(54, ty(y), "The team conducted a thorough investi\u00AD")
    y += 14.0
    c.drawString(54, ty(y), "gation of the document architec\u00AD")
    y += 14.0
    c.drawString(54, ty(y), "ture using severe non-")
    y += 14.0
    c.drawString(54, ty(y), "prednisone and state-of-the-art protocols.")
    y += 28.0

    # 2. Tight word spacing with NO space glyphs (emitted as individual positioned words)
    # Gap between words = 2.2pt at 10pt font (0.22x > 0.15x ratio, < 3.0pt flat tolerance!)
    words = ["Tightly", "spaced", "journal", "line", "without", "explicit", "space", "glyphs."]
    cur_x = 54.0
    font_size = 10.0
    c.setFont("Helvetica", font_size)
    for w in words:
        c.drawString(cur_x, ty(y), w)
        cur_x += c.stringWidth(w, "Helvetica", font_size) + 2.2

    c.showPage()
    c.save()

    expected_text = (
        "The team conducted a thorough investigation of the document architecture "
        "using severe non-prednisone and state-of-the-art protocols.\n\n"
        "Tightly spaced journal line without explicit space glyphs."
    )
    return {
        "doc_id": "07_hyphen_and_spacing",
        "category": "text_fidelity",
        "pages": 1,
        "plain_text": expected_text,
        "ordered_chunks": [
            "The team conducted a thorough investigation of the document architecture",
            "Tightly spaced journal line without explicit space glyphs.",
        ],
        "headings": [],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [],
        "hyphen_tests": {
            "rejoin_expected": ["investigation", "architecture"],
            "preserve_hyphen": ["non-prednisone", "state-of-the-art"],
        },
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {
            "tight_spacing_words": words,
        },
    }


def doc_08_vector_and_raster_figures(out_dir: Path, tmp_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "08_vector_and_raster_figures.pdf"
    chart_png = tmp_dir / "raster_chart.png"
    make_raster_chart_png(chart_png)

    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)
    h2 = "Figure Extraction and Vector Veto Test"
    intro = "Below are one raster chart, one vector diagram, and one bordered prose callout."
    callout = (
        "Important Notice: This bordered box contains over sixty characters of regular "
        "explanatory prose text and must not be misclassified as a vector figure."
    )

    y = 72.0
    c.setFont("Helvetica-Bold", 14.0)
    c.drawString(54, ty(y), h2)
    y += 22.0
    y, _ = draw_wrapped_lines(c, intro, 54, y, 504, "Helvetica", 10.5, 14.0)
    y += 16.0

    # Raster image (180x120 pt)
    c.drawImage(ImageReader(str(chart_png)), 54, ty(y + 120), width=180, height=120)
    c.setFont("Helvetica", 9.0)
    c.drawString(54, ty(y + 134), "Figure 1: Quarterly raster bar chart.")

    # Vector chart on right side (x=310..520)
    vx, vy_top = 310.0, y
    c.setLineWidth(1.2)
    c.rect(vx, ty(vy_top + 120), 210, 120, stroke=1, fill=0)
    c.line(vx + 30, ty(vy_top + 95), vx + 190, ty(vy_top + 95))
    c.line(vx + 30, ty(vy_top + 20), vx + 30, ty(vy_top + 95))
    for i, bh in enumerate([35, 60, 48]):
        c.rect(vx + 45 + i * 45, ty(vy_top + 95), 25, bh, stroke=1, fill=0)
    c.setFont("Helvetica", 8.0)
    for i, lbl in enumerate(["Q1", "Q2", "Q3"]):
        c.drawString(vx + 50 + i * 45, ty(vy_top + 108), lbl)
    c.setFont("Helvetica", 9.0)
    c.drawString(vx, ty(vy_top + 134), "Figure 2: Vector bar plot.")

    # Bordered prose callout box (>50 chars -> vector text veto should preserve prose!)
    box_y = vy_top + 170.0
    c.setLineWidth(1.0)
    c.rect(54, ty(box_y + 62), 504, 62, stroke=1, fill=0)
    draw_wrapped_lines(c, callout, 66, box_y + 20, 480, "Helvetica", 10.5, 14.0)

    c.showPage()
    c.save()

    chunks = [h2, intro, "Figure 1: Quarterly raster bar chart.", "Figure 2: Vector bar plot.", callout]
    return {
        "doc_id": "08_vector_and_raster_figures",
        "category": "visual_assets",
        "pages": 1,
        "plain_text": "\n\n".join(chunks),
        "ordered_chunks": chunks,
        "headings": [{"level": 2, "text": h2}],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 2,
        "edge_expectations": {"callout_text_preserved": callout},
    }


def doc_09_edge_cases(out_dir: Path, tmp_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "09_edge_cases.pdf"
    scan_png = tmp_dir / "scanned_page.png"
    make_scanned_text_png(
        scan_png,
        [
            "SCANNED PAGE FALLBACK TEST",
            "This page is an image-only raster scan with zero PDF text glyphs.",
            "Local parsers must handle scanned pages gracefully without crashing.",
        ],
    )

    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)
    # Page 1: Blank page
    c.showPage()

    # Page 2: Rotated 90 degrees page
    c.setPageRotation(90)
    rotated_heading = "Rotated Page Section"
    rotated_body = "Landscape rotated content must remain readable without crashes or garbled text."
    c.setFont("Helvetica-Bold", 15.0)
    c.drawString(72, ty(80), rotated_heading)
    draw_wrapped_lines(c, rotated_body, 72, 108, 450, "Helvetica", 10.5, 14.0)
    c.showPage()

    # Page 3: Scanned image-only page
    c.setPageRotation(0)
    c.drawImage(ImageReader(str(scan_png)), 0, 0, width=PAGE_W, height=PAGE_H)
    c.showPage()
    c.save()

    return {
        "doc_id": "09_edge_cases",
        "category": "robustness",
        "pages": 3,
        "plain_text": f"{rotated_heading}\n\n{rotated_body}",
        "ordered_chunks": [rotated_heading, rotated_body],
        "headings": [{"level": 2, "text": rotated_heading}],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 1,
        "edge_expectations": {
            "has_blank_page": True,
            "has_rotated_page": True,
            "has_scanned_page": True,
            "rotated_text": rotated_body,
        },
    }


def _build_stress_pdf(
    out_dir: Path,
    doc_id: str,
    category: str,
    total_pages: int,
    full_ground_truth: bool,
) -> dict[str, Any]:
    pdf_path = out_dir / f"{doc_id}.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    plain_chunks: list[str] = []
    ordered_chunks: list[str] = []
    headings: list[dict[str, Any]] = []
    list_items: list[dict[str, Any]] = []
    tables: list[dict[str, Any]] = []

    for p in range(1, total_pages + 1):
        h = f"Chapter {p}: High-Volume Parsing Benchmark"
        c.setFont("Helvetica-Bold", 14.0)
        c.drawString(54, ty(64), h)
        headings.append({"level": 2, "text": h})
        plain_chunks.append(h)
        ordered_chunks.append(h)

        mod = p % 3
        if mod == 1:
            # Two-column prose page
            left_txt = (
                f"Page {p} left column measures throughput across multi-column prose blocks. "
                "Consistent worker scheduling keeps CPU utilization balanced across page ranges."
            )
            right_txt = (
                f"Page {p} right column verifies that resident memory stays bounded when "
                "processing long multi-page PDFs across concurrent parser workers."
            )
            draw_wrapped_lines(c, left_txt, 54, 96, 230, "Helvetica", 10.0, 13.5)
            draw_wrapped_lines(c, right_txt, 316, 96, 240, "Helvetica", 10.0, 13.5)
            plain_chunks.extend([left_txt, right_txt])
            ordered_chunks.extend([left_txt, right_txt])
        elif mod == 2:
            # Ruled table page
            intro = f"Page {p} tabular summary of batch record {p}."
            tbl = [
                ["Metric", "Run A", "Run B"],
                [f"Page-{p}", str(p * 10), str(math.isqrt(p * 100))],
                ["Throughput", "Fast", "Nominal"],
            ]
            y, _ = draw_wrapped_lines(c, intro, 54, 96, 504, "Helvetica", 10.0, 13.5)
            draw_ruled_table(c, tbl, 54, y + 12, [180, 150, 150])
            plain_chunks.append(intro)
            if full_ground_truth:
                plain_chunks.extend(" ".join(row) for row in tbl)
            ordered_chunks.append(intro)
            tables.append({"ruled": True, "rows": tbl})
        else:
            # Prose + bullets
            prose = f"Page {p} summarizes structural stability for large multi-page inputs."
            y, _ = draw_wrapped_lines(c, prose, 54, 96, 504, "Helvetica", 10.0, 13.5)
            plain_chunks.append(prose)
            ordered_chunks.append(prose)
            y += 14.0
            for idx in range(1, 4):
                item = f"Verification checkpoint {p}.{idx} confirming ordered list emission."
                c.setFont("Helvetica", 10.0)
                c.drawString(54, ty(y), "•")
                y, _ = draw_wrapped_lines(c, item, 70, y, 470, "Helvetica", 10.0, 13.5)
                y += 4.0
                plain_chunks.append(item)
                ordered_chunks.append(item)
                if full_ground_truth:
                    list_items.append({"ordered": False, "text": item})
        c.showPage()

    c.save()
    return {
        "doc_id": doc_id,
        "category": category,
        "pages": total_pages,
        "plain_text": "\n\n".join(plain_chunks if full_ground_truth else plain_chunks[:12]),
        "ordered_chunks": ordered_chunks if full_ground_truth else ordered_chunks[:15],
        "headings": headings if full_ground_truth else headings[:10],
        "list_items": list_items,
        "bold_run_ins": [],
        "tables": tables if full_ground_truth else tables[:5],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {"is_stress_test": True, "total_pages": total_pages, "full_gt": full_ground_truth},
    }


def doc_10_stress_100pages(out_dir: Path) -> dict[str, Any]:
    return _build_stress_pdf(
        out_dir,
        doc_id="10_stress_100pages",
        category="throughput_stress",
        total_pages=100,
        full_ground_truth=False,
    )


def doc_11_stress_10000pages(out_dir: Path) -> dict[str, Any]:
    return _build_stress_pdf(
        out_dir,
        doc_id="11_stress_10000pages",
        category="large_scale_stress",
        total_pages=10_000,
        full_ground_truth=True,
    )


def doc_12_rotated_45deg(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "12_rotated_45deg.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    angles = [0, 45, 90, 135, 180, 225, 270, 315]
    plain_chunks: list[str] = []
    ordered_chunks: list[str] = []
    headings: list[dict[str, Any]] = []

    for angle in angles:
        h = f"Angle {angle} Degrees Rotation Test"
        body1 = (
            f"Text rotated by {angle} degrees checks affine matrix glyph extraction and reading order."
        )
        body2 = (
            "Diagonal and orthogonal orientations must preserve word spacing without garbled characters."
        )
        headings.append({"level": 2, "text": h})
        plain_chunks.extend([h, body1, body2])
        ordered_chunks.extend([h, body1, body2])

        c.saveState()
        c.translate(PAGE_W / 2.0, PAGE_H / 2.0)
        c.rotate(angle)
        # Centered box [-160..+160] x [-40..+40] fits comfortably inside 306pt radius at every angle.
        c.setFont("Helvetica-Bold", 14.0)
        c.drawString(-160, 28, h)

        c.setFont("Helvetica", 10.5)
        y = 4.0
        for paragraph in (body1, body2):
            words = paragraph.split(" ")
            cur: list[str] = []
            for w in words:
                trial = " ".join([*cur, w])
                if cur and c.stringWidth(trial, "Helvetica", 10.5) > 320.0:
                    c.drawString(-160, y, " ".join(cur))
                    y -= 14.0
                    cur = [w]
                else:
                    cur.append(w)
            if cur:
                c.drawString(-160, y, " ".join(cur))
                y -= 18.0
        c.restoreState()
        c.showPage()

    c.save()
    return {
        "doc_id": "12_rotated_45deg",
        "category": "robustness_rotation",
        "pages": len(angles),
        "plain_text": "\n\n".join(plain_chunks),
        "ordered_chunks": ordered_chunks,
        "headings": headings,
        "list_items": [],
        "bold_run_ins": [],
        "tables": [],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {
            "angles": angles,
            "rotated_text": "Text rotated by 45 degrees checks affine matrix glyph extraction and reading order.",
        },
    }


def generate_all(output_dir: Path = CORPUS_DIR) -> list[dict[str, Any]]:
    output_dir.mkdir(parents=True, exist_ok=True)
    tmp_dir = output_dir / "_tmp_assets"
    tmp_dir.mkdir(parents=True, exist_ok=True)

    specs = [
        doc_01_single_col_structure(output_dir),
        doc_02_two_column_academic(output_dir),
        doc_03_three_column_newsletter(output_dir),
        doc_04_ruled_tables(output_dir),
        doc_05_borderless_table(output_dir),
        doc_06_lists_nested(output_dir),
        doc_07_hyphen_and_spacing(output_dir),
        doc_08_vector_and_raster_figures(output_dir, tmp_dir),
        doc_09_edge_cases(output_dir, tmp_dir),
        doc_10_stress_100pages(output_dir),
        doc_11_stress_10000pages(output_dir),
        doc_12_rotated_45deg(output_dir),
    ]

    for spec in specs:
        gt_path = output_dir / f"{spec['doc_id']}.ground_truth.json"
        indent = None if spec["pages"] >= 1000 else 2
        gt_path.write_text(json.dumps(spec, indent=indent), encoding="utf-8")

    manifest = {
        "tier": "tier_a",
        "documents": [
            {
                "doc_id": s["doc_id"],
                "category": s["category"],
                "pdf": f"{s['doc_id']}.pdf",
                "ground_truth": f"{s['doc_id']}.ground_truth.json",
                "pages": s["pages"],
            }
            for s in specs
        ],
    }
    (output_dir / "manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    import shutil
    shutil.rmtree(tmp_dir, ignore_errors=True)
    return specs


if __name__ == "__main__":
    generated = generate_all()
    total_p = sum(d["pages"] for d in generated)
    print(f"[*] Generated {len(generated)} Tier A PDFs ({total_p} total pages) in {CORPUS_DIR}")
