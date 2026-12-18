"""Integration tests for the guttersnipe Python bindings (PyO3 + worker pool).

Generates tiny synthetic PDFs with reportlab so no checked-in binary fixtures
are required. Run after installing the wheel:

    pytest tests/test_python_api.py
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from reportlab.lib.pagesizes import letter
from reportlab.pdfgen import canvas

import guttersnipe


def _make_sample_pdf(path: Path, title: str, body: str, with_vector_box: bool = False) -> Path:
    c = canvas.Canvas(str(path), pagesize=letter, invariant=1)
    c.setFont("Helvetica-Bold", 18)
    c.drawString(72, 720, title)
    c.setFont("Helvetica", 11)
    c.drawString(72, 690, body)
    if with_vector_box:
        # Draw a small chart-like graphic without dense prose text so it triggers figure detection
        c.setFillColorRGB(0.2, 0.4, 0.7)
        c.rect(72, 520, 40, 120, fill=1, stroke=1)
        c.rect(125, 520, 40, 80, fill=1, stroke=1)
        c.rect(178, 520, 40, 140, fill=1, stroke=1)
    c.showPage()
    c.save()
    return path


@pytest.fixture(autouse=True)
def _offline_env(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("PDF_NO_LLM", "1")
    for var in ("LLM_BASE_URL", "LLM_API_KEY", "LLM_MODEL", "OPENAI_BASE_URL", "OPENAI_API_KEY"):
        monkeypatch.delenv(var, raising=False)


def test_parse_structure_chunks_json_and_determinism(tmp_path: Path) -> None:
    pdf = _make_sample_pdf(
        tmp_path / "sample.pdf",
        "Quarterly Report",
        "Deterministic layout parsing verified end to end.",
    )
    r1 = guttersnipe.parse(pdf, output_dir=tmp_path / "out1", workers=2, image_summary=False)
    r2 = guttersnipe.parse(pdf, output_dir=tmp_path / "out2", workers=1, image_summary=False)

    assert r1.failures == 0
    assert len(r1.pages) == 1
    assert "Quarterly Report" in r1.markdown
    assert r1.markdown == r2.markdown
    assert len(r1.blocks) >= 2
    assert len(r1.blocks[0]["bbox"]) == 4

    chunks = r1.chunks(max_tokens=128, overlap=0)
    assert len(chunks) >= 1
    payload = json.loads(r1.to_json(max_tokens=128, overlap=0))
    assert payload["total_pages"] == 1
    assert len(payload["blocks"]) == len(r1.blocks)
    assert len(payload["chunks"]) == len(chunks)


def test_parse_bytes_matches_file_and_writes_nothing(tmp_path: Path) -> None:
    pdf = _make_sample_pdf(
        tmp_path / "mem.pdf",
        "Memory Parse",
        "Zero-disk byte buffer round trip.",
        with_vector_box=True,
    )
    out_dir = tmp_path / "should_stay_empty"
    mem = guttersnipe.parse_bytes(
        pdf.read_bytes(),
        name="mem.pdf",
        output_dir=out_dir,
        workers=1,
        image_summary=False,
        write_files=False,
    )
    file_res = guttersnipe.parse(
        pdf,
        output_dir=tmp_path / "file_out",
        workers=1,
        image_summary=False,
        plain=True,
    )
    assert mem.failures == 0
    assert "Memory Parse" in mem.markdown
    assert "Memory Parse" in file_res.markdown
    assert mem.pages.keys() == file_res.pages.keys()
    # Ensure figure detection actually fired so write_files=False is exercised non-vacuously
    fig_blocks = [b for b in mem.blocks if b["kind"] == "figure"]
    assert fig_blocks, f"Expected a figure block in synthetic PDF, got: {mem.blocks}"
    assert fig_blocks[0].get("image_path") is None
    assert "not saved: write_files=false" in mem.markdown
    assert not (out_dir / "extracted_assets").exists()
    assert not list(tmp_path.glob("should_stay_empty/**/*.png"))

    # Plain in-memory parse must match plain file parse identically
    mem_plain = guttersnipe.parse_bytes(
        pdf.read_bytes(),
        name="mem.pdf",
        workers=1,
        image_summary=False,
        plain=True,
        write_files=False,
    )
    assert mem_plain.markdown == file_res.markdown


def test_parse_batch_multiple_docs_and_error_validation(tmp_path: Path) -> None:
    a = _make_sample_pdf(tmp_path / "a.pdf", "Doc A", "First document body.")
    b = _make_sample_pdf(tmp_path / "b.pdf", "Doc B", "Second document body.")
    out_root = tmp_path / "batch_out"
    results = guttersnipe.parse_batch([a, b], output_dir=out_root, workers=2, image_summary=False)
    assert len(results) == 2
    assert "Doc A" in results[0].markdown
    assert "Doc B" in results[1].markdown

    # Invalid second input must fail before creating directories for the first
    clean_out = tmp_path / "no_partial_dirs"
    with pytest.raises(FileNotFoundError):
        guttersnipe.parse_batch([a, tmp_path / "missing.pdf"], output_dir=clean_out, workers=1)
    assert not clean_out.exists()


def test_parse_exception_types(tmp_path: Path) -> None:
    with pytest.raises(FileNotFoundError):
        guttersnipe.parse(tmp_path / "does_not_exist.pdf")

    with pytest.raises(ValueError):
        guttersnipe.parse(tmp_path)

    pdf = _make_sample_pdf(tmp_path / "ok.pdf", "Opts", "Option validation check.")
    with pytest.raises(ValueError):
        guttersnipe.parse(pdf, resolution=0)
    with pytest.raises(ValueError):
        guttersnipe.parse(pdf, llm_concurrency=0)


def test_version_attribute() -> None:
    assert isinstance(guttersnipe.__version__, str)
    assert len(guttersnipe.__version__) > 0
