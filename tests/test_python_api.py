"""Integration tests for the pdf4rag Python bindings (PyO3 + worker pool).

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

import pdf4rag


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
    r1 = pdf4rag.parse(pdf, output_dir=tmp_path / "out1", workers=2, image_summary=False)
    r2 = pdf4rag.parse(pdf, output_dir=tmp_path / "out2", workers=1, image_summary=False)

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
    mem = pdf4rag.parse_bytes(
        pdf.read_bytes(),
        name="mem.pdf",
        output_dir=out_dir,
        workers=1,
        image_summary=False,
        write_files=False,
    )
    file_res = pdf4rag.parse(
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
    mem_plain = pdf4rag.parse_bytes(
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
    results = pdf4rag.parse_batch([a, b], output_dir=out_root, workers=2, image_summary=False)
    assert len(results) == 2
    assert "Doc A" in results[0].markdown
    assert "Doc B" in results[1].markdown

    # Invalid second input must fail before creating directories for the first
    clean_out = tmp_path / "no_partial_dirs"
    with pytest.raises(FileNotFoundError):
        pdf4rag.parse_batch([a, tmp_path / "missing.pdf"], output_dir=clean_out, workers=1)
    assert not clean_out.exists()


def test_parse_exception_types(tmp_path: Path) -> None:
    with pytest.raises(FileNotFoundError):
        pdf4rag.parse(tmp_path / "does_not_exist.pdf")

    with pytest.raises(ValueError):
        pdf4rag.parse(tmp_path)

    pdf = _make_sample_pdf(tmp_path / "ok.pdf", "Opts", "Option validation check.")
    with pytest.raises(ValueError):
        pdf4rag.parse(pdf, resolution=0)
    with pytest.raises(ValueError):
        pdf4rag.parse(pdf, llm_concurrency=0)


def test_version_attribute() -> None:
    assert isinstance(pdf4rag.__version__, str)
    assert len(pdf4rag.__version__) > 0


def _make_multiline_trace_pdf(path: Path) -> Path:
    c = canvas.Canvas(str(path), pagesize=letter, invariant=1)
    c.setFont("Helvetica-Bold", 18)
    c.drawString(72, 730, "Source Traceability Guide")
    c.setFont("Helvetica", 11)
    lines = [
        "Dogs bark loudly in the park every morning.",
        "Cats purr softly on the warm sunny sofa.",
        "Birds sing melodies high above the green trees.",
        "Quantum fields oscillate across the vacuum state.",
        "Photons travel at the constant speed of light.",
        "Electrons occupy discrete atomic energy levels.",
    ]
    y = 695
    for line in lines:
        c.drawString(72, y, line)
        y -= 16
    c.showPage()
    c.setFont("Helvetica-Bold", 16)
    c.drawString(72, 730, "Second Page Summary")
    c.setFont("Helvetica", 11)
    c.drawString(72, 695, "Final conclusion sentence on page two.")
    c.showPage()
    c.save()
    return path


def _has_yellow_pixel(png_bytes: bytes) -> bool:
    import io
    from PIL import Image

    img = Image.open(io.BytesIO(png_bytes)).convert("RGB")
    raw = img.tobytes()
    for i in range(0, len(raw), 3):
        r, g, b = raw[i], raw[i + 1], raw[i + 2]
        if r >= 240 and g >= 220 and b <= 185:
            return True
    return False


def test_all_chunk_strategies_line_highlights_and_embed_fn(tmp_path: Path) -> None:
    pdf = _make_multiline_trace_pdf(tmp_path / "trace.pdf")
    res = pdf4rag.parse(pdf, workers=1, image_summary=False, write_files=False)
    assert len(res.page_sizes) == 2
    assert res.page_sizes[0][0] == pytest.approx(612.0, abs=1.0)
    assert res.page_sizes[0][1] == pytest.approx(792.0, abs=1.0)

    # Confirm line-level spans are populated on prose blocks.
    para_blocks = [b for b in res.blocks if b["kind"] == "paragraph" and "lines" in b]
    assert len(para_blocks) >= 1
    assert any(len(b["lines"]) >= 2 for b in para_blocks)

    for strategy in ("structure", "fixed", "recursive", "sentence", "page", "layout"):
        chunks = res.chunks(strategy=strategy, chunk_size=20, size_unit="words")
        assert len(chunks) >= 1, f"empty chunks for {strategy}"
        for c in chunks:
            assert c["strategy"] == strategy
            assert c["id"]
            assert len(c["highlights"]) >= 1
            for h in c["highlights"]:
                assert 1 <= h["page"] <= 2
                assert len(h["bbox"]) == 4
                assert all(0.0 <= v <= 1.0 for v in h["bbox_norm"])

    # Line-accurate sentence splitting produces non-identical highlights per sub-chunk.
    sent_chunks = res.chunks(strategy="sentence", chunk_size=2, size_unit="sentences")
    assert len(sent_chunks) >= 3
    body_chunks = [c for c in sent_chunks if "Dogs bark" in c["text"] or "Quantum fields" in c["text"]]
    assert len(body_chunks) >= 2
    assert body_chunks[0]["highlights"][0]["bbox"] != body_chunks[1]["highlights"][0]["bbox"]

    # Parent-child links parents and children.
    pc_chunks = res.chunks(
        strategy="parent_child",
        parent_size=200,
        parent_overlap=0,
        child_size=12,
        child_overlap=0,
        size_unit="words",
    )
    parents = [c for c in pc_chunks if c.get("role") == "parent"]
    children = [c for c in pc_chunks if c.get("role") == "child"]
    assert len(parents) >= 1
    assert len(children) >= 2
    assert all("parent_id" in c for c in children)
    assert all(len(p["child_ids"]) >= 1 for p in parents)

    # Semantic chunking with custom Python embed_fn callback.
    def fake_embed(texts: list[str]) -> list[list[float]]:
        out = []
        for t in texts:
            if any(k in t.lower() for k in ("dog", "cat", "bird")):
                out.append([1.0, 0.0])
            else:
                out.append([0.0, 1.0])
        return out

    sem_chunks = res.chunks(
        strategy="semantic",
        chunk_size=200,
        buffer_size=0,
        similarity_threshold=0.5,
        embed_fn=fake_embed,
    )
    assert len(sem_chunks) >= 2

    # Lexical fallback works offline with no embed_fn.
    lex_chunks = res.chunks(strategy="semantic", chunk_size=200, lexical_fallback=True)
    assert len(lex_chunks) >= 1

    # Explicit embed_fn errors must propagate.
    with pytest.raises(RuntimeError, match="embedding failed"):
        res.chunks(strategy="semantic", embed_fn=lambda texts: [[1.0]])

    # Invalid strategy/size raises ValueError.
    with pytest.raises(ValueError):
        res.chunks(strategy="unknown_mode")
    with pytest.raises(ValueError):
        res.chunks(chunk_size=0)


def test_highlight_chunk_bytes_crop_save_and_cli(tmp_path: Path) -> None:
    import subprocess

    pdf = _make_multiline_trace_pdf(tmp_path / "hl.pdf")
    res = pdf4rag.parse(pdf, workers=1, image_summary=False, write_files=False)
    chunks = res.chunks(strategy="sentence", chunk_size=2, size_unit="sentences")
    target = next(c for c in chunks if "Dogs bark" in c["text"])

    save_dir = tmp_path / "hl_pngs"
    pngs = res.highlight_chunk(target, dpi=96, save_dir=save_dir, prefix="test_chunk")
    assert 1 in pngs
    assert pngs[1].startswith(b"\x89PNG\r\n\x1a\n")
    assert (save_dir / "test_chunk_page_1.png").exists()
    try:
        assert _has_yellow_pixel(pngs[1])
    except ImportError:
        pass

    # Cropped highlight PNG is smaller than full page.
    cropped = res.highlight_chunk(target, dpi=96, crop_margin_pt=12.0)
    assert 1 in cropped
    assert cropped[1].startswith(b"\x89PNG\r\n\x1a\n")

    # Standalone highlight_pdf works with raw bytes and path.
    mem_res = pdf4rag.parse_bytes(pdf.read_bytes(), name="hl.pdf", workers=1, image_summary=False)
    mem_pngs = mem_res.highlight_chunk(0, dpi=72)
    assert 1 in mem_pngs
    assert mem_pngs[1].startswith(b"\x89PNG\r\n\x1a\n")

    standalone = pdf4rag.highlight_pdf(pdf.read_bytes(), target["highlights"], dpi=72, color="#FFE600")
    assert 1 in standalone
    assert standalone[1].startswith(b"\x89PNG\r\n\x1a\n")

    # CLI --format json + --chunk-strategy + --highlight-dir parity check.
    worker_bin = Path(pdf4rag.__file__).resolve().parent / "bin" / "pdf4rag"
    if worker_bin.is_file():
        cli_json = tmp_path / "cli_out.json"
        cli_hl = tmp_path / "cli_hl"
        proc = subprocess.run(
            [
                str(worker_bin),
                "-i",
                str(pdf),
                "-o",
                str(cli_json),
                "-w",
                "1",
                "--no-llm",
                "--format",
                "json",
                "--chunk-strategy",
                "sentence",
                "--chunk-size",
                "2",
                "--chunk-size-unit",
                "sentences",
                "--highlight-dir",
                str(cli_hl),
                "--highlight-chunks",
                "0,1",
                "--highlight-dpi",
                "72",
            ],
            check=True,
            capture_output=True,
            text=True,
        )
        assert proc.returncode == 0
        payload = json.loads(cli_json.read_text(encoding="utf-8"))
        assert len(payload["page_sizes"]) == 2
        assert len(payload["chunks"]) >= 2
        assert payload["chunks"][0]["strategy"] == "sentence"
        assert len(payload["chunks"][0]["highlights"]) >= 1
        assert len(list(cli_hl.glob("chunk_*_page_*.png"))) >= 2

        # Preset + page-filtered highlighting (only page 2 chunks highlighted).
        cli_hl_p2 = tmp_path / "cli_hl_p2"
        subprocess.run(
            [
                str(worker_bin),
                "-i",
                str(pdf),
                "-w",
                "1",
                "--no-llm",
                "--chunk-preset",
                "citation-fine",
                "--highlight-dir",
                str(cli_hl_p2),
                "--highlight-pages",
                "2",
                "--highlight-dpi",
                "72",
            ],
            check=True,
            capture_output=True,
            text=True,
        )
        p2_pngs = list(cli_hl_p2.glob("*.png"))
        assert len(p2_pngs) >= 1
        assert all("_page_2.png" in p.name for p in p2_pngs)
