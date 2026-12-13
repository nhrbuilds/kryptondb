#!/usr/bin/env bash
# Run every check_*.py against the live servers and write the record of it.
#
# The suite is the part of the record that says what the tree was checked
# against: each checker's exit code and the line it ended on, one per file,
# with the date and the servers in the header. It writes
# results/<date>/check-suite-raw.txt, so the record carries the outcome of the
# run rather than a claim about it.
#
#   scripts/perf-campaign/check-suite.sh
#
# KryptonDB and the reference mongod must already be listening.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RES="$REPO/scripts/perf-campaign/results/2026-12-13"
PY="$REPO/target/bench-venv/bin/python"
MONGO_PORT="${MONGO_PORT:-27099}"
KDB_PORT="${KDB_PORT:-27199}"
OUT="$RES/check-suite-raw.txt"
LOGDIR="$REPO/target/gate/check-suite"
mkdir -p "$LOGDIR"

VERSION="$(cd "$REPO" && ./target/release/kryptondb --version 2>/dev/null || echo 'unknown')"
CORES="$(nproc)"

{
    echo "# every check_*.py under scripts/perf-campaign/ and scripts/probes/"
    echo "# mongod 9.0.9 @ 127.0.0.1:$MONGO_PORT . $VERSION @ 127.0.0.1:$KDB_PORT . $(date -u +%Y-%m-%dT%H:%M:%SZ) . host $CORES cores"
    echo "#"
} > "$OUT"

failed=0
count=0
for script in "$REPO"/scripts/perf-campaign/check_*.py "$REPO"/scripts/probes/check_*.py; do
    rel="${script#$REPO/}"
    log="$LOGDIR/$(basename "$script").log"
    args=()
    case "$(basename "$script")" in
        check_diacritic_map.py) args=(--port "$MONGO_PORT") ;;
    esac
    "$PY" "$script" "${args[@]}" > "$log" 2>&1
    code=$?
    count=$((count + 1))
    if [ $code -ne 0 ]; then
        failed=$((failed + 1))
    fi
    last="$(grep -v '^$' "$log" | tail -1 | cut -c1-70)"
    printf '%-52s exit=%-3s %s\n' "$rel" "$code" "$last" >> "$OUT"
done

printf '\n%d checkers, %d failed\n' "$count" "$failed" >> "$OUT"
cat "$OUT"
[ $failed -eq 0 ]
