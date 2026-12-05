#!/usr/bin/env bash
# Measure the held-out eval pack against a local model and write a report JSON.
#
# Usage:
#   scripts/measure_held_out.sh <model.gguf> [alias] [cpu|gpu] [runs] [out.json]
#
# Example (the 27B row that is still TBD):
#   scripts/measure_held_out.sh \
#     ~/.local/share/keel-desktop/models/Ternary-Bonsai-2.5-27B-Q2_0.gguf \
#     bonsai-27b cpu 5 docs/eval-results/2026-12-05-bonsai-27b-cpu.json
#
# The script starts llama-server, waits for /health, runs
# `cargo run -p keel-core --example evaluate_local` with the held-out pack, and
# stops the server. It never edits the Published targets table; apply a report
# with scripts/publish_eval_targets.py after reviewing it.
set -euo pipefail

MODEL="${1:?usage: measure_held_out.sh <model.gguf> [alias] [cpu|gpu] [runs] [out.json]}"
ALIAS="${2:-local-model}"
WHERE="${3:-cpu}"
RUNS="${4:-5}"
OUT="${5:-docs/eval-results/$(date -u +%Y-%m-%d)-${ALIAS}-${WHERE}.json}"
PORT="${KEEL_EVAL_PORT:-19181}"
CTX="${KEEL_EVAL_CTX:-8192}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ ! -f "$MODEL" ]]; then
  echo "Model not found: $MODEL" >&2
  exit 1
fi

# Prefer the runner Keel installed; fall back to PATH / KEEL_LLAMA_SERVER.
find_server() {
  if [[ -n "${KEEL_LLAMA_SERVER:-}" ]]; then echo "$KEEL_LLAMA_SERVER"; return; fi
  local newest
  newest="$(find "$HOME/.local/share/keel-desktop/runtime" -name llama-server -type f 2>/dev/null \
    | sort -V | tail -1 || true)"
  if [[ -n "$newest" ]]; then echo "$newest"; return; fi
  command -v llama-server || true
}
SERVER="$(find_server)"
if [[ -z "$SERVER" ]]; then
  echo "No llama-server found. Install a model in Keel Desktop or set KEEL_LLAMA_SERVER." >&2
  exit 1
fi

case "$WHERE" in
  cpu) NGL=0 ;;
  gpu|metal) NGL="${KEEL_EVAL_NGL:-99}" ;;
  *) echo "Third argument must be cpu, gpu, or metal" >&2; exit 1 ;;
esac

echo "Runner: $SERVER"
echo "Model:  $MODEL"
echo "Mode:   $WHERE (ngl=$NGL), runs=$RUNS, ctx=$CTX"

LOG="$(mktemp -t keel-eval-server.XXXXXX.log)"
"$SERVER" -m "$MODEL" -c "$CTX" --host 127.0.0.1 --port "$PORT" \
  -ngl "$NGL" --alias "$ALIAS" >"$LOG" 2>&1 &
SERVER_PID=$!
cleanup() {
  kill "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
}
trap cleanup EXIT

for _ in $(seq 1 120); do
  if curl -fsS "http://127.0.0.1:${PORT}/health" >/dev/null 2>&1; then
    break
  fi
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "llama-server exited early:" >&2
    tail -30 "$LOG" >&2
    exit 1
  fi
  sleep 1
done
if ! curl -fsS "http://127.0.0.1:${PORT}/health" >/dev/null 2>&1; then
  echo "llama-server did not become healthy; see $LOG" >&2
  exit 1
fi

PEAK_MB="$(ps -o rss= -p "$SERVER_PID" | awk '{printf "%.0f", $1/1024}')"

mkdir -p "$(dirname "$OUT")"
cd "$ROOT"
KEEL_EVAL_URL="http://127.0.0.1:${PORT}/v1" \
KEEL_EVAL_MODEL="$ALIAS" \
KEEL_EVAL_PACK=held_out \
KEEL_EVAL_RUNS="$RUNS" \
KEEL_EVAL_HARDWARE="$WHERE" \
KEEL_EVAL_PEAK_RSS_MB="$PEAK_MB" \
KEEL_EVAL_OUT="$OUT" \
cargo run -q -p keel-core --example evaluate_local

echo
echo "Wrote $OUT"
echo "Review, then publish a row with:"
echo "  python3 scripts/publish_eval_targets.py --report $OUT --model \"<catalog name>\" --hardware $WHERE --dry-run"
