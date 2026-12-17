#!/usr/bin/env python3
"""Deterministic Virtual Xbox Controller Autopilot & World-Entry Driver.

Creates a virtual Xbox 360 / Series X gamepad via Linux `/dev/uinput`
(`python-evdev`). Supports:
- `replay`: deterministic route replay
- `world-bench`: pipeline-aware state machine that waits for shader/PSO
  compilation to finish, navigates menus into the 3D open world, runs the
  movement + camera sweep route, and records *only* active in-world frames
  into `inworld_samples.json` for raw gameplay scoring.
- `record`: record a route from a physical gamepad
"""

import argparse
import json
import re
import shutil
import struct
import subprocess
import sys
import time
from pathlib import Path

try:
    import evdev
    from evdev import AbsInfo, UInput, ecodes as e
except ImportError:
    evdev = None
    AbsInfo = None
    UInput = None
    e = None


def xbox_capabilities():
    stick = AbsInfo(value=0, min=-32768, max=32767, fuzz=16, flat=128, resolution=0)
    trigger = AbsInfo(value=0, min=0, max=255, fuzz=0, flat=0, resolution=0)
    hat = AbsInfo(value=0, min=-1, max=1, fuzz=0, flat=0, resolution=0)
    return {
        e.EV_KEY: [
            e.BTN_SOUTH,
            e.BTN_EAST,
            e.BTN_NORTH,
            e.BTN_WEST,
            e.BTN_TL,
            e.BTN_TR,
            e.BTN_SELECT,
            e.BTN_START,
            e.BTN_MODE,
            e.BTN_THUMBL,
            e.BTN_THUMBR,
        ],
        e.EV_ABS: [
            (e.ABS_X, stick),
            (e.ABS_Y, stick),
            (e.ABS_RX, stick),
            (e.ABS_RY, stick),
            (e.ABS_Z, trigger),
            (e.ABS_RZ, trigger),
            (e.ABS_HAT0X, hat),
            (e.ABS_HAT0Y, hat),
        ],
    }


def read_ipc_snapshot(ipc_dir: Path) -> dict | None:
    telem = ipc_dir / "telemetry.bin"
    if not telem.is_file():
        return None
    raw = telem.read_bytes()
    if len(raw) < 120 or raw[:8] != b"INFTELEM":
        return None
    version, declared = struct.unpack_from("<II", raw, 8)
    if version != 1 or declared != len(raw):
        return None
    seq, ts, frame = struct.unpack_from("<QQQ", raw, 16)
    seq_tail, = struct.unpack_from("<Q", raw, len(raw) - 8)
    if seq != seq_tail:
        return None
    floats = struct.unpack_from("<10f", raw, 40)
    ints = struct.unpack_from("<10I", raw, 80)
    ring = list(struct.unpack_from("<120I", raw, 120))
    return {
        "seq": seq,
        "timestamp_ms": ts,
        "frame_index": frame,
        "fps": floats[0],
        "frame_ms": floats[1],
        "p99_ms": floats[2],
        "p999_ms": floats[3],
        "max_ms": floats[4],
        "cpu_submit_ms": floats[5],
        "gpu_wait_ms": floats[6],
        "thin_wait_ms": floats[7],
        "gpu_busy_pct": floats[8],
        "copy_mb_per_frame": floats[9],
        "vram_used_mb": ints[0],
        "vram_budget_mb": ints[1],
        "vram_target_mb": ints[2],
        "state_flags": ints[3],
        "pso_pending": ints[4],
        "pso_total": ints[5],
        "active_replacements": ints[6],
        "blas_compacted_mb": ints[7],
        "barriers_coalesced": ints[8],
        "indirect_merged": ints[9],
        "frame_ring_us": ring,
    }


def latest_render_stats(runner_log: Path) -> tuple[int, int]:
    """Returns (draws_per_frame, dropped_without_pipeline) from the latest runner log line."""
    if not runner_log.is_file():
        return (0, 0)
    try:
        data = runner_log.read_bytes()
        tail = data[-262144:].decode("utf-8", errors="replace")
        draws_m = re.findall(r"(\d+)\s+draws/frame", tail)
        drop_m = re.findall(r"(\d+)\s+without a host pipeline", tail)
        draws = int(draws_m[-1]) if draws_m else 0
        dropped = int(drop_m[-1]) if drop_m else 0
        return (draws, dropped)
    except OSError:
        return (0, 0)


