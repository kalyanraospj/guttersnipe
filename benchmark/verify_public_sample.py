#!/usr/bin/env python3
"""Zero-download verification benchmark on the committed MIT DP-Bench sample.

Runs `pdf4rag` (and optionally installed Python competitors such as PyMuPDF4LLM,
pdfplumber, and pdf-inspector) on the 10 real-world MIT-licensed Upstage DP-Bench
PDFs committed under `benchmark/public_sample/`.

Usage:
    python benchmark/verify_public_sample.py --check
    python benchmark/verify_public_sample.py --compare --write-report
    python benchmark/verify_public_sample.py --render-citation docs/benchmarks/sample-highlight.png
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import statistics
import sys
import time
from pathlib import Path
from typing import Any, Callable

BENCH_DIR = Path(__file__).resolve().parent
SAMPLE_DIR = BENCH_DIR / "public_sample"
if str(BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(BENCH_DIR))

from scoring import (  # noqa: E402
    score_reading_order,
    score_structure,
    score_tables,
    score_text_fidelity,
)


def _mean(vals: list[float | None]) -> float | None:
    clean = [v for v in vals if v is not None]
    return sum(clean) / len(clean) if clean else None


def _fmt_pct(v: float | None) -> str:
    return "—" if v is None else f"{v:.1f}%"


def _verify_sha256(manifest: dict[str, Any]) -> None:
    for doc in manifest["documents"]:
        pdf_path = SAMPLE_DIR / doc["pdf"]
        if not pdf_path.is_file():
            raise FileNotFoundError(f"Missing sample PDF: {pdf_path}")
        digest = hashlib.sha256(pdf_path.read_bytes()).hexdigest()
        if digest != doc["pdf_sha256"]:
            raise ValueError(
                f"SHA-256 mismatch for {doc['doc_id']}: expected {doc['pdf_sha256']}, got {digest}"
            )


def _run_pdf4rag(pdf_path: Path) -> str:
    import pdf4rag

    res = pdf4rag.parse(str(pdf_path), workers=1, plain=True, write_files=False)
    return res.markdown


def _run_pymupdf4llm(pdf_path: Path) -> str:
    import pymupdf4llm

    return pymupdf4llm.to_markdown(str(pdf_path))


def _run_pdfplumber(pdf_path: Path) -> str:
    import pdfplumber

    parts: list[str] = []
    with pdfplumber.open(str(pdf_path)) as doc:
        for page in doc.pages:
            txt = page.extract_text() or ""
            if txt.strip():
                parts.append(txt)
            for tbl in page.extract_tables() or []:
                cleaned = [[(c or "").replace("\n", " ").strip() for c in row] for row in tbl if row]
                if len(cleaned) >= 2 and any(any(c for c in r) for r in cleaned):
                    ncols = max(len(r) for r in cleaned)
                    rows = [r + [""] * (ncols - len(r)) for r in cleaned]
                    header = "| " + " | ".join(rows[0]) + " |"
                    sep = "| " + " | ".join(["---"] * ncols) + " |"
                    body = ["| " + " | ".join(r) + " |" for r in rows[1:]]
                    parts.append("\n".join([header, sep, *body]))
    return "\n\n".join(parts)


def _run_pdf_inspector(pdf_path: Path) -> str:
    import pdf_inspector

    res = pdf_inspector.process_pdf(str(pdf_path))
    return res.markdown if hasattr(res, "markdown") else str(res)


ENGINES: list[tuple[str, str, str, Callable[[Path], str]]] = [
    ("pdf4rag", "pdf4rag (PyO3, w=1)", "MIT", _run_pdf4rag),
    ("pdf_inspector", "pdf-inspector (PyO3)", "MIT", _run_pdf_inspector),
    ("pymupdf4llm", "PyMuPDF4LLM", "AGPL-3.0", _run_pymupdf4llm),
    ("pdfplumber", "pdfplumber", "MIT", _run_pdfplumber),
]


def _engine_available(key: str) -> bool:
    try:
        __import__(key)
        return True
    except Exception:
        return False


def evaluate_engine(
    key: str,
    label: str,
    license_name: str,
    fn: Callable[[Path], str],
    manifest: dict[str, Any],
    runs: int = 2,
) -> dict[str, Any]:
    per_doc: list[dict[str, Any]] = []
    total_pages = 0
    total_median_s = 0.0

    for doc in manifest["documents"]:
        pdf_path = SAMPLE_DIR / doc["pdf"]
        gt = json.loads((SAMPLE_DIR / doc["ground_truth_json"]).read_text(encoding="utf-8"))

        # Warmup once
        _ = fn(pdf_path)

        timings: list[float] = []
        hashes: list[str] = []
        last_md = ""
        for _ in range(runs):
            t0 = time.perf_counter()
            md = fn(pdf_path)
            timings.append(time.perf_counter() - t0)
            hashes.append(hashlib.sha256(md.encode("utf-8")).hexdigest())
            last_md = md

        med_s = statistics.median(timings)
        total_median_s += med_s
        total_pages += int(doc["pages"])
        det = len(set(hashes)) == 1
        is_md = key != "pdfplumber"
        scores: dict[str, Any] = {}
        scores.update(score_text_fidelity(last_md, gt, is_markdown=is_md))
        scores.update(score_reading_order(last_md, gt, is_markdown=is_md))
        scores.update(score_tables(last_md, None, gt, supports_tables=True))
        scores.update(score_structure(last_md, gt, supports_markdown=is_md))

        per_doc.append(
            {
                "doc_id": doc["doc_id"],
                "note": doc["note"],
                "pages": doc["pages"],
                "median_ms": round(med_s * 1000.0, 2),
                "deterministic": det,
                "output_sha256": hashes[0],
                "char_sim": scores.get("char_sim"),
                "nid": scores.get("nid"),
                "wer": scores.get("wer"),
                "teds": scores.get("teds"),
                "cell_f1": scores.get("cell_f1"),
                "mhs": scores.get("mhs"),
            }
        )

    non_raster_teds = [d["teds"] for d in per_doc if d["doc_id"] != "odl_01030000000110"]
    mhs_mean = _mean([d["mhs"] for d in per_doc])
    summary = {
        "engine": key,
        "label": label,
        "license": license_name,
        "docs": len(per_doc),
        "pages": total_pages,
        "total_s": round(total_median_s, 4),
        "pages_per_s": round(total_pages / total_median_s, 1) if total_median_s > 0 else 0.0,
        "deterministic_pct": round(100.0 * sum(1 for d in per_doc if d["deterministic"]) / len(per_doc), 1),
        "char_sim": round(_mean([d["char_sim"] for d in per_doc]) or 0.0, 1),
        "nid": round(_mean([d["nid"] for d in per_doc]) or 0.0, 1),
        "wer": round(_mean([d["wer"] for d in per_doc]) or 0.0, 1),
        "teds_all": round(_mean([d["teds"] for d in per_doc]) or 0.0, 1),
        "teds_digital": round(_mean(non_raster_teds) or 0.0, 1),
        "mhs": round(mhs_mean, 1) if mhs_mean is not None else None,
        "per_doc": per_doc,
    }
    return summary


def format_markdown(results: list[dict[str, Any]], manifest: dict[str, Any]) -> str:
    lines = [
        "# Open-Source Verification Results (10 MIT DP-Bench PDFs)",
        "",
        f"- **Dataset:** [{manifest['name']}](manifest.json) — sourced from [`upstage/dp-bench`](https://huggingface.co/datasets/upstage/dp-bench) (MIT) & [`opendataloader-bench`](https://github.com/opendataloader-project/opendataloader-bench) (Apache-2.0)",
        f"- **Environment:** `{platform.system()} {platform.machine()}` | Python `{platform.python_version()}` | 10 real-world PDFs ({manifest['total_pdf_bytes']/1024:.1f} KB, SHA-256 verified)",
        "- **Honesty note:** Includes `01030000000187.pdf` (complex table) and `01030000000110.pdf` (embedded raster-image table, where all offline non-OCR parsers score 0% TEDS).",
        "",
        "## Summary Scorecard",
        "",
        "| Engine | License | In-Proc p/s | Text Sim | NID Order | Table TEDS (Digital) | Table TEDS (All incl. Raster) | Heading MHS | Deterministic |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for r in results:
        mhs_str = "N/A" if r["mhs"] is None else f"{r['mhs']:.1f}%"
        lines.append(
            f"| **{r['label']}** | {r['license']} | {r['pages_per_s']:.1f} | {r['char_sim']:.1f}% | {r['nid']:.1f}% | "
            f"{r['teds_digital']:.1f}% | {r['teds_all']:.1f}% | {mhs_str} | {r['deterministic_pct']:.0f}% |"
        )

    p4 = next((r for r in results if r["engine"] == "pdf4rag"), results[0])
    lines += [
        "",
        "## Per-Document Breakdown (`pdf4rag` PyO3)",
        "",
        "| Document | Category / Note | Time (ms) | Text Sim | NID | Table TEDS | Heading MHS | Determ. |",
        "|---|---|---:|---:|---:|---:|---:|---:|",
    ]
    for d in p4["per_doc"]:
        lines.append(
            f"| `{d['doc_id']}` | {d['note']} | {d['median_ms']:.1f} | {_fmt_pct(d['char_sim'])} | "
            f"{_fmt_pct(d['nid'])} | {_fmt_pct(d['teds'])} | {_fmt_pct(d['mhs'])} | {'100%' if d['deterministic'] else 'NO'} |"
        )
    lines.append("")
    return "\n".join(lines)


def render_citation_sample(out_path: Path) -> None:
    import pdf4rag

    sample_pdf = SAMPLE_DIR / "pdfs" / "01030000000178.pdf"
    res = pdf4rag.parse(str(sample_pdf), workers=1, write_files=False)
    chunks = res.chunks(strategy="structure", chunk_size=220)
    # Pick a substantive chunk with highlights (prefer table or heading+body chunk)
    chosen = next((c for c in chunks if len(c.get("highlights", [])) >= 3), chunks[0])
    pngs = res.highlight_chunk(chosen, dpi=144)
    first_page = sorted(pngs.keys())[0]
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(pngs[first_page])
    print(f"[OK] Rendered real DP-Bench yellow-highlight citation PNG -> {out_path} ({len(pngs[first_page])//1024} KB)")


def main() -> None:
    parser = argparse.ArgumentParser(description="Verify pdf4rag on committed MIT DP-Bench sample.")
    parser.add_argument("--compare", action="store_true", help="Also run installed Python competitors.")
    parser.add_argument("--runs", type=int, default=2, help="Measured runs per document (default: 2).")
    parser.add_argument("--write-report", action="store_true", help="Write RESULTS.md and results.json.")
    parser.add_argument("--render-citation", type=Path, default=None, help="Render a yellow-highlight citation PNG.")
    parser.add_argument("--check", action="store_true", help="Assert quality & determinism thresholds for CI.")
    args = parser.parse_args()

    manifest = json.loads((SAMPLE_DIR / "manifest.json").read_text(encoding="utf-8"))
    _verify_sha256(manifest)
    print(f"[OK] Verified SHA-256 checksums for {len(manifest['documents'])} MIT DP-Bench PDFs")

    selected = [ENGINES[0]]
    if args.compare:
        for eng in ENGINES[1:]:
            if _engine_available(eng[0]):
                selected.append(eng)
            else:
                print(f"[skip] {eng[1]} not installed")

    results = [evaluate_engine(k, lbl, lic, fn, manifest, runs=args.runs) for k, lbl, lic, fn in selected]
    md = format_markdown(results, manifest)
    print("\n" + md)

    summary_file = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_file:
        with open(summary_file, "a", encoding="utf-8") as fh:
            fh.write(md + "\n")

    if args.write_report:
        (SAMPLE_DIR / "RESULTS.md").write_text(md, encoding="utf-8")
        payload = {
            "dataset": manifest["name"],
            "source": manifest["source"],
            "platform": f"{platform.system()} {platform.machine()}",
            "python": platform.python_version(),
            "results": results,
        }
        (SAMPLE_DIR / "results.json").write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        print(f"[OK] Wrote {SAMPLE_DIR / 'RESULTS.md'} and {SAMPLE_DIR / 'results.json'}")

    if args.render_citation is not None:
        render_citation_sample(args.render_citation)

    if args.check:
        p4 = results[0]
        assert p4["deterministic_pct"] == 100.0, f"Expected 100% determinism, got {p4['deterministic_pct']}"
        assert p4["char_sim"] >= 93.0, f"Expected char_sim >= 93%, got {p4['char_sim']}"
        assert p4["teds_digital"] >= 93.0, f"Expected digital Table TEDS >= 93%, got {p4['teds_digital']}"
        assert p4["mhs"] >= 85.0, f"Expected Heading MHS >= 85%, got {p4['mhs']}"
        print("[PASS] All open-source DP-Bench quality & determinism checks passed!")


if __name__ == "__main__":
    main()
