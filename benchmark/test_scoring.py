"""Unit tests for benchmark/scoring.py across D3-D7."""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from scoring import (
    compute_teds,
    parse_markdown_headings,
    parse_markdown_lists,
    parse_markdown_tables,
    score_reading_order,
    score_structure,
    score_tables,
    score_text_fidelity,
    score_visuals_and_edges,
)


def test_parse_markdown_tables_handles_escaped_pipes() -> None:
    md = (
        "| Module | Notes |\n"
        "| --- | --- |\n"
        "| parser | Alpha \\| Beta |\n"
        "| layout | ok |\n"
    )
    tables = parse_markdown_tables(md)
    assert len(tables) == 1
    assert tables[0][0] == ["Module", "Notes"]
    assert tables[0][1] == ["parser", "Alpha | Beta"]


def test_teds_exact_vs_perturbed() -> None:
    gt = [["A", "B"], ["1", "2"], ["3", "4"]]
    assert compute_teds(gt, gt) == 100.0
    perturbed = [["A", "B"], ["1", "999"], ["3", "4"]]
    score = compute_teds(perturbed, gt)
    assert 60.0 < score < 100.0
    assert compute_teds([], gt) == 0.0


def test_reading_order_penalizes_swapped_columns() -> None:
    gt = {
        "plain_text": "Title here\n\nLeft column one alpha beta.\n\nRight column two gamma delta.",
        "ordered_chunks": [
            "Title here",
            "Left column one alpha beta.",
            "Right column two gamma delta.",
        ],
    }
    good = score_reading_order(gt["plain_text"], gt, is_markdown=False)
    swapped = score_reading_order(
        "Title here\n\nRight column two gamma delta.\n\nLeft column one alpha beta.",
        gt,
        is_markdown=False,
    )
    assert good["nid"] == 100.0
    assert good["chunk_order"] == 100.0
    assert swapped["nid"] < good["nid"]
    assert swapped["chunk_order"] < good["chunk_order"]


def test_text_fidelity_hyphen_and_compound() -> None:
    gt = {
        "plain_text": "We saw investigation of non-prednisone.",
        "hyphen_tests": {
            "rejoin_expected": ["investigation"],
            "preserve_hyphen": ["non-prednisone"],
        },
    }
    ok = score_text_fidelity("We saw investigation of non-prednisone.", gt, is_markdown=False)
    broken = score_text_fidelity("We saw investi- gation of non prednisone.", gt, is_markdown=False)
    assert ok["hyphen_acc"] == 100.0
    assert broken["hyphen_acc"] == 0.0


def test_structure_mhs_lists_and_bold_runin() -> None:
    md = (
        "# Main Title\n\n"
        "## Section One\n\n"
        "**Note:** Keep this intact.\n\n"
        "- First bullet\n"
        "1. First ordered\n"
    )
    gt = {
        "headings": [
            {"level": 1, "text": "Main Title"},
            {"level": 2, "text": "Section One"},
        ],
        "list_items": [
            {"ordered": False, "text": "First bullet"},
            {"ordered": True, "text": "First ordered"},
        ],
        "bold_run_ins": ["Note:"],
    }
    res = score_structure(md, gt, supports_markdown=True)
    assert res["mhs"] == 100.0
    assert res["list_f1"] == 100.0
    assert res["bold_runin_recall"] == 100.0
    assert len(parse_markdown_headings(md)) == 2
    assert len(parse_markdown_lists(md)) == 2


def test_score_tables_none_when_unsupported() -> None:
    gt = {"tables": [{"ruled": True, "rows": [["H1", "H2"], ["a", "b"]]}]}
    res = score_tables("H1 H2 a b", None, gt, supports_tables=False)
    assert res == {"teds": None, "cell_f1": None, "table_recall": None}


