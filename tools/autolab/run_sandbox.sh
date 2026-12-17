#!/usr/bin/env bash
# Sandboxed GPU benchmark runner for Infinite on Omarchy Linux.
# Supports both quick smoke runs and full pipeline-complete, in-world raw movement
# benchmarks (`--world-bench`), reusing translated shaders + DLSS/FSR DLLs + a safe
# snapshot copy of the user's save file without touching live launcher data.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
REPO_ROOT=$(cd -- "$SCRIPT_DIR/../.." && pwd)

MODE="headless"
WIDTH=2560
HEIGHT=1440
DURATION=45
MAX_WARMUP=300
WORLD_BENCH=0
DOWNTOWN=0
WORKSPACE=""
SAVE_PACK=""
RUN_ID="run-$(date +%Y%m%d-%H%M%S)"
ROUTE="$SCRIPT_DIR/routes/world_raw_60s.json"
EXE="${INFINITE_EXE:-$REPO_ROOT/runner/target/x86_64-pc-windows-msvc/release/infinite.exe}"
SHADER_REPLACE="${LARP_SHADER_REPLACE:-$REPO_ROOT/runner/target/shader-replace}"
GAME_DIR="${LARP_GAME_DIR:-}"
WINE_BIN="${WINE:-}"
WINE_PREFIX="${WINEPREFIX:-}"
INSTALL_DIR=""
FPS_CAP="${LARP_FRAME_RATE:-120}"
CHECK_ONLY=0

LAUNCHER_CFG="${XDG_CONFIG_HOME:-$HOME/.config}/infinitelauncher/config.json"
if [[ -f "$LAUNCHER_CFG" ]]; then
    readarray -t CFG_VALS < <(python3 - "$LAUNCHER_CFG" <<'PY'
import json, sys
from pathlib import Path
c = json.loads(Path(sys.argv[1]).read_text())
print(c.get("game_dir", ""))
print(c.get("linux", {}).get("wine_binary", ""))
print(c.get("linux", {}).get("wine_prefix", ""))
print(c.get("install_dir", ""))
PY
)
    [[ -n "$GAME_DIR" ]] || GAME_DIR="${CFG_VALS[0]:-}"
    [[ -n "$WINE_BIN" ]] || WINE_BIN="${CFG_VALS[1]:-}"
    [[ -n "$WINE_PREFIX" ]] || WINE_PREFIX="${CFG_VALS[2]:-}"
    INSTALL_DIR="${CFG_VALS[3]:-}"
fi
[[ -n "$WINE_BIN" ]] || WINE_BIN="wine"

to_wine_path() {
    local p="$1"
    printf 'Z:%s' "${p//\//\\}"
}

usage() {
    cat <<EOF
Usage: bash tools/autolab/run_sandbox.sh [options]
  --check-deps        Verify gamescope, mangohud, python-evdev, Pillow, and /dev/uinput
  --world-bench       Wait for pipelines to compile, press into 3D world, move around & score in-world only
  --headless          Run in isolated headless gamescope (default)
  --visible           Run in a visible nested Wayland gamescope window
  --width <px>        Render width (default: 2560)
  --height <px>       Render height (default: 1440)
  --fps-cap <n>       Frame rate cap (default: 120; use 0 for uncapped)
  --duration <sec>    Benchmark capture duration (default: 45)
  --max-warmup <sec>  Max seconds to wait for pipelines + world entry (default: 300)
  --route <json>      Autopilot route JSON
  --run-id <id>       Output folder name under tools/autolab/results/
  --exe <path>        Path to runner .exe (infinite.exe or larp.exe for A/B)
  --game-dir <path>   Path to game directory
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --check-deps) CHECK_ONLY=1; shift ;;
        --world-bench) WORLD_BENCH=1; shift ;;
        --downtown) DOWNTOWN=1; shift ;;
        --workspace) WORKSPACE="$2"; MODE="visible"; shift 2 ;;
        --save-pack) SAVE_PACK="$2"; shift 2 ;;
        --headless) MODE="headless"; shift ;;
        --visible) MODE="visible"; shift ;;
        --width) WIDTH="$2"; shift 2 ;;
        --height) HEIGHT="$2"; shift 2 ;;
        --fps-cap) FPS_CAP="$2"; shift 2 ;;
        --duration) DURATION="$2"; shift 2 ;;
        --max-warmup) MAX_WARMUP="$2"; shift 2 ;;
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
    [[ $missing -eq 0 ]]
}

