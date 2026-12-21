"""LangChain ``BaseLoader`` integration for ``pdf4rag``.

Usage::

    pip install "pdf4rag[langchain]"

    from pdf4rag.integrations.langchain import Pdf4RagLoader

    loader = Pdf4RagLoader("paper.pdf", mode="chunks", max_tokens=384)
    docs = loader.load()
"""

from __future__ import annotations

import os
from collections.abc import Iterator, Sequence
from pathlib import Path
from typing import Any, Literal

import pdf4rag

try:
    from langchain_core.document_loaders import BaseLoader as _BaseLoader
    from langchain_core.documents import Document as _LangChainDocument
except ImportError:  # pragma: no cover - optional dependency
    _BaseLoader = object  # type: ignore[assignment,misc]
    _LangChainDocument = None  # type: ignore[assignment]

LoadMode = Literal["chunks", "pages", "single"]


class Pdf4RagLoader(_BaseLoader):  # type: ignore[valid-type,misc]
    """Load one or more PDFs into LangChain ``Document`` objects via ``pdf4rag``.

    Modes:
      - ``"chunks"`` *(default)*: emits semantic RAG chunks with atomic tables,
        ``heading_path``, ``pages``, ``approx_tokens``, and ``bboxes``.
      - ``"pages"``: emits one ``Document`` per page.
      - ``"single"``: emits one ``Document`` per PDF file.
    """

    def __init__(
        self,
        file_path: str | os.PathLike[str] | Sequence[str | os.PathLike[str]],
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

        if isinstance(file_path, (str, os.PathLike)):
            self._paths: list[Path] = [Path(file_path)]
        else:
            self._paths = [Path(p) for p in file_path]
        if not self._paths:
            raise ValueError("file_path must contain at least one PDF path")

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
        if _LangChainDocument is None:
            raise ImportError(
                'Pdf4RagLoader requires "langchain-core". '
                'Install it with: pip install "pdf4rag[langchain]"'
            )
        return _LangChainDocument

    def lazy_load(self) -> Iterator[Any]:
        """Lazily yield LangChain ``Document`` objects."""
        doc_cls = self._resolve_doc_cls()
        include_blocks = self.mode == "chunks"

        if len(self._paths) == 1:
            results = [
                pdf4rag.parse(
                    self._paths[0],
                    workers=self.workers,
                    image_summary=False,
                    plain=self.plain,
                    write_files=False,
                    include_blocks=include_blocks,
                )
            ]
        else:
            results = pdf4rag.parse_batch(
                self._paths,
                workers=self.workers,
                image_summary=False,
                plain=self.plain,
                write_files=False,
                include_blocks=include_blocks,
            )

        for path, res in zip(self._paths, results):
            source = str(path)
            total_pages = len(res.pages)

            if self.mode == "single":
                yield doc_cls(
                    page_content=res.markdown,
                    metadata={
                        "source": source,
                        "total_pages": total_pages,
                        "pages_scanned": res.pages_scanned,
                        "failures": res.failures,
                    },
                )
            elif self.mode == "pages":
                for page_num, (page_id, page_md) in enumerate(res.pages.items(), start=1):
                    yield doc_cls(
                        page_content=page_md,
                        metadata={
                            "source": source,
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
                        "source": source,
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
                    yield doc_cls(page_content=chunk["markdown"], metadata=meta)

    def load(self) -> list[Any]:
        """Load all documents into memory."""
        return list(self.lazy_load())
