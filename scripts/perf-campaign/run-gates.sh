#!/usr/bin/env bash
# The commit gates, under the campaign's CPU budget.
#
# The test suite runs with four test threads. The default is one per CPU,
# which means eight threads on four cores and saturates the box, making the run
# slower, not faster). The gates are pinned to the four physical cores, so
# the desktop's own load is not the thing being measured.
#
# Never run this and the bench at the same time: they would share the two
# cpus the bench measures on.
set -euo pipefail

CPUS="${KRYPTONDB_GATE_CPUS:-0-3}"
KRYPTONDB_DIR="${KRYPTONDB_DIR:-$(git rev-parse --show-toplevel)}"

cd "${KRYPTONDB_DIR}"

echo "=== fmt ==="
taskset -c "${CPUS}" cargo fmt --all -- --check

echo "=== clippy ==="
taskset -c "${CPUS}" cargo clippy --workspace --all-targets --locked -- -D warnings

echo "=== test ==="
RUST_TEST_THREADS=4 taskset -c "${CPUS}" \
    cargo test --all --no-fail-fast --locked

echo "=== all gates passed (load: $(cat /proc/loadavg | cut -d' ' -f1)) ==="
