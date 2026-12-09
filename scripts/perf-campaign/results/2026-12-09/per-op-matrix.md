# The per-op matrix, measured in both orders inside the host budget

**What this is.** The approved target table names three rows that were behind
mongod: single-client per-op (57 wins / 6 losses / 1 tie), the write path
(`insert_one`, `update_one`, bulk insert at 0.91–1.12×), and
`sort s:-1 limit 100` at the huge scale (0.89×). This record re-measures the
whole matrix against the release binary this tree builds.

| | |
|---|---|
| Reference | mongod **8.3.9**, `127.0.0.1:27099`, the same host |
| KryptonDB | the **1.1.0** release binary, `127.0.0.1:27199` |
| Harness | `crates/kryptondb-cli/examples/bench_parity.rs`, three scales, each measured in BOTH orders |
| Raw output | `per-op-run{1,2,3}.md` (the three runs), `per-op-matrix-raw.md` (the per-row medians, written by `per_op_medians.py`) and `per-op-weak-rows-raw.txt` (the focused re-measurement, written by `bench_per_op_weak.py`) |
| Measured | 2026-12-09; the three runs started at a load of 2.47, 3.34 and 3.04 against the harness's 4.80 ceiling |

## The matrix

**64 rows; 64 at or above 1.00×, 0 below.** Every row is the median of its two
orders inside one run, and the table's `median` column is the median across the
three runs (`per-op-matrix-raw.md`).

A median at or above 1.00 is not the same as "never below": six single
measurements across the three runs read below 1.00, the lowest of them
**0.79×** (huge `range {i:>=half} sort i:1 limit 100`, run 2), then 0.82×
(medium `insert_one`, run 3), 0.92× (small `$lookup+$count`), 0.94× (huge
`sort i:-1 limit 100`), 0.96× (small `sort s:1 no limit`) and 0.97× (small
`insert_one`). The medians are what the matrix reports; the spread is in the
raw table.

## What the load guard changed

The first three runs of this matrix were taken at a load of 2.6–10.2, before
the harness had a budget, and read **61 of 64 at or above 1.00×, 3 below**:
small `find_one by {i:1}` (p95) at 0.67×, huge `insert_one` (p50) at 0.90× and
small `update_one by _id` (p50) at 0.97×, each with a spread wide enough that
the same row read 0.66× and 1.84× across runs. Those three raw files are in
the history at `30805f9`.

`bench_parity` now reads the kernel's load average, refuses to start above
0.6 per core unless `--allow-loaded` is passed, and writes the host line and
the load at start and end into every result file. Measured inside that budget,
no row's median is below 1.00×.

## The rows measured on their own

`bench_per_op_weak.py` re-measures the single-document rows with five
alternating rounds inside the budget, against the `ping` floor that separates
the round trip from the work (`per-op-weak-rows-raw.txt`):

| shape | mongod 8.3.9 | KryptonDB 1.1.0 | ratio |
|---|---:|---:|---:|
| small `find_one` (p95) | 888.2 µs | **578.0 µs** | **1.54×** |
| huge `insert_one` (p50) | 249.0 µs | **214.8 µs** | **1.16×** |
| huge `ping` (the round-trip floor) | 195.2 µs | 183.1 µs | 1.07× |

So the write itself adds **31.7 µs** on KryptonDB against mongod's **53.8 µs**,
and the tail of a small `find_one` is KryptonDB's.

## The rows the approved target table named

| row | the table said | now |
|---|---|---|
| Single-client per-op | 57 wins / 6 losses / 1 tie | **64 of 64 at or above 1.00×** |
| Write path (`insert_one`, `update_one`, bulk insert) | 0.91–1.12× | bulk insert 3.29× / 1.22× / 1.20×, `insert_one` 1.17× / 1.12× / 1.04×, `update_one` 1.31× / 1.26× / 1.32× |
| `sort s:-1 limit 100` @ huge | 0.89× | **1.25×** |

## Reproducing it

```sh
cargo build --release -p kryptondb-cli --example bench_parity
./target/release/examples/bench_parity \
    --kryptondb mongodb://127.0.0.1:27199 --mongo mongodb://127.0.0.1:27099 \
    --scales 1000,50000,500000 --out per-op-run1.md
target/bench-venv/bin/python scripts/perf-campaign/per_op_medians.py
target/bench-venv/bin/python scripts/perf-campaign/bench_per_op_weak.py --rounds 5
target/bench-venv/bin/python scripts/perf-campaign/check_per_op_matrix.py
```
