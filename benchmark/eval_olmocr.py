#!/usr/bin/env python3
"""Ai2 olmOCR-bench (ODC-BY-1.0) unit-test evaluator for pdf4rag & Python PDF parsers.

Evaluates binary pass/fail predicates from `allenai/olmOCR-bench` JSONL suites
(`present`, `absent`, `order`, `table`, `baseline`) across multi-column reading
order, complex tables, header/footer handling, and long tiny text.

Dataset source & license:
  https://huggingface.co/datasets/allenai/olmOCR-bench (ODC-BY-1.0)

Usage:
  python benchmark/eval_olmocr.py --engines pdf4rag,pdf_inspector,pymupdf4llm,pdfplumber
  python benchmark/eval_olmocr.py --digital-only --write-dir benchmark/published_results
"""

from __future__ import annotations

import argparse
import json
import platform
import re
import time
import unicodedata
from collections import defaultdict
from pathlib import Path
from typing import Any, Callable

from bs4 import BeautifulSoup
from rapidfuzz import fuzz
from rapidfuzz.distance import Levenshtein

DEFAULT_BENCH_DIR = Path(__file__).resolve().parent / "datasets" / "olmocr_bench" / "bench_data"

DEFAULT_CATEGORIES = [
    "multi_column",
    "table_tests",
    "headers_footers",
    "long_tiny_text",
]


def normalize_text(text: str, case_sensitive: bool = True) -> str:
    """Normalize unicode, quotes, dashes, and whitespace (matching olmOCR-bench rules)."""
    s = unicodedata.normalize("NFKC", text)
    replacements = {
        "\u2018": "'",
        "\u2019": "'",
        "\u201c": '"',
        "\u201d": '"',
        "\u2013": "-",
        "\u2014": "-",
        "\u00ad": "",
        "\u00a0": " ",
    }
    for k, v in replacements.items():
        s = s.replace(k, v)
    # Remove simple markdown emphasis wrappers without altering table pipes
    s = re.sub(r"[*_`]+", "", s)
    s = " ".join(s.split())
    return s if case_sensitive else s.lower()


def _fuzzy_contains(needle: str, haystack: str, max_diffs: int) -> tuple[bool, int, int]:
    """Return (matched, start_idx, end_idx) for fuzzy substring match within max_diffs."""
    if not needle:
        return True, 0, 0
    if not haystack:
        return False, -1, -1

    idx = haystack.find(needle)
    if idx != -1:
        return True, idx, idx + len(needle)

    if max_diffs <= 0:
        return False, -1, -1

    aln = fuzz.partial_ratio_alignment(needle, haystack)
    if aln is None:
        return False, -1, -1
    cand = haystack[aln.dest_start : aln.dest_end]
    dist = Levenshtein.distance(needle, cand)
    if dist <= max_diffs:
        return True, aln.dest_start, aln.dest_end
    return False, -1, -1


def _fuzzy_cell_match(expected: str, cell_text: str, max_diffs: int) -> bool:
    exp = normalize_text(expected, case_sensitive=False)
    got = normalize_text(cell_text, case_sensitive=False)
    if not exp:
        return True
    if exp in got:
        return True
    if max_diffs <= 0:
        return Levenshtein.distance(exp, got) == 0
    if Levenshtein.distance(exp, got) <= max_diffs:
        return True
    matched, _, _ = _fuzzy_contains(exp, got, max_diffs)
    return matched