if [[ $CHECK_ONLY -eq 1 ]]; then
    echo "Checking Infinite Autolab dependencies..."
    check_deps
    exit $?
fi

check_deps || exit 1
[[ -f "$EXE" ]] || { echo "Runner executable not found: $EXE" >&2; exit 1; }
[[ -n "$GAME_DIR" && -d "$GAME_DIR" ]] || { echo "Set --game-dir or LARP_GAME_DIR" >&2; exit 1; }

TITLE_EXE="$GAME_DIR/game_scarlett_master.exe"
if [[ ! -f "$TITLE_EXE" ]]; then
    TITLE_EXE=$(find "$GAME_DIR" -maxdepth 1 -type f -iname "*.exe" | head -n 1 || true)
fi
[[ -n "$TITLE_EXE" && -f "$TITLE_EXE" ]] || { echo "No title .exe found in $GAME_DIR" >&2; exit 1; }

OUT_DIR="$SCRIPT_DIR/results/$RUN_ID"
IPC_DIR="$OUT_DIR/ipc"
DATA_DIR="$OUT_DIR/data"
FRAMES_DIR="$OUT_DIR/frames"
SHARED_CACHE="$SCRIPT_DIR/shared-cache"
mkdir -p -- "$OUT_DIR" "$IPC_DIR" "$DATA_DIR" "$FRAMES_DIR" "$SHARED_CACHE/pipelines" "$SHARED_CACHE/dstorage" "$SHARED_CACHE/ngx"

