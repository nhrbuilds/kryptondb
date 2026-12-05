#!/bin/bash
# The parity round: the parity profile, six paired runs, fresh servers.
#
# WHAT THIS IS. The parity profile (scripts/perf-campaign/parity_profile.py)
# measures KryptonDB's rows against mongod 8.3.9 on the same host. Each run
# needs a FRESH server on each side: the in-memory store keeps what it was
# given, so a server that has served a benchmark carries that benchmark's
# data into the next measurement.
#
# THE MEASUREMENT RULES:
#
#   1. FRESH SERVER per run, on both sides.
#   2. ALTERNATE the order between rounds, so neither side always runs on
#      the warmed host.
#   3. KEEP THE MACHINE QUIET: the harness pins itself and checks the
#      host's headroom budget (scripts/perf-campaign/host_budget.py).
#   4. MEDIAN of six runs, with the per-run values recorded.
#
# Usage: scripts/perf-campaign/parity_round.sh [rounds]
#
# Environment overrides: CURRENT_BIN, MONGO_BIN, MONGO_DBPATH,
# CURRENT_PORT, MONGO_PORT, DOCS, REPEATS, TAG, OUTDIR, ALLOW_LOADED.
set -u

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
CURRENT_BIN=${CURRENT_BIN:-/home/nhrdev/bench-tmp/kryptondb-release-1.1.0}
MONGO_BIN=${MONGO_BIN:-/usr/bin/mongod}
MONGO_DBPATH=${MONGO_DBPATH:-/home/nhrdev/mongodata-27099/db}
CURRENT_PORT=${CURRENT_PORT:-27199}
MONGO_PORT=${MONGO_PORT:-27099}
DOCS=${DOCS:-20000}
REPEATS=${REPEATS:-5}
TAG=${TAG:-p13}
OUTDIR=${OUTDIR:-$ROOT/scripts/perf-campaign/results/$(date +%Y-%m-%d)}
# The servers' own logs are transient and do NOT belong in the results
# directory; they go here.
LOGDIR=${LOGDIR:-/home/nhrdev/bench-tmp/perf-logs}
mkdir -p "$LOGDIR"
ALLOW_LOADED=${ALLOW_LOADED:-}

ROUNDS=${1:-6}
mkdir -p "$OUTDIR"

pid_on_port() {
    ss -ltnpH "sport = :$1" 2>/dev/null |
        grep -o 'pid=[0-9]*' | head -1 | cut -d= -f2
}

stop_port() {
    local pid
    pid=$(pid_on_port "$1")
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null
        for _ in $(seq 1 40); do
            kill -0 "$pid" 2>/dev/null || return 0
            sleep 0.25
        done
        kill -9 "$pid" 2>/dev/null
    fi
}

wait_ready() {
    local port=$1
    for _ in $(seq 1 240); do
        if (exec 3<>/dev/tcp/127.0.0.1/"$port") 2>/dev/null; then
            exec 3<&- 2>/dev/null
            exec 3>&- 2>/dev/null
            return 0
        fi
        sleep 0.5
    done
    echo "server on port $port never became ready" >&2
    exit 1
}

start_current() {
    stop_port "$CURRENT_PORT"
    nice -n 10 "$CURRENT_BIN" run --port "$CURRENT_PORT" --no-socket \
        > "$LOGDIR/parity-kdb-server.log" 2>&1 &
    wait_ready "$CURRENT_PORT"
}

start_mongod() {
    stop_port "$MONGO_PORT"
    nice -n 10 "$MONGO_BIN" --dbpath "$MONGO_DBPATH" --port "$MONGO_PORT" \
        --bind_ip 127.0.0.1 --noauth --quiet > "$LOGDIR/parity-mongod-server.log" 2>&1 &
    wait_ready "$MONGO_PORT"
}

ALLOW=""
if [ -n "$ALLOW_LOADED" ]; then ALLOW="--allow-loaded"; fi

echo "parity round: tag=$TAG rounds=$ROUNDS docs=$DOCS repeats=$REPEATS"
md5sum "$CURRENT_BIN" 2>/dev/null

for round in $(seq 1 "$ROUNDS"); do
    if [ $((round % 2)) -eq 1 ]; then
        order=(kdb mongod)
    else
        order=(mongod kdb)
    fi
    for side in "${order[@]}"; do
        if [ "$side" = "kdb" ]; then
            start_current
            uri="mongodb://127.0.0.1:$CURRENT_PORT/?directConnection=true"
            out="$OUTDIR/parity-profile-$TAG-kdb-run$round.json"
        else
            start_mongod
            uri="mongodb://127.0.0.1:$MONGO_PORT/?directConnection=true"
            out="$OUTDIR/parity-profile-$TAG-mongod-run$round.json"
        fi
        echo "round=$round side=$side -> $out"
        nice -n 10 "$ROOT/target/bench-venv/bin/python" "$ROOT/scripts/perf-campaign/parity_profile.py" \
            --uri "$uri" --docs "$DOCS" --repeats "$REPEATS" --out "$out" $ALLOW \
            > "$out.log" 2>&1 || echo "  (profile run failed: $?)"
    done
done

stop_port "$CURRENT_PORT"
stop_port "$MONGO_PORT"
echo "parity round done"