def parse_all_tables(md: str) -> list[list[list[str]]]:
    """Parse both GFM Markdown tables and HTML <table> grids (with colspan/rowspan)."""
    tables: list[list[list[str]]] = []

    # 1. GFM Markdown tables
    lines = md.splitlines()
    i = 0
    while i < len(lines) - 1:
        if (
            "|" in lines[i]
            and re.match(r"^\s*\|?[\s:\-|\+]+\|?\s*$", lines[i + 1])
            and "-" in lines[i + 1]
        ):
            raw_rows = [lines[i]]
            j = i + 2
            while j < len(lines) and "|" in lines[j] and lines[j].strip():
                raw_rows.append(lines[j])
                j += 1
            rows: list[list[str]] = []
            for r in raw_rows:
                s = r.strip()
                if s.startswith("|"):
                    s = s[1:]
                if s.endswith("|"):
                    s = s[:-1]
                rows.append([c.strip().replace("\\|", "|") for c in re.split(r"(?<!\\)\|", s)])
            if len(rows) >= 2:
                ncols = max(len(r) for r in rows)
                tables.append([r + [""] * (ncols - len(r)) for r in rows])
            i = j
            continue
        i += 1

    # 2. HTML <table> grids
    if "<table" in md.lower():
        soup = BeautifulSoup(md, "html.parser")
        for tbl in soup.find_all("table"):
            grid: list[list[str]] = []
            spans: dict[tuple[int, int], str] = {}
            for r_idx, tr in enumerate(tbl.find_all("tr")):
                row: list[str] = []
                c_idx = 0
                cells = tr.find_all(["th", "td"], recursive=False) or tr.find_all(["th", "td"])
                for cell in cells:
                    while (r_idx, c_idx) in spans:
                        row.append(spans.pop((r_idx, c_idx)))
                        c_idx += 1
                    txt = " ".join(cell.get_text(" ").split())
                    try:
                        rs = max(1, int(cell.get("rowspan", 1)))
                    except Exception:
                        rs = 1
                    try:
                        cs = max(1, int(cell.get("colspan", 1)))
                    except Exception:
                        cs = 1
                    for dr in range(rs):
                        for dc in range(cs):
                            if dr == 0:
                                row.append(txt)
                            else:
                                spans[(r_idx + dr, c_idx + dc)] = txt
                    c_idx += cs
                while (r_idx, c_idx) in spans:
                    row.append(spans.pop((r_idx, c_idx)))
                    c_idx += 1
                if row:
                    grid.append(row)
            if len(grid) >= 2:
                ncols = max(len(r) for r in grid)
                tables.append([r + [""] * (ncols - len(r)) for r in grid])

    return tables


def run_test(rec: dict[str, Any], md: str, tables_cache: list[list[list[str]]]) -> bool:
    """Evaluate a single olmOCR-bench JSONL predicate against parser Markdown."""
    ttype = rec.get("type")
    max_diffs = int(rec.get("max_diffs") or 0)
    case_sensitive = bool(rec.get("case_sensitive", True))

    if ttype == "baseline":
        stripped = md.strip()
        if not stripped:
            return False
        if rec.get("check_disallowed_characters"):
            if "\ufffd" in stripped:
                return False
        return True

    if ttype in ("present", "absent"):
        hay = normalize_text(md, case_sensitive=case_sensitive)
        first_n = rec.get("first_n")
        last_n = rec.get("last_n")
        if first_n is not None:
            hay = hay[: int(first_n)]
        elif last_n is not None:
            hay = hay[-int(last_n) :]
        needle = normalize_text(rec.get("text", ""), case_sensitive=case_sensitive)
        matched, _, _ = _fuzzy_contains(needle, hay, max_diffs)
        return matched if ttype == "present" else (not matched)

    if ttype == "order":
        hay = normalize_text(md, case_sensitive=case_sensitive)
        before = normalize_text(rec.get("before", ""), case_sensitive=case_sensitive)
        after = normalize_text(rec.get("after", ""), case_sensitive=case_sensitive)
        m1, s1, e1 = _fuzzy_contains(before, hay, max_diffs)
        if not m1:
            return False
        # Search for `after` strictly after `before` starts
        m2, _, _ = _fuzzy_contains(after, hay[s1 + 1 :], max_diffs)
        return m2

    if ttype == "table":
        target = rec.get("cell", "")
        up = rec.get("up")
        down = rec.get("down")
        left = rec.get("left")
        right = rec.get("right")
        top_h = rec.get("top_heading")
        left_h = rec.get("left_heading")

        for grid in tables_cache:
            nrows = len(grid)
            ncols = len(grid[0]) if nrows else 0
            for r in range(nrows):
                for c in range(ncols):
                    if not _fuzzy_cell_match(target, grid[r][c], max_diffs):
                        continue
                    if up is not None and not (r > 0 and _fuzzy_cell_match(up, grid[r - 1][c], max_diffs)):
                        continue
                    if down is not None and not (r + 1 < nrows and _fuzzy_cell_match(down, grid[r + 1][c], max_diffs)):
                        continue
                    if left is not None and not (c > 0 and _fuzzy_cell_match(left, grid[r][c - 1], max_diffs)):
                        continue
                    if right is not None and not (c + 1 < ncols and _fuzzy_cell_match(right, grid[r][c + 1], max_diffs)):
                        continue
                    if top_h is not None and not any(
                        _fuzzy_cell_match(top_h, grid[rr][c], max_diffs) for rr in range(r)
                    ):
                        continue
                    if left_h is not None and not any(
                        _fuzzy_cell_match(left_h, grid[r][cc], max_diffs) for cc in range(c)
                    ):
                        continue
                    return True
        return False

    return False


