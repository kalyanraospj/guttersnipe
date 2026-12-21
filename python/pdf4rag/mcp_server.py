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

import base64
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
    *,
    strategy: str = "structure",
    chunk_size: int | None = None,
    size_unit: str = "tokens",
    min_chunk_size: int = 0,
    keep_tables_atomic: bool = True,
    pages_per_chunk: int = 1,
    parent_size: int = 1024,
    parent_overlap: int = 128,
    child_size: int = 256,
    child_overlap: int = 32,
    similarity_threshold: float | None = None,
    lexical_fallback: bool = True,
) -> dict[str, Any]:
    """Extract configurable RAG chunks with heading paths and line-accurate highlights."""
    if chunk_size is None and max_tokens < 1:
        raise ValueError("max_tokens must be >= 1")
    if chunk_size is not None and chunk_size < 1:
        raise ValueError("chunk_size must be >= 1")
    if overlap < 0:
        raise ValueError("overlap must be >= 0")

    res = _parse_local(path, plain=False, workers=workers)
    chunk_kwargs: dict[str, Any] = {
        "overlap": overlap,
        "strategy": strategy,
        "size_unit": size_unit,
        "min_chunk_size": min_chunk_size,
        "keep_tables_atomic": keep_tables_atomic,
        "pages_per_chunk": pages_per_chunk,
        "parent_size": parent_size,
        "parent_overlap": parent_overlap,
        "child_size": child_size,
        "child_overlap": child_overlap,
        "similarity_threshold": similarity_threshold,
        "lexical_fallback": lexical_fallback,
    }
    if chunk_size is not None:
        chunk_kwargs["chunk_size"] = chunk_size
    else:
        chunk_kwargs["max_tokens"] = max_tokens

    chunks = res.chunks(**chunk_kwargs)

    if start_page is not None or end_page is not None:
        lo = start_page or 1
        hi = end_page or len(res.pages)
        chunks = [
            c
            for c in chunks
            if c["pages"][1] >= lo and c["pages"][0] <= hi
        ]

    formatted_chunks = []
    for c in chunks:
        entry: dict[str, Any] = {
            "index": c["index"],
            "id": c["id"],
            "strategy": c["strategy"],
            "pages": list(c["pages"]),
            "heading_path": c["heading_path"],
            "approx_tokens": c["approx_tokens"],
            "markdown": c["markdown"],
            "bboxes": [
                {"page": b["page"], "kind": b["kind"], "bbox": b["bbox"]}
                for b in c["blocks"]
            ],
            "highlights": c["highlights"],
        }
        if "role" in c:
            entry["role"] = c["role"]
        if "parent_id" in c:
            entry["parent_id"] = c["parent_id"]
        if "child_ids" in c:
            entry["child_ids"] = c["child_ids"]
        formatted_chunks.append(entry)

    return {
        "path": str(Path(path)),
        "total_pages": len(res.pages),
        "page_sizes": [list(ps) for ps in res.page_sizes],
        "chunk_count": len(formatted_chunks),
        "chunks": formatted_chunks,
    }


def highlight_chunk_tool(
    path: str,
    chunk_index: int | None = None,
    highlights: list[dict[str, Any]] | None = None,
    *,
    strategy: str = "structure",
    chunk_size: int | None = None,
    max_tokens: int = 384,
    overlap: int = 0,
    size_unit: str = "tokens",
    dpi: int = 150,
    color: str | None = None,
    crop_margin_pt: float | None = None,
    save_dir: str | None = None,
    workers: int | None = None,
) -> dict[str, Any]:
    """Render yellow-highlighted PDF page PNGs for a chunk or explicit highlight spans."""
    if chunk_index is None and highlights is None:
        raise ValueError("either chunk_index or highlights must be provided")

    prefix = "highlight"
    if highlights is not None:
        spans = highlights
        rendered = pdf4rag.highlight_pdf(
            path,
            spans,
            dpi=dpi,
            color=color,
            crop_margin_pt=crop_margin_pt,
            save_dir=save_dir,
            prefix=prefix,
        )
    else:
        assert chunk_index is not None
        res = _parse_local(path, plain=False, workers=workers)
        chunk_kwargs: dict[str, Any] = {
            "overlap": overlap,
            "strategy": strategy,
            "size_unit": size_unit,
        }
        if chunk_size is not None:
            chunk_kwargs["chunk_size"] = chunk_size
        else:
            chunk_kwargs["max_tokens"] = max_tokens
        chunks = res.chunks(**chunk_kwargs)
        if chunk_index < 0 or chunk_index >= len(chunks):
            raise IndexError(
                f"chunk_index {chunk_index} out of range (total chunks: {len(chunks)})"
            )
        selected = chunks[chunk_index]
        spans = selected["highlights"]
        prefix = f"chunk_{chunk_index}"
        rendered = res.highlight_chunk(
            selected,
            dpi=dpi,
            color=color,
            crop_margin_pt=crop_margin_pt,
            save_dir=save_dir,
            prefix=prefix,
        )

    pages_out = []
    for page_num, png_bytes in sorted(rendered.items()):
        item: dict[str, Any] = {
            "page": page_num,
            "png_base64": base64.b64encode(png_bytes).decode("ascii"),
        }
        if save_dir is not None:
            item["saved_path"] = str(Path(save_dir) / f"{prefix}_page_{page_num}.png")
        pages_out.append(item)

    return {
        "path": str(Path(path)),
        "dpi": dpi,
        "highlights": spans,
        "pages": pages_out,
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
        strategy: str = "structure",
        chunk_size: int | None = None,
        size_unit: str = "tokens",
        min_chunk_size: int = 0,
        keep_tables_atomic: bool = True,
        pages_per_chunk: int = 1,
        parent_size: int = 1024,
        parent_overlap: int = 128,
        child_size: int = 256,
        child_overlap: int = 32,
        similarity_threshold: float | None = None,
        lexical_fallback: bool = True,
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
                min_chunk_size=min_chunk_size,
                keep_tables_atomic=keep_tables_atomic,
                pages_per_chunk=pages_per_chunk,
                parent_size=parent_size,
                parent_overlap=parent_overlap,
                child_size=child_size,
                child_overlap=child_overlap,
                similarity_threshold=similarity_threshold,
                lexical_fallback=lexical_fallback,
            ),
            ensure_ascii=False,
        )

    @mcp.tool()
    def highlight_chunk(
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
