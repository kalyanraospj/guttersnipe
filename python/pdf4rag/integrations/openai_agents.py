"""OpenAI Agents SDK toolset integration for ``pdf4rag``.

Usage::

    pip install "pdf4rag[openai-agents]"

    from agents import Agent
    from pdf4rag.integrations.openai_agents import get_openai_agent_tools

    agent = Agent(name="PDF Analyst", tools=get_openai_agent_tools())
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
    from agents import function_tool as _function_tool
except ImportError:  # pragma: no cover - optional dependency
    _function_tool = None  # type: ignore[assignment]


def get_openai_agent_tools(*, require_sdk: bool = False) -> list[Any]:
    """Return ``@function_tool``-wrapped ``pdf4rag`` tools for the OpenAI Agents SDK.

    When ``openai-agents`` is not installed and ``require_sdk=False``, returns
    the underlying typed Python callables.
    """
    fns = [inspect_pdf, parse_pdf, chunk_pdf, highlight_chunk, extract_tables]
    if _function_tool is None:
        if require_sdk:
            raise ImportError(
                'OpenAI Agents tools require "openai-agents". '
                'Install with: pip install "pdf4rag[openai-agents]"'
            )
        return fns
    return [_function_tool(fn) for fn in fns]


__all__ = ["get_openai_agent_tools"]
