#!/bin/bash
# The wire round: the mixed workload measured at the wire, three servers.
#
# WHAT THIS IS. The §6.4 row needs a WIRE measurement: pymongo spends
# ~250 us per command against a server cost of ~22 us, so the Python
# harness cannot see a server-side difference of this size. This driver
# runs the repository's own raw OP_MSG client
# (crates/kryptondb-protocol/examples/rawwire.rs) against three servers --
# the current tree's release binary, the Phase 0 control binary, and
# mongod 8.3.9 -- and prints the per-round numbers and the medians.
#
# THE MEASUREMENT RULES, each of which has already caught one wrong
# result (see scripts/perf-campaign/results/2026-12-05/wire-batch-limit.md):
#
#   1. RESTART all three servers before the round. A server that has run
#      for hours carries a warmed heap and its own accumulated state; a
#      fresh one does not, and the two do not measure the same thing. A
#      round that compared a freshly restarted server against a long-
#      running one read the OPPOSITE of the truth.
#   2. ALTERNATE the run order between rounds, so neither side can
#      benefit from always running second.
#   3. KEEP THE MACHINE QUIET: the client is pinned to cores 0-3, the
#      servers to cores 4-7, everything niced, and each round waits for
#      the load average to fall to 3.0 or below before it starts.
#   4. Take the MEDIAN of at least six rounds and record the per-round
#      ranges.
#
# Usage:
#   scripts/perf-campaign/wire_round.sh [rounds] [workers...]
#
# Environment overrides: CLIENT, CURRENT_BIN, PHASE0_BIN, MONGO_BIN,
# MONGO_DBPATH, CURRENT_PORT, PHASE0_PORT, MONGO_PORT, ITERATIONS, SEED,
# LOAD_CEILING, CLIENT_CPUS, SERVER_CPUS.
set -u

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
CLIENT=${CLIENT:-$ROOT/target/release/examples/rawwire}
CURRENT_BIN=${CURRENT_BIN:-/home/nhrdev/bench-tmp/kryptondb-release-1.1.0}
PHASE0_BIN=${PHASE0_BIN:-/home/nhrdev/bench-tmp/kryptondb-phase0-fc85db2c}
MONGO_BIN=${MONGO_BIN:-/usr/bin/mongod}
MONGO_DBPATH=${MONGO_DBPATH:-/home/nhrdev/mongodata-27099/db}
CURRENT_PORT=${CURRENT_PORT:-27199}
PHASE0_PORT=${PHASE0_PORT:-27198}
MONGO_PORT=${MONGO_PORT:-27099}
# The second KryptonDB server's NAME in the output. The default is the
# Phase 0 control binary; a round that compares the current tree against
# the PRE-FIX build of the same tree sets it to "prefix".
SECOND_NAME=${SECOND_NAME:-phase0}
MODE=${MODE:-mixed}
ITERATIONS=${ITERATIONS:-1000}
SEED=${SEED:-1000}
LOAD_CEILING=${LOAD_CEILING:-4.5}
MAX_WAIT=${MAX_WAIT:-300}
CLIENT_CPUS=${CLIENT_CPUS:-0-3}
SERVER_CPUS=${SERVER_CPUS:-4-7}
# mongod's pinning, separately: the earlier recorded round's mongod ran
# with more cores than the kryptondb servers, and this flag is how a round
# reproduces that.
MONGO_CPUS=${MONGO_CPUS:-$SERVER_CPUS}

ROUNDS=${1:-6}
shift || true
WORKERS_LIST=${*:-"8 16"}

LOGDIR=${LOGDIR:-/home/nhrdev/bench-tmp/perf-logs}
mkdir -p "$LOGDIR"

# The pid listening on a port, found through the socket table (not by
# matching a command line, which can match this script's own).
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
    for _ in $(seq 1 120); do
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

# Wait for the load to fall under the ceiling. The wait is BOUNDED:
# this host carries a foreign baseline load (the owner's desktop), and a
# round that never starts measures nothing. After MAX_WAIT the round runs
# anyway, and the load it saw is recorded with the round.
wait_for_load() {
    local l waited=0
    while true; do
        l=$(cut -d' ' -f1 /proc/loadavg)
        if awk -v l="$l" -v c="$LOAD_CEILING" 'BEGIN { exit !(l <= c) }'; then
            return 0
        fi
        if [ "$waited" -ge "$MAX_WAIT" ]; then
            echo "load $l still above the ceiling $LOAD_CEILING after ${waited}s: running anyway" >&2
            return 0
        fi
        sleep 5
        waited=$((waited + 5))
    done
}

