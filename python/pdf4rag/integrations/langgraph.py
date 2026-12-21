"""LangGraph tools and state-graph nodes for ``pdf4rag``.

Works seamlessly with LangGraph ``ToolNode`` and ``StateGraph``::

    pip install "pdf4rag[langgraph]"

    from langgraph.prebuilt import ToolNode
    from pdf4rag.integrations.langgraph import (
        get_pdf4rag_tools,
        make_pdf_ingest_node,
        make_citation_highlight_node,
    )

    tool_node = ToolNode(get_pdf4rag_tools())
    ingest_node = make_pdf_ingest_node(chunk_strategy="parent_child", parent_size=1024, child_size=256)
    highlight_node = make_citation_highlight_node(dpi=150)
"""

from __future__ import annotations

import base64
import json
import os
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pdf4rag
from pdf4rag.mcp_server import (
    chunk_pdf_tool,
    extract_tables_tool,
    highlight_chunk_tool,
    inspect_pdf_tool,
    parse_pdf_tool,
)

try:
    from langchain_core.tools import StructuredTool as _StructuredTool
except ImportError:  # pragma: no cover - optional dependency
    _StructuredTool = None  # type: ignore[assignment]


def _inspect_pdf_json(path: str) -> str:
    """Inspect a local PDF: page count, heading outline, table/figure counts, and scan count."""
    return json.dumps(inspect_pdf_tool(path), ensure_ascii=False)


def _parse_pdf_json(
    path: str,
    start_page: int | None = None,
    end_page: int | None = None,
    plain: bool = True,
    max_chars: int | None = None,
) -> str:
    """Convert a local PDF (or 1-based inclusive page range) to layout-aware Markdown."""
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


def _chunk_pdf_json(
    path: str,
    strategy: str = "structure",
    chunk_size: int | None = None,
    max_tokens: int = 384,
    overlap: int = 0,
    size_unit: str = "tokens",
    start_page: int | None = None,
    end_page: int | None = None,
) -> str:
    """Split a local PDF into configurable RAG chunks with line-accurate highlights."""
    return json.dumps(
        chunk_pdf_tool(
            path,
            max_tokens=max_tokens,
            overlap=overlap,
            start_page=start_page,
            end_page=end_page,
            strategy=strategy,
            chunk_size=chunk_size,
            size_unit=size_unit,
        ),
        ensure_ascii=False,
    )


def _highlight_chunk_json(
    path: str,
    chunk_index: int | None = None,
    highlights: list[dict[str, Any]] | None = None,
    strategy: str = "structure",
    chunk_size: int | None = None,
    max_tokens: int = 384,
    overlap: int = 0,
    size_unit: str = "tokens",
    dpi: int = 150,
    color: str | None = None,
    crop_margin_pt: float | None = None,
    save_dir: str | None = None,
) -> str:
    """Render yellow-highlighted PNG(s) showing the exact source lines for a PDF chunk."""
    return json.dumps(
        highlight_chunk_tool(
            path,
            chunk_index=chunk_index,
            highlights=highlights,
            strategy=strategy,
            chunk_size=chunk_size,
            max_tokens=max_tokens,
            overlap=overlap,
            size_unit=size_unit,
            dpi=dpi,
            color=color,
            crop_margin_pt=crop_margin_pt,
            save_dir=save_dir,
        ),
        ensure_ascii=False,
    )


def _extract_tables_json(
    path: str,
    start_page: int | None = None,
    end_page: int | None = None,
) -> str:
    """Extract all structured tables from a local PDF as Markdown, HTML, and row grids."""
    return json.dumps(
        extract_tables_tool(path, start_page=start_page, end_page=end_page),
        ensure_ascii=False,
    )


def get_pdf4rag_tools(
    *,
    as_callables: bool = False,
    tool_cls: type[Any] | None = None,
) -> list[Any]:
    """Return ready-to-bind LangGraph / LangChain tools for ``pdf4rag``.

    Tools included: ``pdf4rag_inspect_pdf``, ``pdf4rag_parse_pdf``,
    ``pdf4rag_chunk_pdf``, ``pdf4rag_highlight_chunk``, ``pdf4rag_extract_tables``.

    Pass ``as_callables=True`` to receive plain typed Python functions instead of
    ``StructuredTool`` instances.
    """
    specs: list[tuple[str, str, Callable[..., str]]] = [
        (
            "pdf4rag_inspect_pdf",
            "Inspect a local PDF: page count, heading outline, table/figure counts, and scan count.",
            _inspect_pdf_json,
        ),
        (
            "pdf4rag_parse_pdf",
            "Parse a local PDF (or 1-based page range) into deterministic, layout-aware Markdown.",
            _parse_pdf_json,
        ),
        (
            "pdf4rag_chunk_pdf",
            "Chunk a local PDF with any of 8 strategies and return line-accurate PDF highlights.",
            _chunk_pdf_json,
        ),
        (
            "pdf4rag_highlight_chunk",
            "Render yellow-highlighted PNG page(s) tracing a chunk back to its exact PDF lines.",
            _highlight_chunk_json,
        ),
        (
            "pdf4rag_extract_tables",
            "Extract all tables from a local PDF as Markdown, HTML (with spans), and row arrays.",
            _extract_tables_json,
        ),
    ]
    if as_callables:
        return [fn for _, _, fn in specs]

    cls = tool_cls or _StructuredTool
    if cls is None:
        raise ImportError(
            'get_pdf4rag_tools requires "langchain-core" (or pass as_callables=True). '
            'Install it with: pip install "pdf4rag[langgraph]"'
        )
    return [cls.from_function(func=fn, name=name, description=desc) for name, desc, fn in specs]


