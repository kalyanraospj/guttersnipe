"""Zero-dependency Vector DB payload formatters for ``pdf4rag`` chunks.

Converts ``result.chunks(...)`` into ready-to-upsert payloads for:
  - **Chroma** (``to_chroma_records`` -> ``{"ids", "documents", "metadatas"}``)
  - **Qdrant** (``to_qdrant_points`` -> ``list[{"id", "payload", "vector"?}]``)
  - **Pinecone** (``to_pinecone_records`` -> ``list[{"id", "values"?, "metadata"}]``)

Nested structures (``highlights``, ``page_sizes``) are JSON-serialized in flat
metadata stores (Chroma / Pinecone) and preserved natively in JSON-capable
payloads (Qdrant) so every retrieved vector traces straight back to PDF yellow
highlights.
"""

from __future__ import annotations

import json
import uuid
from collections.abc import Sequence
from typing import Any


def _flat_metadata(
    chunk: dict[str, Any],
    *,
    source: str | None = None,
    page_sizes: Sequence[Sequence[float]] | None = None,
    extra: dict[str, Any] | None = None,
) -> dict[str, Any]:
    page_start, page_end = chunk["pages"]
    meta: dict[str, Any] = {
        **(extra or {}),
        "chunk_index": int(chunk["index"]),
        "chunk_id": str(chunk["id"]),
        "strategy": str(chunk.get("strategy", "structure")),
        "page": int(page_start),
        "page_start": int(page_start),
        "page_end": int(page_end),
        "approx_tokens": int(chunk["approx_tokens"]),
        "heading_path": " > ".join(chunk.get("heading_path") or []),
        "highlights_json": json.dumps(chunk.get("highlights") or [], separators=(",", ":")),
    }
    if source is not None:
        meta["source"] = source
    if page_sizes is not None:
        meta["page_sizes_json"] = json.dumps(
            [list(ps) for ps in page_sizes], separators=(",", ":")
        )
    if "role" in chunk:
        meta["role"] = str(chunk["role"])
    if "parent_id" in chunk:
        meta["parent_id"] = str(chunk["parent_id"])
    if chunk.get("child_ids"):
        meta["child_ids_json"] = json.dumps(chunk["child_ids"], separators=(",", ":"))
    return meta


def to_chroma_records(
    chunks: Sequence[dict[str, Any]],
    *,
    source: str | None = None,
    page_sizes: Sequence[Sequence[float]] | None = None,
    id_prefix: str = "",
    use_markdown: bool = True,
    extra_metadata: dict[str, Any] | None = None,
) -> dict[str, list[Any]]:
    """Format chunks for ``collection.upsert(**to_chroma_records(chunks))``."""
    ids: list[str] = []
    documents: list[str] = []
    metadatas: list[dict[str, Any]] = []
    for c in chunks:
        cid = f"{id_prefix}{c['id']}" if id_prefix else str(c["id"])
        ids.append(cid)
        documents.append(c["markdown"] if use_markdown else c["text"])
        metadatas.append(
            _flat_metadata(c, source=source, page_sizes=page_sizes, extra=extra_metadata)
        )
    return {"ids": ids, "documents": documents, "metadatas": metadatas}


def to_qdrant_points(
    chunks: Sequence[dict[str, Any]],
    *,
    vectors: Sequence[Sequence[float]] | None = None,
    source: str | None = None,
    page_sizes: Sequence[Sequence[float]] | None = None,
    id_prefix: str = "",
    use_markdown: bool = True,
    extra_payload: dict[str, Any] | None = None,
) -> list[dict[str, Any]]:
    """Format chunks as Qdrant point dicts with native ``highlights`` payloads.

    Uses deterministic UUIDv5 point IDs derived from ``(source, id_prefix, chunk["id"])``.
    """
    if vectors is not None and len(vectors) != len(chunks):
        raise ValueError(f"vectors length ({len(vectors)}) must match chunks length ({len(chunks)})")

    points: list[dict[str, Any]] = []
    for idx, c in enumerate(chunks):
        page_start, page_end = c["pages"]
        key = f"{source or ''}:{id_prefix}{c['id']}"
        point_id = str(uuid.uuid5(uuid.NAMESPACE_URL, key))
        payload: dict[str, Any] = {
            **(extra_payload or {}),
            "chunk_index": int(c["index"]),
            "chunk_id": str(c["id"]),
            "strategy": str(c.get("strategy", "structure")),
            "text": c["markdown"] if use_markdown else c["text"],
            "page": int(page_start),
            "page_start": int(page_start),
            "page_end": int(page_end),
            "approx_tokens": int(c["approx_tokens"]),
            "heading_path": list(c.get("heading_path") or []),
            "highlights": list(c.get("highlights") or []),
        }
        if source is not None:
            payload["source"] = source
        if page_sizes is not None:
            payload["page_sizes"] = [list(ps) for ps in page_sizes]
        if "role" in c:
            payload["role"] = c["role"]
        if "parent_id" in c:
            payload["parent_id"] = c["parent_id"]
        if c.get("child_ids"):
            payload["child_ids"] = list(c["child_ids"])

        point: dict[str, Any] = {"id": point_id, "payload": payload}
        if vectors is not None:
            point["vector"] = [float(v) for v in vectors[idx]]
        points.append(point)
    return points


def to_pinecone_records(
    chunks: Sequence[dict[str, Any]],
    *,
    vectors: Sequence[Sequence[float]] | None = None,
    source: str | None = None,
    page_sizes: Sequence[Sequence[float]] | None = None,
    id_prefix: str = "",
    use_markdown: bool = True,
    extra_metadata: dict[str, Any] | None = None,
) -> list[dict[str, Any]]:
    """Format chunks as Pinecone upsert records ``[{"id", "values"?, "metadata"}]``."""
    if vectors is not None and len(vectors) != len(chunks):
        raise ValueError(f"vectors length ({len(vectors)}) must match chunks length ({len(chunks)})")

    records: list[dict[str, Any]] = []
    for idx, c in enumerate(chunks):
        cid = f"{id_prefix}{c['id']}" if id_prefix else str(c["id"])
        meta = _flat_metadata(c, source=source, page_sizes=page_sizes, extra=extra_metadata)
        meta["text"] = c["markdown"] if use_markdown else c["text"]
        rec: dict[str, Any] = {"id": cid, "metadata": meta}
        if vectors is not None:
            rec["values"] = [float(v) for v in vectors[idx]]
        records.append(rec)
    return records


__all__ = [
    "to_chroma_records",
    "to_pinecone_records",
    "to_qdrant_points",
]