# Reuse warm translated shaders / nv_cache / images from live launcher without the stale 88k pipeline list.
if [[ -n "$INSTALL_DIR" && -d "$INSTALL_DIR/cache" ]]; then
    for sub in shaders images nv_cache vkd3d_cache; do
        if [[ -d "$INSTALL_DIR/cache/$sub" && ! -e "$SHARED_CACHE/$sub" ]]; then
            ln -s "$INSTALL_DIR/cache/$sub" "$SHARED_CACHE/$sub"
        fi
    done
    # Safe read-only snapshot copy of existing save game & settings (never touches live saves).
    if [[ -d "$INSTALL_DIR/data/7952987A" ]]; then
        cp -a "$INSTALL_DIR/data/7952987A" "$DATA_DIR/"
    fi
    # Optional override save pack (e.g. --save-pack 100pct -> 100% Campaign Complete save).
    if [[ -n "$SAVE_PACK" && -d "$SCRIPT_DIR/saves/$SAVE_PACK/saves" ]]; then
        mkdir -p "$DATA_DIR/7952987A"
        rm -rf "$DATA_DIR/7952987A/saves"
        cp -a "$SCRIPT_DIR/saves/$SAVE_PACK/saves" "$DATA_DIR/7952987A/saves"
        echo "  Save:   $SAVE_PACK (isolated sandbox copy; live saves untouched)"
    fi
    # Enable Menyoo DX12 mod folder when --downtown teleport is requested.
    if [[ $DOWNTOWN -eq 1 && -d "$SCRIPT_DIR/mods/active" ]]; then
        export LARP_MODS_DIR="$(to_wine_path "$SCRIPT_DIR/mods/active")"
        rm -f "$SCRIPT_DIR/mods/active/menyooStuff/autolab_trigger.txt"
        : > "$SCRIPT_DIR/mods/active/menyooStuff/plugins.log"
        echo "  Mods:   Menyoo DX12 + native autolab_downtown.dll (post-load trigger) enabled"
    fi
    # Wire upscaler & SDL3 DLLs if present, combining host NVIDIA NGX + DLSS 4 + Ray Reconstruction.
    SHARED_DLSS="$SCRIPT_DIR/shared-dlss"
    mkdir -p "$SHARED_DLSS"
    [[ -f "$INSTALL_DIR/bin/dlss/nvngx_dlss.dll" ]] && ln -sf "$INSTALL_DIR/bin/dlss/nvngx_dlss.dll" "$SHARED_DLSS/nvngx_dlss.dll"
    for nvdir in /usr/lib/nvidia/wine /usr/lib64/nvidia/wine; do
        if [[ -d "$nvdir" ]]; then
            for f in _nvngx.dll nvngx.dll nvngx_dlssd.dll nvngx_dlssg.dll; do
                [[ -f "$nvdir/$f" ]] && ln -sf "$nvdir/$f" "$SHARED_DLSS/$f"
            done
        fi
    done
    if [[ -f "$SHARED_DLSS/nvngx_dlss.dll" ]]; then
        export LARP_DLSS_PATH="$(to_wine_path "$SHARED_DLSS")"
    elif [[ -d "$INSTALL_DIR/bin/dlss" ]]; then
        export LARP_DLSS_PATH="$(to_wine_path "$INSTALL_DIR/bin/dlss")"
    fi
    [[ -d "$INSTALL_DIR/bin/fsr" ]] && export LARP_FSR_PATH="$(to_wine_path "$INSTALL_DIR/bin/fsr")"
    [[ -d "$INSTALL_DIR/bin/streamline" ]] && export LARP_STREAMLINE_DIR="$(to_wine_path "$INSTALL_DIR/bin/streamline")"
    [[ -f "$INSTALL_DIR/bin/SDL3.dll" ]] && export LARP_SDL_PATH="$(to_wine_path "$INSTALL_DIR/bin")"
    # Optional sandbox settings.ini overrides (e.g. AUTOLAB_DISABLE_VRS=1, AUTOLAB_DISABLE_MOTION_BLUR=1).
    if [[ -f "$DATA_DIR/7952987A/settings.ini" ]]; then
        if [[ "${AUTOLAB_DISABLE_VRS:-0}" == "1" ]]; then
            sed -i 's/^vrs_enabled = .*/vrs_enabled = off/' "$DATA_DIR/7952987A/settings.ini"
        fi
        if [[ "${AUTOLAB_DISABLE_MOTION_BLUR:-0}" == "1" ]]; then
            sed -i 's/^motion_blur = .*/motion_blur = off/' "$DATA_DIR/7952987A/settings.ini"
        fi
    fi
fi
mkdir -p -- "$SHARED_CACHE/nv_cache" "$SHARED_CACHE/vkd3d_cache"

export WINEPREFIX="$WINE_PREFIX"
export WINEDEBUG="-all"
export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:-dxgi,d3d12,d3d12core,d3dcompiler_47,nvapi64,_nvngx,nvngx=n,b}"
export DXVK_ENABLE_NVAPI=1
export WINEFSYNC=1
export WINEESYNC=1
export VKD3D_CONFIG="${VKD3D_CONFIG:-dxr,dxr11}"
export VKD3D_DISABLE_EXTENSIONS="${VKD3D_DISABLE_EXTENSIONS:-VK_EXT_descriptor_buffer,VK_EXT_device_generated_commands}"
export LARP_REFLEX="${LARP_REFLEX:-off}"
export __GL_SHADER_DISK_CACHE=1
export __GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1
export __GL_SHADER_DISK_CACHE_PATH="$SHARED_CACHE/nv_cache"
export VKD3D_SHADER_CACHE_PATH="$SHARED_CACHE/vkd3d_cache"