def _has_digital_text_layer(pdf_path: Path, min_chars: int = 20) -> bool:
    """Return True if the PDF contains an embedded digital text layer."""
    import pypdfium2 as pdfium

    doc = pdfium.PdfDocument(str(pdf_path))
    try:
        total = 0
        for i in range(len(doc)):
            page = doc[i]
            tp = page.get_textpage()
            total += len((tp.get_text_range() or "").strip())
            tp.close()
            page.close()
            if total >= min_chars:
                return True
        return False
    finally:
        doc.close()


def _parse_pdf4rag(pdf_path: Path) -> str:
    import pdf4rag

    return pdf4rag.parse(str(pdf_path), workers=1, plain=True, write_files=False, include_blocks=False).markdown


def _parse_pdf_inspector(pdf_path: Path) -> str:
    import pdf_inspector

    res = pdf_inspector.process_pdf(str(pdf_path))
    if hasattr(res, "markdown"):
        return res.markdown or ""
    return str(res or "")


def _parse_pymupdf4llm(pdf_path: Path) -> str:
    import pymupdf4llm

    return pymupdf4llm.to_markdown(str(pdf_path))


def _parse_pdfplumber(pdf_path: Path) -> str:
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


ENGINE_MAP: dict[str, tuple[str, str, Callable[[Path], str]]] = {
    "pdf4rag": ("pdf4rag (PyO3, w=1)", "MIT", _parse_pdf4rag),
    "pdf_inspector": ("pdf-inspector (PyO3)", "MIT", _parse_pdf_inspector),
    "pymupdf4llm": ("PyMuPDF4LLM", "AGPL-3.0", _parse_pymupdf4llm),
    "pdfplumber": ("pdfplumber", "MIT", _parse_pdfplumber),
}


