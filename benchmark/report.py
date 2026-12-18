"""Report generator (Markdown summary, JSON, CSV) for 7-dimension benchmark."""

from __future__ import annotations

import csv
import json
from collections import defaultdict
from pathlib import Path
from typing import Any

try:
    from .html_report import generate_html_report
except ImportError:
    from html_report import generate_html_report


def _avg(vals: list[float | None]) -> float | None:
    clean = [v for v in vals if v is not None]
    if not clean:
        return None
    return sum(clean) / len(clean)


def _fmt(val: float | None, suffix: str = "", digits: int = 1) -> str:
    if val is None:
        return "N/A"
    return f"{val:.{digits}f}{suffix}"


def _fmt_bool_rate(vals: list[bool | None]) -> str:
    clean = [v for v in vals if v is not None]
    if not clean:
        return "N/A"
    pct = (sum(1 for v in clean if v) / len(clean)) * 100.0
    return f"{pct:.0f}%"


def generate_report(payload: dict[str, Any], out_dir: Path) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    records: list[dict[str, Any]] = payload["records"]
    meta = payload["meta"]

    # 1. Write raw JSON
    (out_dir / "raw_metrics.json").write_text(json.dumps(payload, indent=2), encoding="utf-8")

    # 2. Write raw CSV
    if records:
        fieldnames = list(records[0].keys())
        with (out_dir / "raw_metrics.csv").open("w", newline="", encoding="utf-8") as f:
            writer = csv.DictWriter(f, fieldnames=fieldnames)
            writer.writeheader()
            writer.writerows(records)

    # Group records by engine
    by_engine: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for r in records:
        by_engine[r["engine"]].append(r)

    engine_order = [e for e in meta["engines"] if e in by_engine]

    lines: list[str] = []
    lines.append("# PDF Parser Benchmark: `guttersnipe` vs. Open-Source Python Packages\n")
    lines.append("## Environment & Methodology\n")
    lines.append(f"- **Platform**: `{meta['platform']}` | **CPUs**: `{meta['cpu_count']}` | **Python**: `{meta['python']}`")
    lines.append(f"- **Tiers**: `{', '.join(meta['tiers'])}` | **Runs**: `{meta['runs']}` measured (+ `{meta['warmup']}` warmup) per (engine, doc)")
    lines.append("- **Mode**: All `guttersnipe` runs use `--no-llm` (fully local, deterministic). Each `(engine, doc)` runs in an isolated subprocess.\n")

    # --- Overall 7-Dimension Scorecard ---
    lines.append("## 1. Overall 7-Dimension Scorecard\n")
    lines.append(
        "| Engine | Pages/s (Wall) | Pages/s (In-Proc) | Peak RSS (MB) | Text Sim | NID Order | Chunk Order | Table TEDS | Heading MHS | List F1 | Fig Acc | Crash-Free |"
    )
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")

    for eng in engine_order:
        rows = by_engine[eng]
        label = rows[0]["engine_label"]
        total_pages = sum(r["pages"] for r in rows if r["ok"])
        total_wall = sum(r["wall_median_s"] for r in rows if r["ok"])
        total_parse = sum(r["parse_median_s"] for r in rows if r["ok"])
        pps_wall = (total_pages / total_wall) if total_wall > 0 else 0.0
        pps_parse = (total_pages / total_parse) if total_parse > 0 else 0.0
        peak_rss = max((r["peak_rss_mb"] for r in rows), default=0.0)

        ruled_rows = [r for r in rows if r["category"] == "tables"] or [r for r in rows if r["teds"] is not None]
        non_stress = [r for r in rows if r["category"] not in ("throughput_stress", "large_scale_stress")]
        text_sim = _avg([r["char_sim"] for r in non_stress])
        nid = _avg([r["nid"] for r in non_stress])
        chunk_rows = [r for r in rows if r["category"] in ("reading_order", "structure")] or [r for r in rows if r["chunk_order"] is not None]
        chunk_ord = _avg([r["chunk_order"] for r in chunk_rows])
        teds_ruled = _avg([r["teds"] for r in ruled_rows])
        mhs = _avg([r["mhs"] for r in non_stress])
        list_f1 = _avg([r["list_f1"] for r in rows if r["category"] != "large_scale_stress"])
        fig_rows = [r for r in rows if r["category"] == "visual_assets"] or [r for r in rows if r["figure_count_acc"] is not None]
        fig_acc = _avg([r["figure_count_acc"] for r in fig_rows])
        ok_rate = (sum(1 for r in rows if r["ok"]) / len(rows) * 100.0) if rows else 0.0

        lines.append(
            f"| {label} | {pps_wall:.1f} | {pps_parse:.1f} | {peak_rss:.1f} | "
            f"{_fmt(text_sim, '%')} | {_fmt(nid, '%')} | {_fmt(chunk_ord, '%')} | "
            f"{_fmt(teds_ruled, '%')} | {_fmt(mhs, '%')} | {_fmt(list_f1, '%')} | "
            f"{_fmt(fig_acc, '%')} | {ok_rate:.0f}% |"
        )
    lines.append("")

    # --- D1 & D2: Speed, Scaling & Memory ---
    lines.append("## 2. D1 & D2: Speed, Scaling & Memory Footprint\n")
    lines.append("| Engine | Short Docs Mean Wall (s) | 100p Stress Wall (s) | 100p Pages/s | 100p Peak RSS (MB) | 10k Stress Wall (s) | 10k Pages/s | 10k Peak RSS (MB) |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|")
    for eng in engine_order:
        rows = by_engine[eng]
        label = rows[0]["engine_label"]
        short_walls = [r["wall_median_s"] for r in rows if r["category"] not in ("throughput_stress", "large_scale_stress")]
        stress100 = [r for r in rows if r["doc_id"] == "10_stress_100pages"]
        stress10k = [r for r in rows if r["doc_id"] == "11_stress_10000pages"]
        short_med = _avg(short_walls)
        s100_cols = (
            f"{stress100[0]['wall_median_s']:.3f} | {stress100[0]['pages_per_s_wall']:.1f} | {stress100[0]['peak_rss_mb']:.1f}"
            if stress100 and stress100[0]["ok"]
            else "N/A | N/A | N/A"
        )
        s10k_cols = (
            f"{stress10k[0]['wall_median_s']:.3f} | {stress10k[0]['pages_per_s_wall']:.1f} | {stress10k[0]['peak_rss_mb']:.1f}"
            if stress10k and stress10k[0]["ok"]
            else ("TIMEOUT/FAIL | 0.0 | N/A" if stress10k else "N/A | N/A | N/A")
        )
        lines.append(f"| {label} | {_fmt(short_med, '', 3)} | {s100_cols} | {s10k_cols} |")
    lines.append("")

    # --- 10,000-Page Speed & Accuracy ---
    has_10k = any(r["doc_id"] == "11_stress_10000pages" for r in records)
    if has_10k:
        lines.append("## 2b. Large-Scale 10,000-Page Benchmark (`11_stress_10000pages` — Speed & Accuracy)\n")
        lines.append("| Engine | Status | Wall (s) | In-Proc (s) | Pages/s (Wall) | CPU (s) | Peak RSS (MB) | Char Sim | Token F1 | WER | NID Order | Chunk Order | Table TEDS | Heading MHS |")
        lines.append("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
        for eng in engine_order:
            rows = [r for r in by_engine[eng] if r["doc_id"] == "11_stress_10000pages"]
            if not rows:
                continue
            r = rows[0]
            is_timeout = bool(r.get("timed_out")) or ("exit -9" in (r["error"] or ""))
            status = "OK" if r["ok"] else ("TIMEOUT" if is_timeout else "FAIL")
            lines.append(
                f"| {r['engine_label']} | {status} | {r['wall_median_s']:.3f} | {r['parse_median_s']:.3f} | "
                f"{r['pages_per_s_wall']:.1f} | {r['cpu_median_s']:.3f} | {r['peak_rss_mb']:.1f} | "
                f"{_fmt(r['char_sim'], '%')} | {_fmt(r['token_f1'], '%')} | {_fmt(r['wer'], '%')} | "
                f"{_fmt(r['nid'], '%')} | {_fmt(r['chunk_order'], '%')} | {_fmt(r['teds'], '%')} | {_fmt(r['mhs'], '%')} |"
            )
        lines.append("")

    # --- D3 & D4: Text Fidelity & Reading Order ---
    lines.append("## 3. D3 & D4: Text Fidelity, Hyphenation & Multi-Column Reading Order\n")
    lines.append("| Engine | Char Sim (All) | Token F1 | WER (Lower=Better) | Hyphen/Spacing Acc | 2-Col NID | 2-Col Chunk Order | 3-Col NID | 3-Col Chunk Order |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
    for eng in engine_order:
        rows = by_engine[eng]
        label = rows[0]["engine_label"]
        non_stress = [r for r in rows if r["category"] not in ("throughput_stress", "large_scale_stress")]
        two_col = [r for r in rows if r["doc_id"] == "02_two_column_academic"]
        three_col = [r for r in rows if r["doc_id"] == "03_three_column_newsletter"]
        lines.append(
            f"| {label} | {_fmt(_avg([r['char_sim'] for r in non_stress]), '%')} | "
            f"{_fmt(_avg([r['token_f1'] for r in non_stress]), '%')} | "
            f"{_fmt(_avg([r['wer'] for r in non_stress]), '%')} | "
            f"{_fmt(_avg([r['hyphen_acc'] for r in rows]), '%')} | "
            f"{_fmt(_avg([r['nid'] for r in two_col]), '%')} | "
            f"{_fmt(_avg([r['chunk_order'] for r in two_col]), '%')} | "
            f"{_fmt(_avg([r['nid'] for r in three_col]), '%')} | "
            f"{_fmt(_avg([r['chunk_order'] for r in three_col]), '%')} |"
        )
    lines.append("")

    # --- D5: Table Quality (Ruled vs Borderless) ---
    lines.append("## 4. D5: Table Extraction (Ruled vs. Borderless)\n")
    lines.append("| Engine | Ruled TEDS | Ruled Cell F1 | Ruled Recall | Borderless TEDS | Borderless Cell F1 |")
    lines.append("|---|---:|---:|---:|---:|---:|")
    for eng in engine_order:
        rows = by_engine[eng]
        label = rows[0]["engine_label"]
        ruled = [r for r in rows if r["category"] == "tables"]
        borderless = [r for r in rows if r["category"] == "tables_borderless"]
        lines.append(
            f"| {label} | {_fmt(_avg([r['teds'] for r in ruled]), '%')} | "
            f"{_fmt(_avg([r['cell_f1'] for r in ruled]), '%')} | "
            f"{_fmt(_avg([r['table_recall'] for r in ruled]), '%')} | "
            f"{_fmt(_avg([r['teds'] for r in borderless]), '%')} | "
            f"{_fmt(_avg([r['cell_f1'] for r in borderless]), '%')} |"
        )
    lines.append("")

    # --- D6 & D7: Structure, Visuals & Edge Cases ---
    lines.append("## 5. D6 & D7: Structure, Visual Assets & Edge-Case Robustness\n")
    lines.append("| Engine | Heading MHS | List F1 | Bold Run-In | Fig Acc (Visuals) | Vector Callout Veto | Rotated Page | Deterministic |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|")
    for eng in engine_order:
        rows = by_engine[eng]
        label = rows[0]["engine_label"]
        non_stress = [r for r in rows if r["category"] not in ("throughput_stress", "large_scale_stress")]
        lines.append(
            f"| {label} | {_fmt(_avg([r['mhs'] for r in non_stress]), '%')} | "
            f"{_fmt(_avg([r['list_f1'] for r in rows if r['category'] != 'large_scale_stress']), '%')} | "
            f"{_fmt(_avg([r['bold_runin_recall'] for r in rows]), '%')} | "
            f"{_fmt(_avg([r['figure_count_acc'] for r in rows if r['category'] == 'visual_assets']), '%')} | "
            f"{_fmt_bool_rate([r['callout_preserved'] for r in rows])} | "
            f"{_fmt_bool_rate([r['rotated_ok'] for r in rows])} | "
            f"{_fmt_bool_rate([r['deterministic'] for r in rows])} |"
        )
    lines.append("")

    # --- 45-degree Rotated Text Sweep ---
    has_rot45 = any(r["doc_id"] == "12_rotated_45deg" for r in records)
    if has_rot45:
        lines.append("## 5b. 45°-Increment Rotated Text Accuracy (`12_rotated_45deg`: 0°..315°)\n")
        lines.append("| Engine | Wall (s) | Char Sim | Token F1 | WER (Lower=Better) | NID Order | Chunk Order | Heading MHS |")
        lines.append("|---|---:|---:|---:|---:|---:|---:|---:|")
        for eng in engine_order:
            rot_rows = [r for r in by_engine[eng] if r["doc_id"] == "12_rotated_45deg"]
            if not rot_rows:
                continue
            r = rot_rows[0]
            lines.append(
                f"| {r['engine_label']} | {r['wall_median_s']:.3f} | "
                f"{_fmt(r['char_sim'], '%')} | {_fmt(r['token_f1'], '%')} | {_fmt(r['wer'], '%')} | "
                f"{_fmt(r['nid'], '%')} | {_fmt(r['chunk_order'], '%')} | {_fmt(r['mhs'], '%')} |"
            )
        lines.append("")

    # --- Domain Breakdown (Research, Financial, Medical, Retail) ---
    domain_cats = sorted({r["category"] for r in records if str(r.get("category", "")).startswith("domain_")})
    if domain_cats:
        lines.append("## 6. Domain Breakdown (`tier_domains`)\n")
        for cat in domain_cats:
            lines.append(f"### `{cat}`\n")
            lines.append("| Engine | Wall (s) | Peak RSS (MB) | Char Sim | Token F1 | WER | NID Order | Chunk Order | Table TEDS | Cell F1 | Heading MHS | List F1 | Hyphen Acc |")
            lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
            for eng in engine_order:
                crows = [r for r in by_engine[eng] if r["category"] == cat]
                if not crows:
                    continue
                label = crows[0]["engine_label"]
                lines.append(
                    f"| {label} | {_fmt(_avg([r['wall_median_s'] for r in crows]), '', 3)} | "
                    f"{max(r['peak_rss_mb'] for r in crows):.1f} | "
                    f"{_fmt(_avg([r['char_sim'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['token_f1'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['wer'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['nid'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['chunk_order'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['teds'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['cell_f1'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['mhs'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['list_f1'] for r in crows]), '%')} | "
                    f"{_fmt(_avg([r['hyphen_acc'] for r in crows]), '%')} |"
                )
            lines.append("")

    # --- Errors if any ---
    failures = [r for r in records if not r["ok"]]
    if failures:
        lines.append("## Failures & Timeouts\n")
        for f_rec in failures:
            lines.append(f"- `{f_rec['engine']}` on `{f_rec['doc_id']}`: `{f_rec['error']}`")
        lines.append("")

    (out_dir / "summary.md").write_text("\n".join(lines), encoding="utf-8")
    generate_html_report(payload, out_dir)


if __name__ == "__main__":
    default_dir = Path(__file__).resolve().parent / "results"
    raw_path = default_dir / "raw_metrics.json"
    if not raw_path.is_file():
        raise SystemExit(f"Missing {raw_path}; run benchmark/runner.py first.")
    generate_report(json.loads(raw_path.read_text(encoding="utf-8")), default_dir)
    print(f"[*] Reports regenerated in {default_dir}")
