#!/usr/bin/env python3
"""Isolated subprocess benchmark runner for pdf4rag vs. Python PDF parsers."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any

import psutil

BENCH_DIR = Path(__file__).resolve().parent
ROOT_DIR = BENCH_DIR.parent
CLI_BIN = ROOT_DIR / "target" / "release" / "pdf4rag"
RUST_COMP_DIR = BENCH_DIR / "rust_competitors" / "target" / "release"
RUST_COMP_BINS = {
    "rust_pdf_oxide": RUST_COMP_DIR / "bench_pdf_oxide",
    "rust_pdf_inspector": RUST_COMP_DIR / "bench_pdf_inspector",
    "rust_pdf_extract": RUST_COMP_DIR / "bench_pdf_extract",
    "rust_lopdf": RUST_COMP_DIR / "bench_lopdf",
}
ADAPTERS_SCRIPT = BENCH_DIR / "adapters.py"
RESULTS_DIR = BENCH_DIR / "results"

# Import local modules from benchmark/
sys.path.insert(0, str(BENCH_DIR))
from adapters import ENGINES, EngineSpec  # noqa: E402
from report import generate_report  # noqa: E402
from scoring import (  # noqa: E402
    score_reading_order,
    score_structure,
    score_tables,
    score_text_fidelity,
    score_visuals_and_edges,
)


def _ru_maxrss_to_mb(val: int) -> float:
    # macOS reports ru_maxrss in bytes; Linux reports KiB.
    if sys.platform == "darwin":
        return val / (1024.0 * 1024.0)
    return val / 1024.0


def run_monitored_subprocess(
    cmd: list[str],
    timeout_secs: int,
    env: dict[str, str] | None = None,
) -> dict[str, Any]:
    """Run `cmd` in a fresh subprocess, measuring wall time, CPU time, and tree Peak RSS."""
    peak_rss_bytes = 0
    stop_evt = threading.Event()

    t0 = time.perf_counter()
    proc = subprocess.Popen(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
        text=True,
        start_new_session=(os.name == "posix"),
    )

    def _sample_rss() -> None:
        nonlocal peak_rss_bytes
        try:
            parent = psutil.Process(proc.pid)
        except psutil.Error:
            return
        while not stop_evt.is_set():
            try:
                total = parent.memory_info().rss
                for child in parent.children(recursive=True):
                    try:
                        total += child.memory_info().rss
                    except psutil.Error:
                        pass
                if total > peak_rss_bytes:
                    peak_rss_bytes = total
            except psutil.Error:
                break
            stop_evt.wait(0.005)

    sampler = threading.Thread(target=_sample_rss, daemon=True)
    sampler.start()

    timed_out = False
    ru_utime = 0.0
    ru_stime = 0.0
    ru_maxrss_mb = 0.0
    returncode = -1
    stdout_txt = ""
    stderr_txt = ""

    try:
        # Wait with timeout using polling so we can reap via wait4 for rusage
        deadline = t0 + timeout_secs
        while True:
            pid_done, status, rusage = os.wait4(proc.pid, os.WNOHANG)
            if pid_done == proc.pid:
                returncode = os.waitstatus_to_exitcode(status)
                ru_utime = float(rusage.ru_utime)
                ru_stime = float(rusage.ru_stime)
                ru_maxrss_mb = _ru_maxrss_to_mb(int(rusage.ru_maxrss))
                break
            if time.perf_counter() > deadline:
                timed_out = True
                if os.name == "posix":
                    try:
                        os.killpg(os.getpgid(proc.pid), 9)
                    except ProcessLookupError:
                        pass
                else:
                    proc.kill()
                _, status, rusage = os.wait4(proc.pid, 0)
                returncode = os.waitstatus_to_exitcode(status)
                break
            time.sleep(0.005)
    finally:
        stop_evt.set()
        sampler.join(timeout=1.0)
        if proc.stdout:
            stdout_txt = proc.stdout.read()
            proc.stdout.close()
        if proc.stderr:
            stderr_txt = proc.stderr.read()
            proc.stderr.close()

    wall_secs = time.perf_counter() - t0
    sampled_mb = peak_rss_bytes / (1024.0 * 1024.0)
    peak_rss_mb = max(sampled_mb, ru_maxrss_mb)

    return {
        "ok": (not timed_out) and (returncode == 0),
        "timed_out": timed_out,
        "returncode": returncode,
        "wall_secs": wall_secs,
        "cpu_secs": ru_utime + ru_stime,
        "peak_rss_mb": peak_rss_mb,
        "stdout": stdout_txt,
        "stderr": stderr_txt,
    }


def execute_single(
    spec: EngineSpec,
    pdf_path: Path,
    timeout_secs: int,
    python_exe: str,
) -> dict[str, Any]:
    """Execute one engine once on `pdf_path` in a temporary output workspace."""
    with tempfile.TemporaryDirectory(prefix=f"bench_{spec.name}_") as tmp:
        tmp_path = Path(tmp)
        out_dir = tmp_path / "out"
        out_dir.mkdir(parents=True, exist_ok=True)
        env = os.environ.copy()
        env["PDF_NO_LLM"] = "1"
        venv_root = str(Path(os.path.abspath(python_exe)).parent.parent)
        if not env.get("VIRTUAL_ENV") and Path(venv_root).is_dir():
            env["VIRTUAL_ENV"] = venv_root

        if spec.kind == "cli":
            cmd = [str(CLI_BIN), "-i", str(pdf_path), "--output-dir", str(out_dir), "--no-llm"]
            if spec.name == "pdf4rag_w1":
                cmd.extend(["-w", "1"])
            elif spec.name == "pdf4rag_w4":
                cmd.extend(["-w", "4"])
            elif spec.name == "pdf4rag_plain":
                cmd.extend(["-w", "4", "--plain"])
            elif spec.name == "pdf4rag_plain_w1":
                cmd.extend(["-w", "1", "--plain"])
            else:
                raise ValueError(f"Unknown CLI engine: {spec.name}")

            proc_res = run_monitored_subprocess(cmd, timeout_secs=timeout_secs, env=env)
            md_path = out_dir / f"{pdf_path.stem}.md"
            text = md_path.read_text(encoding="utf-8", errors="replace") if md_path.is_file() else ""
            assets_dir = out_dir / "extracted_assets"
            images_extracted = (
                len(list(assets_dir.glob("*.png"))) if (spec.supports_figures and assets_dir.is_dir()) else (0 if spec.supports_figures else None)
            )
            return {
                **proc_res,
                "parse_secs": proc_res["wall_secs"],
                "text": text,
                "explicit_tables": None,
                "images_extracted": images_extracted,
            }

        if spec.kind == "rust_cli":
            bin_path = RUST_COMP_BINS[spec.name]
            out_file = out_dir / f"{pdf_path.stem}.out"
            cmd = [str(bin_path), str(pdf_path), str(out_file)]
            proc_res = run_monitored_subprocess(cmd, timeout_secs=timeout_secs, env=env)
            text = out_file.read_text(encoding="utf-8", errors="replace") if out_file.is_file() else ""
            return {
                **proc_res,
                "parse_secs": proc_res["wall_secs"],
                "text": text,
                "explicit_tables": None,
                "images_extracted": None,
            }

        result_json = tmp_path / "result.json"
        cmd = [
            python_exe,
            str(ADAPTERS_SCRIPT),
            "--engine",
            spec.name,
            "--pdf",
            str(pdf_path),
            "--out-dir",
            str(out_dir),
            "--result-json",
            str(result_json),
        ]
        proc_res = run_monitored_subprocess(cmd, timeout_secs=timeout_secs, env=env)
        if proc_res["ok"] and result_json.is_file():
            payload = json.loads(result_json.read_text(encoding="utf-8"))
            return {
                **proc_res,
                "parse_secs": float(payload.get("parse_secs", proc_res["wall_secs"])),
                "text": payload.get("text", ""),
                "explicit_tables": payload.get("explicit_tables"),
                "images_extracted": payload.get("images_extracted"),
            }
        return {
            **proc_res,
            "parse_secs": proc_res["wall_secs"],
            "text": "",
            "explicit_tables": None,
            "images_extracted": None,
        }


def load_corpus(tiers: list[str], limit: int | None) -> list[dict[str, Any]]:
    docs: list[dict[str, Any]] = []
    for t in tiers:
        t_dir = BENCH_DIR / "datasets" / t
        manifest_path = t_dir / "manifest.json"
        if not manifest_path.is_file():
            print(f"[!] Missing {manifest_path}; skipping {t}")
            continue
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        for entry in manifest.get("documents", []):
            pdf_path = t_dir / entry["pdf"]
            gt_path = t_dir / entry["ground_truth"]
            if not pdf_path.is_file() or not gt_path.is_file():
                continue
            gt_spec = json.loads(gt_path.read_text(encoding="utf-8"))
            docs.append(
                {
                    "tier": t,
                    "doc_id": entry["doc_id"],
                    "category": entry["category"],
                    "pages": int(entry.get("pages", gt_spec.get("pages", 1))),
                    "pdf_path": pdf_path,
                    "pdf_bytes": pdf_path.stat().st_size,
                    "gt_spec": gt_spec,
                }
            )
            if limit is not None and len(docs) >= limit:
                return docs
    return docs


def benchmark(
    tiers: list[str],
    engine_names: list[str],
    runs: int,
    warmup: int,
    timeout_secs: int,
    limit: int | None,
    large_runs: int = 1,
    large_warmup: int = 0,
    large_timeout_secs: int = 600,
    doc_filter: str | None = None,
    merge_existing: bool = False,
    results_dir: Path | None = None,
) -> dict[str, Any]:
    if any(ENGINES[e].kind == "cli" for e in engine_names) and not CLI_BIN.is_file():
        raise FileNotFoundError(
            f"Missing native CLI binary at {CLI_BIN}. Run `cargo build --release --bin pdf4rag` first."
        )

    docs = load_corpus(tiers, limit=limit)
    if doc_filter:
        wanted = {d.strip() for d in doc_filter.split(",") if d.strip()}
        docs = [d for d in docs if d["doc_id"] in wanted]
    if not docs:
        raise RuntimeError("No benchmark documents found. Run generate_corpus.py / fetch_public_corpus.py first.")

    python_exe = sys.executable
    records: list[dict[str, Any]] = []
    total_jobs = len(docs) * len(engine_names)
    job_idx = 0

    for doc in docs:
        is_large = doc["pages"] >= 1000
        doc_runs = large_runs if is_large else runs
        doc_warmup = large_warmup if is_large else warmup
        doc_timeout = large_timeout_secs if is_large else timeout_secs

        for eng_name in engine_names:
            job_idx += 1
            spec = ENGINES[eng_name]
            print(f"[{job_idx}/{total_jobs}] {eng_name:<18} | {doc['doc_id']} ({doc['pages']}p)", flush=True)

            # Warmup run(s)
            for _ in range(doc_warmup):
                _ = execute_single(spec, doc["pdf_path"], doc_timeout, python_exe)

            wall_samples: list[float] = []
            parse_samples: list[float] = []
            cpu_samples: list[float] = []
            rss_samples: list[float] = []
            hashes: set[str] = set()
            last_res: dict[str, Any] | None = None
            all_ok = True

            for _ in range(doc_runs):
                res = execute_single(spec, doc["pdf_path"], doc_timeout, python_exe)
                last_res = res
                if not res["ok"]:
                    all_ok = False
                wall_samples.append(res["wall_secs"])
                parse_samples.append(res["parse_secs"])
                cpu_samples.append(res["cpu_secs"])
                rss_samples.append(res["peak_rss_mb"])
                hashes.add(hashlib.sha256(res["text"].encode("utf-8", errors="replace")).hexdigest())

            assert last_res is not None
            pred_text = last_res["text"]
            gt_spec = doc["gt_spec"]

            # Score D3-D7
            d3 = score_text_fidelity(pred_text, gt_spec, is_markdown=spec.is_markdown)
            d4 = score_reading_order(pred_text, gt_spec, is_markdown=spec.is_markdown)
            d5 = score_tables(
                pred_text,
                last_res["explicit_tables"],
                gt_spec,
                supports_tables=spec.supports_tables,
            )
            d6 = score_structure(pred_text, gt_spec, supports_markdown=spec.supports_structure)
            d7 = score_visuals_and_edges(
                pred_text,
                last_res["images_extracted"],
                gt_spec,
                is_markdown=spec.is_markdown,
            )

            med_wall = statistics.median(wall_samples)
            med_parse = statistics.median(parse_samples)
            p95_wall = sorted(wall_samples)[min(len(wall_samples) - 1, int(0.95 * (len(wall_samples) - 1)))]
            pages = doc["pages"]
            mb = doc["pdf_bytes"] / (1024.0 * 1024.0)

            records.append(
                {
                    "tier": doc["tier"],
                    "doc_id": doc["doc_id"],
                    "category": doc["category"],
                    "pages": pages,
                    "pdf_mb": round(mb, 4),
                    "engine": eng_name,
                    "engine_label": spec.label,
                    "ok": all_ok,
                    "timed_out": bool(last_res.get("timed_out", False)),
                    "deterministic": ((len(hashes) == 1) if doc_runs >= 2 else None) if all_ok else False,
                    "error": None if all_ok else (last_res["stderr"][:400] or f"exit {last_res['returncode']}"),
                    # D1: Speed & Throughput
                    "wall_median_s": round(med_wall, 4),
                    "wall_min_s": round(min(wall_samples), 4),
                    "wall_p95_s": round(p95_wall, 4),
                    "parse_median_s": round(med_parse, 4),
                    "pages_per_s_wall": round(pages / med_wall, 2) if med_wall > 0 else 0.0,
                    "pages_per_s_parse": round(pages / med_parse, 2) if med_parse > 0 else 0.0,
                    "mb_per_s_wall": round(mb / med_wall, 3) if med_wall > 0 else 0.0,
                    # D2: Resources
                    "cpu_median_s": round(statistics.median(cpu_samples), 4),
                    "peak_rss_mb": round(max(rss_samples), 2),
                    # D3: Text Fidelity
                    **d3,
                    # D4: Reading Order
                    **d4,
                    # D5: Tables
                    **d5,
                    # D6: Structure
                    **d6,
                    # D7: Visuals & Edges
                    **d7,
                    "output_chars": len(pred_text),
                }
            )

    out_dir = results_dir or RESULTS_DIR
    raw_path = out_dir / "raw_metrics.json"
    merged_engines = list(engine_names)
    if merge_existing and raw_path.is_file():
        existing = json.loads(raw_path.read_text(encoding="utf-8"))
        replaced_keys = {(r["engine"], r["doc_id"]) for r in records}
        merged = [r for r in existing.get("records", []) if (r["engine"], r["doc_id"]) not in replaced_keys]
        merged.extend(records)
        # Preserve canonical engine order across existing + newly run engines
        present = {r["engine"] for r in merged}
        merged_engines = [e for e in ENGINES.keys() if e in present]
        # Keep deterministic doc_id -> engine order
        doc_rank = {d["doc_id"]: i for i, d in enumerate(load_corpus(tiers, limit=None))}
        eng_rank = {e: i for i, e in enumerate(merged_engines)}
        merged.sort(key=lambda r: (doc_rank.get(r["doc_id"], 9999), eng_rank.get(r["engine"], 9999)))
        records = merged

    payload = {
        "meta": {
            "platform": sys.platform,
            "python": sys.version.split()[0],
            "cpu_count": os.cpu_count(),
            "tiers": tiers,
            "engines": merged_engines,
            "runs": runs,
            "warmup": warmup,
            "large_runs": large_runs,
            "large_warmup": large_warmup,
        },
        "records": records,
    }
    out_dir.mkdir(parents=True, exist_ok=True)
    generate_report(payload, out_dir)
    return payload


def main() -> None:
    parser = argparse.ArgumentParser(description="Run 7-dimension PDF parser benchmark.")
    parser.add_argument(
        "--tier",
        choices=["a", "b", "domains", "all"],
        default="a",
        help="Which corpus tier to benchmark.",
    )
    parser.add_argument(
        "--engines",
        default=",".join(ENGINES.keys()),
        help="Comma-separated engine names.",
    )
    parser.add_argument("--runs", type=int, default=3, help="Measured runs per (engine, doc).")
    parser.add_argument("--warmup", type=int, default=1, help="Warmup runs per (engine, doc).")
    parser.add_argument("--timeout", type=int, default=120, help="Per-run timeout in seconds.")
    parser.add_argument("--large-runs", type=int, default=1, help="Measured runs for >=1000p docs.")
    parser.add_argument("--large-warmup", type=int, default=0, help="Warmup runs for >=1000p docs.")
    parser.add_argument("--large-timeout", type=int, default=600, help="Timeout in seconds for >=1000p docs.")
    parser.add_argument("--doc-filter", default="", help="Optional comma-separated doc_ids to run.")
    parser.add_argument("--merge-existing", action="store_true", help="Merge results into existing raw_metrics.json.")
    parser.add_argument("--limit", type=int, default=0, help="Max docs to run (0 = all).")
    parser.add_argument("--results-dir", default=str(RESULTS_DIR), help="Directory for output reports.")
    args = parser.parse_args()

    if args.tier == "all":
        tiers = ["tier_a", "tier_b", "tier_domains"]
    else:
        tiers = [f"tier_{args.tier}"]
    out_dir = Path(args.results_dir)
    engine_names = [e.strip() for e in args.engines.split(",") if e.strip()]
    for e in engine_names:
        if e not in ENGINES:
            raise SystemExit(f"Unknown engine '{e}'. Valid: {', '.join(ENGINES.keys())}")

    benchmark(
        tiers=tiers,
        engine_names=engine_names,
        runs=args.runs,
        warmup=args.warmup,
        timeout_secs=args.timeout,
        limit=(None if args.limit == 0 else args.limit),
        large_runs=args.large_runs,
        large_warmup=args.large_warmup,
        large_timeout_secs=args.large_timeout,
        doc_filter=(args.doc_filter or None),
        merge_existing=args.merge_existing,
        results_dir=out_dir,
    )
    print(f"[*] Benchmark complete. Results written to {out_dir}")


if __name__ == "__main__":
    main()
