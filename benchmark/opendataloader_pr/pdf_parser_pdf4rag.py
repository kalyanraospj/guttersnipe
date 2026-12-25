"""pdf4rag adapter for opendataloader-project/opendataloader-bench.

Drop this file into `src/pdf_parser_pdf4rag.py` inside a fork of
https://github.com/opendataloader-project/opendataloader-bench and register
`"pdf4rag"` in `src/engine_registry.py` + `pyproject.toml` (see PATCH_GUIDE.md).
"""

from __future__ import annotations

import os
from pathlib import Path
from typing import Iterable, Union

import pdf4rag


def to_markdown(
    doc_paths: Iterable[Union[str, os.PathLike[str]]],
    input_path: Union[str, os.PathLike[str]],
    output_dir: Union[str, os.PathLike[str]],
) -> None:
    """Convert PDFs to Markdown using pdf4rag in offline deterministic mode."""
    del input_path  # unused; doc_paths enumerates the exact target PDFs
    paths = [Path(p) for p in doc_paths]
    if not paths:
        return

    out_dir = Path(output_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    if len(paths) == 1:
        res = pdf4rag.parse(
            str(paths[0]),
            workers=1,
            plain=True,
            image_summary=False,
            write_files=False,
            include_blocks=False,
        )
        results = [res]
    else:
        results = pdf4rag.parse_batch(
            [str(p) for p in paths],
            plain=True,
            image_summary=False,
            write_files=False,
            include_blocks=False,
        )

    for doc_path, res in zip(paths, results):
        output_file = out_dir / f"{doc_path.stem}.md"
        output_file.write_text(res.markdown, encoding="utf-8")