def test_visuals_and_edges() -> None:
    gt = {
        "expected_figures": 2,
        "edge_expectations": {
            "callout_text_preserved": "Important notice text inside box",
            "rotated_text": "Landscape rotated content",
        },
    }
    res = score_visuals_and_edges(
        "Important notice text inside box and Landscape rotated content",
        2,
        gt,
        is_markdown=True,
    )
    assert res["figure_count_acc"] == 100.0
    assert res["callout_preserved"] is True
    assert res["rotated_ok"] is True


def test_large_document_scoring_fast_and_accurate() -> None:
    import time

    pages = 1000
    heading_texts = [f"Chapter {p}: High-volume benchmark" for p in range(1, pages + 1)]
    chunks = [f"Body block {p} with steady throughput." for p in range(1, pages + 1)]
    list_texts = [f"Item {p}" for p in range(1, 301)]
    table_texts = [f"Metric Val R{p} {p}" for p in range(1, 301)]
    gt_plain = "\n\n".join(
        [f"{h}\n\n{c}" for h, c in zip(heading_texts, chunks)] + list_texts + table_texts
    )
    gt = {
        "plain_text": gt_plain,
        "ordered_chunks": chunks,
        "headings": [{"level": 2, "text": h} for h in heading_texts],
        "list_items": [{"ordered": False, "text": f"Item {p}"} for p in range(1, 301)],
        "tables": [{"ruled": True, "rows": [["Metric", "Val"], [f"R{p}", str(p)]]} for p in range(1, 301)],
    }
    md_parts = [f"## {h}\n\n{c}" for h, c in zip(heading_texts, chunks)]
    for p in range(1, 301):
        md_parts.append(f"- Item {p}\n\n| Metric | Val |\n| --- | --- |\n| R{p} | {p} |")
    pred_md = "\n\n".join(md_parts)

    t0 = time.perf_counter()
    d3 = score_text_fidelity(pred_md, gt, is_markdown=True)
    d4 = score_reading_order(pred_md, gt, is_markdown=True)
    d5 = score_tables(pred_md, None, gt, supports_tables=True)
    d6 = score_structure(pred_md, gt, supports_markdown=True)
    elapsed = time.perf_counter() - t0

    assert elapsed < 15.0, f"1,000-page scoring took too long: {elapsed:.2f}s"
    assert d3["token_f1"] > 90.0
    assert d4["chunk_order"] == 100.0
    assert d5["teds"] == 100.0
    assert d6["mhs"] == 100.0
    assert d6["list_f1"] == 100.0


def test_score_tables_parses_html_tables() -> None:
    gt = {
        "tables": [{"ruled": True, "rows": [["Metric", "Val"], ["A", "1"], ["B", "2"]]}],
    }
    pred_html = (
        "<table><thead><tr><th>Metric</th><th>Val</th></tr></thead>"
        "<tbody><tr><td>A</td><td>1</td></tr><tr><td>B</td><td>2</td></tr></tbody></table>"
    )
    res = score_tables(pred_html, None, gt, supports_tables=True)
    assert res["teds"] == 100.0
    assert res["table_recall"] == 100.0


def test_strip_markdown_to_text_strips_html_table_tags() -> None:
    from scoring import strip_markdown_to_text

    html_md = (
        "Intro text\n\n"
        "<table><thead><tr><th rowspan=\"2\">Col A</th><th colspan=\"2\">Col B</th></tr></thead>"
        "<tbody><tr><td>1</td><td>2</td><td>3</td></tr></tbody></table>"
    )
    gfm_md = "Intro text\n\n| Col A | Col B |\n| --- | --- |\n| 1 | 2 | 3 |"
    assert strip_markdown_to_text(html_md, is_markdown=True) == strip_markdown_to_text(
        gfm_md, is_markdown=True
    )


def test_strip_markdown_to_text_preserves_numbered_headings() -> None:
    from scoring import strip_markdown_to_text

    md = "## 1. Introduction\n\n1. First item\n2. Second item"
    assert strip_markdown_to_text(md, is_markdown=True) == "1. Introduction First item Second item"
