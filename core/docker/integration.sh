#!/usr/bin/env bash
# Builds the workspace, runs every test, then checks agentd's idle memory.
set -euo pipefail
cd "$(dirname "$0")/.."

LIMIT_KB=61440   # 60 MB, from the memory budget in the design (section 5.7)

cargo build --workspace
cargo test --workspace
cargo build --release -p agentd -p pikko-cli

RUN_DIR="$(mktemp -d)"
SOCKET="$RUN_DIR/run/agentd.sock"
./target/release/agentd --socket "$SOCKET" &
PID=$!
trap 'kill "$PID" 2>/dev/null || true' EXIT

sleep 5
kill -0 "$PID" || { echo "agentd stopped early"; exit 1; }
RSS_KB="$(awk '/^VmRSS:/ {print $2}' "/proc/$PID/status")"
echo "agentd idle RSS: ${RSS_KB} kB (limit ${LIMIT_KB} kB)"
if [ "$RSS_KB" -gt "$LIMIT_KB" ]; then
  echo "agentd idle RSS TOO HIGH"
  exit 1
fi
echo "agentd idle RSS OK"

# The real daemon should answer a request that needs no hardware.
./target/release/pikko --socket "$SOCKET" tiers | head -3
