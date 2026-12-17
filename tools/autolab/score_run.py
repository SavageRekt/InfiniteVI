#!/usr/bin/env python3
"""Benchmark Scorer for Infinite Autolab.

Combines MangoHud CSV frametimes, `infinite-ipc` binary telemetry (`telemetry.bin`),
`qa_report.json`, and `exit_status.json` into a single deterministic `score.json`
for pass/fail gating and automated regression comparison.
"""

import argparse
import csv
import json
import struct
from pathlib import Path


def parse_mangohud_csv(run_dir: Path) -> dict | None:
    csvs = sorted(run_dir.glob("*.csv"))
    if not csvs:
        return None
    frametimes_ms = []
    vram_mb = []
    with csvs[-1].open("r", encoding="utf-8", errors="replace") as fp:
        lines = [ln for ln in fp if ln.strip() and not ln.startswith("os,")]
    if len(lines) < 2:
        return None
    # Skip MangoHud system-info header pair if present
    start = 0
    for idx, ln in enumerate(lines):
        low = ln.lower()
        if "fps" in low and "frametime" in low:
            start = idx
            break
    reader = csv.DictReader(lines[start:])
    for row in reader:
        try:
            ft = float(row.get("frametime") or row.get("frame_time") or 0.0)
            if ft > 0.1:
                frametimes_ms.append(ft)
            vr = float(row.get("vram") or 0.0)
            if vr > 0:
                vram_mb.append(vr)
        except ValueError:
            continue
    if not frametimes_ms:
        return None
    frametimes_ms.sort()
    n = len(frametimes_ms)
    avg_ms = sum(frametimes_ms) / n
    p1_ms = frametimes_ms[min(n - 1, int(n * 0.99))]
    p01_ms = frametimes_ms[min(n - 1, int(n * 0.999))]
    max_ms = frametimes_ms[-1]
    return {
        "source": "mangohud_csv",
        "samples": n,
        "avg_fps": round(1000.0 / avg_ms, 2),
        "p1_low_fps": round(1000.0 / p1_ms, 2),
        "p01_low_fps": round(1000.0 / p01_ms, 2),
        "max_hitch_ms": round(max_ms, 2),
        "vram_peak_mb": round(max(vram_mb), 1) if vram_mb else 0.0,
    }


def parse_infinite_ipc(run_dir: Path) -> dict | None:
    telem = run_dir / "ipc" / "telemetry.bin"
    if not telem.is_file():
        return None
    raw = telem.read_bytes()
    if len(raw) < 120 or raw[:8] != b"INFTELEM":
        return None
    version, declared = struct.unpack_from("<II", raw, 8)
    if version != 1 or declared != len(raw):
        return None
    seq, _ts, _frame = struct.unpack_from("<QQQ", raw, 16)
    seq_tail, = struct.unpack_from("<Q", raw, len(raw) - 8)
    if seq != seq_tail:
        return None
    fps, frame_ms, p99_ms, p999_ms, max_ms = struct.unpack_from("<5f", raw, 40)
    vram_used, vram_budget = struct.unpack_from("<II", raw, 80)
    return {
        "source": "infinite_ipc",
        "samples": 120,
        "avg_fps": round(fps, 2),
        "p1_low_fps": round(1000.0 / max(p99_ms, 0.1), 2) if p99_ms > 0 else round(fps, 2),
        "p01_low_fps": round(1000.0 / max(p999_ms, 0.1), 2) if p999_ms > 0 else round(fps, 2),
        "max_hitch_ms": round(max_ms, 2),
        "vram_peak_mb": float(vram_used),
        "vram_budget_mb": float(vram_budget),
    }