def main() -> None:
    parser = argparse.ArgumentParser(description="Evaluate PDF parsers on Ai2 olmOCR-bench unit tests.")
    parser.add_argument("--bench-dir", type=Path, default=DEFAULT_BENCH_DIR)
    parser.add_argument("--categories", type=str, default=",".join(DEFAULT_CATEGORIES))
    parser.add_argument("--engines", type=str, default="pdf4rag,pdf_inspector,pymupdf4llm,pdfplumber")
    parser.add_argument("--digital-only", action="store_true", help="Evaluate only PDFs with an embedded text layer.")
    parser.add_argument("--write-dir", type=Path, default=None, help="Directory to save olmocr_results.md & .json.")
    args = parser.parse_args()

    pdfs_root = (args.bench_dir / "pdfs").resolve()
    cats = [c.strip() for c in args.categories.split(",") if c.strip()]
    engines = [e.strip() for e in args.engines.split(",") if e.strip() and e.strip() in ENGINE_MAP]

    # Collect available PDFs & their JSONL tests
    tests_by_cat: dict[str, dict[str, list[dict[str, Any]]]] = defaultdict(lambda: defaultdict(list))
    digital_cache: dict[str, bool] = {}

    for cat in cats:
        jf = args.bench_dir / f"{cat}.jsonl"
        if not jf.is_file():
            print(f"[warn] Missing {jf}")
            continue
        for line in jf.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            rec = json.loads(line)
            rel = rec.get("pdf")
            if not rel:
                continue
            pdf_path = (pdfs_root / rel).resolve()
            if not pdf_path.is_file() or not pdf_path.is_relative_to(pdfs_root):
                continue
            if rel not in digital_cache:
                digital_cache[rel] = _has_digital_text_layer(pdf_path)
            if args.digital_only and not digital_cache[rel]:
                continue
            tests_by_cat[cat][rel].append(rec)

    all_pdfs = sorted({p for cat_map in tests_by_cat.values() for p in cat_map.keys()})
    n_digital = sum(1 for p in all_pdfs if digital_cache.get(p, False))
    n_scanned = len(all_pdfs) - n_digital
    total_tests = sum(len(ts) for cat_map in tests_by_cat.values() for ts in cat_map.values())
    print(
        f"[*] Loaded {len(all_pdfs)} olmOCR-bench PDFs ({n_digital} digital, {n_scanned} scanned) "
        f"with {total_tests} unit tests across {len(tests_by_cat)} categories"
    )

    engine_results: list[dict[str, Any]] = []
    for eng_key in engines:
        label, lic, fn = ENGINE_MAP[eng_key]
        print(f"[*] Running {label} on {len(all_pdfs)} PDFs...")
        outputs: dict[str, str] = {}
        t0 = time.perf_counter()
        errors = 0
        for rel in all_pdfs:
            pdf_path = pdfs_root / rel
            try:
                outputs[rel] = fn(pdf_path) or ""
            except Exception:
                outputs[rel] = ""
                errors += 1
        elapsed = time.perf_counter() - t0
        pps = len(all_pdfs) / elapsed if elapsed > 0 else 0.0

        cat_scores: dict[str, dict[str, Any]] = {}
        digital_passed = 0
        digital_total = 0
        all_passed = 0
        all_total = 0

        for cat, pdf_map in tests_by_cat.items():
            c_pass = c_tot = d_pass = d_tot = 0
            for rel, recs in pdf_map.items():
                md = outputs.get(rel, "")
                tbls = parse_all_tables(md) if any(r.get("type") == "table" for r in recs) else []
                is_dig = digital_cache.get(rel, False)
                for r in recs:
                    ok = run_test(r, md, tbls)
                    c_tot += 1
                    all_total += 1
                    if ok:
                        c_pass += 1
                        all_passed += 1
                    if is_dig:
                        d_tot += 1
                        digital_total += 1
                        if ok:
                            d_pass += 1
                            digital_passed += 1
            cat_scores[cat] = {
                "pdfs": len(pdf_map),
                "digital_pdfs": sum(1 for p in pdf_map if digital_cache.get(p, False)),
                "all_passed": c_pass,
                "all_total": c_tot,
                "all_pct": round(100.0 * c_pass / c_tot, 1) if c_tot else 0.0,
                "digital_passed": d_pass,
                "digital_total": d_tot,
                "digital_pct": round(100.0 * d_pass / d_tot, 1) if d_tot else 0.0,
            }

        engine_results.append(
            {
                "engine": eng_key,
                "label": label,
                "license": lic,
                "pdfs": len(all_pdfs),
                "elapsed_s": round(elapsed, 2),
                "pages_per_s": round(pps, 1),
                "errors": errors,
                "all_pct": round(100.0 * all_passed / all_total, 1) if all_total else 0.0,
                "digital_pct": round(100.0 * digital_passed / digital_total, 1) if digital_total else 0.0,
                "all_passed": all_passed,
                "all_total": all_total,
                "digital_passed": digital_passed,
                "digital_total": digital_total,
                "categories": cat_scores,
            }
        )

    # Render Markdown report
    lines = [
        "# Ai2 `olmOCR-bench` Unit-Test Evaluation (ODC-BY-1.0)",
        "",
        f"- **Dataset:** [`allenai/olmOCR-bench`](https://huggingface.co/datasets/allenai/olmOCR-bench) (ODC-BY-1.0) — **{len(all_pdfs)} PDFs** ({n_digital} digital-text, {n_scanned} image-only scans), **{total_tests} binary unit tests**",
        f"- **Environment:** `{platform.system()} {platform.machine()}` | Python `{platform.python_version()}` | offline `--no-llm` mode",
        "- **Methodology:** Evaluates Ai2's exact binary unit-test predicates (`order`, `table`, `present`, `absent`, `baseline`) per category, reporting both **Digital-PDF** and **All-PDF (incl. image-only scans)** pass rates transparently.",
        "",
        "## Digital-Text PDFs Scorecard (Binary Unit-Test Pass Rate)",
        "",
        "| Engine | License | Speed (p/s) | Multi-Column Order | Tables | Headers/Footers | Long Tiny Text | **Digital Overall** |",
        "|---|---|---:|---:|---:|---:|---:|---:|",
    ]
    for r in engine_results:
        cs = r["categories"]
        mc = f"{cs['multi_column']['digital_pct']:.1f}%" if "multi_column" in cs else "—"
        tb = f"{cs['table_tests']['digital_pct']:.1f}%" if "table_tests" in cs else "—"
        hf = f"{cs['headers_footers']['digital_pct']:.1f}%" if "headers_footers" in cs else "—"
        lt = f"{cs['long_tiny_text']['digital_pct']:.1f}%" if "long_tiny_text" in cs else "—"
        lines.append(
            f"| **{r['label']}** | {r['license']} | {r['pages_per_s']:.1f} | {mc} | {tb} | {hf} | {lt} | **{r['digital_pct']:.1f}%** ({r['digital_passed']}/{r['digital_total']}) |"
        )

    lines += [
        "",
        "## All Downloaded PDFs Scorecard (Including Image-Only Scanned Pages, Offline `--no-llm`)",
        "",
        "| Engine | License | Speed (p/s) | Multi-Column Order | Tables | Headers/Footers | Long Tiny Text | **All Overall** |",
        "|---|---|---:|---:|---:|---:|---:|---:|",
    ]
    for r in engine_results:
        cs = r["categories"]
        mc = f"{cs['multi_column']['all_pct']:.1f}%" if "multi_column" in cs else "—"
        tb = f"{cs['table_tests']['all_pct']:.1f}%" if "table_tests" in cs else "—"
        hf = f"{cs['headers_footers']['all_pct']:.1f}%" if "headers_footers" in cs else "—"
        lt = f"{cs['long_tiny_text']['all_pct']:.1f}%" if "long_tiny_text" in cs else "—"
        lines.append(
            f"| **{r['label']}** | {r['license']} | {r['pages_per_s']:.1f} | {mc} | {tb} | {hf} | {lt} | **{r['all_pct']:.1f}%** ({r['all_passed']}/{r['all_total']}) |"
        )

    lines += [
        "",
        "### Category Breakdown (Digital vs. Scanned PDFs in Sample)",
        "",
        "| Category | Total PDFs | Digital PDFs | Scanned PDFs | Total Unit Tests | Digital Unit Tests |",
        "|---|---:|---:|---:|---:|---:|",
    ]
    p4_cats = engine_results[0]["categories"]
    for cat in cats:
        if cat not in p4_cats:
            continue
        c = p4_cats[cat]
        lines.append(
            f"| `{cat}` | {c['pdfs']} | {c['digital_pdfs']} | {c['pdfs'] - c['digital_pdfs']} | {c['all_total']} | {c['digital_total']} |"
        )
    lines.append("")

    md_report = "\n".join(lines)
    print("\n" + md_report)

    if args.write_dir is not None:
        args.write_dir.mkdir(parents=True, exist_ok=True)
        (args.write_dir / "olmocr_bench_results.md").write_text(md_report, encoding="utf-8")
        (args.write_dir / "olmocr_bench_results.json").write_text(
            json.dumps(
                {
                    "dataset": "allenai/olmOCR-bench",
                    "license": "ODC-BY-1.0",
                    "platform": f"{platform.system()} {platform.machine()}",
                    "python": platform.python_version(),
                    "pdfs_total": len(all_pdfs),
                    "pdfs_digital": n_digital,
                    "pdfs_scanned": n_scanned,
                    "tests_total": total_tests,
                    "results": engine_results,
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
        print(f"[OK] Saved {args.write_dir / 'olmocr_bench_results.md'} and .json")


if __name__ == "__main__":
    main()
