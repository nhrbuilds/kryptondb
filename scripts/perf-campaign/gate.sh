#!/usr/bin/env bash
# The gate: format, check, clippy and test the workspace, then record the
# outcome. The logs live under the repo's gitignored target/gate, never in
# /tmp: the owner's standing rule is that nothing long-lived is written
# outside the project.
#
#   scripts/perf-campaign/gate.sh <phase-name>
#
# One gate at a time: the tree must not change while it runs.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
PHASE="${1:?usage: gate.sh <phase-name>}"
OUT="$REPO/target/gate"
mkdir -p "$OUT"

export CARGO_TARGET_DIR="$REPO/target"
export TMPDIR="$REPO/target/tmp"
mkdir -p "$TMPDIR"

# Wait for the machine to settle: the gate must not run while the box is
# loaded, or the timings are noise.
CORES=$(nproc)
for _ in $(seq 1 120); do
  LOAD=$(awk '{print $1}' /proc/loadavg)
  if awk -v l="$LOAD" -v c="$CORES" 'BEGIN{exit !(l <= c*0.6)}'; then break; fi
  sleep 5
done

cd "$REPO"
nice -n 10 cargo fmt --all -- --check            > "$OUT/g-$PHASE-fmt.log" 2>&1; FMT_EXIT=$?
nice -n 10 cargo check -j 4 --workspace --all-targets --locked > "$OUT/g-$PHASE-check.log" 2>&1; CHECK_EXIT=$?
nice -n 10 cargo clippy -j 4 --workspace --all-targets --locked -- -D warnings > "$OUT/g-$PHASE-clippy.log" 2>&1; CLIPPY_EXIT=$?
nice -n 10 cargo test -j 4 --workspace --locked -- --test-threads=4 > "$OUT/g-$PHASE-test.log" 2>&1; TEST_EXIT=$?

{
  echo "FMT_EXIT=$FMT_EXIT"
  echo "CHECK_EXIT=$CHECK_EXIT"
  echo "CLIPPY_EXIT=$CLIPPY_EXIT"
  echo "CARGO_TEST_EXIT=$TEST_EXIT"
  echo "GATES_DONE_$PHASE"
} > "$OUT/g-$PHASE.txt"

cat "$OUT/g-$PHASE.txt"
[ "$FMT_EXIT" = 0 ] && [ "$CHECK_EXIT" = 0 ] && [ "$CLIPPY_EXIT" = 0 ] && [ "$TEST_EXIT" = 0 ]