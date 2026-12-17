#!/usr/bin/env python3
"""Automated Visual Anomaly Detector for Infinite Autolab.

Inspects captured PNG frames (using pure Pillow, zero numpy/OpenCV needed) for:
- Black / blank frames
- Frozen consecutive frames
- Magenta / pink reflection corruption spikes
- Blown-out luminance / bloom clipping
- PSNR & structural similarity (block SSIM) drift against optional golden frames

Maps flagged frames to active shader hashes and hitch reports from `infinite-ipc`.
"""

import argparse
import json
import math
import re
import struct
from pathlib import Path
from PIL import Image


def read_active_shaders(ipc_dir: Path) -> list[str]:
    telem = ipc_dir / "telemetry.bin"
    if not telem.is_file():
        return []
    raw = telem.read_bytes()
    if len(raw) < 16 or raw[:8] != b"INFTELEM":
        return []
    # Active shader hashes sit right before the final 8-byte sequence trailer (8 * 8 = 64 bytes).
    hashes = struct.unpack_from("<8Q", raw, len(raw) - 72)
    return [f"{h:016x}" for h in hashes if h != 0]


def downscale_rgb(path: Path, size=(160, 90)) -> list[tuple[int, int, int]]:
    with Image.open(path) as img:
        small = img.convert("RGB").resize(size, Image.Resampling.BILINEAR)
        getter = getattr(small, "get_flattened_data", small.getdata)
        return list(getter())


def compare_rgb(ref_px: list[tuple[int, int, int]], cand_px: list[tuple[int, int, int]]) -> tuple[float, float]:
    n = len(ref_px)
    if n == 0 or n != len(cand_px):
        return 0.0, 0.0
    sq_err = 0.0
    mean_r = mean_c = 0.0
    lums_r = []
    lums_c = []
    for (r0, g0, b0), (r1, g1, b1) in zip(ref_px, cand_px):
        dr = r0 - r1
        dg = g0 - g1
        db = b0 - b1
        sq_err += dr * dr + dg * dg + db * db
        lr = 0.299 * r0 + 0.587 * g0 + 0.114 * b0
        lc = 0.299 * r1 + 0.587 * g1 + 0.114 * b1
        lums_r.append(lr)
        lums_c.append(lc)
        mean_r += lr
        mean_c += lc

    mse = sq_err / (n * 3.0)
    psnr = 99.0 if mse <= 1e-9 else 10.0 * math.log10((255.0 * 255.0) / mse)

    mean_r /= n
    mean_c /= n
    var_r = sum((x - mean_r) ** 2 for x in lums_r) / n
    var_c = sum((x - mean_c) ** 2 for x in lums_c) / n
    cov = sum((x - mean_r) * (y - mean_c) for x, y in zip(lums_r, lums_c)) / n
    c1 = (0.01 * 255.0) ** 2
    c2 = (0.03 * 255.0) ** 2
    ssim = ((2 * mean_r * mean_c + c1) * (2 * cov + c2)) / ((mean_r**2 + mean_c**2 + c1) * (var_r + var_c + c2))
    return round(psnr, 2), round(ssim, 4)


def frame_number(path: Path) -> int:
    m = re.search(r"frame-(\d+)\.png$", path.name)
    return int(m.group(1)) if m else 999999


def checkerboard_speckle_score(path: Path) -> float:
    """Measures 2x2 high-frequency checkerboard/dither speckle across the central street/vehicle ROI."""
    with Image.open(path) as img:
        w, h = img.size
        # Central 60% ROI where player vehicle, wheels, traffic, and road sit
        x0, y0, x1, y1 = int(w * 0.2), int(h * 0.35), int(w * 0.8), int(h * 0.90)
        roi = img.convert("L").crop((x0, y0, x1, y1))
        # Stride by 4px for speed while preserving exact 1-pixel neighbor checkerboard contrast
        rw, rh = roi.size
        px = roi.load()
        cb_hits = 0
        samples = 0
        for y in range(2, rh - 2, 4):
            for x in range(2, rw - 2, 4):
                c = px[x, y]
                # 2x2 alternating checkerboard kernel: (c + diag) - (right + down)
                diag = px[x + 1, y + 1]
                r = px[x + 1, y]
                d = px[x, y + 1]
                cb = abs((c + diag) - (r + d))
                samples += 1
                if cb >= 28:
                    cb_hits += 1
        return round((cb_hits / max(samples, 1)) * 100.0, 3)


def analyze_run(run_dir: Path, golden_dir: Path | None) -> dict:
    frames_dir = run_dir / "frames"
    ipc_dir = run_dir / "ipc"
    all_pngs = sorted(frames_dir.glob("*.png"), key=frame_number) if frames_dir.is_dir() else []
    # Skip boot/logo frames (frame <= 512) when real in-world frames (> 512) are present.
    inworld_pngs = [p for p in all_pngs if frame_number(p) > 512]
    pngs = inworld_pngs if inworld_pngs else all_pngs
    active_shaders = read_active_shaders(ipc_dir)

    frame_reports = []
    prev_px = None
    anomalies = 0
    speckle_scores = []

    for png in pngs:
        px = downscale_rgb(png)
        total = len(px)
        lit = sum(1 for r, g, b in px if r > 8 or g > 8 or b > 8)
        magenta = sum(1 for r, g, b in px if r >= 210 and b >= 210 and g <= 45)
        blown = sum(1 for r, g, b in px if r >= 250 and g >= 250 and b >= 250)
        speckle = checkerboard_speckle_score(png)
        speckle_scores.append(speckle)

        flags = []
        if lit / total < 0.01:
            flags.append("black_frame")
        if magenta / total > 0.02:
            flags.append("magenta_spike")
        if blown / total > 0.35:
            flags.append("blown_bloom")
        if prev_px is not None:
            same = sum(1 for a, b in zip(prev_px, px) if a == b)
            if same / total > 0.995:
                flags.append("frozen_frame")
        prev_px = px

        psnr = None
        ssim = None
        if golden_dir is not None and (golden_dir / png.name).is_file():
            g_px = downscale_rgb(golden_dir / png.name)
            psnr, ssim = compare_rgb(g_px, px)
            if psnr < 24.0 or ssim < 0.85:
                flags.append("golden_drift")

        if flags:
            anomalies += 1
        frame_reports.append({
            "frame": png.name,
            "lit_ratio": round(lit / total, 4),
            "magenta_ratio": round(magenta / total, 4),
            "blown_bloom_ratio": round(blown / total, 4),
            "speckle_pct": speckle,
            "psnr_db": psnr,
            "ssim": ssim,
            "flags": flags,
            "active_shaders": active_shaders if flags else [],
        })

    avg_speckle = round(sum(speckle_scores) / max(len(speckle_scores), 1), 3) if speckle_scores else 0.0
    report = {
        "run_dir": str(run_dir),
        "frames_checked": len(pngs),
        "anomaly_count": anomalies,
        "avg_speckle_pct": avg_speckle,
        "pass": anomalies == 0,
        "active_shaders": active_shaders,
        "frames": frame_reports,
    }
    (run_dir / "qa_report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return report


def main() -> int:
    parser = argparse.ArgumentParser(description="Infinite Autolab visual anomaly detector")
    parser.add_argument("--run-dir", type=Path, required=True)
    parser.add_argument("--golden-dir", type=Path, default=None)
    args = parser.parse_args()
    rep = analyze_run(args.run_dir, args.golden_dir)
    print(f"Visual QA: {rep['frames_checked']} frames checked, {rep['anomaly_count']} anomalies (pass={rep['pass']})")
    return 0 if rep["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
