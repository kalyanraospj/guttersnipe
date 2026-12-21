#!/usr/bin/env python3
"""Uniform engine adapters for pdf4rag and open-source Python PDF parsers."""

from __future__ import annotations

import argparse
import json
import os
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class EngineSpec:
    name: str
    label: str
    kind: str  # "cli" | "python"
    is_markdown: bool
    supports_tables: bool
    supports_structure: bool
    supports_figures: bool


ENGINES: dict[str, EngineSpec] = {
    "pdf4rag_w1": EngineSpec(
        name="pdf4rag_w1",
        label="pdf4rag (CLI, -w 1)",
        kind="cli",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=True,
    ),
    "pdf4rag_w4": EngineSpec(
        name="pdf4rag_w4",
        label="pdf4rag (CLI, -w 4)",
        kind="cli",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=True,
    ),
    "pdf4rag_plain": EngineSpec(
        name="pdf4rag_plain",
        label="pdf4rag (CLI, -w 4 --plain)",
        kind="cli",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=False,
    ),
    "pdf4rag_plain_w1": EngineSpec(
        name="pdf4rag_plain_w1",
        label="pdf4rag (CLI, -w 1 --plain)",
        kind="cli",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=False,
    ),
    "rust_pdf_oxide": EngineSpec(
        name="rust_pdf_oxide",
        label="pdf_oxide (Rust)",
        kind="rust_cli",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=False,
    ),
    "rust_pdf_inspector": EngineSpec(
        name="rust_pdf_inspector",
        label="pdf-inspector (Rust)",
        kind="rust_cli",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=False,
    ),
    "rust_pdf_extract": EngineSpec(
        name="rust_pdf_extract",
        label="pdf-extract (Rust)",
        kind="rust_cli",
        is_markdown=False,
        supports_tables=False,
        supports_structure=False,
        supports_figures=False,
    ),
    "rust_lopdf": EngineSpec(
        name="rust_lopdf",
        label="lopdf (Rust)",
        kind="rust_cli",
        is_markdown=False,
        supports_tables=False,
        supports_structure=False,
        supports_figures=False,
    ),
    "pdf4rag_py": EngineSpec(
        name="pdf4rag_py",
        label="pdf4rag (Python PyO3, w=4)",
        kind="python",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=True,
    ),
    "pdf4rag_py_w1": EngineSpec(
        name="pdf4rag_py_w1",
        label="pdf4rag (Python PyO3, w=1)",
        kind="python",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=True,
    ),
    "pymupdf4llm": EngineSpec(
        name="pymupdf4llm",
        label="PyMuPDF4LLM",
        kind="python",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=True,
    ),
    "pdf_inspector": EngineSpec(
        name="pdf_inspector",
        label="pdf-inspector (Rust/PyO3)",
        kind="python",
        is_markdown=True,
        supports_tables=True,
        supports_structure=True,
        supports_figures=False,
    ),
    "pymupdf": EngineSpec(
        name="pymupdf",
        label="PyMuPDF (raw text)",
        kind="python",
        is_markdown=False,
        supports_tables=False,
        supports_structure=False,
        supports_figures=False,
    ),
    "pdfplumber": EngineSpec(
        name="pdfplumber",
        label="pdfplumber (text + lines tables)",
        kind="python",
        is_markdown=False,
        supports_tables=True,
        supports_structure=False,
        supports_figures=False,
    ),
    "pdfminer": EngineSpec(
        name="pdfminer",
        label="pdfminer.six",
        kind="python",
        is_markdown=False,
        supports_tables=False,
        supports_structure=False,
        supports_figures=False,
    ),
    "pypdf": EngineSpec(
        name="pypdf",
        label="pypdf",
        kind="python",
        is_markdown=False,
        supports_tables=False,
        supports_structure=False,
        supports_figures=False,
    ),
    "pdftext": EngineSpec(
        name="pdftext",
        label="pdftext (PDFium)",
        kind="python",
        is_markdown=False,
        supports_tables=False,
        supports_structure=False,
        supports_figures=False,
    ),
    "pypdfium2": EngineSpec(
        name="pypdfium2",
        label="pypdfium2 (raw PDFium)",
        kind="python",
        is_markdown=False,
        supports_tables=False,
        supports_structure=False,
        supports_figures=False,
    ),
}


