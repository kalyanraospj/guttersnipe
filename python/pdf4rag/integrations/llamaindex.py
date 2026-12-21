"""LlamaIndex ``BaseReader`` integration for ``pdf4rag``.

Usage::

    pip install "pdf4rag[llamaindex]"

    from pdf4rag.integrations.llamaindex import Pdf4RagReader

    reader = Pdf4RagReader(mode="chunks", max_tokens=384)
    docs = reader.load_data("paper.pdf")
"""

from __future__ import annotations

import os
from collections.abc import Iterable
from pathlib import Path
from typing import Any, Literal

import pdf4rag

try:
    from llama_index.core.readers.base import BaseReader as _BaseReader
    from llama_index.core.schema import Document as _LlamaDocument
except ImportError:  # pragma: no cover - optional dependency
    _BaseReader = object  # type: ignore[assignment,misc]
    _LlamaDocument = None  # type: ignore[assignment]

LoadMode = Literal["chunks", "pages", "single"]


class Pdf4RagReader(_BaseReader):  # type: ignore[valid-type,misc]
    """Read PDFs into LlamaIndex ``Document`` objects via ``pdf4rag``.

    Modes:
      - ``"chunks"`` *(default)*: emits semantic RAG chunks with atomic tables,
        ``heading_path``, ``page_start``/``page_end``, and ``bboxes``.
      - ``"pages"``: emits one ``Document`` per page.
      - ``"single"``: emits one ``Document`` for the entire PDF.
    """

    def __init__(
        self,
        *,
        mode: LoadMode = "chunks",
        max_tokens: int = 384,
        overlap: int = 0,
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
        self.workers = workers
        self.plain = plain
        self.include_bboxes = include_bboxes
        self._document_cls = document_cls

    def _resolve_doc_cls(self) -> type[Any]:
        if self._document_cls is not None:
            return self._document_cls
        if _LlamaDocument is None:
            raise ImportError(
                'Pdf4RagReader requires "llama-index-core". '
                'Install it with: pip install "pdf4rag[llamaindex]"'
            )
        return _LlamaDocument

    def lazy_load_data(
        self,
        file: str | os.PathLike[str],
        extra_info: dict[str, Any] | None = None,
    ) -> Iterable[Any]:
        """Lazily yield LlamaIndex ``Document`` objects from ``file``."""
        doc_cls = self._resolve_doc_cls()
        path = Path(file)
        base_meta: dict[str, Any] = dict(extra_info or {})
        base_meta.setdefault("source", str(path))
        base_meta.setdefault("file_name", path.name)

        res = pdf4rag.parse(
            path,
            workers=self.workers,
            image_summary=False,
            plain=self.plain,
            write_files=False,
            include_blocks=(self.mode == "chunks"),
        )
        total_pages = len(res.pages)

        if self.mode == "single":
            yield doc_cls(
                text=res.markdown,
                metadata={
                    **base_meta,
                    "total_pages": total_pages,
                    "pages_scanned": res.pages_scanned,
                    "failures": res.failures,
                },
            )
        elif self.mode == "pages":
            for page_num, (page_id, page_md) in enumerate(res.pages.items(), start=1):
                yield doc_cls(
                    text=page_md,
                    metadata={
                        **base_meta,
                        "page": page_num,
                        "page_id": page_id,
                        "total_pages": total_pages,
                    },
                )
        else:
            chunks = res.chunks(max_tokens=self.max_tokens, overlap=self.overlap)
            for chunk in chunks:
                page_start, page_end = chunk["pages"]
                meta: dict[str, Any] = {
                    **base_meta,
                    "chunk_index": chunk["index"],
                    "page": page_start,
                    "page_start": page_start,
                    "page_end": page_end,
                    "total_pages": total_pages,
                    "heading_path": chunk["heading_path"],
                    "approx_tokens": chunk["approx_tokens"],
                }
                if self.include_bboxes:
                    meta["bboxes"] = [
                        {"page": b["page"], "kind": b["kind"], "bbox": b["bbox"]}
                        for b in chunk["blocks"]
                    ]
                yield doc_cls(text=chunk["markdown"], metadata=meta)

    def load_data(
        self,
        file: str | os.PathLike[str],
        extra_info: dict[str, Any] | None = None,
    ) -> list[Any]:
        """Load ``file`` into a list of LlamaIndex ``Document`` objects."""
        return list(self.lazy_load_data(file, extra_info=extra_info))
