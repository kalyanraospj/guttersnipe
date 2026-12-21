#!/usr/bin/env python3
"""Quantified chunking & PDF source-traceability evaluator for ``pdf4rag``.

Measures across all 8 chunking strategies:
  - Word Coverage % (losslessness)
  - Table Atomicity %
  - Mid-Sentence Start %
  - Highlight Coordinate Validity %
  - Line-Tightness Ratio (highlight area / parent block area)
  - Tiny Fragment Count (< 5 tokens)
  - Determinism (identical IDs, texts, highlights across runs)
  - Parent-Child Bidirectional Link Integrity %
  - Pixel-Level Yellow Highlight Recall % & Outside False-Positive %
  - Chunking latency (ms/doc) & highlight render latency (ms/page)

Usage::

    python benchmark/eval_chunking.py
    python benchmark/eval_chunking.py --pdf-dir benchmark/datasets/tier_domains --dpi 96
    python benchmark/eval_chunking.py --json-out /tmp/chunking_eval.json
"""

from __future__ import annotations

import argparse
import io
import json
import statistics
import time
from pathlib import Path
from typing import Any

from PIL import Image

import pdf4rag

DEFAULT_STRATEGIES: list[tuple[str, dict[str, Any]]] = [
    ("structure", {"chunk_size": 120, "size_unit": "tokens"}),
    ("fixed", {"chunk_size": 80, "size_unit": "words", "overlap": 15}),
    ("recursive", {"chunk_size": 350, "size_unit": "chars", "overlap": 40}),
    ("sentence", {"chunk_size": 3, "size_unit": "sentences", "overlap": 1}),
    ("page", {"pages_per_chunk": 1}),
    ("layout", {"chunk_size": 150, "size_unit": "tokens", "spatial_gap_pt": 24.0}),
    (
        "parent_child",
        {
            "parent_size": 200,
            "parent_overlap": 20,
            "child_size": 60,
            "child_overlap": 10,
            "size_unit": "tokens",
        },
    ),
    ("semantic", {"chunk_size": 200, "size_unit": "tokens", "buffer_size": 1, "lexical_fallback": True}),
]


def _box_area(b: list[float]) -> float:
    return max(0.0, b[2] - b[0]) * max(0.0, b[3] - b[1])


def _unique_boxes_area(boxes: list[list[float]]) -> float:
    seen: set[tuple[float, float, float, float]] = set()
    total = 0.0
    for b in boxes:
        key = (round(b[0], 2), round(b[1], 2), round(b[2], 2), round(b[3], 2))
        if key not in seen:
            seen.add(key)
            total += _box_area(b)
    return total


def _norm_tokens(text: str) -> list[str]:
    out = []
    for w in text.split():
        cleaned = w.lower().strip(".,;:!?()[]{}\"'")
        if cleaned:
            out.append(cleaned)
    return out


def _measure_yellow_pixels(
    png_bytes: bytes,
    highlights: list[dict[str, Any]],
    dpi: int,
    pad_pt: float = 1.5,
) -> tuple[float, float]:
    img = Image.open(io.BytesIO(png_bytes)).convert("RGB")
    w, h = img.size
    px = img.load()
    assert px is not None
    scale = dpi / 72.0
    rects = []
    for sp in highlights:
        b = sp["bbox"]
        x0 = max(0, int((b[0] - pad_pt) * scale))
        y0 = max(0, int((b[1] - pad_pt) * scale))
        x1 = min(w, int((b[2] + pad_pt) * scale + 0.999))
        y1 = min(h, int((b[3] + pad_pt) * scale + 0.999))
        rects.append((x0, y0, x1, y1))

    mask = bytearray(w * h)
    in_yellow = 0
    in_bg = 0
    for x0, y0, x1, y1 in rects:
        for y in range(y0, y1):
            row = y * w
            for x in range(x0, x1):
                if mask[row + x]:
                    continue
                mask[row + x] = 1
                r, g, b_val = px[x, y]
                if r > 200 and g > 190:
                    in_bg += 1
                    if b_val <= 185:
                        in_yellow += 1

    out_checked = 0
    out_yellow = 0
    for y in range(0, h, 4):
        row = y * w
        for x in range(0, w, 4):
            if mask[row + x]:
                continue
            out_checked += 1
            r, g, b_val = px[x, y]
            if r >= 240 and g >= 220 and b_val <= 185:
                out_yellow += 1

    recall = (in_yellow / in_bg) if in_bg else 1.0
    fp_rate = (out_yellow / out_checked) if out_checked else 0.0
    return recall, fp_rate


