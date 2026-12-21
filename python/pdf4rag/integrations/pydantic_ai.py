"""PydanticAI toolset integration for ``pdf4rag``.

Usage::

    pip install "pdf4rag[pydantic-ai]"

    from pydantic_ai import Agent
    from pdf4rag.integrations.pydantic_ai import get_pydantic_ai_tools

    agent = Agent("openai:gpt-4o-mini", tools=get_pydantic_ai_tools())
"""

from __future__ import annotations

from typing import Any

from pdf4rag.mcp_server import (
    chunk_pdf_tool,
    extract_tables_tool,
    highlight_chunk_tool,
    inspect_pdf_tool,
    parse_pdf_tool,
)

try:
    from pydantic_ai import Tool as _PydanticTool
except ImportError:  # pragma: no cover - optional dependency
    _PydanticTool = None  # type: ignore[assignment]


def inspect_pdf(path: str) -> dict[str, Any]:
    """Inspect a local PDF: page count, heading outline, table/figure counts, and scan count."""
    return inspect_pdf_tool(path)


def parse_pdf(
    path: str,
    start_page: int | None = None,
    end_page: int | None = None,
    plain: bool = True,
    max_chars: int | None = None,
) -> dict[str, Any]:
    """Parse a local PDF (or 1-based page range) into deterministic, layout-aware Markdown."""
    return parse_pdf_tool(
        path,
        start_page=start_page,
        end_page=end_page,
        plain=plain,
        max_chars=max_chars,
    )


def chunk_pdf(
    path: str,
    strategy: str = "structure",
    chunk_size: int | None = None,
    max_tokens: int = 384,
    overlap: int = 0,
    size_unit: str = "tokens",
    start_page: int | None = None,
    end_page: int | None = None,
) -> dict[str, Any]:
    """Split a local PDF into configurable RAG chunks with line-accurate PDF highlights."""
    return chunk_pdf_tool(
        path,
        max_tokens=max_tokens,
        overlap=overlap,
        start_page=start_page,
        end_page=end_page,
        strategy=strategy,
        chunk_size=chunk_size,
        size_unit=size_unit,
    )


def highlight_chunk(
    path: str,
    chunk_index: int | None = None,
    highlights: list[dict[str, Any]] | None = None,
    strategy: str = "structure",
    chunk_size: int | None = None,
    dpi: int = 150,
    crop_margin_pt: float | None = None,
    save_dir: str | None = None,
) -> dict[str, Any]:
    """Render yellow-highlighted PNG(s) tracing a chunk back to its exact PDF source lines."""
    return highlight_chunk_tool(
        path,
        chunk_index=chunk_index,
        highlights=highlights,
        strategy=strategy,
        chunk_size=chunk_size,
        dpi=dpi,
        crop_margin_pt=crop_margin_pt,
        save_dir=save_dir,
    )


def extract_tables(
    path: str,
    start_page: int | None = None,
    end_page: int | None = None,
) -> dict[str, Any]:
    """Extract all structured tables from a local PDF as Markdown, HTML (with spans), and rows."""
    return extract_tables_tool(path, start_page=start_page, end_page=end_page)


def get_pydantic_ai_tools(*, as_functions: bool = False) -> list[Any]:
    """Return ``pdf4rag`` tools for PydanticAI ``Agent(..., tools=...)``.

    When ``pydantic_ai`` is installed, returns ``list[pydantic_ai.Tool]``
    (with ``takes_ctx=False``). Pass ``as_functions=True`` to return plain
    typed functions directly (which PydanticAI ``Agent`` also accepts).
    """
    fns = [inspect_pdf, parse_pdf, chunk_pdf, highlight_chunk, extract_tables]
    if as_functions or _PydanticTool is None:
        return fns
    return [_PydanticTool(fn, takes_ctx=False) for fn in fns]


__all__ = [
    "chunk_pdf",
    "extract_tables",
    "get_pydantic_ai_tools",
    "highlight_chunk",
    "inspect_pdf",
    "parse_pdf",
]
