"""CrewAI ``BaseTool`` integration for ``pdf4rag``.

Usage::

    pip install "pdf4rag[crewai]"

    from crewai import Agent
    from pdf4rag.integrations.crewai import get_crewai_tools

    researcher = Agent(role="PDF Analyst", ..., tools=get_crewai_tools())
"""

from __future__ import annotations

import json
from typing import Any

from pdf4rag.mcp_server import (
    chunk_pdf_tool,
    extract_tables_tool,
    highlight_chunk_tool,
    inspect_pdf_tool,
    parse_pdf_tool,
)

try:
    from crewai.tools import BaseTool as _CrewBaseTool
except ImportError:  # pragma: no cover - optional dependency
    _CrewBaseTool = None  # type: ignore[assignment]


class _FallbackBaseTool:
    """Minimal fallback base class when ``crewai`` is not installed."""

    name: str = ""
    description: str = ""

    def run(self, *args: Any, **kwargs: Any) -> str:
        return self._run(*args, **kwargs)

    def _run(self, *args: Any, **kwargs: Any) -> str:  # pragma: no cover
        raise NotImplementedError


_Base: type[Any] = _CrewBaseTool if _CrewBaseTool is not None else _FallbackBaseTool


class Pdf4RagInspectTool(_Base):  # type: ignore[valid-type,misc]
    """CrewAI tool returning PDF page count, heading outline, and table/figure counts."""

    name: str = "pdf4rag_inspect_pdf"
    description: str = (
        "Inspect a local PDF file and return JSON with total_pages, headings, "
        "table_count, figure_count, and scanned page count."
    )

    def _run(self, path: str) -> str:
        return json.dumps(inspect_pdf_tool(path), ensure_ascii=False)


class Pdf4RagParseTool(_Base):  # type: ignore[valid-type,misc]
    """CrewAI tool converting a local PDF (or page range) to layout-aware Markdown."""

    name: str = "pdf4rag_parse_pdf"
    description: str = (
        "Parse a local PDF (optionally bounded by 1-based start_page/end_page) "
        "into deterministic, layout-aware Markdown."
    )

    def _run(
        self,
        path: str,
        start_page: int | None = None,
        end_page: int | None = None,
        plain: bool = True,
        max_chars: int | None = None,
    ) -> str:
        return json.dumps(
            parse_pdf_tool(
                path,
                start_page=start_page,
                end_page=end_page,
                plain=plain,
                max_chars=max_chars,
            ),
            ensure_ascii=False,
        )


class Pdf4RagChunkTool(_Base):  # type: ignore[valid-type,misc]
    """CrewAI tool splitting a PDF with any of 8 chunking strategies and line highlights."""

    name: str = "pdf4rag_chunk_pdf"
    description: str = (
        "Split a local PDF into RAG chunks using any strategy (structure, fixed, "
        "recursive, sentence, page, layout, parent_child, semantic) with line-accurate highlights."
    )

    def _run(
        self,
        path: str,
        strategy: str = "structure",
        chunk_size: int | None = None,
        max_tokens: int = 384,
        overlap: int = 0,
        size_unit: str = "tokens",
    ) -> str:
        return json.dumps(
            chunk_pdf_tool(
                path,
                max_tokens=max_tokens,
                overlap=overlap,
                strategy=strategy,
                chunk_size=chunk_size,
                size_unit=size_unit,
            ),
            ensure_ascii=False,
        )


class Pdf4RagHighlightTool(_Base):  # type: ignore[valid-type,misc]
    """CrewAI tool rendering yellow-highlighted PNGs tracing a chunk back to the PDF."""

    name: str = "pdf4rag_highlight_chunk"
    description: str = (
        "Render yellow-highlighted PNG page(s) for a PDF chunk index or explicit "
        "highlight spans, returning base64 PNGs and optional saved paths."
    )

    def _run(
        self,
        path: str,
        chunk_index: int | None = None,
        highlights: list[dict[str, Any]] | None = None,
        strategy: str = "structure",
        dpi: int = 150,
        crop_margin_pt: float | None = None,
        save_dir: str | None = None,
    ) -> str:
        return json.dumps(
            highlight_chunk_tool(
                path,
                chunk_index=chunk_index,
                highlights=highlights,
                strategy=strategy,
                dpi=dpi,
                crop_margin_pt=crop_margin_pt,
                save_dir=save_dir,
            ),
            ensure_ascii=False,
        )


class Pdf4RagTablesTool(_Base):  # type: ignore[valid-type,misc]
    """CrewAI tool extracting structured tables (GFM Markdown, HTML with spans, rows)."""

    name: str = "pdf4rag_extract_tables"
    description: str = (
        "Extract all tables from a local PDF as Markdown, semantic HTML with "
        "colspan/rowspan, and normalized row grids."
    )

    def _run(
        self,
        path: str,
        start_page: int | None = None,
        end_page: int | None = None,
    ) -> str:
        return json.dumps(
            extract_tables_tool(path, start_page=start_page, end_page=end_page),
            ensure_ascii=False,
        )


def get_crewai_tools(*, require_crewai: bool = False) -> list[Any]:
    """Return all 5 ``pdf4rag`` CrewAI tools.

    Set ``require_crewai=True`` to raise ``ImportError`` when ``crewai`` is not installed.
    """
    if require_crewai and _CrewBaseTool is None:
        raise ImportError(
            'CrewAI tools require "crewai". Install with: pip install "pdf4rag[crewai]"'
        )
    return [
        Pdf4RagInspectTool(),
        Pdf4RagParseTool(),
        Pdf4RagChunkTool(),
        Pdf4RagHighlightTool(),
        Pdf4RagTablesTool(),
    ]


__all__ = [
    "Pdf4RagChunkTool",
    "Pdf4RagHighlightTool",
    "Pdf4RagInspectTool",
    "Pdf4RagParseTool",
    "Pdf4RagTablesTool",
    "get_crewai_tools",
]
