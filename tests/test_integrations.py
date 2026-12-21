"""Tests for pdf4rag MCP tools, LangChain loader, and LlamaIndex reader."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest
from reportlab.lib.pagesizes import letter
from reportlab.pdfgen import canvas

from pdf4rag.integrations.langchain import Pdf4RagLoader
from pdf4rag.integrations.llamaindex import Pdf4RagReader
from pdf4rag.mcp_server import (
    chunk_pdf_tool,
    extract_tables_tool,
    highlight_chunk_tool,
    inspect_pdf_tool,
    parse_pdf_tool,
)


@dataclass
class _DummyLangChainDoc:
    page_content: str
    metadata: dict[str, Any]


@dataclass
class _DummyLlamaDoc:
    text: str
    metadata: dict[str, Any]


def _make_rich_pdf(path: Path) -> Path:
    c = canvas.Canvas(str(path), pagesize=letter, invariant=1)

    # Page 1: Title, prose, and a clean 2x2 ruled table
    c.setFont("Helvetica-Bold", 18)
    c.drawString(72, 720, "Annual Revenue Report")
    c.setFont("Helvetica", 11)
    c.drawString(72, 690, "Summary of quarterly financial performance.")

    # Draw a 3-row x 2-col ruled table
    x0, x1, x2 = 72, 240, 400
    ys = [650, 625, 600, 575]
    for y in ys:
        c.line(x0, y, x2, y)
    for x in (x0, x1, x2):
        c.line(x, ys[0], x, ys[-1])
    rows = [("Quarter", "Revenue"), ("Q1", "$12.4M"), ("Q2", "$15.8M")]
    for idx, (col_a, col_b) in enumerate(rows):
        y_text = ys[idx] - 17
        c.setFont("Helvetica-Bold" if idx == 0 else "Helvetica", 10)
        c.drawString(x0 + 6, y_text, col_a)
        c.drawString(x1 + 6, y_text, col_b)
    c.showPage()

    # Page 2: Second section
    c.setFont("Helvetica-Bold", 16)
    c.drawString(72, 720, "Outlook and Guidance")
    c.setFont("Helvetica", 11)
    c.drawString(72, 690, "Growth is expected to accelerate in the second half.")
    c.showPage()
    c.save()
    return path


@pytest.fixture(autouse=True)
def _offline_env(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("PDF_NO_LLM", "1")
    for var in ("LLM_BASE_URL", "LLM_API_KEY", "LLM_MODEL", "OPENAI_BASE_URL", "OPENAI_API_KEY"):
        monkeypatch.delenv(var, raising=False)


def test_mcp_tools_end_to_end(tmp_path: Path) -> None:
    pdf = _make_rich_pdf(tmp_path / "report.pdf")

    info = inspect_pdf_tool(str(pdf), workers=1)
    assert info["total_pages"] == 2
    assert info["failures"] == 0
    assert info["table_count"] == 1
    assert info["heading_count"] >= 2
    assert any("Annual Revenue Report" in h["text"] for h in info["headings"])

    # Full parse + page range + truncation
    parsed_p2 = parse_pdf_tool(str(pdf), start_page=2, end_page=2, plain=True, workers=1)
    assert parsed_p2["returned_pages"] == [2, 2]
    assert "Outlook and Guidance" in parsed_p2["markdown"]
    assert "Annual Revenue Report" not in parsed_p2["markdown"]
    assert parsed_p2["truncated"] is False

    truncated = parse_pdf_tool(str(pdf), max_chars=20, workers=1)
    assert truncated["truncated"] is True
    assert len(truncated["markdown"]) == 20

    # Chunks with bounding boxes, highlights, page_sizes & heading paths
    chunked = chunk_pdf_tool(str(pdf), max_tokens=256, overlap=0, workers=1)
    assert chunked["chunk_count"] >= 1
    assert len(chunked["page_sizes"]) == 2
    first = chunked["chunks"][0]
    assert "heading_path" in first
    assert first["id"] == "chunk_0"
    assert first["strategy"] == "structure"
    assert len(first["bboxes"]) >= 1
    assert len(first["bboxes"][0]["bbox"]) == 4
    assert len(first["highlights"]) >= 1
    assert all(0.0 <= v <= 1.0 for v in first["highlights"][0]["bbox_norm"])

    # Configurable strategy via MCP chunk_pdf_tool
    paged = chunk_pdf_tool(str(pdf), strategy="page", pages_per_chunk=1, workers=1)
    assert paged["chunk_count"] == 2

    # Highlight rendering via MCP highlight_chunk_tool
    hl_dir = tmp_path / "mcp_hl"
    hl = highlight_chunk_tool(str(pdf), chunk_index=0, dpi=72, save_dir=str(hl_dir), workers=1)
    assert len(hl["pages"]) >= 1
    import base64

    png_bytes = base64.b64decode(hl["pages"][0]["png_base64"])
    assert png_bytes.startswith(b"\x89PNG\r\n\x1a\n")
    assert Path(hl["pages"][0]["saved_path"]).exists()

    # Table extraction
    tables = extract_tables_tool(str(pdf), workers=1)
    assert tables["table_count"] == 1
    t = tables["tables"][0]
    assert t["page"] == 1
    assert t["num_rows"] == 3
    assert t["num_cols"] == 2
    assert "$15.8M" in t["markdown"]
    assert "<table" in t["html"]


def test_mcp_tool_validation(tmp_path: Path) -> None:
    pdf = _make_rich_pdf(tmp_path / "val.pdf")
    with pytest.raises(ValueError):
        parse_pdf_tool(str(pdf), start_page=0)
    with pytest.raises(ValueError):
        parse_pdf_tool(str(pdf), start_page=3, end_page=1)
    with pytest.raises(ValueError):
        chunk_pdf_tool(str(pdf), max_tokens=0)


def test_langchain_loader_modes_and_batch(tmp_path: Path) -> None:
    pdf1 = _make_rich_pdf(tmp_path / "a.pdf")
    pdf2 = _make_rich_pdf(tmp_path / "b.pdf")

    # Chunks mode (default) with traceability metadata
    docs = Pdf4RagLoader(
        pdf1,
        mode="chunks",
        chunk_strategy="page",
        workers=1,
        document_cls=_DummyLangChainDoc,
    ).load()
    assert len(docs) == 2
    assert docs[0].metadata["source"] == str(pdf1)
    assert docs[0].metadata["total_pages"] == 2
    assert docs[0].metadata["strategy"] == "page"
    assert docs[0].metadata["chunk_id"] == "chunk_0"
    assert len(docs[0].metadata["page_sizes"]) == 2
    assert "bboxes" in docs[0].metadata
    assert len(docs[0].metadata["highlights"]) >= 1

    # Pages mode
    page_docs = Pdf4RagLoader(pdf1, mode="pages", workers=1, document_cls=_DummyLangChainDoc).load()
    assert len(page_docs) == 2
    assert page_docs[0].metadata["page"] == 1
    assert page_docs[1].metadata["page"] == 2

    # Single + multi-file batch mode
    batch_docs = Pdf4RagLoader(
        [pdf1, pdf2],
        mode="single",
        workers=1,
        plain=True,
        document_cls=_DummyLangChainDoc,
    ).load()
    assert len(batch_docs) == 2
    assert batch_docs[0].metadata["source"] == str(pdf1)
    assert batch_docs[1].metadata["source"] == str(pdf2)
    assert "Annual Revenue Report" in batch_docs[0].page_content


def test_llamaindex_reader_modes_and_extra_info(tmp_path: Path) -> None:
    pdf = _make_rich_pdf(tmp_path / "llama.pdf")

    chunks = Pdf4RagReader(
        mode="chunks",
        chunk_strategy="page",
        workers=1,
        document_cls=_DummyLlamaDoc,
    ).load_data(pdf, extra_info={"tenant": "acme"})
    assert len(chunks) == 2
    assert chunks[0].metadata["tenant"] == "acme"
    assert chunks[0].metadata["file_name"] == "llama.pdf"
    assert chunks[0].metadata["total_pages"] == 2
    assert chunks[0].metadata["strategy"] == "page"
    assert len(chunks[0].metadata["highlights"]) >= 1

    pages = Pdf4RagReader(mode="pages", workers=1, document_cls=_DummyLlamaDoc).load_data(pdf)
    assert len(pages) == 2
    assert pages[1].metadata["page"] == 2

    single = Pdf4RagReader(mode="single", workers=1, document_cls=_DummyLlamaDoc).load_data(pdf)
    assert len(single) == 1
    assert "Outlook and Guidance" in single[0].text
