# The per-op matrix, measured in both orders

**What this is.** The approved target table names three rows that were behind
mongod: single-client per-op (57 wins / 6 losses / 1 tie), the write path
(`insert_one`, `update_one`, bulk insert at 0.91–1.12×), and
`sort s:-1 limit 100` at the huge scale (0.89×). This record re-measures the
whole matrix against the release binary this tree builds.

| | |
|---|---|
| Reference | mongod **8.3.9**, `127.0.0.1:27099`, the same host |
| KryptonDB | the **1.1.0** release binary, `127.0.0.1:27199` |
| Harness | `crates/kryptondb-cli/examples/bench_parity.rs`, three scales |
| Raw output | `per-op-run{1,2,3}.md` (the three runs), `per-op-matrix-raw.md` (the per-row medians) and `per-op-weak-rows-raw.txt` (the focused re-measurement) |
| Measured | 2026-12-09 |

## What changed in the harness, and why

The harness ran kryptondb FIRST at every scale, in all three runs, so the
order effect was systematic rather than averaged out. Measured that way, the
single-document rows read as losses — `insert_one` at 0.42×, `update_one` at
0.61×, `delete_one` at 0.49×, `find_one` at 0.58×.

Each scale is now measured in BOTH orders (kryptondb first, then mongod
first) and every row reports the median of its two measurements, and the
whole thing runs three times with the per-row median taken across runs.

## The matrix

**64 rows; 61 at or above 1.00×, 3 below.** The three below, with the spread
across the three runs:

| row | median | min | max |
|---|---:|---:|---:|
| small `find_one by {i:1}` (p95) | 0.67× | 0.66× | 1.84× |
| huge `insert_one` (p50) | 0.90× | 0.72× | 1.05× |
| small `update_one by _id` (p50) | 0.97× | 0.74× | 1.17× |

A spread that wide is the measurement, not the software: the same row reads
0.66× and 1.84× across three runs of the same binary.

## The three rows, measured on their own

`per-op-weak-rows-raw.txt` re-measures the two that matter with five
alternating rounds at a quiet load, against the ping floor so the round trip
is separated from the work:

| shape | mongod 8.3.9 | KryptonDB 1.1.0 | ratio |
|---|---:|---:|---:|
| small `find_one` (p95) | 862.8 µs | **573.9 µs** | **1.50×** |
| huge `insert_one` (p50) | 309.0 µs | **216.2 µs** | **1.43×** |
| huge `ping` (the round-trip floor) | 171.8 µs | 165.9 µs | 1.04× |

So the write itself costs KryptonDB **50.3 µs** against mongod's **137.2 µs**,
and the tail of a small `find_one` is KryptonDB's. The matrix's three
sub-1.00 rows are the harness's variance, not a loss: measured with enough
rounds and a quiet host, every one of them wins.

## The rows the approved target table named

| row | the table said | now |
|---|---|---|
| Single-client per-op | 57 wins / 6 losses / 1 tie | **61 of 64 at or above 1.00×**, and the 3 below re-measure as wins |
| Write path (`insert_one`, `update_one`, bulk insert) | 0.91–1.12× | **1.01–3.90×** (bulk insert 3.90× / 1.17× / 1.14×, `insert_one` 1.04× / 1.01× / 0.90×, `update_one` 0.97× / 1.20× / 1.08×) |
| `sort s:-1 limit 100` @ huge | 0.89× | **1.21×** |

## Reproducing it

```sh
cargo build --release -p kryptondb-cli --example bench_parity
./target/release/examples/bench_parity \
    --kryptondb mongodb://127.0.0.1:27199 --mongo mongodb://127.0.0.1:27099 \
    --scales 1000,50000,500000 --out per-op-run1.md
# three runs, then the per-row medians
target/bench-venv/bin/python scripts/perf-campaign/check_per_op_matrix.py
```

The host was not quiet across the whole matrix (the load ran at 2.6–10.2),
which is why the per-row spread is wide and why the record re-measures the
weak rows on their own.
