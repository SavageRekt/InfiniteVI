#!/usr/bin/env bash
# Sandboxed GPU benchmark runner for Infinite on Omarchy Linux.
# Runs infinite.exe inside isolated gamescope (--backend headless by default,
# or --visible for nested Wayland debugging) with MangoHud CSV logging,
# infinite-ipc live telemetry, and a hard hang/TDR watchdog.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
REPO_ROOT=$(cd -- "$SCRIPT_DIR/../.." && pwd)

MODE="headless"
WIDTH=2560
HEIGHT=1440
DURATION=60
WATCHDOG_PAD=45
RUN_ID="run-$(date +%Y%m%d-%H%M%S)"
ROUTE="$SCRIPT_DIR/routes/city_drive_60s.json"
EXE="${INFINITE_EXE:-$REPO_ROOT/runner/target/x86_64-pc-windows-msvc/release/infinite.exe}"
GAME_DIR="${LARP_GAME_DIR:-}"
WINE_BIN="${WINE:-wine}"
CHECK_ONLY=0

usage() {
    cat <<EOF
Usage: bash tools/autolab/run_sandbox.sh [options]
  --check-deps        Verify gamescope, mangohud, python-evdev, Pillow, and /dev/uinput
  --headless          Run in isolated headless gamescope (default)
  --visible           Run in a visible nested Wayland gamescope window
  --width <px>        Render width (default: 2560)
  --height <px>       Render height (default: 1440)
  --duration <sec>    Benchmark capture duration (default: 60)
  --route <json>      Autopilot route JSON (default: routes/city_drive_60s.json)
  --run-id <id>       Output folder name under tools/autolab/results/
  --exe <path>        Path to infinite.exe
  --game-dir <path>   Path to game directory containing title executable
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --check-deps) CHECK_ONLY=1; shift ;;
        --headless) MODE="headless"; shift ;;
        --visible) MODE="visible"; shift ;;
        --width) WIDTH="$2"; shift 2 ;;
        --height) HEIGHT="$2"; shift 2 ;;
        --duration) DURATION="$2"; shift 2 ;;
        --route) ROUTE="$2"; shift 2 ;;
        --run-id) RUN_ID="$2"; shift 2 ;;
        --exe) EXE="$2"; shift 2 ;;
        --game-dir) GAME_DIR="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
done

check_deps() {
    local missing=0
    for cmd in gamescope mangohud python3; do
        if command -v "$cmd" >/dev/null 2>&1; then
            printf '  [OK]      %s (%s)\n' "$cmd" "$(command -v "$cmd")"
        else
            printf '  [MISSING] %s\n' "$cmd"
            missing=1
        fi
    done
    if python3 -c 'import evdev, PIL' >/dev/null 2>&1; then
        printf '  [OK]      python evdev + Pillow\n'
    else
        printf '  [MISSING] python-evdev or python-pillow\n'
        missing=1
    fi
    if [[ -r /dev/uinput && -w /dev/uinput ]]; then
        printf '  [OK]      /dev/uinput read/write\n'
    else
        printf '  [MISSING] /dev/uinput read/write permission\n'
        missing=1
    fi
    if [[ $missing -ne 0 ]]; then
        echo ""
        echo "Install missing Arch/Omarchy packages with:"
        echo "  sudo pacman -S gamescope mangohud python-evdev python-pillow"
        return 1
    fi
    return 0
}

if [[ $CHECK_ONLY -eq 1 ]]; then
    echo "Checking Infinite Autolab dependencies..."
    check_deps
    exit $?
fi

check_deps || exit 1
[[ -f "$EXE" ]] || { echo "Runner executable not found: $EXE" >&2; exit 1; }
[[ -n "$GAME_DIR" && -d "$GAME_DIR" ]] || { echo "Set --game-dir or LARP_GAME_DIR to your game folder." >&2; exit 1; }

OUT_DIR="$SCRIPT_DIR/results/$RUN_ID"
IPC_DIR="$OUT_DIR/ipc"
FRAMES_DIR="$OUT_DIR/frames"
mkdir -p -- "$OUT_DIR" "$IPC_DIR" "$FRAMES_DIR"

export INFINITE_IPC_DIR="$IPC_DIR"
export MANGOHUD=1
export MANGOHUD_DLSYM=1
export MANGOHUD_CONFIG="no_display,log_duration=${DURATION},autostart_log=8,output_folder=${OUT_DIR},permit_upload=0,fps,frametime,vram,cpu_stats,gpu_stats"

GS_ARGS=(-W "$WIDTH" -H "$HEIGHT" -w "$WIDTH" -h "$HEIGHT" --force-grab-cursor)
if [[ "$MODE" == "headless" ]]; then
    GS_ARGS=(--backend headless "${GS_ARGS[@]}")
fi

WATCHDOG_SEC=$((DURATION + WATCHDOG_PAD))
echo "Launching Infinite sandbox ($MODE ${WIDTH}x${HEIGHT}, ${DURATION}s, watchdog ${WATCHDOG_SEC}s) -> $OUT_DIR"

AUTOPILOT_PID=""
if [[ -f "$ROUTE" ]]; then
    python3 "$SCRIPT_DIR/autopilot.py" replay "$ROUTE" \
        --start-delay 8 \
        --frames-dir "$FRAMES_DIR" \
        >"$OUT_DIR/autopilot.log" 2>&1 &
    AUTOPILOT_PID=$!
fi

START_TS=$(date +%s)
set +e
timeout --signal=TERM --kill-after=10 "${WATCHDOG_SEC}s" \
    gamescope "${GS_ARGS[@]}" -- \
    mangohud "$WINE_BIN" "$EXE" run "$GAME_DIR" --execute \
    >"$OUT_DIR/runner.log" 2>&1
RC=$?
set -e
END_TS=$(date +%s)

if [[ -n "$AUTOPILOT_PID" ]]; then
    kill "$AUTOPILOT_PID" >/dev/null 2>&1 || true
    wait "$AUTOPILOT_PID" >/dev/null 2>&1 || true
fi

TIMED_OUT="false"
CRASHED="false"
if [[ $RC -eq 124 ]]; then
    TIMED_OUT="true"
elif [[ $RC -ne 0 ]]; then
    CRASHED="true"
fi

cat >"$OUT_DIR/exit_status.json" <<EOF
{
  "run_id": "$RUN_ID",
  "mode": "$MODE",
  "width": $WIDTH,
  "height": $HEIGHT,
  "duration_sec": $((END_TS - START_TS)),
  "exit_code": $RC,
  "timed_out": $TIMED_OUT,
  "crashed": $CRASHED
}
EOF

python3 "$SCRIPT_DIR/visual_qa.py" --run-dir "$OUT_DIR" || true
python3 "$SCRIPT_DIR/score_run.py" --run-dir "$OUT_DIR"
