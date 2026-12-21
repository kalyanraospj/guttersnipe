"""Model Context Protocol (MCP) server for ``pdf4rag``.

Exposes fast, deterministic, layout-aware PDF inspection, Markdown conversion,
table extraction, and RAG chunking to Claude Desktop, Cursor, Windsurf, and
other MCP-compatible AI agents.

Install & run::

    pip install "pdf4rag[mcp]"
    pdf4rag-mcp

Or run with zero setup via ``uvx``::

    uvx --from "pdf4rag[mcp]" pdf4rag-mcp
"""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any

import pdf4rag


def _parse_local(
    path: str,
    *,
    plain: bool = False,
    workers: int | None = None,
) -> pdf4rag.ParseResult:
    """Parse a local PDF offline without writing sidecar files."""
    return pdf4rag.parse(
        Path(path),
        workers=workers,
        image_summary=False,
        plain=plain,
        write_files=False,
        include_blocks=True,
    )


def inspect_pdf_tool(path: str, workers: int | None = None) -> dict[str, Any]:
    """Return structural metadata and outline for a PDF without dumping full text.

    Useful as a first call so an agent can see page count, heading outline,
    table count, figure count, and scanned-page count before deciding which
    pages or tables to extract.
    """
    res = _parse_local(path, plain=False, workers=workers)
    headings: list[dict[str, Any]] = []
    table_count = 0
    figure_count = 0
    for b in res.blocks:
        kind = b.get("kind")
        if kind == "heading":
            headings.append(
                {
                    "page": b.get("page"),
                    "level": b.get("level", 1),
                    "text": b.get("text", ""),
                }
            )
        elif kind == "table":
            table_count += 1
        elif kind == "figure":
            figure_count += 1

    return {
        "path": str(Path(path)),
        "total_pages": len(res.pages),
        "pages_scanned": res.pages_scanned,
        "failures": res.failures,
        "local_secs": round(res.local_secs, 4),
        "total_blocks": len(res.blocks),
        "table_count": table_count,
        "figure_count": figure_count,
        "heading_count": len(headings),
        "headings": headings[:100],
        "headings_truncated": len(headings) > 100,
    }


def parse_pdf_tool(
    path: str,
    start_page: int | None = None,
    end_page: int | None = None,
    plain: bool = True,
    max_chars: int | None = None,
    workers: int | None = None,
) -> dict[str, Any]:
    """Convert a PDF (or 1-based inclusive page range) to layout-aware Markdown."""
    if start_page is not None and start_page < 1:
        raise ValueError("start_page must be >= 1")
    if end_page is not None and end_page < 1:
        raise ValueError("end_page must be >= 1")
    if start_page is not None and end_page is not None and start_page > end_page:
        raise ValueError("start_page must be <= end_page")
    if max_chars is not None and max_chars < 1:
        raise ValueError("max_chars must be >= 1")

    res = _parse_local(path, plain=plain, workers=workers)
    total_pages = len(res.pages)

    if start_page is None and end_page is None:
        text = res.markdown
        returned_range = [1, total_pages] if total_pages > 0 else [0, 0]
    else:
        lo = start_page or 1
        hi = min(end_page or total_pages, total_pages)
        page_items = list(res.pages.items())
        selected = [
            md
            for idx, (_pid, md) in enumerate(page_items, start=1)
            if lo <= idx <= hi
        ]
        text = "\n\n".join(selected)
        returned_range = [lo, hi] if selected else [0, 0]

    truncated = False
    if max_chars is not None and len(text) > max_chars:
        text = text[:max_chars]
        truncated = True

    return {
        "path": str(Path(path)),
        "total_pages": total_pages,
        "returned_pages": returned_range,
        "pages_scanned": res.pages_scanned,
        "failures": res.failures,
        "truncated": truncated,
        "markdown": text,
    }


