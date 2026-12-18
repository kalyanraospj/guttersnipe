#!/usr/bin/env python3
"""Generate deterministic 4-domain PDF corpus (Research, Financial, Medical, Retail).

Writes PDFs, `*.ground_truth.json`, and `manifest.json` into
`benchmark/datasets/tier_domains/` using standard PDF Type-1 fonts and ReportLab.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw
from reportlab.lib.pagesizes import letter
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

DOMAIN_CORPUS_DIR = Path(__file__).resolve().parent / "datasets" / "tier_domains"
PAGE_W, PAGE_H = letter  # 612 x 792 pt


def ty(y_from_top: float) -> float:
    return PAGE_H - y_from_top


def draw_wrapped_lines(
    c: canvas.Canvas,
    text: str,
    x: float,
    y_top: float,
    max_width: float,
    font: str = "Helvetica",
    size: float = 10.0,
    leading: float = 14.0,
) -> tuple[float, list[str]]:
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
    size: float = 9.0,
    leading: float = 11.5,
    pad_x: float = 6.0,
    pad_y: float = 5.0,
) -> float:
    c.setLineWidth(0.8)
    y = y_top
    total_w = sum(col_widths)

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

    cur_x = x
    c.line(cur_x, ty(y), cur_x, ty(cur_y))
    for w in col_widths:
        cur_x += w
        c.line(cur_x, ty(y), cur_x, ty(cur_y))

    return cur_y


def draw_borderless_table(
    c: canvas.Canvas,
    rows: list[list[str]],
    col_xs: list[float],
    y_top: float,
    row_step: float = 17.5,
    font: str = "Helvetica",
    header_font: str = "Helvetica-Bold",
    size: float = 9.5,
) -> float:
    y = y_top
    for r_idx, row in enumerate(rows):
        c.setFont(header_font if r_idx == 0 else font, size)
        for col_idx, cell in enumerate(row):
            c.drawString(col_xs[col_idx], ty(y), cell)
        y += row_step
    return y


def make_chart_png(path: Path, width: int = 340, height: int = 210) -> None:
    img = Image.new("RGB", (width, height), (250, 250, 252))
    draw = ImageDraw.Draw(img)
    draw.rectangle([8, 8, width - 8, height - 8], outline=(40, 60, 90), width=2)
    draw.line([40, height - 30, width - 20, height - 30], fill=(20, 20, 20), width=2)
    draw.line([40, 20, 40, height - 30], fill=(20, 20, 20), width=2)
    bars = [60, 105, 130, 152]
    colors = [(52, 120, 198), (72, 155, 120), (218, 130, 50), (130, 90, 185)]
    for i, (bh, col) in enumerate(zip(bars, colors)):
        bx0 = 62 + i * 62
        by1 = height - 31
        draw.rectangle([bx0, by1 - bh, bx0 + 36, by1], fill=col, outline=(25, 25, 25))
    img.save(path, format="PNG")


def draw_two_columns(
    c: canvas.Canvas,
    left_blocks: list[tuple[str, str]],
    right_blocks: list[tuple[str, str]],
    y_start: float,
    col_w: float = 240.0,
    left_x: float = 54.0,
    right_x: float = 318.0,
) -> float:
    def render_col(x: float, blocks: list[tuple[str, str]]) -> float:
        y = y_start
        for kind, text in blocks:
            if kind == "h2":
                c.setFont("Helvetica-Bold", 13.5)
                c.drawString(x, ty(y), text)
                y += 19.0
            elif kind == "h3":
                c.setFont("Helvetica-Bold", 11.5)
                c.drawString(x, ty(y), text)
                y += 17.0
            elif kind == "bullet":
                c.setFont("Helvetica", 10.0)
                c.drawString(x + 8, ty(y), "•")
                y, _ = draw_wrapped_lines(c, text, x + 22, y, col_w - 22, "Helvetica", 10.0, 13.5)
                y += 4.0
            else:
                y, _ = draw_wrapped_lines(c, text, x, y, col_w, "Helvetica", 10.0, 13.5)
                y += 10.0
        return y

    y_l = render_col(left_x, left_blocks)
    y_r = render_col(right_x, right_blocks)
    return max(y_l, y_r)


# ---------------------------------------------------------------------------
# Domain 1: Research Papers
# ---------------------------------------------------------------------------

def doc_d01_research_ml_paper(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "d01_research_ml_paper.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Sparse Layout Attention for Structured Document Parsing"
    authors = "M. Alvarez, R. Deshmukh, K. Takahashi — Applied Document Intelligence Lab"
    h_abs = "Abstract"
    abstract = (
        "Document layout understanding requires accurate recovery of reading order across "
        "multi-column articles, mathematical tables, and nested lists. We propose Sparse Layout "
        "Attention, a deterministic zero-shot architecture that reconstructs logical structure "
        "without relying on GPU inference or post-hoc OCR heuristics."
    )

    c.setFont("Helvetica-Bold", 18.5)
    c.drawString(54, ty(68), title)
    c.setFont("Helvetica", 10.0)
    c.drawString(54, ty(90), authors)
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(118), h_abs)
    y, _ = draw_wrapped_lines(c, abstract, 54, 136, 504, "Helvetica", 10.0, 14.0)

    h1 = "1. Introduction"
    p1_1 = (
        "Modern scientific archives distribute millions of two-column manuscripts containing "
        "dense citations and cross-attention ablation benchmarks."
    )
    p1_2 = (
        "Traditional parsers split pages along naive vertical coordinates, which corrupts "
        "multi-column prose and scatters tabular numbers across unrelated paragraphs."
    )
    h2 = "2. Architecture"
    h2_1 = "2.1 Grid Alignment"
    p2_1 = (
        "Our zero-shot pipeline projects horizontal span runs to isolate column gutters "
        "while preserving single-line headings across full page widths."
    )
    contrib_hdr = "Key Contributions"
    bullets = [
        "Deterministic multi-column segmentation under sub-millisecond per-page latency.",
        "Unified extraction of both ruled grids and whitespace-aligned borderless tables.",
        "Hyphenation recovery for multi-column compounds and line-wrapped academic terms.",
    ]

    draw_two_columns(
        c,
        [("h2", h1), ("p", p1_1), ("p", p1_2), ("h3", contrib_hdr)] + [("bullet", b) for b in bullets],
        [("h2", h2), ("h3", h2_1), ("p", p2_1)],
        y + 18.0,
    )
    c.showPage()

    # Page 2: Hyphenation test + Ruled ablation table + Borderless hyperparameter table
    h3 = "3. Empirical Evaluation"
    p3_1 = (
        "We benchmarked extraction quality on two-column manuscripts featuring multi-"
    )
    # Use explicit line break hyphenation for p3
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(72), h3)
    c.setFont("Helvetica", 10.0)
    c.drawString(54, ty(94), "We evaluate our cross-attention parser on complex multi-")
    c.drawString(54, ty(108), "column layouts with zero-shot generalisation across datasets.")

    h3_1 = "3.1 Baseline Benchmark Results"
    ruled_rows = [
        ["Model", "Accuracy", "Table TEDS", "Latency (ms)"],
        ["Sparse Layout Attn", "98.4%", "99.1%", "1.4"],
        ["Geometric X-Cut", "93.2%", "88.5%", "3.8"],
        ["Heuristic Line-Split", "84.7%", "71.2%", "12.6"],
    ]
    c.setFont("Helvetica-Bold", 11.5)
    c.drawString(54, ty(138), h3_1)
    y = draw_ruled_table(c, ruled_rows, 54, 152, [190, 95, 110, 105])

    h3_2 = "3.2 Hyperparameter Configuration"
    borderless_rows = [
        ["Hyperparameter", "Default", "Search Range", "Sensitivity"],
        ["X-Gutter Alpha", "0.80", "0.50 - 1.20", "Low"],
        ["Row Gap Ratio", "1.80", "1.40 - 2.20", "Medium"],
        ["Min Table Rows", "3", "2 - 5", "Low"],
        ["Tile Batch Size", "64", "16 - 128", "None"],
    ]
    c.setFont("Helvetica-Bold", 11.5)
    c.drawString(54, ty(y + 26), h3_2)
    y = draw_borderless_table(c, borderless_rows, [54, 210, 320, 460], y + 46)
    c.showPage()

    # Page 3: Conclusion & References
    h4 = "4. Conclusion"
    p4 = (
        "Deterministic geometric parsing delivers reproducible structured Markdown at "
        "enterprise throughput without sacrificing table or reading-order fidelity."
    )
    h_ref = "References"
    refs = [
        "Vaswani et al., Attention Is All You Need, NeurIPS 2017.",
        "Zhong et al., Image-based Table Recognition via TEDS, ECCV 2020.",
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(72), h4)
    y, _ = draw_wrapped_lines(c, p4, 54, 94, 504, "Helvetica", 10.0, 14.0)
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 20), h_ref)
    ry = y + 42
    c.setFont("Helvetica", 10.0)
    for idx, ref in enumerate(refs, start=1):
        c.drawString(54, ty(ry), f"{idx}. {ref}")
        ry += 16.0
    c.showPage()
    c.save()

    ordered_chunks = [
        title,
        authors,
        h_abs,
        abstract,
        h1,
        p1_1,
        p1_2,
        contrib_hdr,
        *bullets,
        h2,
        h2_1,
        p2_1,
        h3,
        "We evaluate our cross-attention parser on complex multicolumn layouts with zero-shot generalisation across datasets.",
        h3_1,
        h3_2,
        h4,
        p4,
        h_ref,
        *refs,
    ]
    plain_seq = [
        title, authors, h_abs, abstract, h1, p1_1, p1_2, contrib_hdr, *bullets,
        h2, h2_1, p2_1, h3,
        "We evaluate our cross-attention parser on complex multicolumn layouts with zero-shot generalisation across datasets.",
        h3_1, *(" ".join(r) for r in ruled_rows),
        h3_2, *(" ".join(r) for r in borderless_rows),
        h4, p4, h_ref, *refs,
    ]
    plain = "\n\n".join(plain_seq)
    return {
        "doc_id": "d01_research_ml_paper",
        "category": "domain_research",
        "pages": 3,
        "plain_text": plain,
        "ordered_chunks": ordered_chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h_abs},
            {"level": 2, "text": h1},
            {"level": 3, "text": contrib_hdr},
            {"level": 2, "text": h2},
            {"level": 3, "text": h2_1},
            {"level": 2, "text": h3},
            {"level": 3, "text": h3_1},
            {"level": 3, "text": h3_2},
            {"level": 2, "text": h4},
            {"level": 2, "text": h_ref},
        ],
        "list_items": [{"ordered": False, "text": b} for b in bullets]
        + [{"ordered": True, "text": r} for r in refs],
        "bold_run_ins": [],
        "tables": [
            {"ruled": True, "rows": ruled_rows},
            {"ruled": False, "rows": borderless_rows},
        ],
        "hyphen_tests": {"rejoin_expected": ["multicolumn"], "preserve_hyphen": ["zero-shot", "cross-attention"]},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_d02_research_biomed_study(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "d02_research_biomed_study.pdf"
    chart_path = out_dir / "_tmp_research_chart.png"
    make_chart_png(chart_path)
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Microfluidic Biosensor Arrays for Rapid Diagnostics"
    h1 = "1. Experimental Cohort Summary"
    p1 = (
        "Point-of-care immunoassay chips require reproducible fluidic flow across capture "
        "zones before optical quantification is recorded."
    )
    cohort_rows = [
        ["Cohort Group", "Subjects (n)", "Mean Age", "Sensitivity", "Specificity"],
        ["Acute Sepsis", "142", "64.3", "96.5%", "94.1%"],
        ["Viral Pneumonia", "188", "51.8", "94.2%", "95.8%"],
        ["Healthy Control", "210", "46.2", "98.0%", "97.9%"],
    ]

    c.setFont("Helvetica-Bold", 19.0)
    c.drawString(54, ty(68), title)
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(102), h1)
    y, _ = draw_wrapped_lines(c, p1, 54, 122, 504, "Helvetica", 10.0, 14.0)
    y = draw_borderless_table(c, cohort_rows, [54, 195, 290, 380, 470], y + 20)

    # Embedded raster figure
    c.drawImage(ImageReader(str(chart_path)), 54, ty(y + 185), width=260, height=160)
    cap = "Figure 1: Fluorescence signal-to-noise ratio across four assay dilutions."
    c.setFont("Helvetica", 9.5)
    c.drawString(54, ty(y + 202), cap)
    c.showPage()

    # Page 2: Two-column methodology + bordered prose callout (>50 chars)
    h2 = "2. Assay Protocol"
    p2_l = (
        "Blood plasma samples were diluted identically in buffered saline and injected across "
        "silicon micro-channels at a constant laminar flow rate."
    )
    h3 = "3. Statistical Validation"
    p2_r = (
        "Receiver operating characteristic curves were computed via stratified ten-fold "
        "cross-validation with exact binomial confidence intervals."
    )
    y2 = draw_two_columns(c, [("h2", h2), ("p", p2_l)], [("h2", h3), ("p", p2_r)], 72.0)

    callout = (
        "Protocol Safeguard: All clinical specimens were anonymized prior to optical imaging "
        "and processed in duplicate to eliminate batch-to-batch calibration drift."
    )
    c.setLineWidth(1.0)
    c.rect(54, ty(y2 + 68), 504, 52, stroke=1, fill=0)
    draw_wrapped_lines(c, callout, 64, y2 + 32, 484, "Helvetica", 10.0, 14.0)
    c.showPage()
    c.save()

    ordered_chunks = [title, h1, p1, cap, h2, p2_l, h3, p2_r, callout]
    plain = "\n\n".join([title, h1, p1, *(" ".join(r) for r in cohort_rows), cap, h2, p2_l, h3, p2_r, callout])
    return {
        "doc_id": "d02_research_biomed_study",
        "category": "domain_research",
        "pages": 2,
        "plain_text": plain,
        "ordered_chunks": ordered_chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h1},
            {"level": 2, "text": h2},
            {"level": 2, "text": h3},
        ],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [{"ruled": False, "rows": cohort_rows}],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 1,
        "edge_expectations": {"callout_text_preserved": callout},
    }


# ---------------------------------------------------------------------------
# Domain 2: Financial Documents
# ---------------------------------------------------------------------------

def doc_d03_financial_10q_filing(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "d03_financial_10q_filing.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Apex Meridian Corp. — Form 10-Q Quarterly Report"
    h1 = "Consolidated Statements of Operations"
    intro = "Amounts reported below are in millions of US dollars unless otherwise specified."
    ops_rows = [
        ["Line Item", "Q3 2026 ($M)", "Q3 2025 ($M)", "YoY Change"],
        ["Cloud Subscription Revenue", "$1,842.0", "$1,590.4", "+15.8%"],
        ["Professional Services", "$318.5", "$304.2", "+4.7%"],
        ["Cost of Revenue", "(612.4)", "(558.1)", "+9.7%"],
        ["Operating Income", "$498.2", "$411.0", "+21.2%"],
        ["Net Income", "$384.6", "$319.8", "+20.3%"],
    ]

    c.setFont("Helvetica-Bold", 18.0)
    c.drawString(54, ty(68), title)
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(102), h1)
    y, _ = draw_wrapped_lines(c, intro, 54, 122, 504, "Helvetica", 10.0, 14.0)
    y = draw_borderless_table(c, ops_rows, [54, 260, 370, 480], y + 20)

    h2 = "Consolidated Balance Sheet Highlights"
    bs_rows = [
        ["Balance Sheet Account", "Sep 30, 2026", "Dec 31, 2025", "Footnote Summary"],
        ["Cash and Marketable Securities", "$2,410.8", "$2,105.0", "Includes short-term Treasury bills maturing in 90 days"],
        ["Accounts Receivable, Net", "$845.2", "$790.4", "Allowance for doubtful accounts stands at $14.2M"],
        ["Total Long-Term Debt", "$1,150.0", "$1,275.0", "Senior unsecured notes bearing 4.15% fixed coupon"],
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 22), h2)
    draw_ruled_table(c, bs_rows, 54, y + 36, [155, 85, 85, 179])
    c.showPage()

    # Page 2: 2-column MD&A + Risk bullets
    h3 = "Management Discussion and Analysis"
    p_l = (
        "Enterprise cloud adoption drove recurring billings growth across North America and "
        "Europe, expanding gross margin by 140 basis points year-over-year."
    )
    h4 = "Principal Risk Factors"
    risks = [
        "Foreign currency volatility across Euro and Yen operating subsidiaries.",
        "Data center power supply constraints in primary regional availability zones.",
        "Longer enterprise procurement cycles during macroeconomic tightening.",
    ]
    draw_two_columns(
        c,
        [("h2", h3), ("p", p_l)],
        [("h2", h4)] + [("bullet", r) for r in risks],
        72.0,
    )
    c.showPage()
    c.save()

    ordered_chunks = [title, h1, intro, h2, h3, p_l, h4, *risks]
    plain = "\n\n".join([
        title, h1, intro, *(" ".join(r) for r in ops_rows),
        h2, *(" ".join(r) for r in bs_rows),
        h3, p_l, h4, *risks,
    ])
    return {
        "doc_id": "d03_financial_10q_filing",
        "category": "domain_financial",
        "pages": 2,
        "plain_text": plain,
        "ordered_chunks": ordered_chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h1},
            {"level": 2, "text": h2},
            {"level": 2, "text": h3},
            {"level": 2, "text": h4},
        ],
        "list_items": [{"ordered": False, "text": r} for r in risks],
        "bold_run_ins": [],
        "tables": [
            {"ruled": False, "rows": ops_rows},
            {"ruled": True, "rows": bs_rows},
        ],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_d04_financial_fund_factsheet(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "d04_financial_fund_factsheet.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Meridian Global Dividend ETF — Fact Sheet"
    h1 = "Portfolio Strategy and Market Commentary"
    c1_p = "The fund invests in high-quality cash-generative equities across developed markets."
    c2_p = "Active sector limits restrict single-industry exposure below twenty-two percent."
    c3_p = "Quarterly distributions are paid from organic operating free cash flow."

    c.setFont("Helvetica-Bold", 18.0)
    c.drawString(54, ty(68), title)
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(100), h1)

    col_w = 156.0
    xs = [54.0, 228.0, 402.0]
    y1, _ = draw_wrapped_lines(c, c1_p, xs[0], 122, col_w, "Helvetica", 10.0, 14.0)
    y2, _ = draw_wrapped_lines(c, c2_p, xs[1], 122, col_w, "Helvetica", 10.0, 14.0)
    y3, _ = draw_wrapped_lines(c, c3_p, xs[2], 122, col_w, "Helvetica", 10.0, 14.0)
    y = max(y1, y2, y3) + 18.0

    h2 = "Top Holdings Allocation"
    holdings_rows = [
        ["Issuer", "Sector", "Weight", "Yield"],
        ["Microsoft Corp", "Technology", "6.4%", "0.8%"],
        ["Johnson & Johnson", "Healthcare", "4.9%", "3.1%"],
        ["JPMorgan Chase", "Financials", "4.5%", "2.4%"],
        ["Siemens AG", "Industrials", "3.8%", "2.7%"],
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y), h2)
    y = draw_ruled_table(c, holdings_rows, 54, y + 14, [180, 140, 90, 90])

    h3 = "Trailing Annualized Returns"
    perf_rows = [
        ["Share Class", "3M", "YTD", "1 Year", "3 Year", "5 Year"],
        ["ETF NAV", "+4.2%", "+11.6%", "+16.4%", "+10.8%", "+12.1%"],
        ["Benchmark Index", "+3.9%", "+10.8%", "+15.1%", "+10.2%", "+11.4%"],
        ["Category Median", "+3.1%", "+9.2%", "+13.0%", "+8.7%", "+9.9%"],
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 24), h3)
    draw_borderless_table(c, perf_rows, [54, 195, 260, 325, 405, 485], y + 44)
    c.showPage()
    c.save()

    ordered_chunks = [title, h1, c1_p, c2_p, c3_p, h2, h3]
    plain = "\n\n".join([
        title, h1, c1_p, c2_p, c3_p,
        h2, *(" ".join(r) for r in holdings_rows),
        h3, *(" ".join(r) for r in perf_rows),
    ])
    return {
        "doc_id": "d04_financial_fund_factsheet",
        "category": "domain_financial",
        "pages": 1,
        "plain_text": plain,
        "ordered_chunks": ordered_chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h1},
            {"level": 2, "text": h2},
            {"level": 2, "text": h3},
        ],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [
            {"ruled": True, "rows": holdings_rows},
            {"ruled": False, "rows": perf_rows},
        ],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


# ---------------------------------------------------------------------------
# Domain 3: Medical Documents
# ---------------------------------------------------------------------------

def doc_d05_medical_discharge_lab(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "d05_medical_discharge_lab.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Inpatient Clinical Discharge Summary"
    h1 = "Hospital Course"
    p1 = (
        "Patient was admitted for acute chest discomfort and stabilized with non-invasive "
        "telemetry monitoring. Post-operative recovery remained uncomplicated under standard "
        "cardio-pulmonary rehabilitation."
    )
    h2 = "Diagnostic Laboratory Panel"
    lab_rows = [
        ["Laboratory Test", "Result", "Units", "Reference Range", "Flag"],
        ["Serum Sodium", "140", "mmol/L", "136 - 145", "Normal"],
        ["Serum Potassium", "4.2", "mmol/L", "3.5 - 5.1", "Normal"],
        ["Hemoglobin A1c", "6.9", "%", "4.0 - 5.6", "High"],
        ["Troponin I", "0.02", "ng/mL", "0.00 - 0.04", "Normal"],
        ["LDL Cholesterol", "118", "mg/dL", "0 - 99", "High"],
    ]

    c.setFont("Helvetica-Bold", 18.5)
    c.drawString(54, ty(68), title)
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(100), h1)
    y, _ = draw_wrapped_lines(c, p1, 54, 120, 504, "Helvetica", 10.0, 14.0)
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 18), h2)
    y = draw_borderless_table(c, lab_rows, [54, 195, 265, 345, 470], y + 38)
    c.showPage()

    # Page 2: Ordered discharge medication list
    h3 = "Discharge Medications"
    meds = [
        "Metoprolol Succinate 50 mg orally once daily with morning meal.",
        "Lisinopril 10 mg orally once daily for blood pressure management.",
        "Atorvastatin 40 mg orally every evening for lipid stabilization.",
        "Low-dose Aspirin 81 mg orally once daily unless contraindicated.",
    ]
    h4 = "Follow-Up Instructions"
    p4 = (
        "Schedule outpatient cardiology consultation within seven days and repeat basic "
        "metabolic electrolyte screening prior to clinic visit."
    )
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(72), h3)
    my = 94.0
    c.setFont("Helvetica", 10.0)
    for idx, med in enumerate(meds, start=1):
        c.drawString(54, ty(my), f"{idx}.")
        my, _ = draw_wrapped_lines(c, med, 74, my, 484, "Helvetica", 10.0, 14.0)
        my += 4.0

    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(my + 16), h4)
    draw_wrapped_lines(c, p4, 54, my + 36, 504, "Helvetica", 10.0, 14.0)
    c.showPage()
    c.save()

    ordered_chunks = [title, h1, p1, h2, h3, *meds, h4, p4]
    plain = "\n\n".join([
        title, h1, p1, h2, *(" ".join(r) for r in lab_rows),
        h3, *meds, h4, p4,
    ])
    return {
        "doc_id": "d05_medical_discharge_lab",
        "category": "domain_medical",
        "pages": 2,
        "plain_text": plain,
        "ordered_chunks": ordered_chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h1},
            {"level": 2, "text": h2},
            {"level": 2, "text": h3},
            {"level": 2, "text": h4},
        ],
        "list_items": [{"ordered": True, "text": m} for m in meds],
        "bold_run_ins": [],
        "tables": [{"ruled": False, "rows": lab_rows}],
        "hyphen_tests": {
            "rejoin_expected": [],
            "preserve_hyphen": ["non-invasive", "post-operative", "cardio-pulmonary"],
        },
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_d06_medical_clinical_trial(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "d06_medical_clinical_trial.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "CARDIO-SAFE 302 Phase III Trial Report"
    h1 = "Study Objectives"
    p_l = (
        "This randomized double-blind multicenter trial evaluated cardiovascular event "
        "reduction across 1,220 enrolled adult outpatients over twenty-four months."
    )
    h2 = "Inclusion Criteria"
    criteria = [
        "Confirmed hypertension with systolic pressure exceeding 135 mmHg.",
        "Estimated glomerular filtration rate above 45 mL per minute.",
        "Stable background therapy for at least sixty days before randomization.",
    ]

    c.setFont("Helvetica-Bold", 18.5)
    c.drawString(54, ty(68), title)
    y = draw_two_columns(
        c,
        [("h2", h1), ("p", p_l)],
        [("h2", h2)] + [("bullet", cr) for cr in criteria],
        104.0,
    )

    h3 = "Treatment-Emergent Adverse Events"
    ae_rows = [
        ["Adverse Event", "Active Arm (n=612)", "Placebo Arm (n=608)", "p-value"],
        ["Mild Dizziness", "28 (4.6%)", "22 (3.6%)", "0.41"],
        ["Fatigue", "19 (3.1%)", "18 (3.0%)", "0.87"],
        ["Peripheral Edema", "11 (1.8%)", "9 (1.5%)", "0.66"],
        ["Discontinuation Due to AE", "7 (1.1%)", "8 (1.3%)", "0.79"],
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 18), h3)
    draw_ruled_table(c, ae_rows, 54, y + 32, [175, 120, 125, 80])
    c.showPage()
    c.save()

    ordered_chunks = [title, h1, p_l, h2, *criteria, h3]
    plain = "\n\n".join([
        title, h1, p_l, h2, *criteria,
        h3, *(" ".join(r) for r in ae_rows),
    ])
    return {
        "doc_id": "d06_medical_clinical_trial",
        "category": "domain_medical",
        "pages": 1,
        "plain_text": plain,
        "ordered_chunks": ordered_chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h1},
            {"level": 2, "text": h2},
            {"level": 2, "text": h3},
        ],
        "list_items": [{"ordered": False, "text": cr} for cr in criteria],
        "bold_run_ins": [],
        "tables": [{"ruled": True, "rows": ae_rows}],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": ["double-blind"]},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


# ---------------------------------------------------------------------------
# Domain 4: Retail Documents
# ---------------------------------------------------------------------------

def doc_d07_retail_invoice_po(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "d07_retail_invoice_po.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Northstar Supply Co. — Commercial Tax Invoice"
    h_bill = "Billing Information"
    bill_p = (
        "Billed to Pacific Retail Partners LLC, Accounts Payable Department, 420 Market "
        "Street, San Francisco, CA. Invoice #INV-2026-8841 due Net 30."
    )
    h_ship = "Shipping Destination"
    ship_p = (
        "Deliver to Central Fulfillment Dock 14, 1840 Harbor View Boulevard, Oakland, CA. "
        "Carrier Priority Freight Tracking #NSF-994021."
    )

    c.setFont("Helvetica-Bold", 18.0)
    c.drawString(54, ty(68), title)
    y = draw_two_columns(
        c,
        [("h2", h_bill), ("p", bill_p)],
        [("h2", h_ship), ("p", ship_p)],
        102.0,
    )

    h_items = "Itemized Purchase Order Lines"
    sku_rows = [
        ["SKU", "Item Description", "Qty", "Unit Price", "Extended"],
        ["SKU-1042", "Thermal Barcode Label Printer 300 DPI USB Ethernet", "12", "$245.00", "$2,940.00"],
        ["SKU-2088", "Handheld 2D Wireless Inventory Scanner with Cradle", "25", "$118.00", "$2,950.00"],
        ["SKU-4410", "Corrugated Shipping Cartons 18x14x12 (Bundle of 50)", "40", "$62.50", "$2,500.00"],
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 16), h_items)
    y = draw_ruled_table(c, sku_rows, 54, y + 30, [75, 225, 45, 75, 80])

    h_sum = "Tax and Freight Summary"
    summary_rows = [
        ["Charge Category", "Basis / Rate", "Amount"],
        ["Merchandise Subtotal", "77 Units", "$8,390.00"],
        ["Pallet Freight Charge", "Flat Rate Zone 2", "$285.00"],
        ["State Sales Tax", "8.25%", "$692.18"],
        ["Total Invoice Due", "USD Net 30", "$9,367.18"],
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 22), h_sum)
    y = draw_borderless_table(c, summary_rows, [54, 260, 440], y + 42)

    h_terms = "Return and Warranty Terms"
    terms = [
        "Defective hardware units may be exchanged within thirty calendar days of receipt.",
        "Custom printed packaging bundles are final sale once dispatched from warehouse.",
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 18), h_terms)
    ty_cur = y + 38
    for t in terms:
        c.setFont("Helvetica", 10.0)
        c.drawString(62, ty(ty_cur), "•")
        ty_cur, _ = draw_wrapped_lines(c, t, 76, ty_cur, 480, "Helvetica", 10.0, 14.0)
        ty_cur += 4.0
    c.showPage()
    c.save()

    ordered_chunks = [title, h_bill, bill_p, h_ship, ship_p, h_items, h_sum, h_terms, *terms]
    plain = "\n\n".join([
        title, h_bill, bill_p, h_ship, ship_p,
        h_items, *(" ".join(r) for r in sku_rows),
        h_sum, *(" ".join(r) for r in summary_rows),
        h_terms, *terms,
    ])
    return {
        "doc_id": "d07_retail_invoice_po",
        "category": "domain_retail",
        "pages": 1,
        "plain_text": plain,
        "ordered_chunks": ordered_chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h_bill},
            {"level": 2, "text": h_ship},
            {"level": 2, "text": h_items},
            {"level": 2, "text": h_sum},
            {"level": 2, "text": h_terms},
        ],
        "list_items": [{"ordered": False, "text": t} for t in terms],
        "bold_run_ins": [],
        "tables": [
            {"ruled": True, "rows": sku_rows},
            {"ruled": False, "rows": summary_rows},
        ],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def doc_d08_retail_merchandise_report(out_dir: Path) -> dict[str, Any]:
    pdf_path = out_dir / "d08_retail_merchandise_report.pdf"
    c = canvas.Canvas(str(pdf_path), pagesize=letter, invariant=1)

    title = "Omnichannel Retail Merchandising & Inventory Review"
    h1 = "Regional Channel Performance"
    p_l = (
        "Direct e-commerce order fulfillment grew 19% over last quarter driven by buy-online "
        "pickup-in-store inventory pooling across urban flagship locations."
    )
    h2 = "Markdown Strategy"
    p_r = (
        "Automated clearance triggers reduced end-of-season apparel carry-over while keeping "
        "blended category gross margin above forty-six percent."
    )

    c.setFont("Helvetica-Bold", 18.0)
    c.drawString(54, ty(68), title)
    y = draw_two_columns(c, [("h2", h1), ("p", p_l)], [("h2", h2), ("p", p_r)], 102.0)

    h3 = "Department Inventory and Sell-Through"
    inv_rows = [
        ["Department", "Store Units", "E-Com Units", "Sell-Through", "Gross Margin"],
        ["Outerwear", "14,200", "9,850", "82.4%", "51.2%"],
        ["Footwear", "22,400", "18,120", "76.8%", "48.5%"],
        ["Home Goods", "11,600", "7,430", "69.5%", "44.0%"],
        ["Accessories", "31,900", "15,200", "88.1%", "61.4%"],
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 18), h3)
    y = draw_borderless_table(c, inv_rows, [54, 175, 265, 365, 465], y + 38)

    h4 = "Vendor Replenishment Schedule"
    rep_rows = [
        ["Vendor Partner", "Lead Time", "Min Order Qty", "Replenishment Tier"],
        ["Cascade Apparel Group", "14 days", "250 units", "Weekly Automated"],
        ["Summit Footwear Supply", "21 days", "400 pairs", "Bi-Weekly Priority"],
        ["Harbor Home Craft", "28 days", "150 cartons", "Monthly Restock"],
    ]
    c.setFont("Helvetica-Bold", 13.5)
    c.drawString(54, ty(y + 22), h4)
    draw_ruled_table(c, rep_rows, 54, y + 36, [175, 90, 105, 130])
    c.showPage()
    c.save()

    ordered_chunks = [title, h1, p_l, h2, p_r, h3, h4]
    plain = "\n\n".join([
        title, h1, p_l, h2, p_r,
        h3, *(" ".join(r) for r in inv_rows),
        h4, *(" ".join(r) for r in rep_rows),
    ])
    return {
        "doc_id": "d08_retail_merchandise_report",
        "category": "domain_retail",
        "pages": 1,
        "plain_text": plain,
        "ordered_chunks": ordered_chunks,
        "headings": [
            {"level": 1, "text": title},
            {"level": 2, "text": h1},
            {"level": 2, "text": h2},
            {"level": 2, "text": h3},
            {"level": 2, "text": h4},
        ],
        "list_items": [],
        "bold_run_ins": [],
        "tables": [
            {"ruled": False, "rows": inv_rows},
            {"ruled": True, "rows": rep_rows},
        ],
        "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
        "headers_footers": [],
        "expected_figures": 0,
        "edge_expectations": {},
    }


def main() -> None:
    DOMAIN_CORPUS_DIR.mkdir(parents=True, exist_ok=True)
    builders = [
        doc_d01_research_ml_paper,
        doc_d02_research_biomed_study,
        doc_d03_financial_10q_filing,
        doc_d04_financial_fund_factsheet,
        doc_d05_medical_discharge_lab,
        doc_d06_medical_clinical_trial,
        doc_d07_retail_invoice_po,
        doc_d08_retail_merchandise_report,
    ]
    manifest_docs: list[dict[str, Any]] = []
    for builder in builders:
        gt = builder(DOMAIN_CORPUS_DIR)
        doc_id = gt["doc_id"]
        gt_path = DOMAIN_CORPUS_DIR / f"{doc_id}.ground_truth.json"
        gt_path.write_text(json.dumps(gt, indent=2), encoding="utf-8")
        manifest_docs.append(
            {
                "doc_id": doc_id,
                "category": gt["category"],
                "pdf": f"{doc_id}.pdf",
                "ground_truth": gt_path.name,
                "pages": gt["pages"],
            }
        )

    # Clean temporary image artifact created during generation
    for tmp_png in DOMAIN_CORPUS_DIR.glob("_tmp_*.png"):
        tmp_png.unlink()

    manifest = {"tier": "tier_domains", "documents": manifest_docs}
    (DOMAIN_CORPUS_DIR / "manifest.json").write_text(
        json.dumps(manifest, indent=2), encoding="utf-8"
    )
    print(f"[*] Generated {len(manifest_docs)} domain PDFs in {DOMAIN_CORPUS_DIR}")


if __name__ == "__main__":
    main()
