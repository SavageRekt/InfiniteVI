#!/usr/bin/env python3
"""Deterministic Virtual Xbox Controller Autopilot for Infinite Autolab.

Creates a virtual Xbox 360 / Series X gamepad via Linux `/dev/uinput`
(`python-evdev`) so Wayland, gamescope, and Wine/Proton receive identical
controller inputs across every benchmark run.
"""

import argparse
import json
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
    """Standard xpad/Xbox controller capability map recognized by Proton/GameInput."""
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


def validate_route(route_path: Path) -> dict:
    data = json.loads(route_path.read_text(encoding="utf-8"))
    if "events" not in data or not isinstance(data["events"], list):
        raise ValueError("Route JSON must contain an 'events' list")
    for idx, ev in enumerate(data["events"]):
        if "t" not in ev or "type" not in ev or "code" not in ev or "value" not in ev:
            raise ValueError(f"Event {idx} missing required keys (t, type, code, value)")
    return data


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
                        marker = frames_dir / f"checkpoint_{cp_idx:02d}.marker"
                        marker.write_text(f"{elapsed:.3f}\n", encoding="utf-8")
                    cp_idx += 1
                remaining = target - elapsed
                if remaining <= 0:
                    break
                time.sleep(min(remaining, 0.01))

            ev_type = getattr(e, ev["type"])
            ev_code = getattr(e, ev["code"])
            ui.write(ev_type, ev_code, int(ev["value"]))
            ui.syn()
    finally:
        # Neutralize all axes & triggers before tearing down virtual pad.
        for axis in (e.ABS_X, e.ABS_Y, e.ABS_RX, e.ABS_RY, e.ABS_Z, e.ABS_RZ):
            ui.write(e.EV_ABS, axis, 0)
        ui.syn()
        ui.close()
    return 0


def record_route(out_path: Path, device_path: str | None, duration: float) -> int:
    if evdev is None:
        print("python-evdev is required for recording", file=sys.stderr)
        return 1
    devices = [evdev.InputDevice(p) for p in evdev.list_devices()]
    target = None
    if device_path:
        target = evdev.InputDevice(device_path)
    else:
        for dev in devices:
            caps = dev.capabilities()
            if e.EV_ABS in caps and e.EV_KEY in caps:
                target = dev
                break
    if target is None:
        print("No physical gamepad found to record from.", file=sys.stderr)
        return 1

    print(f"Recording {duration:.0f}s from {target.name} ({target.path}) -> {out_path}")
    recorded = []
    t0 = time.monotonic()
    for ev in target.read_loop():
        elapsed = time.monotonic() - t0
        if elapsed > duration:
            break
        if ev.type not in (e.EV_KEY, e.EV_ABS):
            continue
        type_name = "EV_KEY" if ev.type == e.EV_KEY else "EV_ABS"
        code_map = e.KEY if ev.type == e.EV_KEY else e.ABS
        code_name = code_map.get(ev.code)
        if isinstance(code_name, list):
            code_name = code_name[0]
        if not code_name:
            continue
        recorded.append({"t": round(elapsed, 4), "type": type_name, "code": code_name, "value": int(ev.value)})

    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(
        json.dumps({"name": out_path.stem, "duration": duration, "checkpoints": [10, 25, 40, 55], "events": recorded}, indent=2) + "\n",
        encoding="utf-8",
    )
    print(f"Saved {len(recorded)} events to {out_path}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Infinite Autolab deterministic virtual Xbox controller")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_rep = sub.add_parser("replay", help="Replay a recorded route JSON")
    p_rep.add_argument("route", type=Path)
    p_rep.add_argument("--start-delay", type=float, default=0.0)
    p_rep.add_argument("--dry-run", action="store_true")
    p_rep.add_argument("--frames-dir", type=Path, default=None)

    p_rec = sub.add_parser("record", help="Record a new route JSON from a physical gamepad")
    p_rec.add_argument("output", type=Path)
    p_rec.add_argument("--device", type=str, default=None)
    p_rec.add_argument("--duration", type=float, default=60.0)

    args = parser.parse_args()
    if args.cmd == "replay":
        return replay_route(args.route, args.start_delay, args.dry_run, args.frames_dir)
    return record_route(args.output, args.device, args.duration)


if __name__ == "__main__":
    raise SystemExit(main())