def parse_inworld_samples(run_dir: Path) -> dict | None:
    p = run_dir / "inworld_samples.json"
    if not p.is_file():
        return None
    data = json.loads(p.read_text(encoding="utf-8"))
    snaps = data.get("snapshots") or []
    raw_us = [u for u in (data.get("raw_frame_us") or []) if u > 0]
    if not snaps:
        return None
    if raw_us:
        raw_us.sort()
        n = len(raw_us)
        avg_ms = (sum(raw_us) / n) / 1000.0
        p1_ms = raw_us[min(n - 1, int(n * 0.99))] / 1000.0
        p01_ms = raw_us[min(n - 1, int(n * 0.999))] / 1000.0
        max_ms = raw_us[-1] / 1000.0
        samples = n
    else:
        avg_ms = sum(s["frame_ms"] for s in snaps) / len(snaps)
        p1_ms = max(s["p99_ms"] for s in snaps)
        p01_ms = max(s["p999_ms"] for s in snaps)
        max_ms = max(s["max_ms"] for s in snaps)
        samples = len(snaps)
    return {
        "source": "inworld_ipc",
        "in_world_reached": bool(data.get("in_world_reached")),
        "peak_draws_per_frame": int(data.get("peak_draws_per_frame", 0)),
        "samples": samples,
        "avg_fps": round(1000.0 / max(avg_ms, 0.1), 2),
        "p1_low_fps": round(1000.0 / max(p1_ms, 0.1), 2),
        "p01_low_fps": round(1000.0 / max(p01_ms, 0.1), 2),
        "max_hitch_ms": round(max_ms, 2),
        "vram_peak_mb": float(max(s["vram_used_mb"] for s in snaps)),
        "gpu_busy_avg_pct": round(sum(s["gpu_busy_pct"] for s in snaps) / len(snaps), 1),
        "blas_compacted_mb": int(max(s["blas_compacted_mb"] for s in snaps)),
        "barriers_coalesced_avg": round(sum(s["barriers_coalesced"] for s in snaps) / len(snaps), 1),
    }


def score_run(run_dir: Path) -> dict:
    perf = parse_inworld_samples(run_dir) or parse_mangohud_csv(run_dir) or parse_infinite_ipc(run_dir) or {
        "source": "none",
        "samples": 0,
        "avg_fps": 0.0,
        "p1_low_fps": 0.0,
        "p01_low_fps": 0.0,
        "max_hitch_ms": 0.0,
        "vram_peak_mb": 0.0,
    }
    exit_info = {}
    exit_path = run_dir / "exit_status.json"
    if exit_path.is_file():
        exit_info = json.loads(exit_path.read_text(encoding="utf-8"))
    qa_info = {"anomaly_count": 0, "pass": True}
    qa_path = run_dir / "qa_report.json"
    if qa_path.is_file():
        qa_info = json.loads(qa_path.read_text(encoding="utf-8"))

    crash_or_hang = bool(exit_info.get("crashed") or exit_info.get("timed_out"))
    anomalies = int(qa_info.get("anomaly_count", 0))
    # Weighted objective: 60% 1% low FPS + 30% Avg FPS + 10% 0.1% low FPS - hitch penalty
    hitch_penalty = max(0.0, (perf["max_hitch_ms"] - 40.0) * 0.2)
    composite = round(
        0.60 * perf["p1_low_fps"] + 0.30 * perf["avg_fps"] + 0.10 * perf["p01_low_fps"] - hitch_penalty,
        2,
    )
    passed = (not crash_or_hang) and (anomalies == 0) and (perf["samples"] > 0)

    result = {
        "run_dir": str(run_dir),
        "source": perf["source"],
        "in_world_reached": perf.get("in_world_reached", False),
        "peak_draws_per_frame": perf.get("peak_draws_per_frame", 0),
        "samples": perf.get("samples", 0),
        "avg_fps": perf["avg_fps"],
        "p1_low_fps": perf["p1_low_fps"],
        "p01_low_fps": perf["p01_low_fps"],
        "max_hitch_ms": perf["max_hitch_ms"],
        "vram_peak_mb": perf["vram_peak_mb"],
        "gpu_busy_avg_pct": perf.get("gpu_busy_avg_pct", 0.0),
        "blas_compacted_mb": perf.get("blas_compacted_mb", 0),
        "barriers_coalesced_avg": perf.get("barriers_coalesced_avg", 0.0),
        "crash_or_hang": crash_or_hang,
        "visual_anomalies": anomalies,
        "composite_score": composite,
        "pass": passed,
    }
    (run_dir / "score.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description="Infinite Autolab benchmark scorer")
    parser.add_argument("--run-dir", type=Path, required=True)
    args = parser.parse_args()
    res = score_run(args.run_dir)
    print(json.dumps(res, indent=2))
    return 0 if res["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