def make_pdf_ingest_node(
    *,
    input_key: str = "pdf_path",
    output_key: str = "chunks",
    chunk_strategy: str = "structure",
    chunk_size: int | None = None,
    max_tokens: int = 384,
    overlap: int = 0,
    size_unit: str = "tokens",
    chunk_config: dict[str, Any] | None = None,
    embed_fn: Any = None,
    workers: int | None = None,
    plain: bool = False,
) -> Callable[[dict[str, Any]], dict[str, Any]]:
    """Build a LangGraph ``StateGraph`` node that parses & chunks PDF(s) with traceability.

    Reads ``state[input_key]`` (a single path or sequence of paths) and returns a
    partial state update containing ``output_key`` (list of chunk dicts with
    ``source``, ``page_sizes``, and line-accurate ``highlights``).
    """
    extra_cfg = dict(chunk_config or {})

    def _node(state: dict[str, Any]) -> dict[str, Any]:
        raw = state.get(input_key)
        if raw is None:
            raise ValueError(f"LangGraph state missing required key {input_key!r}")
        paths = [Path(raw)] if isinstance(raw, (str, os.PathLike)) else [Path(p) for p in raw]
        if not paths:
            return {output_key: [], "page_sizes": {}}

        if len(paths) == 1:
            results = [
                pdf4rag.parse(
                    paths[0],
                    workers=workers,
                    image_summary=False,
                    plain=plain,
                    write_files=False,
                    include_blocks=True,
                )
            ]
        else:
            results = pdf4rag.parse_batch(
                paths,
                workers=workers,
                image_summary=False,
                plain=plain,
                write_files=False,
                include_blocks=True,
            )

        chunk_kwargs: dict[str, Any] = {
            "strategy": chunk_strategy,
            "size_unit": size_unit,
            "overlap": overlap,
            **extra_cfg,
        }
        if chunk_size is not None:
            chunk_kwargs["chunk_size"] = chunk_size
        else:
            chunk_kwargs.setdefault("max_tokens", max_tokens)
        if embed_fn is not None:
            chunk_kwargs["embed_fn"] = embed_fn

        all_chunks: list[dict[str, Any]] = []
        page_sizes_map: dict[str, list[list[float]]] = {}
        for path, res in zip(paths, results):
            src = str(path)
            page_sizes_map[src] = [list(ps) for ps in res.page_sizes]
            for ch in res.chunks(**chunk_kwargs):
                all_chunks.append({**ch, "source": src})

        return {output_key: all_chunks, "page_sizes": page_sizes_map}

    return _node


def make_citation_highlight_node(
    *,
    chunks_key: str = "cited_chunks",
    source_key: str = "pdf_path",
    output_key: str = "highlighted_citations",
    dpi: int = 150,
    color: str | tuple[int, ...] | None = None,
    crop_margin_pt: float | None = None,
    save_dir: str | os.PathLike[str] | None = None,
) -> Callable[[dict[str, Any]], dict[str, Any]]:
    """Build a LangGraph ``StateGraph`` node that renders yellow-highlighted PNGs
    for retrieved/cited chunks.

    Each item in ``state[chunks_key]`` may be a chunk dict (from ``res.chunks()``
    or ``make_pdf_ingest_node``) or a LangChain ``Document`` whose ``metadata``
    holds ``source`` and ``highlights``.
    """

    def _node(state: dict[str, Any]) -> dict[str, Any]:
        items = state.get(chunks_key) or []
        default_source = state.get(source_key)
        rendered_items: list[dict[str, Any]] = []
        for idx, item in enumerate(items):
            if isinstance(item, dict):
                src = item.get("source") or default_source
                spans = item.get("highlights") or []
                cid = item.get("id", f"citation_{idx}")
            else:
                meta = getattr(item, "metadata", {}) or {}
                src = meta.get("source") or default_source
                spans = meta.get("highlights") or []
                cid = meta.get("chunk_id", f"citation_{idx}")
            if not src or not spans:
                continue
            prefix = f"{cid}"
            pngs = pdf4rag.highlight_pdf(
                src,
                spans,
                dpi=dpi,
                color=color,
                crop_margin_pt=crop_margin_pt,
                save_dir=save_dir,
                prefix=prefix,
            )
            pages_out = []
            for pg, data in sorted(pngs.items()):
                entry: dict[str, Any] = {
                    "page": pg,
                    "png_base64": base64.b64encode(data).decode("ascii"),
                }
                if save_dir is not None:
                    entry["saved_path"] = str(Path(save_dir) / f"{prefix}_page_{pg}.png")
                pages_out.append(entry)
            rendered_items.append(
                {"chunk_id": cid, "source": str(src), "highlights": spans, "pages": pages_out}
            )
        return {output_key: rendered_items}

    return _node


__all__ = [
    "get_pdf4rag_tools",
    "make_citation_highlight_node",
    "make_pdf_ingest_node",
]
