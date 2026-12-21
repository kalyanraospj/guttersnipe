"""Google ADK (Agent Development Kit) toolset integration for ``pdf4rag``.

Usage::

    pip install "pdf4rag[adk]"

    from google.adk.agents import Agent
    from pdf4rag.integrations.adk import get_adk_tools

    agent = Agent(name="pdf_analyst", model="gemini-2.5-flash", tools=get_adk_tools())
"""

from __future__ import annotations

from typing import Any

from pdf4rag.integrations.pydantic_ai import (
    chunk_pdf,
    extract_tables,
    highlight_chunk,
    inspect_pdf,
    parse_pdf,
)

try:
    from google.adk.tools import FunctionTool as _AdkFunctionTool
except ImportError:  # pragma: no cover - optional dependency
    _AdkFunctionTool = None  # type: ignore[assignment]


def get_adk_tools(*, wrap_function_tool: bool = True) -> list[Any]:
    """Return ``pdf4rag`` tools ready for Google ADK ``Agent(tools=...)``.

    Google ADK natively accepts plain typed Python functions with docstrings, or
    ``google.adk.tools.FunctionTool`` instances (used automatically when
    ``google-adk`` is installed and ``wrap_function_tool=True``).
    """
    fns = [inspect_pdf, parse_pdf, chunk_pdf, highlight_chunk, extract_tables]
    if wrap_function_tool and _AdkFunctionTool is not None:
        return [_AdkFunctionTool(fn) for fn in fns]
    return fns


__all__ = ["get_adk_tools"]
