"""Haystack 2.x ``@component`` converter integration for ``pdf4rag``.

Usage::

    pip install "pdf4rag[haystack]"

    from pdf4rag.integrations.haystack import Pdf4RagConverter

    converter = Pdf4RagConverter(mode="chunks", chunk_strategy="layout", chunk_size=384)
    out = converter.run(sources=["paper.pdf"])
    docs = out["documents"]
"""

from __future__ import annotations

import os
from collections.abc import Sequence
from pathlib import Path
from typing import Any, Literal

import pdf4rag

try:
    from haystack import Document as _HaystackDocument
    from haystack import component as _haystack_component
except ImportError:  # pragma: no cover - optional dependency
    _HaystackDocument = None  # type: ignore[assignment]
    _haystack_component = None  # type: ignore[assignment]

LoadMode = Literal["chunks", "pages", "single"]


def _identity_decorator(cls: type[Any]) -> type[Any]:
    return cls


_component = _haystack_component if _haystack_component is not None else _identity_decorator


@_component
class Pdf4RagConverter:
    """Convert PDF files into Haystack ``Document`` objects via ``pdf4rag``.

    Supports all 8 ``pdf4rag`` chunking strategies and attaches ``page_sizes``,
    ``heading_path``, ``bboxes``, and line-accurate ``highlights`` in ``meta``.
    """

    def __init__(
        self,
        *,
        mode: LoadMode = "chunks",
        max_tokens: int = 384,
        overlap: int = 0,
        chunk_strategy: str = "structure",
        chunk_size: int | None = None,
        size_unit: str = "tokens",
        chunk_config: dict[str, Any] | None = None,
        embed_fn: Any = None,
        workers: int | None = None,
        plain: bool = False,
        include_bboxes: bool = True,
        document_cls: type[Any] | None = None,
    ) -> None:
        if mode not in ("chunks", "pages", "single"):
            raise ValueError(f"Unsupported mode {mode!r}; expected 'chunks', 'pages', or 'single'")
        if max_tokens < 1:
            raise ValueError("max_tokens must be >= 1")
        if overlap < 0:
            raise ValueError("overlap must be >= 0")

        self.mode: LoadMode = mode
        self.max_tokens = max_tokens
        self.overlap = overlap
        self.chunk_strategy = chunk_strategy
        self.chunk_size = chunk_size
        self.size_unit = size_unit
        self.chunk_config = dict(chunk_config or {})
        self.embed_fn = embed_fn
        self.workers = workers
        self.plain = plain
        self.include_bboxes = include_bboxes
        self._document_cls = document_cls

    def _resolve_doc_cls(self) -> type[Any]:
        if self._document_cls is not None:
            return self._document_cls
        if _HaystackDocument is None:
            raise ImportError(
                'Pdf4RagConverter requires "haystack-ai". '
                'Install it with: pip install "pdf4rag[haystack]"'
            )
        return _HaystackDocument

    def run(
        self,
        sources: Sequence[str | os.PathLike[str]],
        meta: dict[str, Any] | None = None,
    ) -> dict[str, list[Any]]:
        """Parse ``sources`` and return ``{"documents": [...]}``."""
        doc_cls = self._resolve_doc_cls()
        paths = [Path(s) for s in sources]
        if not paths:
            return {"documents": []}

        base_meta = dict(meta or {})
        include_blocks = self.mode == "chunks"
        if len(paths) == 1:
            results = [
                pdf4rag.parse(
                    paths[0],
                    workers=self.workers,
                    image_summary=False,
                    plain=self.plain,
                    write_files=False,
                    include_blocks=include_blocks,
                )
            ]
        else:
            results = pdf4rag.parse_batch(
                paths,
                workers=self.workers,
                image_summary=False,
                plain=self.plain,
                write_files=False,
                include_blocks=include_blocks,
            )

        docs: list[Any] = []
        for path, res in zip(paths, results):
            source = str(path)
            total_pages = len(res.pages)
            if self.mode == "single":
                docs.append(
                    doc_cls(
                        content=res.markdown,
                        meta={
                            **base_meta,
                            "source": source,
                            "file_name": path.name,
                            "total_pages": total_pages,
                            "pages_scanned": res.pages_scanned,
                            "failures": res.failures,
                        },
                    )
                )
            elif self.mode == "pages":
                for page_num, (page_id, page_md) in enumerate(res.pages.items(), start=1):
                    docs.append(
                        doc_cls(
                            content=page_md,
                            meta={
                                **base_meta,
                                "source": source,
                                "file_name": path.name,
                                "page": page_num,
                                "page_id": page_id,
                                "total_pages": total_pages,
                            },
                        )
                    )
            else:
                chunk_kwargs: dict[str, Any] = {
                    "strategy": self.chunk_strategy,
                    "size_unit": self.size_unit,
                    "overlap": self.overlap,
                    **self.chunk_config,
                }
                if self.chunk_size is not None:
                    chunk_kwargs["chunk_size"] = self.chunk_size
                else:
                    chunk_kwargs.setdefault("max_tokens", self.max_tokens)
                if self.embed_fn is not None:
                    chunk_kwargs["embed_fn"] = self.embed_fn

                page_sizes = [list(ps) for ps in res.page_sizes]
                for chunk in res.chunks(**chunk_kwargs):
                    page_start, page_end = chunk["pages"]
                    cmeta: dict[str, Any] = {
                        **base_meta,
                        "source": source,
                        "file_name": path.name,
                        "chunk_index": chunk["index"],
                        "chunk_id": chunk["id"],
                        "strategy": chunk["strategy"],
                        "page": page_start,
                        "page_start": page_start,
                        "page_end": page_end,
                        "total_pages": total_pages,
                        "page_sizes": page_sizes,
                        "heading_path": chunk["heading_path"],
                        "approx_tokens": chunk["approx_tokens"],
                    }
                    if "role" in chunk:
                        cmeta["role"] = chunk["role"]
                    if "parent_id" in chunk:
                        cmeta["parent_id"] = chunk["parent_id"]
                    if "child_ids" in chunk:
                        cmeta["child_ids"] = chunk["child_ids"]
                    if self.include_bboxes:
                        cmeta["bboxes"] = [
                            {"page": b["page"], "kind": b["kind"], "bbox": b["bbox"]}
                            for b in chunk["blocks"]
                        ]
                        cmeta["highlights"] = chunk["highlights"]
                    docs.append(doc_cls(content=chunk["markdown"], meta=cmeta))

        return {"documents": docs}


if _haystack_component is not None:  # pragma: no cover - optional dependency
    _haystack_component.output_types(documents=list[_HaystackDocument])(Pdf4RagConverter.run)

__all__ = ["Pdf4RagConverter"]
