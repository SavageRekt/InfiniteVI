#!/usr/bin/env bash
# Autonomous Closed-Loop Optimizer for Infinite Autolab.
# Git-guarded workflow:
#   scratch branch -> build -> run_sandbox.sh -> score_run.py
#   auto-keeps improvements with 0 visual regressions; auto-reverts regressions/crashes
#   and logs every post-mortem to tools/autolab/results/history.jsonl.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
REPO_ROOT=$(cd -- "$SCRIPT_DIR/../.." && pwd)
RESULTS_DIR="$SCRIPT_DIR/results"
BASELINE_FILE="$RESULTS_DIR/baseline_score.json"
HISTORY_FILE="$RESULTS_DIR/history.jsonl"

LABEL="exp-$(date +%Y%m%d-%H%M%S)"
GAME_DIR="${LARP_GAME_DIR:-}"
DURATION=60
DRY_RUN=0

usage() {
    cat <<EOF
Usage: bash tools/autolab/optimize_loop.sh --label <name> --game-dir <path> [--duration 60] [--dry-run]
Runs one closed-loop verification cycle against the current candidate commit/diff:
  1. Verifies build (bash runner/linux/build.sh)
  2. Executes sandboxed headless benchmark + autopilot + visual QA + scorer
  3. Compares composite score & 1% lows against results/baseline_score.json
  4. Keeps on verified gain (0 visual anomalies, no crash); reverts via git reset --hard otherwise.
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --label) LABEL="$2"; shift 2 ;;
        --game-dir) GAME_DIR="$2"; shift 2 ;;
        --duration) DURATION="$2"; shift 2 ;;
        --dry-run) DRY_RUN=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown arg: $1" >&2; usage >&2; exit 2 ;;
    esac
done

mkdir -p -- "$RESULTS_DIR"
cd -- "$REPO_ROOT"

if [[ $DRY_RUN -eq 1 ]]; then
    echo "[optimize_loop dry-run] Repo=$REPO_ROOT Label=$LABEL Baseline=$BASELINE_FILE"
    python3 "$SCRIPT_DIR/autopilot.py" replay "$SCRIPT_DIR/routes/city_drive_60s.json" --dry-run
    exit 0
fi

[[ -n "$GAME_DIR" ]] || { echo "Pass --game-dir or export LARP_GAME_DIR" >&2; exit 1; }

BASE_COMMIT=$(git rev-parse HEAD)
BRANCH="autolab/$LABEL"
git checkout -B "$BRANCH"

echo "=== [1/4] Building infinite.exe ==="
if ! (cd "$REPO_ROOT/runner" && bash linux/build.sh); then
    echo "Build failed — reverting to $BASE_COMMIT"
    git reset --hard "$BASE_COMMIT"
    printf '{"ts":"%s","label":"%s","commit":"%s","verdict":"reverted_build_failed"}\n' \
        "$(date -Iseconds)" "$LABEL" "$BASE_COMMIT" >>"$HISTORY_FILE"
    exit 1
fi

echo "=== [2/4] Running headless sandbox benchmark ==="
RUN_ID="$LABEL"
set +e
bash "$SCRIPT_DIR/run_sandbox.sh" --headless --duration "$DURATION" --run-id "$RUN_ID" --game-dir "$GAME_DIR"
set -e

SCORE_FILE="$RESULTS_DIR/$RUN_ID/score.json"
[[ -f "$SCORE_FILE" ]] || { echo "Missing score file $SCORE_FILE"; git reset --hard "$BASE_COMMIT"; exit 1; }

echo "=== [3/4] Evaluating against baseline ==="
VERDICT=$(python3 - "$SCORE_FILE" "$BASELINE_FILE" <<'PY'
import json, sys
from pathlib import Path

cand = json.loads(Path(sys.argv[1]).read_text())
base_path = Path(sys.argv[2])

if not cand.get("pass") or cand.get("crash_or_hang") or cand.get("visual_anomalies", 0) > 0:
    print("revert_failed_qa")
    raise SystemExit(0)

if not base_path.is_file():
    base_path.write_text(json.dumps(cand, indent=2) + "\n")
    print("keep_new_baseline")
    raise SystemExit(0)

base = json.loads(base_path.read_text())
improved = (
    cand["p1_low_fps"] > base["p1_low_fps"] + 0.2
    or (cand["avg_fps"] > base["avg_fps"] + 0.5 and cand["p1_low_fps"] >= base["p1_low_fps"] - 0.2)
)
if improved and cand["composite_score"] >= base["composite_score"]:
    base_path.write_text(json.dumps(cand, indent=2) + "\n")
    print("keep_improved")
else:
    print("revert_no_gain")
PY
)

echo "=== [4/4] Verdict: $VERDICT ==="
python3 - "$SCORE_FILE" "$HISTORY_FILE" "$LABEL" "$VERDICT" <<'PY'
import json, sys, datetime
from pathlib import Path
score = json.loads(Path(sys.argv[1]).read_text())
entry = {"ts": datetime.datetime.now().isoformat(), "label": sys.argv[3], "verdict": sys.argv[4], **score}
with Path(sys.argv[2]).open("a", encoding="utf-8") as fp:
    fp.write(json.dumps(entry) + "\n")
PY

if [[ "$VERDICT" == keep_* ]]; then
    echo "KEPT optimization on branch $BRANCH."
else
    echo "REVERTED candidate ($VERDICT) -> restoring $BASE_COMMIT."
    git reset --hard "$BASE_COMMIT"
    exit 1
fi
