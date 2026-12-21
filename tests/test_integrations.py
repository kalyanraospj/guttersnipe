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


def test_langgraph_tools_and_state_nodes(tmp_path: Path) -> None:
    import base64
    import json

    from pdf4rag.integrations.langgraph import (
        get_pdf4rag_tools,
        make_citation_highlight_node,
        make_pdf_ingest_node,
    )

    pdf = _make_rich_pdf(tmp_path / "lg.pdf")

    # 1. Tool factory (both callable mode and custom StructuredTool-like wrapper)
    callables = get_pdf4rag_tools(as_callables=True)
    assert len(callables) == 5
    inspected = json.loads(callables[0](str(pdf)))
    assert inspected["total_pages"] == 2

    class _FakeStructuredTool:
        def __init__(self, func: Any, name: str, description: str) -> None:
            self.func = func
            self.name = name
            self.description = description

        @classmethod
        def from_function(cls, *, func: Any, name: str, description: str) -> _FakeStructuredTool:
            return cls(func=func, name=name, description=description)

    wrapped = get_pdf4rag_tools(tool_cls=_FakeStructuredTool)
    assert [t.name for t in wrapped] == [
        "pdf4rag_inspect_pdf",
        "pdf4rag_parse_pdf",
        "pdf4rag_chunk_pdf",
        "pdf4rag_highlight_chunk",
        "pdf4rag_extract_tables",
    ]
    chunk_payload = json.loads(wrapped[2].func(str(pdf), strategy="page"))
    assert chunk_payload["chunk_count"] == 2

    # 2. Ingest node -> Citation highlight node pipeline
    ingest = make_pdf_ingest_node(chunk_strategy="sentence", chunk_size=2, size_unit="sentences", workers=1)
    state = ingest({"pdf_path": str(pdf)})
    assert len(state["chunks"]) >= 2
    assert str(pdf) in state["page_sizes"]
    assert len(state["chunks"][0]["highlights"]) >= 1

    hl_dir = tmp_path / "lg_hl"
    highlight = make_citation_highlight_node(dpi=72, save_dir=hl_dir)
    out = highlight({"pdf_path": str(pdf), "cited_chunks": [state["chunks"][0]]})
    assert len(out["highlighted_citations"]) == 1
    first_page = out["highlighted_citations"][0]["pages"][0]
    assert base64.b64decode(first_page["png_base64"]).startswith(b"\x89PNG\r\n\x1a\n")
    assert Path(first_page["saved_path"]).exists()


def test_crewai_haystack_pydantic_openai_adk_integrations(tmp_path: Path) -> None:
    import base64
    import json

    from pdf4rag.integrations import (
        Pdf4RagConverter,
        get_adk_tools,
        get_crewai_tools,
        get_openai_agent_tools,
        get_pydantic_ai_tools,
    )

    pdf = _make_rich_pdf(tmp_path / "multi_fw.pdf")

    # CrewAI tools
    crew_tools = get_crewai_tools()
    assert len(crew_tools) == 5
    crew_chunks = json.loads(crew_tools[2].run(str(pdf), strategy="page"))
    assert crew_chunks["chunk_count"] == 2
    crew_hl = json.loads(crew_tools[3].run(str(pdf), chunk_index=0, dpi=72))
    assert base64.b64decode(crew_hl["pages"][0]["png_base64"]).startswith(b"\x89PNG\r\n\x1a\n")

    # Haystack 2.x converter
    @dataclass
    class _DummyHaystackDoc:
        content: str
        meta: dict[str, Any]

    conv = Pdf4RagConverter(
        mode="chunks",
        chunk_strategy="parent_child",
        chunk_config={"parent_size": 200, "parent_overlap": 0, "child_size": 40, "child_overlap": 0},
        workers=1,
        document_cls=_DummyHaystackDoc,
    )
    hs_out = conv.run(sources=[pdf], meta={"pipeline": "rag"})
    hs_docs = hs_out["documents"]
    assert len(hs_docs) >= 2
    assert hs_docs[0].meta["pipeline"] == "rag"
    assert hs_docs[0].meta["strategy"] == "parent_child"
    assert len(hs_docs[0].meta["highlights"]) >= 1
    assert len(hs_docs[0].meta["page_sizes"]) == 2

    # PydanticAI, OpenAI Agents SDK, and Google ADK tools
    for tools in (
        get_pydantic_ai_tools(as_functions=True),
        get_openai_agent_tools(),
        get_adk_tools(wrap_function_tool=False),
    ):
        assert len(tools) == 5
        info = tools[0](str(pdf))
        assert info["total_pages"] == 2
        ch = tools[2](str(pdf), strategy="page")
        assert ch["chunk_count"] == 2
        hl = tools[3](str(pdf), chunk_index=0, dpi=72)
        assert base64.b64decode(hl["pages"][0]["png_base64"]).startswith(b"\x89PNG\r\n\x1a\n")


def test_vectordb_payload_helpers(tmp_path: Path) -> None:
    import json

    import pdf4rag
    from pdf4rag.integrations import to_chroma_records, to_pinecone_records, to_qdrant_points

    pdf = _make_rich_pdf(tmp_path / "vdb.pdf")
    res = pdf4rag.parse(pdf, workers=1, image_summary=False, write_files=False)
    chunks = res.chunks(strategy="sentence", chunk_size=2, size_unit="sentences")

    chroma = to_chroma_records(chunks, source=str(pdf), page_sizes=res.page_sizes, id_prefix="doc1_")
    assert len(chroma["ids"]) == len(chunks)
    assert chroma["ids"][0] == "doc1_chunk_0"
    assert len(json.loads(chroma["metadatas"][0]["highlights_json"])) >= 1

    vecs = [[0.1, 0.2, 0.3] for _ in chunks]
    qdrant = to_qdrant_points(chunks, vectors=vecs, source=str(pdf), page_sizes=res.page_sizes)
    assert len(qdrant) == len(chunks)
    assert len(qdrant[0]["payload"]["highlights"]) >= 1
    assert qdrant[0]["vector"] == [0.1, 0.2, 0.3]

    pinecone = to_pinecone_records(chunks, vectors=vecs, source=str(pdf))
    assert len(pinecone) == len(chunks)
    assert pinecone[0]["values"] == [0.1, 0.2, 0.3]
    assert "text" in pinecone[0]["metadata"]
