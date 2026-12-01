#!/usr/bin/env bash
# Start the campaign's servers on the cpu budget.
#
# The desktop has 4 physical cores (8 SMT threads — cpu0/cpu4 and cpu1/cpu5
# are SMT siblings, so the sibling pairs are left alone). The campaign's own
# work is confined to those physical cores; the rest of the machine stays
# free for the desktop, which keeps the measurements on a normal CPU state
# instead of a saturated one.
#
# Each server gets its OWN core: mongod on cpu0, kryptondb on cpu1, the bench
# client on cpus 2-3. Sharing one core set between the two servers would let
# mongod's background threads (checkpointer, TTL monitor) steal CPU from
# the window kryptondb is measured in — that would be unfair in mongod's favour.
# One core each is the same deal for both servers.
set -euo pipefail

MONGOD_CPUS="${MONGOD_CPUS:-0}"
KRYPTONDB_CPUS="${KRYPTONDB_CPUS:-1}"
REF_DIR="${KRYPTONDB_REF_DIR:-${KRYPTONDB_DIR:-$(git rev-parse --show-toplevel)}/perf-results}"
KRYPTONDB_DIR="${KRYPTONDB_DIR:-$(git rev-parse --show-toplevel)}"

pkill -f "target/release/kryptondb run" 2>/dev/null || true
pkill -f "dbpath ${REF_DIR}/db" 2>/dev/null || true
sleep 1

taskset -c "${MONGOD_CPUS}" /usr/bin/mongod \
    --dbpath "${REF_DIR}/db" \
    --port 27099 \
    --bind_ip 127.0.0.1 \
    --setParameter diagnosticDataCollectionEnabled=false \
    > "${REF_DIR}/mongod.log" 2>&1 &

cd "${KRYPTONDB_DIR}"
taskset -c "${KRYPTONDB_CPUS}" ./target/release/kryptondb run --port 28017 \
    > "${REF_DIR}/kryptondb.log" 2>&1 &

sleep 4
echo "mongod: $(taskset -pc "$(pgrep -f 'dbpath ${REF_DIR}/db' | head -1)" 2>/dev/null | sed 's/.*: //')"
echo "kryptondb   : $(taskset -pc "$(pgrep -f 'target/release/kryptondb run' | head -1)" 2>/dev/null | sed 's/.*: //')"
echo "load  : $(cat /proc/loadavg)"