def evaluate(
    pdfs: list[Path],
    *,
    dpi: int = 96,
    workers: int = 2,
    max_pixel_pdfs: int = 5,
) -> dict[str, Any]:
    parsed = [
        (p, pdf4rag.parse(p, workers=workers, image_summary=False, write_files=False))
        for p in pdfs
    ]

    strategy_reports: dict[str, dict[str, Any]] = {}
    pc_linked = 0
    pc_total = 0

    for name, kw in DEFAULT_STRATEGIES:
        n_chunks = 0
        tokens: list[int] = []
        valid_hl = 0
        total_hl = 0
        tight_ratios: list[float] = []
        tables_total = 0
        tables_intact = 0
        tiny = 0
        cov_rates: list[float] = []
        time_ms = 0.0
        det_ok = True
        mid_sent = 0

        for _pdf, r in parsed:
            src_words: set[str] = set()
            for blk in r.blocks:
                if blk["kind"] != "figure":
                    src_words.update(_norm_tokens(blk["text"]))

            t0 = time.perf_counter()
            chs = r.chunks(strategy=name, **kw)
            chs2 = r.chunks(strategy=name, **kw)
            time_ms += (time.perf_counter() - t0) * 1000.0 / 2.0

            if [(c["id"], c["text"], c["highlights"]) for c in chs] != [
                (c["id"], c["text"], c["highlights"]) for c in chs2
            ]:
                det_ok = False

            eval_chs = [c for c in chs if c.get("role") == "child"] if name == "parent_child" else chs
            if name == "parent_child":
                parents = {c["id"]: c for c in chs if c.get("role") == "parent"}
                for c in eval_chs:
                    pc_total += 1
                    pid = c.get("parent_id")
                    if pid in parents and c["id"] in parents[pid].get("child_ids", []):
                        pc_linked += 1

            chunk_words: set[str] = set()
            for c in eval_chs:
                n_chunks += 1
                tokens.append(c["approx_tokens"])
                if c["approx_tokens"] < 5 and len(eval_chs) > 1:
                    tiny += 1
                chunk_words.update(_norm_tokens(c["text"]))
                first_word = c["text"].lstrip().split(" ", 1)[0] if c["text"].strip() else ""
                if first_word and first_word[0].islower():
                    mid_sent += 1

                for h in c["highlights"]:
                    total_hl += 1
                    if (
                        1 <= h["page"] <= len(r.pages)
                        and h["bbox"][2] >= h["bbox"][0]
                        and h["bbox"][3] >= h["bbox"][1]
                        and all(0.0 <= v <= 1.0 for v in h["bbox_norm"])
                    ):
                        valid_hl += 1

                if c["blocks"]:
                    hl_a = _unique_boxes_area([h["bbox"] for h in c["highlights"]])
                    blk_a = _unique_boxes_area([b["bbox"] for b in c["blocks"]])
                    if blk_a > 0:
                        tight_ratios.append(min(1.0, hl_a / blk_a))

            if src_words:
                cov_rates.append(len(chunk_words & src_words) / len(src_words))

            for tb in (b for b in r.blocks if b["kind"] == "table" and b["text"].strip()):
                tables_total += 1
                if any(tb["text"].strip() in c["text"] for c in eval_chs):
                    tables_intact += 1

        strategy_reports[name] = {
            "chunks": n_chunks,
            "median_tokens": round(statistics.median(tokens), 1) if tokens else 0.0,
            "coverage_pct": round(statistics.mean(cov_rates) * 100.0, 2) if cov_rates else 100.0,
            "table_intact_pct": round((tables_intact / tables_total) * 100.0, 1)
            if tables_total
            else 100.0,
            "mid_sentence_pct": round((mid_sent / n_chunks) * 100.0, 1) if n_chunks else 0.0,
            "highlight_valid_pct": round((valid_hl / total_hl) * 100.0, 1) if total_hl else 100.0,
            "area_ratio": round(statistics.mean(tight_ratios), 3) if tight_ratios else 1.0,
            "tiny_chunks": tiny,
            "deterministic": det_ok,
            "ms_per_doc": round(time_ms / max(len(pdfs), 1), 3),
        }

    pixel_reports: list[dict[str, Any]] = []
    for pdf, r in parsed[:max_pixel_pdfs]:
        chs = r.chunks(strategy="sentence", chunk_size=2, size_unit="sentences")[:4]
        if not chs:
            continue
        t0 = time.perf_counter()
        batch = r.highlight_chunks(chs, dpi=dpi)
        batch_ms = (time.perf_counter() - t0) * 1000.0 / len(chs)
        recalls: list[float] = []
        fps: list[float] = []
        for c, pngs in zip(chs, batch):
            for pg, data in pngs.items():
                pg_hl = [h for h in c["highlights"] if h["page"] == pg]
                rec, fp = _measure_yellow_pixels(data, pg_hl, dpi=dpi)
                recalls.append(rec * 100.0)
                fps.append(fp * 100.0)
        pixel_reports.append(
            {
                "pdf": pdf.name,
                "chunks_checked": len(chs),
                "in_box_yellow_pct": round(statistics.mean(recalls), 2) if recalls else 100.0,
                "outside_fp_pct": round(statistics.mean(fps), 4) if fps else 0.0,
                "batch_ms_per_chunk": round(batch_ms, 2),
            }
        )

    return {
        "pdf_count": len(pdfs),
        "dpi": dpi,
        "strategies": strategy_reports,
        "parent_child_link_integrity": {
            "linked": pc_linked,
            "total": pc_total,
            "pct": round((pc_linked / pc_total) * 100.0, 2) if pc_total else 100.0,
        },
        "pixel_fidelity": pixel_reports,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description="Quantified chunking & traceability evaluator.")
    parser.add_argument(
        "--pdf-dir",
        type=Path,
        action="append",
        help="Directory containing PDFs to evaluate (repeatable). Defaults to tier_a + tier_domains.",
    )
    parser.add_argument("--dpi", type=int, default=96, help="DPI for pixel fidelity checks.")
    parser.add_argument("--workers", type=int, default=2, help="Parser worker count.")
    parser.add_argument("--json-out", type=Path, help="Optional path to write JSON report.")
    args = parser.parse_args()

    dirs = args.pdf_dir or [
        Path("benchmark/datasets/tier_a"),
        Path("benchmark/datasets/tier_domains"),
    ]
    pdfs: list[Path] = []
    for d in dirs:
        if d.is_dir():
            pdfs.extend(sorted(p for p in d.glob("*.pdf") if "10000pages" not in p.name))
    if not pdfs:
        raise SystemExit("No PDFs found to evaluate.")

    report = evaluate(pdfs, dpi=args.dpi, workers=args.workers)
    print(f"\n=== CHUNKING & TRACEABILITY SCORECARD ({report['pdf_count']} PDFs) ===")
    print(
        f"{'Strategy':13s} {'Chunks':>6s} {'MedTok':>6s} {'Cov%':>6s} {'TblInt%':>7s} "
        f"{'MidSnt%':>7s} {'HLVal%':>6s} {'AreaRat':>7s} {'Tiny':>4s} {'Det':>3s} {'ms/doc':>6s}"
    )
    for name, s in report["strategies"].items():
        print(
            f"{name:13s} {s['chunks']:6d} {s['median_tokens']:6.0f} {s['coverage_pct']:6.2f} "
            f"{s['table_intact_pct']:7.1f} {s['mid_sentence_pct']:7.1f} "
            f"{s['highlight_valid_pct']:6.1f} {s['area_ratio']:7.2f} {s['tiny_chunks']:4d} "
            f"{('Y' if s['deterministic'] else 'N'):>3s} {s['ms_per_doc']:6.2f}"
        )

    pc = report["parent_child_link_integrity"]
    print(f"\nParent-child link integrity: {pc['linked']}/{pc['total']} ({pc['pct']:.1f}%)")
    print(f"\n=== PIXEL-LEVEL YELLOW HIGHLIGHT FIDELITY (DPI={args.dpi}, batch highlight_chunks) ===")
    print(f"{'PDF':34s} {'Chunks':>6s} {'InYellow%':>9s} {'OutFP%':>7s} {'Batch_ms':>8s}")
    for row in report["pixel_fidelity"]:
        print(
            f"{row['pdf']:34s} {row['chunks_checked']:6d} {row['in_box_yellow_pct']:9.2f} "
            f"{row['outside_fp_pct']:7.3f} {row['batch_ms_per_chunk']:8.2f}"
        )

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(f"\nWrote JSON report to {args.json_out}")


if __name__ == "__main__":
    main()