PROTON_FILES=$(dirname -- "$(dirname -- "$WINE_BIN")")
if [[ -d "$PROTON_FILES/lib/wine" ]]; then
    DLL_PATHS=()
    for d in \
        /usr/lib/nvidia/wine \
        /usr/lib64/nvidia/wine \
        "$PROTON_FILES/lib/wine/vkd3d-proton/x86_64-windows" \
        "$PROTON_FILES/lib/wine/dxvk/x86_64-windows" \
        "$PROTON_FILES/lib/wine/nvapi/x86_64-windows" \
        "$PROTON_FILES/lib/vkd3d/x86_64-windows"; do
        [[ -d "$d" ]] && DLL_PATHS+=("$d")
    done
    if [[ ${#DLL_PATHS[@]} -gt 0 ]]; then
        IFS=: export WINEDLLPATH="${DLL_PATHS[*]}${WINEDLLPATH:+:$WINEDLLPATH}"
    fi
fi

export LARP_GAME_DIR="$(to_wine_path "$GAME_DIR")"
export LARP_CACHE_DIR="$(to_wine_path "$SHARED_CACHE")"
export LARP_DATA_DIR="$(to_wine_path "$DATA_DIR")"
export LARP_SHADER_REPLACE="$(to_wine_path "$SHADER_REPLACE")"
export INFINITE_IPC_DIR="$(to_wine_path "$IPC_DIR")"
export LARP_RESOLUTION="${WIDTH}x${HEIGHT}"
export LARP_FRAME_RATE="$FPS_CAP"
export LARP_FRAME_GENERATION="${LARP_FRAME_GENERATION:-off}"
export LARP_INTRO="0"
if [[ "${AUTOLAB_CAPTURE_FRAMES:-1}" == "1" ]]; then
    export LARP_CAPTURE="$(to_wine_path "$FRAMES_DIR")"
    export LARP_CAPTURE_FULLRES="1"
fi
export STEAM_COMPAT_TOOL_PATHS="${STEAM_COMPAT_TOOL_PATHS:-$(dirname -- "$PROTON_FILES")}"
export MANGOHUD=1
export MANGOHUD_DLSYM=1
if [[ "$MODE" == "visible" ]]; then
    export MANGOHUD_CONFIG="log_duration=${DURATION},autostart_log=12,output_folder=${OUT_DIR},permit_upload=0,fps,frametime,frame_timing=1,vram,cpu_stats,gpu_stats,gpu_temp,position=top-right"
else
    export MANGOHUD_CONFIG="no_display,log_duration=${DURATION},autostart_log=12,output_folder=${OUT_DIR},permit_upload=0,fps,frametime,vram,cpu_stats,gpu_stats"
fi

GS_ARGS=(-W "$WIDTH" -H "$HEIGHT" -w "$WIDTH" -h "$HEIGHT" -r 240 --force-grab-cursor)
if [[ "$MODE" == "headless" ]]; then
    GS_ARGS=(--backend headless "${GS_ARGS[@]}")
fi

echo "Launching Infinite sandbox ($MODE ${WIDTH}x${HEIGHT}, cap=${FPS_CAP}fps, world_bench=$WORLD_BENCH${WORKSPACE:+, workspace=$WORKSPACE})"
echo "  Runner: $EXE"
echo "  Cache:  $SHARED_CACHE"
echo "  Output: $OUT_DIR"

START_TS=$(date +%s)
PID_FILE="$OUT_DIR/gamescope.pid"
rm -f "$PID_FILE"
if [[ -n "$WORKSPACE" ]] && command -v hyprctl >/dev/null 2>&1; then
    # Register a Hyprland-Lua window rule pinning gamescope directly onto the target workspace/monitor
    # silently BEFORE launching so it never flashes on your active screen.
    hyprctl eval "hl.window_rule({ name = 'infinite-autolab-gs', match = { class = '^(gamescope)\$' }, workspace = '${WORKSPACE} silent' })" >/dev/null 2>&1 || true
    gamescope "${GS_ARGS[@]}" -- \
        mangohud "$WINE_BIN" "$EXE" run "$(to_wine_path "$TITLE_EXE")" --execute \
        >"$OUT_DIR/runner.log" 2>&1 &
    GS_PID=$!
else
    gamescope "${GS_ARGS[@]}" -- \
        mangohud "$WINE_BIN" "$EXE" run "$(to_wine_path "$TITLE_EXE")" --execute \
        >"$OUT_DIR/runner.log" 2>&1 &
    GS_PID=$!
fi

RC=0
if [[ $WORLD_BENCH -eq 1 ]]; then
    AP_EXTRA=()
    if [[ $DOWNTOWN -eq 1 ]]; then
        AP_EXTRA+=(--downtown --plugins-log "$SCRIPT_DIR/mods/active/menyooStuff/plugins.log")
    fi
    [[ "$MODE" == "visible" ]] && AP_EXTRA+=(--visible)
    [[ "${AUTOLAB_CAPTURE_FRAMES:-1}" == "1" ]] && AP_EXTRA+=(--frames-dir "$FRAMES_DIR")
    python3 "$SCRIPT_DIR/autopilot.py" world-bench \
        --run-dir "$OUT_DIR" \
        --route "$ROUTE" \
        --max-warmup "$MAX_WARMUP" \
        "${AP_EXTRA[@]}" \
        >"$OUT_DIR/autopilot.log" 2>&1 &
    AP_PID=$!

    # Wait until autopilot finishes the in-world route OR gamescope dies early OR max timeout hits.
    MAX_TOTAL=$((MAX_WARMUP + DURATION + 60))
    while kill -0 "$GS_PID" 2>/dev/null; do
        if ! kill -0 "$AP_PID" 2>/dev/null; then
            break
        fi
        if (( $(date +%s) - START_TS >= MAX_TOTAL )); then
            break
        fi
        sleep 1
    done
    kill "$AP_PID" >/dev/null 2>&1 || true
    wait "$AP_PID" >/dev/null 2>&1 || true
else
    if [[ -f "$ROUTE" ]]; then
        python3 "$SCRIPT_DIR/autopilot.py" replay "$ROUTE" \
            --start-delay 8 \
            --frames-dir "$FRAMES_DIR" \
            >"$OUT_DIR/autopilot.log" 2>&1 &
        AP_PID=$!
    else
        AP_PID=""
    fi
    sleep $((DURATION + 20))
    [[ -n "$AP_PID" ]] && kill "$AP_PID" >/dev/null 2>&1 || true
fi

# Cleanly stop headless gamescope + wine process group once benchmark completes.
if kill -0 "$GS_PID" 2>/dev/null; then
    kill -TERM "$GS_PID" >/dev/null 2>&1 || true
    for _ in 1 2 3 4 5; do
        kill -0 "$GS_PID" 2>/dev/null || break
        sleep 1
    done
    if kill -0 "$GS_PID" 2>/dev/null; then
        kill -KILL "$GS_PID" >/dev/null 2>&1 || true
    fi
    wait "$GS_PID" >/dev/null 2>&1 || true
    RC=0
else
    set +e
    wait "$GS_PID"
    RC=$?
    set -e
fi
END_TS=$(date +%s)
if [[ $DOWNTOWN -eq 1 && -f "$SCRIPT_DIR/mods/active/menyooStuff/plugins.log" ]]; then
    cp -f "$SCRIPT_DIR/mods/active/menyooStuff/plugins.log" "$OUT_DIR/plugins.log"
fi

CRASHED="false"
TIMED_OUT="false"
if [[ $RC -ne 0 && $RC -ne 143 && $RC -ne 137 ]]; then
    CRASHED="true"
fi

cat >"$OUT_DIR/exit_status.json" <<EOF
{
  "run_id": "$RUN_ID",
  "mode": "$MODE",
  "world_bench": $WORLD_BENCH,
  "width": $WIDTH,
  "height": $HEIGHT,
  "fps_cap": $FPS_CAP,
  "duration_sec": $((END_TS - START_TS)),
  "exit_code": $RC,
  "timed_out": $TIMED_OUT,
  "crashed": $CRASHED
}
EOF

python3 "$SCRIPT_DIR/visual_qa.py" --run-dir "$OUT_DIR" || true
python3 "$SCRIPT_DIR/score_run.py" --run-dir "$OUT_DIR"
