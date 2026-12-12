# The per-op matrix against mongod 9.0.9

**What this measures.** One MongoDB driver, one client, one host, the same
twenty-two workloads at three scales (1,000 / 50,000 / 500,000 documents),
each scale measured **twice per run — once with KryptonDB running first and
once with mongod running first** — so neither server keeps the warm host.
Every row is the median of its two orders inside a run; the table's median
column is the median across three runs.

| | |
|---|---|
| Reference | mongod **9.0.9**, `127.0.0.1:27099`, standalone, no auth, Docker `mongo:9.0.9`, the same host |
| KryptonDB | the **1.0.0** release binary built from this tree, on `127.0.0.1:27199`; `kryptondb --version` reports **KryptonDB 1.0.0** and `buildInfo` reports **9.0.9** |
| Harness | `crates/kryptondb-cli/examples/bench_parity.rs`, three scales, each measured in BOTH orders |
| Raw output | `per-op-run{1,2,3}.md` (the three runs), `per-op-matrix-raw.md` (per-row medians, written by `per_op_medians.py`), `per-op-weak-rows-raw.txt` (the focused re-measurement, written by `bench_per_op_weak.py`) |
| Also here | `check-suite-raw.txt` (the `check_*.py` suite), `differential-raw.txt` (the 694-case differential) |
| Host | **4 cores**, 16,017 MB RAM, cloud VM, nothing else of ours running |
| Load budget | `bench_parity` refuses to start above 0.6 × cores = **2.40** on this host |
| Load at start | **0.47**, **1.05**, **1.06** (runs 1, 2, 3) — every run started inside the budget |
| Date | 2026-12-12 |

## The matrix

**64 rows, 64 at or above 1.00×, 0 below.**

| | |
|---|---:|
| rows at or above 1.00× | **64** |
| rows below 1.00× | **0** |
| rows at or above 1.50× | 33 |
| rows at or above 2.00× | 24 |
| median of the 64 row medians | **1.54×** |
| single measurements below 1.00× (of 192) | **1** |
| lowest single measurement | **0.82×** |

The one single measurement below 1.00× is a sample of the huge projected-range
row, whose own median is 1.01×; the focused harness reads the same shape at
**1.25×** (12.2 ms against 15.2 ms). It is the only row that is within a few
percent of mongod, and it is reported as it stands.

The six closest rows, median and spread across the three runs:

| row | median | min | max | what it is |
|---|---:|---:|---:|---|
| huge `project {g,s} i:>=half limit 10000` (p50) | 1.01× | 0.82× | 1.12× | 250k index entries, two of seven fields |
| small `sort s:1 no limit` (p50) | 1.08× | 1.08× | 1.12× | an in-memory sort of 1,000 documents |
| huge `sort s:1 no limit` (p50) | 1.09× | 1.09× | 1.21× | an in-memory sort of 500k documents |
| medium `sort s:-1 limit 100` (p50) | 1.14× | 1.02× | 1.33× | a descending sort that stops after 100 rows |
| huge `range {i:>=half} sort i:1 limit 100` (p50) | 1.16× | 1.09× | 1.33× | 250k index entries walked, top 100 |
| medium `insert_one` (p50) | 1.18× | 1.16× | 1.18× | a single-document write |

The rows KryptonDB wins by the widest margin are the ones its design is for:
`create index {g:1}` at small scale (**11.40×**), `count {i:>=half}` at medium
(**6.52×**), `$match+$count` over a scan at medium (**6.47×**), and
`forkDatabase` of a 500k-document database (**4682×**), which has no mongod
equivalent because mongod has to copy.

## The two rows a previous run read as losses, and what changed

An earlier build of this tree read two rows below 1.00×:

| row | before | now |
|---|---:|---:|
| huge `$lookup+$count orders→users` (p50) | 0.93× | **2.92×** |
| huge `project {g,s}` (p50) | 0.90× | **1.01×** (1.25× focused) |

**`$lookup` immediately followed by `$count` no longer joins.** The stage
answers exactly one document per input document, so a `$count` that follows it
counts the same rows with or without the join. When those two stages are
adjacent and the `$lookup` carries no `let` and no sub-pipeline, the server now
validates the stage, reads the foreign collection — so every error the join
would have raised still surfaces — and leaves the documents alone. The scale
of the win is the size of the join it skips: 2.92× at 500k orders, 3.62× at
50k, 4.88× at 1k.

**The projected-range row is the one shape where the two servers are close.**
It walks 250k index entries and returns the first 10,000 with two of seven
fields projected. The focused harness (`bench_per_op_weak.py`, twenty samples
in five alternating rounds) reads it at 1.25×; the matrix reads it at 1.01×
with one sample at 0.82×.

## The rows measured on their own

`bench_per_op_weak.py` re-measures the single-document, single-query and
narrow-sort rows with five alternating rounds inside the budget, against the
`ping` floor that separates the round trip from the work
(`per-op-weak-rows-raw.txt`). It was pinned to two of the four cores and
niced; it started at load 1.04.

| shape | mongod 9.0.9 | KryptonDB 1.0.0 | ratio |
|---|---:|---:|---:|
| small `find_one` (p95) | 187.0 µs | **189.2 µs** | **0.99×** |
| huge `ping` (the round-trip floor) | 80.4 µs | **80.7 µs** | **1.00×** |
| huge `insert_one` (p50) | 190.2 µs | **153.6 µs** | **1.24×** |
| medium `insert_one` (p50) | 112.9 µs | **97.4 µs** | **1.16×** |
| huge `range {i:>=half} sort i:1 limit 100` (p50) | 223.6 µs | **172.9 µs** | **1.29×** |
| medium `sort s:-1 limit 100` (p50) | 11.39 ms | **7.07 ms** | **1.61×** |
| huge `project {g,s} i:>=half limit 10000` (p50) | 15.19 ms | **12.18 ms** | **1.25×** |

The single-document rows sit on the round-trip floor: the `ping` row reads
1.00×, and a `find_one` at the small scale is within a percent of it. That is
the expected shape — once the round trip dominates, the server's own work is
not what the row measures.

## Reproducing it

```sh
cargo build --release -p kryptondb-cli --example bench_parity --bins
docker run -d --name ref -p 27099:27017 mongo:9.0.9
./target/release/kryptondb run --port 27199 --bind 127.0.0.1 --no-socket &

for i in 1 2 3; do
  ./target/release/examples/bench_parity \
      --kryptondb mongodb://127.0.0.1:27199 --mongo mongodb://127.0.0.1:27099 \
      --scales 1000,50000,500000 \
      --out scripts/perf-campaign/results/2026-12-12/per-op-run$i.md
done
target/bench-venv/bin/python scripts/perf-campaign/per_op_medians.py \
    --results-dir scripts/perf-campaign/results/2026-12-12
target/bench-venv/bin/python scripts/perf-campaign/bench_per_op_weak.py \
    --rounds 5 --kryptondb-port 27199 --mongo-port 27099 \
    --out scripts/perf-campaign/results/2026-12-12/per-op-weak-rows-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/check_per_op_matrix.py \
    --results-dir scripts/perf-campaign/results/2026-12-12
```

`check_per_op_matrix.py` re-derives the row count, the counts above and below
1.00, the losing rows' median/minimum/maximum, the lowest single measurement
and the focused re-measurement from the raw files in this directory, so this
page cannot drift from the measurement it describes.