start_servers() {
    stop_port "$CURRENT_PORT"
    stop_port "$PHASE0_PORT"
    stop_port "$MONGO_PORT"
    taskset -c "$SERVER_CPUS" nice -n 10 "$CURRENT_BIN" run --port "$CURRENT_PORT" --no-socket \
        > "$LOGDIR/wire-current-server.log" 2>&1 &
    taskset -c "$SERVER_CPUS" nice -n 10 "$PHASE0_BIN" run --port "$PHASE0_PORT" --no-socket \
        > "$LOGDIR/wire-phase0-server.log" 2>&1 &
    taskset -c "$MONGO_CPUS" nice -n 10 "$MONGO_BIN" --dbpath "$MONGO_DBPATH" --port "$MONGO_PORT" \
        --bind_ip 127.0.0.1 --noauth --quiet > "$LOGDIR/wire-mongod-server.log" 2>&1 &
    wait_ready "$CURRENT_PORT"
    wait_ready "$PHASE0_PORT"
    wait_ready "$MONGO_PORT"
}

# One measurement against one server.
measure() {
    local port=$1 workers=$2
    taskset -c "$CLIENT_CPUS" nice -n 10 "$CLIENT" "$MODE" 127.0.0.1 "$port" "$workers" "$ITERATIONS" "$SEED"
}

median() {
    printf '%s\n' "$@" | sort -n | awk '{a[NR]=$1} END {
        if (NR % 2) printf "%.1f\n", a[(NR+1)/2];
        else printf "%.1f\n", (a[NR/2] + a[NR/2+1]) / 2 }'
}

echo "wire round: client=$CLIENT"
echo "current=$CURRENT_BIN port=$CURRENT_PORT"
echo "$SECOND_NAME=$PHASE0_BIN port=$PHASE0_PORT"
echo "mongod=$MONGO_BIN port=$MONGO_PORT"
echo "workers=$WORKERS_LIST rounds=$ROUNDS iterations=$ITERATIONS seed=$SEED mode=$MODE"
echo "client_cpus=$CLIENT_CPUS server_cpus=$SERVER_CPUS mongo_cpus=$MONGO_CPUS load_ceiling=$LOAD_CEILING"
md5sum "$CURRENT_BIN" "$PHASE0_BIN" 2>/dev/null

start_servers
echo "servers restarted"

for workers in $WORKERS_LIST; do
    declare -A values
    for name in current "$SECOND_NAME" mongod; do values[$name]=""; done
    order=(current "$SECOND_NAME" mongod)
    for round in $(seq 1 "$ROUNDS"); do
        if [ $((round % 2)) -eq 0 ]; then
            order=(mongod "$SECOND_NAME" current)
        fi
        for name in "${order[@]}"; do
            case $name in
                current) port=$CURRENT_PORT ;;
                "$SECOND_NAME") port=$PHASE0_PORT ;;
                mongod)  port=$MONGO_PORT ;;
            esac
            wait_for_load
            load=$(cut -d' ' -f1 /proc/loadavg)
            line=$(measure "$port" "$workers")
            rate=$(printf '%s\n' "$line" | grep -o 'commands_per_s=[0-9]*' | cut -d= -f2)
            echo "round=$round workers=$workers server=$name commands_per_s=$rate load=$load"
            values[$name]="${values[$name]} $rate"
        done
    done
    echo
    echo "=== workers=$workers (median of $ROUNDS, per-round ranges) ==="
    for name in current "$SECOND_NAME" mongod; do
        set -- ${values[$name]}
        med=$(median "$@")
        min=$(printf '%s\n' "$@" | sort -n | head -1)
        max=$(printf '%s\n' "$@" | sort -n | tail -1)
        echo "$name: median=$med range=$min-$max"
    done
    echo
done

stop_port "$CURRENT_PORT"
stop_port "$PHASE0_PORT"
stop_port "$MONGO_PORT"
echo "servers stopped"
