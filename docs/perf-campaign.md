# Performance measurements

KryptonDB is measured against a live mongod on the same host, one workload at
a time, with the method written down and the raw output committed beside the
numbers. This page says how that is done, what the current campaign recorded,
and how to reproduce it.

## The current campaign

The reference campaign is `scripts/perf-campaign/results/2026-12-12/`: 22
workloads at 1,000 / 50,000 / 500,000 documents, measured against **mongod
9.0.9** on a 4-core Linux host.

* Each scale is measured **twice per run** — once with KryptonDB running
  first and once with mongod running first — so neither server keeps the
  warm host. Every row is the median of its two orders inside a run, and the
  table's median column is the median across three runs.
* The harness refuses to start above a load of 0.6 × the core count (2.40 on
  that host). Each run started at 0.47, 1.05 and 1.06.
* **64 rows, 64 at or above 1.00×, 0 below.** The results are in
  [`per-op-matrix.md`](../scripts/perf-campaign/results/2026-12-12/per-op-matrix.md),
  the per-row medians in `per-op-matrix-raw.md`, the three runs in
  `per-op-run{1,2,3}.md`, and the focused re-measurement of the single-query
  rows in `per-op-weak-rows-raw.txt`.

**The closest rows** are named in the record and repeated here without
softening:

| row | median | range across runs | what it is |
|---|---:|---:|---|
| huge `project {g,s} i:>=half limit 10000` (p50) | **1.01×** | 0.82×–1.12× | 250k index entries walked, two of seven fields projected. One sample read 0.82×; re-measured alone with twenty samples it reads 1.25×. |
| huge `sort s:1 no limit` (p50) | **1.09×** | 1.09×–1.21× | an in-memory sort of 500k documents. |

Both rows are on the record as measured. Only one of the 192 single
measurements behind the 64 medians is below 1.00×, and it is the 0.82× above.

## The harnesses

| what | where | what it answers |
| --- | --- | --- |
| the per-operation matrix | `crates/kryptondb-cli/examples/bench_parity.rs` | how fast is one operation, at three scales, against mongod on the same host |
| the semantic differential | `scripts/perf-campaign/ci_differential.py` | does KryptonDB answer the same as a live mongod, case by case; it fails on any semantic difference |
| the folded measures | `scripts/perf-campaign/per_op_medians.py`, `bench_per_op_weak.py`, `check_per_op_matrix.py` | the medians, the focused single-query rows, and a re-derivation of every count in the record from the raw files |
| the surface probes | `scripts/perf-campaign/check_*.py`, `probe_*.py` | what the command, stage, operator and index-option surface covers, and what each server refuses |

The differential harness is the compatibility check that does not depend on
reading source: every case is sent to both servers and the answers are
compared. It runs against mongod 9.0.9 and reports no divergence; the cases
it does not match are recorded as known gaps or deliberate differences, each
with its reason, in
[`differential-raw.txt`](../scripts/perf-campaign/results/2026-12-12/differential-raw.txt).

## The rules the numbers follow

* **Both orders, alternating.** A burst against one server and then the other
  lets the host's drift decide a row whose server work is a fraction of its
  round trip. The single-document and index-scan rows are measured with the
  two servers interleaved sample by sample for the same reason.
* **A load ceiling, declared before the run.** Each run records the load it
  started at; a run above the ceiling is not a measurement.
* **Medians, with the minimum and maximum beside them.** A row that moves
  between runs is reported as a range, not as its best run.
* **Raw output committed.** Every number in a record is re-derivable from the
  raw files beside it, and `check_per_op_matrix.py` fails if a count in the
  record disagrees with them.
* **Losses stay in.** Two rows lose to mongod in the current campaign and
  both are printed in the matrix, in the README and here.
* **One host, one server version.** A different machine or mongod release can
  move these numbers. Nothing here is a claim about general throughput, and
  the operation rows do not answer the question that matters most for the
  product — end-to-end agent startup and test-suite wall time.

## Reproducing it

```sh
cargo build --release -p kryptondb-cli --example bench_parity --bins
mongod --dbpath ~/.capy/work/mongod-bench/db --port 27099 --bind_ip 127.0.0.1 --fork
./target/release/kryptondb run --port 27199 --bind 127.0.0.1 --no-socket &

for i in 1 2 3; do
  ./target/release/examples/bench_parity \
      --kryptondb mongodb://127.0.0.1:27199 --mongo mongodb://127.0.0.1:27099 \
      --scales 1000,50000,500000 \
      --out scripts/perf-campaign/results/<date>/per-op-run$i.md
done
target/bench-venv/bin/python scripts/perf-campaign/per_op_medians.py \
    --results-dir scripts/perf-campaign/results/<date>
target/bench-venv/bin/python scripts/perf-campaign/bench_per_op_weak.py \
    --rounds 5 --kryptondb-port 27199 --mongo-port 27099 \
    --out scripts/perf-campaign/results/<date>/per-op-weak-rows-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/check_per_op_matrix.py \
    --results-dir scripts/perf-campaign/results/<date>
```

`bench_parity` reads both the mongod and the KryptonDB version from the
server it talks to, so the column heading and the header comment in each
raw file name the same versions. `buildInfo` reports `9.0.9` — the
reference server's version, which is the string drivers read.

## The branch-density measurement

The runner is `scripts/perf-campaign/branch_fanout.py`: concurrent branch
creation, one insert per branch, and cleanup at 1/10/100 branches from one
10,000-document fixture, against a copy-based workflow (an `$out` copy plus
secondary-index copies). The
[readiness notes](readiness.md) keep a representative-workload measurement
as an open gate.