def validate_route(route_path: Path) -> dict:
    data = json.loads(route_path.read_text(encoding="utf-8"))
    if "events" not in data or not isinstance(data["events"], list):
        raise ValueError("Route JSON must contain an 'events' list")
    for idx, ev in enumerate(data["events"]):
        if "t" not in ev or "type" not in ev or "code" not in ev or "value" not in ev:
            raise ValueError(f"Event {idx} missing required keys (t, type, code, value)")
    return data


def tap_button(ui, code, hold_sec: float = 0.12):
    ui.write(e.EV_KEY, code, 1)
    ui.syn()
    time.sleep(hold_sec)
    ui.write(e.EV_KEY, code, 0)
    ui.syn()


def neutralize(ui):
    for axis in (e.ABS_X, e.ABS_Y, e.ABS_RX, e.ABS_RY, e.ABS_Z, e.ABS_RZ):
        ui.write(e.EV_ABS, axis, 0)
    for btn in (e.BTN_SOUTH, e.BTN_EAST, e.BTN_NORTH, e.BTN_WEST, e.BTN_START):
        ui.write(e.EV_KEY, btn, 0)
    ui.syn()


def send_hotkey(kbd, key_code, hypr_key: str, visible: bool):
    if visible and shutil.which("hyprctl"):
        # Deliver hotkey directly to gamescope on LG OLED Workspace 5 via Omarchy Hyprland-Lua!
        lua_expr = f'hl.dispatch(hl.dsp.send_shortcut({{ mods = "", key = "{hypr_key}", window = "class:^(gamescope)$" }}))'
        subprocess.run(
            ["hyprctl", "eval", lua_expr],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        return
    kbd.write(e.EV_KEY, key_code, 1)
    kbd.syn()
    time.sleep(0.18)
    kbd.write(e.EV_KEY, key_code, 0)
    kbd.syn()


def read_autolab_plugin_events(plugins_log: Path | None) -> list[str]:
    if plugins_log is None or not plugins_log.is_file():
        return []
    try:
        lines = plugins_log.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return []
    return [ln.strip() for ln in lines if "AUTOLAB_" in ln]


def run_world_bench(
    run_dir: Path,
    route_path: Path,
    max_warmup_sec: float,
    downtown_teleport: bool,
    visible: bool,
    plugins_log: Path | None = None,
    frames_dir: Path | None = None,
) -> int:
    data = validate_route(route_path)
    events = sorted(data["events"], key=lambda item: float(item["t"]))
    duration = float(data.get("duration", 45.0))
    ipc_dir = run_dir / "ipc"
    runner_log = run_dir / "runner.log"
    done_marker = run_dir / "bench_done.marker"

    if UInput is None:
        print("python-evdev required for world-bench", file=sys.stderr)
        return 1

    ui = UInput(
        xbox_capabilities(),
        name="Microsoft X-Box 360 pad",
        vendor=0x045E,
        product=0x028E,
        version=0x0110,
    )
    kbd = UInput(
        {e.EV_KEY: [e.KEY_HOME, e.KEY_END, e.KEY_ENTER, e.KEY_ESC]},
        name="Infinite Autolab Virtual Keyboard",
    )
    t_start = time.monotonic()
    last_tap = 0.0
    last_log = 0.0
    in_world = False
    stable_in_world_since = None

    try:
        print(f"[world-bench] waiting for runner + pipeline compilation + 3D world entry (max {max_warmup_sec:.0f}s)...", flush=True)
        while time.monotonic() - t_start < max_warmup_sec:
            now = time.monotonic()
            snap = read_ipc_snapshot(ipc_dir)
            draws, dropped_pso = latest_render_stats(runner_log)

            if snap is not None:
                vram = snap["vram_used_mb"]
                pso = snap["pso_pending"]
                busy = snap["gpu_busy_pct"]
                if now - last_log >= 5.0:
                    print(
                        f"[world-bench] t={now - t_start:5.1f}s frame={snap['frame_index']} fps={snap['fps']:.1f} "
                        f"draws={draws} dropped_pso={dropped_pso} vram={vram}MB pso_pending={pso} gpu_busy={busy:.0f}%",
                        flush=True,
                    )
                    last_log = now

                # World rendering heuristic: full 3D scene load (VRAM >= 8000MB and either draws >= 1500
                # or sustained high GPU busy >= 80%, with 0 dropped PSOs), settled 8s before trigger.
                world_active = vram >= 8000 and (draws >= 1500 or busy >= 80.0)
                if world_active and dropped_pso == 0:
                    if stable_in_world_since is None:
                        stable_in_world_since = now
                        print(f"[world-bench] 3D world fully loaded (draws={draws}, dropped_pso=0, vram={vram}MB) — settling 8s before Downtown trigger...", flush=True)
                    elif now - stable_in_world_since >= 8.0:
                        in_world = True
                        break
                else:
                    stable_in_world_since = None
                    # Gently tap A (BTN_SOUTH) every 3.5s on menus/prompts once boot settles (t>=8s).
                    if draws < 150 and (now - t_start) >= 8.0 and (now - last_tap) >= 3.5:
                        tap_button(ui, e.BTN_SOUTH, 0.14)
                        last_tap = now
            time.sleep(0.25)

        if not in_world:
            print("[world-bench] WARNING: did not reach steady 3D world before warmup timeout; running movement capture anyway.", flush=True)

        downtown_verified = False
        downtown_pos_line = ""
        vehicle_spawn_line = ""
        seen_plugin_lines = 0

        if downtown_teleport and in_world:
            trigger_file = plugins_log.parent / "autolab_trigger.txt" if plugins_log else None
            if trigger_file is not None:
                trigger_file.write_text("TELEPORT_DOWNTOWN\n", encoding="utf-8")
                print(f"[world-bench] Game loaded! Wrote post-load Downtown trigger: {trigger_file}", flush=True)
            print("[world-bench] Waiting for autolab_downtown.dll to confirm sustained Downtown Vice City arrival...", flush=True)
            tp_start = time.monotonic()
            tp_arrived_at = None
            settle_ok = None
            while time.monotonic() - tp_start < 75.0:
                events_seen = read_autolab_plugin_events(plugins_log)
                while seen_plugin_lines < len(events_seen):
                    ln = events_seen[seen_plugin_lines]
                    print(f"[plugin] {ln}", flush=True)
                    if "AUTOLAB_CONFIRMED_DOWNTOWN" in ln:
                        downtown_verified = True
                        downtown_pos_line = ln
                        if tp_arrived_at is None:
                            tp_arrived_at = time.monotonic()
                    if "AUTOLAB_VEHICLE_SPAWNED" in ln:
                        vehicle_spawn_line = ln
                    seen_plugin_lines += 1

                snap = read_ipc_snapshot(ipc_dir)
                draws, dropped_pso = latest_render_stats(runner_log)
                if snap is not None and (int(time.monotonic() - tp_start) % 3 == 0):
                    print(
                        f"[downtown-settle {time.monotonic() - tp_start:4.1f}s] tp={downtown_verified} "
                        f"fps={snap['fps']:.1f} draws={draws} dropped_pso={dropped_pso} "
                        f"vram={snap['vram_used_mb']}MB pso={snap['pso_pending']} gpu={snap['gpu_busy_pct']:.0f}%",
                        flush=True,
                    )
                if downtown_verified and vehicle_spawn_line and snap is not None:
                    # Give Downtown streets + RT BLAS at least 8s after arrival & 0 dropped PSOs to settle.
                    if dropped_pso == 0 and (time.monotonic() - (tp_arrived_at or tp_start)) >= 8.0:
                        if settle_ok is None:
                            settle_ok = time.monotonic()
                        elif time.monotonic() - settle_ok >= 3.0:
                            break
                    else:
                        settle_ok = None
                time.sleep(1.0)
            if not downtown_verified:
                print("[world-bench] WARNING: autolab_downtown.dll did not confirm Downtown teleport before timeout!", flush=True)

        print(f"[world-bench] STARTING RAW IN-WORLD MOVEMENT CAPTURE ({duration:.0f}s, {len(events)} input events)", flush=True)
        checkpoints = sorted(float(t) for t in data.get("checkpoints", [4.0, 12.0, 22.0, 35.0]))
        cp_idx = 0
        t0 = time.monotonic()
        ev_idx = 0
        last_seq = -1
        snapshots = []
        raw_frame_us = []
        peak_draws, _ = latest_render_stats(runner_log)

        while True:
            elapsed = time.monotonic() - t0
            if frames_dir is not None and cp_idx < len(checkpoints) and elapsed >= checkpoints[cp_idx]:
                # Trigger infinite.exe's zero-stall async 4K PNG capture via `frames/now` sentinel!
                (frames_dir / "now").write_text(f"{elapsed:.2f}\n", encoding="utf-8")
                print(f"[world-bench] Triggered 4K frame capture at t={elapsed:.1f}s (checkpoint #{cp_idx})", flush=True)
                cp_idx += 1
            while ev_idx < len(events) and float(events[ev_idx]["t"]) <= elapsed:
                ev = events[ev_idx]
                ui.write(getattr(e, ev["type"]), getattr(e, ev["code"]), int(ev["value"]))
                ui.syn()
                ev_idx += 1

            snap = read_ipc_snapshot(ipc_dir)
            if snap is not None and snap["seq"] != last_seq:
                last_seq = snap["seq"]
                d, dropped_pso = latest_render_stats(runner_log)
                peak_draws = max(peak_draws, d)
                snap["draws_per_frame"] = d
                snap["dropped_without_pso"] = dropped_pso
                snapshots.append(snap)
                # Collect only fresh non-zero microseconds from the tail of the ring.
                ring = [u for u in snap["frame_ring_us"] if u > 0]
                if ring:
                    take = min(len(ring), max(1, int(round(snap["fps"]))))
                    raw_frame_us.extend(ring[-take:])
                print(
                    f"[in-world {elapsed:4.1f}s] fps={snap['fps']:5.1f} ({snap['frame_ms']:4.1f}ms) "
                    f"1%={snap['p99_ms']:4.1f}ms max={snap['max_ms']:5.1f}ms draws={d} "
                    f"vram={snap['vram_used_mb']}MB pso={snap['pso_pending']} gpu={snap['gpu_busy_pct']:.0f}% "
                    f"barriers_merged={snap['barriers_coalesced']} blas_saved={snap['blas_compacted_mb']}MB",
                    flush=True,
                )

            if elapsed >= duration:
                break
            time.sleep(0.05)

        neutralize(ui)
        plugin_events = read_autolab_plugin_events(plugins_log)
        summary = {
            "in_world_reached": in_world,
            "downtown_requested": downtown_teleport,
            "downtown_verified": downtown_verified,
            "downtown_arrival": downtown_pos_line,
            "downtown_vehicle": vehicle_spawn_line,
            "plugin_events": plugin_events,
            "duration_sec": round(time.monotonic() - t0, 2),
            "peak_draws_per_frame": peak_draws,
            "snapshot_count": len(snapshots),
            "raw_frame_count": len(raw_frame_us),
            "raw_frame_us": raw_frame_us,
            "snapshots": [{k: v for k, v in s.items() if k != "frame_ring_us"} for s in snapshots],
        }
        (run_dir / "inworld_samples.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
        done_marker.write_text("done\n", encoding="utf-8")
        print(f"[world-bench] DONE: captured {len(snapshots)} snapshots ({len(raw_frame_us)} frames, peak {peak_draws} draws/frame).", flush=True)
        return 0
    finally:
        neutralize(ui)
        ui.close()
        kbd.close()


def replay_route(route_path: Path, start_delay: float, dry_run: bool, frames_dir: Path | None) -> int:
    data = validate_route(route_path)
    events = sorted(data["events"], key=lambda item: float(item["t"]))
    checkpoints = sorted(float(t) for t in data.get("checkpoints", []))
    if dry_run:
        print(f"[autopilot dry-run] validated {len(events)} events and {len(checkpoints)} checkpoints in {route_path.name}")
        return 0
    if UInput is None:
        print("python-evdev is required for live uinput replay", file=sys.stderr)
        return 1
    ui = UInput(
        xbox_capabilities(),
        name="Microsoft X-Box 360 pad",
        vendor=0x045E,
        product=0x028E,
        version=0x0110,
    )
    try:
        if start_delay > 0:
            time.sleep(start_delay)
        t0 = time.monotonic()
        cp_idx = 0
        for ev in events:
            target = float(ev["t"])
            while True:
                elapsed = time.monotonic() - t0
                if cp_idx < len(checkpoints) and elapsed >= checkpoints[cp_idx]:
                    if frames_dir is not None:
                        (frames_dir / f"checkpoint_{cp_idx:02d}.marker").write_text(f"{elapsed:.3f}\n", encoding="utf-8")
                    cp_idx += 1
                remaining = target - elapsed
                if remaining <= 0:
                    break
                time.sleep(min(remaining, 0.01))
            ui.write(getattr(e, ev["type"]), getattr(e, ev["code"]), int(ev["value"]))
            ui.syn()
    finally:
        neutralize(ui)
        ui.close()
    return 0


def record_route(out_path: Path, device_path: str | None, duration: float) -> int:
    if evdev is None:
        print("python-evdev is required for recording", file=sys.stderr)
        return 1
    devices = [evdev.InputDevice(p) for p in evdev.list_devices()]
    target = evdev.InputDevice(device_path) if device_path else next(
        (d for d in devices if e.EV_ABS in d.capabilities() and e.EV_KEY in d.capabilities()), None
    )
    if target is None:
        print("No physical gamepad found to record from.", file=sys.stderr)
        return 1
    recorded = []
    t0 = time.monotonic()
    for ev in target.read_loop():
        elapsed = time.monotonic() - t0
        if elapsed > duration:
            break
        if ev.type not in (e.EV_KEY, e.EV_ABS):
            continue
        type_name = "EV_KEY" if ev.type == e.EV_KEY else "EV_ABS"
        code_name = (e.KEY if ev.type == e.EV_KEY else e.ABS).get(ev.code)
        if isinstance(code_name, list):
            code_name = code_name[0]
        if code_name:
            recorded.append({"t": round(elapsed, 4), "type": type_name, "code": code_name, "value": int(ev.value)})
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(
        json.dumps({"name": out_path.stem, "duration": duration, "checkpoints": [10, 25, 40, 55], "events": recorded}, indent=2) + "\n",
        encoding="utf-8",
    )
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Infinite Autolab deterministic virtual Xbox controller")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_rep = sub.add_parser("replay")
    p_rep.add_argument("route", type=Path)
    p_rep.add_argument("--start-delay", type=float, default=0.0)
    p_rep.add_argument("--dry-run", action="store_true")
    p_rep.add_argument("--frames-dir", type=Path, default=None)

    p_wb = sub.add_parser("world-bench")
    p_wb.add_argument("--run-dir", type=Path, required=True)
    p_wb.add_argument("--route", type=Path, required=True)
    p_wb.add_argument("--max-warmup", type=float, default=360.0)
    p_wb.add_argument("--downtown", action="store_true")
    p_wb.add_argument("--visible", action="store_true")
    p_wb.add_argument("--plugins-log", type=Path, default=None)
    p_wb.add_argument("--frames-dir", type=Path, default=None)

    p_rec = sub.add_parser("record")
    p_rec.add_argument("output", type=Path)
    p_rec.add_argument("--device", type=str, default=None)
    p_rec.add_argument("--duration", type=float, default=60.0)

    args = parser.parse_args()
    if args.cmd == "replay":
        return replay_route(args.route, args.start_delay, args.dry_run, args.frames_dir)
    if args.cmd == "world-bench":
        return run_world_bench(args.run_dir, args.route, args.max_warmup, args.downtown, args.visible, args.plugins_log, args.frames_dir)
    return record_route(args.output, args.device, args.duration)


if __name__ == "__main__":
    raise SystemExit(main())
