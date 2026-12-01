#!/usr/bin/env bash
# Run the parity bench under the campaign's CPU budget.
#
# The bench client runs on cpus 2-3; each server has its own core (mongod
# cpu0, kryptondb cpu1), so neither server's background threads can steal CPU
# from the window the other is measured in. Run it three times: every claim
# in the campaign is a median of three runs.
#
#   ./run-bench.sh <tag> [runs]
set -euo pipefail

TAG="${1:?usage: run-bench.sh <tag> [runs]}"
RUNS="${2:-3}"
CPUS="${KRYPTONDB_BENCH_CPUS:-2-3}"
KRYPTONDB_DIR="${KRYPTONDB_DIR:-$(git rev-parse --show-toplevel)}"
REF_DIR="${KRYPTONDB_REF_DIR:-${KRYPTONDB_DIR}/perf-results}"
KRYPTONDB_URI="${KRYPTONDB_BENCH_URI:-mongodb://127.0.0.1:28117}"
MONGO_URI="${MONGO_BENCH_URI:-mongodb://127.0.0.1:27117}"

for i in $(seq 1 "${RUNS}"); do
    echo "=== run ${i}/${RUNS} (load: $(cat /proc/loadavg | cut -d' ' -f1)) ==="
    cd "${KRYPTONDB_DIR}"
    taskset -c "${CPUS}" ./target/release/examples/bench_parity \
        --kryptondb "${KRYPTONDB_URI}" \
        --mongo "${MONGO_URI}" \
        --scales 1000,50000,500000 \
        --out "${REF_DIR}/bench-${TAG}-run${i}.md" \
        > "${REF_DIR}/bench-${TAG}-run${i}.txt" 2>&1
    echo "run ${i} done (load: $(cat /proc/loadavg | cut -d' ' -f1))"
done
