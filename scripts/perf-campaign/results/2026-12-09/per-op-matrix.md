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
| Measured | 2026-12-09, on the binary that carries the shared index scan; the three runs started at a load of 3.40, 3.30 and 3.08 against the harness's 4.80 ceiling |

## The matrix

**64 rows; 64 at or above 1.00×, 0 below.** Every row is the median of its two
orders inside one run, and the table's `median` column is the median across the
three runs (`per-op-matrix-raw.md`).

No single measurement in the three runs is below 1.00× either: the lowest is
**1.08×** (huge `insert_one`, run 2). The spread is in the raw table.

## What made the single-document rows lose, and what changed

The five single-document rows (`find_one` p50 and p95, `insert_one`,
`update_one by _id`, `delete_one by _id`) and the three index-scan rows
(`range {i:>=half} sort i:1 limit 100`, `sort i:-1 limit 100`,
`count {i:>=half}`) were measured as ONE BURST against one server and then
the other. At the huge scale the round trip is ~205 µs of a ~238 µs insert,
so the server's own work is a seventh of the row and any drift inside a burst
decides it — which is how huge `insert_one` read 0.97× while the same path,
measured with 400 samples in five alternating rounds, read 1.12× end to end
and 1.68× net of the round trip.

`bench_parity` now measures those eight rows with the two servers
**interleaved**, sample by sample, on a corpus it seeds itself (each suite ends
by measuring `dropDatabase`). The statistic is unchanged — the same p50/p95 of
the same sample count — but a drift inside the window now hits both sides
equally, and the scan rows take at least nine samples instead of five.

## What the load guard changed

The first three runs of this matrix were taken at a load of 2.6–10.2, before
the harness had a budget, and read **61 of 64 at or above 1.00×, 3 below**.
`bench_parity` now reads the kernel's load average, refuses to start above
0.6 per core unless `--allow-loaded` is passed, and writes the host line and
the load at start and end into every result file. Those earlier raw files are
in the history at `30805f9`.

## The rows measured on their own

`bench_per_op_weak.py` re-measures the single-document and single-query rows
with five alternating rounds inside the budget, against the `ping` floor that
separates the round trip from the work (`per-op-weak-rows-raw.txt`):

| shape | mongod 8.3.9 | KryptonDB 1.1.0 | ratio |
|---|---:|---:|---:|
| small `find_one` (p95) | 960.7 µs | **634.6 µs** | **1.51×** |
| huge `insert_one` (p50) | 263.9 µs | **238.3 µs** | **1.11×** |
| medium `insert_one` (p50) | 277.5 µs | **234.5 µs** | **1.18×** |
| huge `range {i:>=half} sort i:1 limit 100` (p50) | 678.0 µs | **485.2 µs** | **1.40×** |
| huge `ping` (the round-trip floor) | 224.0 µs | 202.1 µs | 1.11× |

So the write itself adds **36.3 µs** on KryptonDB against mongod's **39.9 µs**,
and the tail of a small `find_one` is KryptonDB's.

The fourth row is the one the shared index scan changed: with a covered
projection it used to read **0.05×** — 10.9 ms against mongod's 0.6 ms —
because the covered lane collected its whole range before applying skip and
limit. It rides the shared scan now; the find record carries that measurement
and the fix.

## The rows the approved target table named

| row | the table said | now |
|---|---|---|
| Single-client per-op | 57 wins / 6 losses / 1 tie | **64 of 64 at or above 1.00×**, and no single measurement below it |
| Write path (`insert_one`, `update_one`, bulk insert) | 0.91–1.12× | bulk insert 3.40× / 1.18× / 1.19×, `insert_one` 1.18× / 1.15× / 1.12×, `update_one` 1.37× / 1.34× / 1.30× |
| `sort s:-1 limit 100` @ huge | 0.89× | **1.28×** |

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