def run_python_engine(engine: str, pdf_path: Path, out_dir: Path) -> dict[str, Any]:
    """Execute one Python engine inside the isolated worker subprocess."""
    out_dir.mkdir(parents=True, exist_ok=True)
    text = ""
    explicit_tables: list[list[list[str]]] | None = None
    images_extracted: int | None = None

    if engine in ("pdf4rag_py", "pdf4rag_py_w1"):
        os.environ["PDF_NO_LLM"] = "1"
        import pdf4rag

        workers = 1 if engine == "pdf4rag_py_w1" else 4
        t0 = time.perf_counter()
        res = pdf4rag.parse(
            str(pdf_path),
            output_dir=str(out_dir),
            workers=workers,
            image_summary=False,
            write_files=False,
        )
        parse_secs = time.perf_counter() - t0
        text = res.markdown
        assets = Path(res.assets_dir)
        images_extracted = len(list(assets.glob("*.png"))) if assets.is_dir() else 0

    elif engine == "pymupdf4llm":
        import pymupdf4llm

        img_dir = out_dir / "images"
        img_dir.mkdir(parents=True, exist_ok=True)
        t0 = time.perf_counter()
        text = pymupdf4llm.to_markdown(
            str(pdf_path),
            write_images=True,
            image_path=str(img_dir),
            show_progress=False,
        )
        parse_secs = time.perf_counter() - t0
        images_extracted = len(list(img_dir.glob("*.*")))

    elif engine == "pdf_inspector":
        import pdf_inspector

        t0 = time.perf_counter()
        res = pdf_inspector.process_pdf(str(pdf_path))
        parse_secs = time.perf_counter() - t0
        text = res.markdown or ""

    elif engine == "pymupdf":
        import pymupdf

        t0 = time.perf_counter()
        with pymupdf.open(str(pdf_path)) as doc:
            pages = [page.get_text("text") for page in doc]
        parse_secs = time.perf_counter() - t0
        text = "\n\n".join(pages)

    elif engine == "pdfplumber":
        import pdfplumber

        t0 = time.perf_counter()
        pages_txt: list[str] = []
        tables_out: list[list[list[str]]] = []
        with pdfplumber.open(str(pdf_path)) as pdf:
            for page in pdf.pages:
                pages_txt.append(page.extract_text() or "")
                for tbl in page.extract_tables() or []:
                    cleaned = [[(c or "").replace("\n", " ").strip() for c in row] for row in tbl if row]
                    if len(cleaned) >= 2:
                        tables_out.append(cleaned)
        parse_secs = time.perf_counter() - t0
        text = "\n\n".join(pages_txt)
        explicit_tables = tables_out

    elif engine == "pdfminer":
        from pdfminer.high_level import extract_text

        t0 = time.perf_counter()
        text = extract_text(str(pdf_path)) or ""
        parse_secs = time.perf_counter() - t0

    elif engine == "pypdf":
        from pypdf import PdfReader

        t0 = time.perf_counter()
        with pdf_path.open("rb") as fh:
            reader = PdfReader(fh)
            text = "\n\n".join((p.extract_text() or "") for p in reader.pages)
        parse_secs = time.perf_counter() - t0

    elif engine == "pdftext":
        from pdftext.extraction import plain_text_output

        t0 = time.perf_counter()
        text = plain_text_output(str(pdf_path), sort=False, hyphens=False)
        parse_secs = time.perf_counter() - t0

    elif engine == "pypdfium2":
        import pypdfium2 as pdfium

        t0 = time.perf_counter()
        doc = pdfium.PdfDocument(str(pdf_path))
        pages_txt = []
        try:
            for page in doc:
                tp = page.get_textpage()
                try:
                    pages_txt.append(tp.get_text_range())
                finally:
                    tp.close()
                page.close()
        finally:
            doc.close()
        parse_secs = time.perf_counter() - t0
        text = "\n\n".join(pages_txt)

    else:
        raise ValueError(f"Unknown Python engine: {engine}")

    return {
        "text": text,
        "explicit_tables": explicit_tables,
        "images_extracted": images_extracted,
        "parse_secs": parse_secs,
    }


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--engine", required=True)
    parser.add_argument("--pdf", required=True)
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--result-json", required=True)
    args = parser.parse_args()

    payload = run_python_engine(args.engine, Path(args.pdf), Path(args.out_dir))
    Path(args.result_json).write_text(json.dumps(payload), encoding="utf-8")


if __name__ == "__main__":
    main()