def chunk_pdf_tool(
    path: str,
    max_tokens: int = 384,
    overlap: int = 0,
    start_page: int | None = None,
    end_page: int | None = None,
    workers: int | None = None,
) -> dict[str, Any]:
    """Extract atomic RAG chunks with heading paths and bounding boxes."""
    if max_tokens < 1:
        raise ValueError("max_tokens must be >= 1")
    if overlap < 0:
        raise ValueError("overlap must be >= 0")

    res = _parse_local(path, plain=False, workers=workers)
    chunks = res.chunks(max_tokens=max_tokens, overlap=overlap)

    if start_page is not None or end_page is not None:
        lo = start_page or 1
        hi = end_page or len(res.pages)
        chunks = [
            c
            for c in chunks
            if c["pages"][1] >= lo and c["pages"][0] <= hi
        ]

    return {
        "path": str(Path(path)),
        "total_pages": len(res.pages),
        "chunk_count": len(chunks),
        "chunks": [
            {
                "index": c["index"],
                "pages": list(c["pages"]),
                "heading_path": c["heading_path"],
                "approx_tokens": c["approx_tokens"],
                "markdown": c["markdown"],
                "bboxes": [
                    {"page": b["page"], "kind": b["kind"], "bbox": b["bbox"]}
                    for b in c["blocks"]
                ],
            }
            for c in chunks
        ],
    }


def extract_tables_tool(
    path: str,
    start_page: int | None = None,
    end_page: int | None = None,
    workers: int | None = None,
) -> dict[str, Any]:
    """Extract all structured tables (GFM Markdown + semantic HTML + cell grid)."""
    res = _parse_local(path, plain=False, workers=workers)
    tables: list[dict[str, Any]] = []
    for b in res.blocks:
        if b.get("kind") != "table":
            continue
        page = int(b.get("page", 0))
        if start_page is not None and page < start_page:
            continue
        if end_page is not None and page > end_page:
            continue
        tbl = b.get("table") or {}
        tables.append(
            {
                "page": page,
                "bbox": b.get("bbox"),
                "num_rows": tbl.get("num_rows"),
                "num_cols": tbl.get("num_cols"),
                "has_spans": tbl.get("has_spans", False),
                "markdown": b.get("markdown", ""),
                "html": tbl.get("html", ""),
                "rows": tbl.get("rows", []),
            }
        )

    return {
        "path": str(Path(path)),
        "total_pages": len(res.pages),
        "table_count": len(tables),
        "tables": tables,
    }


def create_server() -> Any:
    """Create and configure the ``FastMCP`` server instance."""
    try:
        from mcp.server.fastmcp import FastMCP
    except ImportError as exc:  # pragma: no cover - depends on optional extra
        raise ImportError(
            'The MCP server requires the optional "mcp" dependency. '
            'Install it with: pip install "pdf4rag[mcp]"'
        ) from exc

    mcp = FastMCP("pdf4rag")

    @mcp.tool()
    def inspect_pdf(path: str) -> str:
        """Inspect a local PDF: page count, heading outline, table/figure counts, and scan count."""
        return json.dumps(inspect_pdf_tool(path), ensure_ascii=False)

    @mcp.tool()
    def parse_pdf(
        path: str,
        start_page: int | None = None,
        end_page: int | None = None,
        plain: bool = True,
        max_chars: int | None = None,
    ) -> str:
        """Parse a local PDF (or 1-based page range) into deterministic, layout-aware Markdown."""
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

    @mcp.tool()
    def chunk_pdf(
        path: str,
        max_tokens: int = 384,
        overlap: int = 0,
        start_page: int | None = None,
        end_page: int | None = None,
    ) -> str:
        """Split a local PDF into RAG-ready chunks with heading paths and bounding boxes."""
        return json.dumps(
            chunk_pdf_tool(
                path,
                max_tokens=max_tokens,
                overlap=overlap,
                start_page=start_page,
                end_page=end_page,
            ),
            ensure_ascii=False,
        )

    @mcp.tool()
    def extract_tables(
        path: str,
        start_page: int | None = None,
        end_page: int | None = None,
    ) -> str:
        """Extract all tables from a local PDF as Markdown, HTML (with spans), and row arrays."""
        return json.dumps(
            extract_tables_tool(path, start_page=start_page, end_page=end_page),
            ensure_ascii=False,
        )

    return mcp


def main() -> None:
    """CLI entry point for ``pdf4rag-mcp`` (stdio transport)."""
    try:
        server = create_server()
    except ImportError as exc:
        print(str(exc), file=sys.stderr)
        raise SystemExit(1) from exc
    server.run()


if __name__ == "__main__":  # pragma: no cover
    main()
