#!/usr/bin/env python3
"""Optional Tier B public real-world corpus fetcher.

Downloads public PDFs and ground truth on demand into `benchmark/datasets/tier_b/`
(gitignored) and indexes them into a uniform `manifest.json` +
`*.ground_truth.json` format compatible with `benchmark/runner.py`.

Supported datasets:
  - `opendataloader`: opendataloader-project/opendataloader-bench (200 real PDFs + Markdown GT)
  - `olmocr`: allenai/olmOCR-bench (subset via HuggingFace Hub)
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
from pathlib import Path
from typing import Any

TIER_B_DIR = Path(__file__).resolve().parent / "datasets" / "tier_b"


def _pdf_page_count(pdf_path: Path) -> int:
    try:
        import pypdfium2 as pdfium

        doc = pdfium.PdfDocument(str(pdf_path))
        try:
            return max(1, len(doc))
        finally:
            doc.close()
    except Exception:
        return 1


def parse_markdown_headings(md: str) -> list[dict[str, Any]]:
    headings: list[dict[str, Any]] = []
    in_fence = False
    for line in md.splitlines():
        stripped = line.strip()
        if stripped.startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        m = re.match(r"^(#{1,6})\s+(.+?)\s*$", stripped)
        if m:
            headings.append({"level": len(m.group(1)), "text": m.group(2)})
    return headings


def parse_markdown_tables(md: str) -> list[dict[str, Any]]:
    """Extract GFM tables from ground-truth Markdown."""
    tables: list[dict[str, Any]] = []
    lines = md.splitlines()
    i = 0
    while i < len(lines) - 1:
        if "|" in lines[i] and re.match(r"^\s*\|?[\s:\-|\+]+\|?\s*$", lines[i + 1]) and "-" in lines[i + 1]:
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
                tables.append({"ruled": True, "rows": rows})
            i = j
            continue
        i += 1
    return tables


def parse_html_tables(md: str) -> list[dict[str, Any]]:
    """Extract HTML <table> elements from ground-truth Markdown (used by opendataloader-bench)."""
    if "<table" not in md.lower():
        return []
    from bs4 import BeautifulSoup

    soup = BeautifulSoup(md, "html.parser")
    tables: list[dict[str, Any]] = []
    for tbl in soup.find_all("table"):
        rows: list[list[str]] = []
        for tr in tbl.find_all("tr"):
            cells = tr.find_all(["th", "td"], recursive=False)
            if not cells:
                cells = tr.find_all(["th", "td"])
            row = [" ".join(c.get_text(" ").split()) for c in cells]
            if row:
                rows.append(row)
        if len(rows) >= 2:
            tables.append({"ruled": True, "rows": rows})
    return tables


def strip_markdown_to_plain(md: str) -> str:
    txt = re.sub(r"<!--.*?-->", " ", md, flags=re.S)
    txt = re.sub(r"!\[[^\]]*\]\([^)]*\)", " ", txt)
    txt = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", txt)
    txt = re.sub(r"</?(?:table|thead|tbody|tfoot|tr|td|th|br|sup|sub|p|div|span|b|i|em|strong|u|code|pre|ul|ol|li|h[1-6])(?:\s[^>]*)?>", " ", txt, flags=re.I)
    txt = re.sub(r"^#{1,6}\s+", "", txt, flags=re.M)
    txt = re.sub(r"[*_`]+", "", txt)
    lines: list[str] = []
    for line in txt.splitlines():
        cleaned = " ".join(line.split())
        if cleaned:
            lines.append(cleaned)
    return "\n".join(lines)


def fetch_opendataloader(dest_dir: Path, limit: int | None = None) -> list[dict[str, Any]]:
    repo_dir = dest_dir / "opendataloader-bench"
    if not repo_dir.exists():
        print(f"[*] Cloning opendataloader-bench into {repo_dir}...")
        subprocess.run(
            [
                "git",
                "clone",
                "--depth",
                "1",
                "https://github.com/opendataloader-project/opendataloader-bench.git",
                str(repo_dir),
            ],
            check=True,
        )

    pdfs = sorted(repo_dir.rglob("*.pdf"))
    gt_md_dir = repo_dir / "ground-truth" / "markdown"
    if gt_md_dir.is_dir():
        md_map = {p.stem: p for p in sorted(gt_md_dir.glob("*.md"))}
    else:
        md_map = {
            p.stem: p
            for p in sorted(repo_dir.rglob("*.md"))
            if "ground" in str(p).lower() or "gt" in str(p).lower() or "markdown" in str(p).lower()
        }
    if not md_map:
        # Fallback: match any .md sharing a stem with a PDF (excluding README)
        md_map = {p.stem: p for p in sorted(repo_dir.rglob("*.md")) if p.name.lower() != "readme.md"}

    entries: list[dict[str, Any]] = []
    for pdf in pdfs:
        gt_md_path = md_map.get(pdf.stem)
        if not gt_md_path:
            continue
        gt_md = gt_md_path.read_text(encoding="utf-8", errors="replace")
        plain = strip_markdown_to_plain(gt_md)
        chunks = [c.strip() for c in re.split(r"\n\s*\n", plain) if len(c.strip()) >= 20]
        doc_id = f"odl_{pdf.stem}"
        page_count = _pdf_page_count(pdf)
        gt_spec = {
            "doc_id": doc_id,
            "category": "public_opendataloader",
            "pages": page_count,
            "plain_text": plain,
            "ground_truth_markdown": gt_md,
            "ordered_chunks": chunks[:20],
            "headings": parse_markdown_headings(gt_md),
            "list_items": [],
            "bold_run_ins": [],
            "tables": parse_markdown_tables(gt_md) + parse_html_tables(gt_md),
            "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
            "headers_footers": [],
            "expected_figures": None,
            "edge_expectations": {},
        }
        gt_json = dest_dir / f"{doc_id}.ground_truth.json"
        gt_json.write_text(json.dumps(gt_spec, indent=2), encoding="utf-8")
        entries.append(
            {
                "doc_id": doc_id,
                "category": "public_opendataloader",
                "pdf": str(pdf.relative_to(dest_dir)),
                "ground_truth": gt_json.name,
                "pages": page_count,
            }
        )
        if limit is not None and len(entries) >= limit:
            break

    return entries


def fetch_olmocr(dest_dir: Path, limit: int | None = 25) -> list[dict[str, Any]]:
    from huggingface_hub import snapshot_download

    repo_dir = dest_dir / "olmOCR-bench"
    print(f"[*] Fetching allenai/olmOCR-bench subset into {repo_dir}...")
    snapshot_download(
        repo_id="allenai/olmOCR-bench",
        repo_type="dataset",
        local_dir=str(repo_dir),
        allow_patterns=["bench_data/*.jsonl", "bench_data/pdfs/**/*.pdf"],
    )

    entries: list[dict[str, Any]] = []
    pdfs_root = (repo_dir / "bench_data" / "pdfs").resolve()
    jsonl_files = sorted((repo_dir / "bench_data").glob("*.jsonl"))
    for jf in jsonl_files:
        cat = jf.stem
        for line in jf.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            rec = json.loads(line)
            pdf_rel = rec.get("pdf")
            if not pdf_rel or not isinstance(pdf_rel, str):
                continue
            pdf_path = (pdfs_root / pdf_rel).resolve()
            if not pdf_path.is_relative_to(pdfs_root):
                print(f"[!] Skipping unsafe PDF path outside bench_data/pdfs: {pdf_rel!r}")
                continue
            if not pdf_path.is_file():
                continue
            doc_id = f"olm_{cat}_{pdf_path.stem}"
            page_count = _pdf_page_count(pdf_path)
            # Collect expected text snippets from 'present' or 'order' tests if present
            text_hints: list[str] = []
            if "text" in rec and isinstance(rec["text"], str):
                text_hints.append(rec["text"])
            gt_spec = {
                "doc_id": doc_id,
                "category": f"public_olmocr_{cat}",
                "pages": page_count,
                "plain_text": "\n".join(text_hints),
                "ordered_chunks": [],
                "headings": [],
                "list_items": [],
                "bold_run_ins": [],
                "tables": [],
                "hyphen_tests": {"rejoin_expected": [], "preserve_hyphen": []},
                "headers_footers": [],
                "expected_figures": None,
                "edge_expectations": {"olmocr_record": rec},
            }
            gt_json = dest_dir / f"{doc_id}.ground_truth.json"
            gt_json.write_text(json.dumps(gt_spec, indent=2), encoding="utf-8")
            entries.append(
                {
                    "doc_id": doc_id,
                    "category": f"public_olmocr_{cat}",
                    "pdf": str(pdf_path.relative_to(dest_dir)),
                    "ground_truth": gt_json.name,
                    "pages": page_count,
                }
            )
            if limit is not None and len(entries) >= limit:
                return entries
    return entries


def main() -> None:
    parser = argparse.ArgumentParser(description="Fetch Tier B public benchmark corpus.")
    parser.add_argument(
        "--dataset",
        choices=["opendataloader", "olmocr", "all"],
        default="opendataloader",
        help="Public benchmark dataset to fetch.",
    )
    parser.add_argument("--limit", type=int, default=20, help="Max docs per dataset (0 = all).")
    args = parser.parse_args()

    TIER_B_DIR.mkdir(parents=True, exist_ok=True)
    limit = None if args.limit == 0 else args.limit

    docs: list[dict[str, Any]] = []
    if args.dataset in ("opendataloader", "all"):
        docs.extend(fetch_opendataloader(TIER_B_DIR, limit=limit))
    if args.dataset in ("olmocr", "all"):
        docs.extend(fetch_olmocr(TIER_B_DIR, limit=limit))

    manifest = {"tier": "tier_b", "documents": docs}
    (TIER_B_DIR / "manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    print(f"[*] Indexed {len(docs)} Tier B PDFs in {TIER_B_DIR / 'manifest.json'}")


if __name__ == "__main__":
    main()
