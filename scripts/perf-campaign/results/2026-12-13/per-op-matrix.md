# The per-op matrix against mongod 9.0.9

**What this measures.** One MongoDB driver, one client, one host, the same
twenty-two workloads at three scales (1,000 / 50,000 / 500,000 documents),
each scale measured **twice per run — once with KryptonDB running first and
once with mongod running first** — so neither server keeps the warm host.
Every row is the median of its two orders inside a run; the table's median
column is the median across three runs.

| | |
|---|---|
| Reference | mongod **9.0.9**, `127.0.0.1:27099`, standalone, no auth, the 9.0.9 Linux build, on the same host |
| KryptonDB | the **1.1.1** release binary built from this tree, on `127.0.0.1:27199`, started with **no store flag** — the shipped default; `kryptondb --version` reports **KryptonDB 1.1.1** and `buildInfo` reports **9.0.9** |
| What was measured | `server-identity.txt`: `sha256 b656c6c61f5e93f7d0eabef41f9f1f44fcc914c4375f4517e30a869dace61413`, **29888536 bytes**, pid **2976**, started **2026-12-13T12:51:36Z** — written by the runner that started the server, so the numbers below belong to that binary and no other |
| KryptonDB mode | **in-memory**: nothing is written to disk, and a restart clears databases and branches. The opt-in store (`--data-dir`) is not measured here |
| Harness | `crates/kryptondb-cli/examples/bench_parity.rs`, three scales, each measured in BOTH orders; each row's sample count is chosen from its own measured cost (see "How many samples each row takes") |
| Runner | `scripts/perf-campaign/per-op-campaign.sh`: it starts the server, refuses a port something else already listens on, checks that the pid it started is the one serving the port, and records the identity above |
| Raw output | `per-op-run{1,2,3}.md` (the three runs), `per-op-matrix-raw.md` (per-row medians, written by `per_op_medians.py`), `per-op-weak-rows-raw.txt` (the focused re-measurement, written by `bench_per_op_weak.py`) |
| Also here | `check-suite-raw.txt` (the `check_*.py` suite), `differential-raw.txt` (the 694-case differential, both modes) |
| Host | **4 cores**, 16,017 MB RAM, cloud VM, nothing else of ours running |
| Load budget | `bench_parity` refuses to start above 0.6 × cores = **2.40** on this host |
| Load at start | **0.67**, **1.00**, **1.03** (runs 1, 2, 3) — every run started inside the budget |
| Date | 2026-12-13 |

## The matrix

**64 rows, all 64 at or above 1.00×.**

| | |
|---|---:|
| rows at or above 1.00× | **64** |
| rows below 1.00× | **0** |
| rows at or above 1.50× | 35 |
| rows at or above 2.00× | 28 |
| median of the 64 row medians | **1.64×** |
| single measurements below 1.00× (of 192) | **0** |
| closest row | **1.06×** — small `sort s:-1 limit 100 (p50)` (`1.3 ms` against mongod's `1.4 ms`) |

Every row is above parity on this host and no single measurement behind them
is below 1.00×, which is what a sample count chosen from each row's own cost
buys: a row read five times is a five-sample p50 of the host, not of the
servers. The six closest rows, median and spread across the three runs:

| row | median | min | max | what it is |
|---|---:|---:|---:|---|
| small `sort s:-1 limit 100 (p50)` | 1.06× | 1.06× | 1.17× | an in-memory sort that stops after 100 rows |
| huge `range {i:>=half} sort i:1 limit 100 (p50)` | 1.08× | 1.08× | 1.13× | a range read sorted by the index |
| huge `sort s:1 no limit (p50)` | 1.11× | 1.07× | 1.11× | an in-memory sort of the whole collection |
| huge `delete_many 10% of docs` | 1.13× | 1.12× | 1.15× | a multi-document delete |
| huge `sort i:-1 limit 100 (p50)` | 1.18× | 1.14× | 1.19× | a descending index walk that stops after 100 rows |
| small `insert_one (p50)` | 1.18× | 1.18× | 1.24× | a single-document write |

The rows KryptonDB wins by the widest margin are the ones its design is for: `forkDatabase 500k (O(1) COW)` at huge (**2883.41×**), `$match+$count over a scan (p50)` at huge (**36.35×**), `create index {g:1}` at small (**23.32×**), `$match+$count over a scan (p50)` at medium (**21.20×**), `create index {i:1}` at small (**9.87×**) and `$lookup+$count orders→users (p50)` at small (**7.44×**).

**`dropDatabase`.** A drop is a catalog operation: the database leaves the
catalog, the watchers are told, and the state is handed to the retire queue,
whose reaper frees it in bounded batches off the command path. That queue is
unbounded, so a reaper that is busy — the sweep measures this row once per
suite run, right after four full in-memory sorts — defers the free rather than
moving it onto the command path, and the drop's cost does not follow the size
of the database it drops. It reads **4.21×** at 1,000 documents (`209 µs` against
mongod's `877 µs`), **2.83×** at 50,000 (`384 µs` against `1.1 ms`) and **2.05×** at 500,000 (`202 µs`
against `413 µs`).

**The top-k sort row.** A descending sort on a string field that stops after
100 rows reads **1.44×** at the medium scale (1.38×–1.75×), 1.06× at the small
scale and 1.23× at the huge scale, on 76, 1000 and 20 samples an order — a count
chosen from the row's own cost, because a 10 ms call sampled ten times is a
ten-sample p50 of the host and moved the row by thirty percent between runs.

## The rows measured on their own

`bench_per_op_weak.py` re-measures the single-document, single-query and
narrow-sort rows with nine alternating rounds inside the budget, against the
`ping` floor that separates the round trip from the work
(`per-op-weak-rows-raw.txt`). The sub-millisecond shapes take **2,000 samples
a round** and the ones whose single call costs ~200 ms take twenty, and every
corpus is seeded once before the rounds instead of inside them — re-seeding in
the measured window retires the previous state on KryptonDB and hands its
reaper a free to do while the p95 is being sampled, which is a cost of the
harness's ordering rather than of the read. Host: 4 cores, 16017 MB RAM (14997 MB available at start, 0 MB swap in use); load 0.78/0.96/0.77. This run was pinned to cores [0, 1] (of 4), niced, and its own peak RSS was 30 MB.

| shape | mongod 9.0.9 | KryptonDB 1.1.1 | ratio |
|---|---:|---:|---:|
| small `find_one` (p95) | 181.5 µs | **142.0 µs** | **1.28×** |
| huge `ping` (the round-trip floor) | 79.5 µs | **72.7 µs** | **1.09×** |
| huge `insert_one` (p50) | 95.5 µs | **88.1 µs** | **1.08×** |
| medium `insert_one` (p50) | 100.7 µs | **84.9 µs** | **1.19×** |
| huge `range {i:>=half} sort i:1 limit 100` (p50) | 201.7 µs | **171.8 µs** | **1.17×** |
| medium `sort s:-1 limit 100` (p50) | 13078.6 µs | **8687.6 µs** | **1.51×** |
| huge `project {g,s} i:>=half limit 10000` (p50) | 19446.1 µs | **13702.3 µs** | **1.42×** |

Every row in this pass is above parity, including the round-trip floor
(`ping`), which carries no work on either side and still moves by tens of
percent between attempts.

## How many samples each row takes

A row's count comes from its own measured cost, not from its scale: one timed
call picks it, aiming at about a second of work per order, never fewer than
twenty calls and never more than a thousand (`samples_for` in
`crates/kryptondb-cli/examples/bench_parity.rs`). A seventeen-millisecond
projected read measured five times is a five-sample p50 of a host that moves
by more than the difference between the servers, which is how a row that wins
can read below parity on one run and far above it on the next. The counts run
1 used, written into the run file by the harness and re-derived from it by
`check_per_op_matrix.py`:

| row | samples per order |
|---|---:|
| small `range {i:>=half} sort i:1 limit 100 (p50)` | **1000** |
| small `sort i:-1 limit 100 (p50)` | **1000** |
| small `count {i:>=half} (p50)` | **1000** |
| small `distinct g (p50)` | **1000** |
| small `$group 100 buckets (p50)` | **1000** |
| small `$match+$count over a scan (p50)` | **1000** |
| small `update_many 10% of docs (p50)` | **1000** |
| small `$lookup+$count orders→users (p50)` | **1000** |
| small `project {g,s} i:>=half limit 10000 (p50)` | **1000** |
| small `sort s:-1 limit 100 (p50)` | **1000** |
| small `sort s:1 no limit (p50)` | **435** |
| medium `range {i:>=half} sort i:1 limit 100 (p50)` | **1000** |
| medium `sort i:-1 limit 100 (p50)` | **1000** |
| medium `count {i:>=half} (p50)` | **1000** |
| medium `distinct g (p50)` | **226** |
| medium `$group 100 buckets (p50)` | **131** |
| medium `$match+$count over a scan (p50)` | **1000** |
| medium `update_many 10% of docs (p50)` | **102** |
| medium `$lookup+$count orders→users (p50)` | **58** |
| medium `project {g,s} i:>=half limit 10000 (p50)` | **58** |
| medium `sort s:-1 limit 100 (p50)` | **76** |
| medium `sort s:1 no limit (p50)` | **20** |
| huge `range {i:>=half} sort i:1 limit 100 (p50)` | **1000** |
| huge `sort i:-1 limit 100 (p50)` | **1000** |
| huge `count {i:>=half} (p50)` | **1000** |
| huge `distinct g (p50)` | **24** |
| huge `$group 100 buckets (p50)` | **20** |
| huge `$match+$count over a scan (p50)` | **1000** |
| huge `update_many 10% of docs (p50)` | **20** |
| huge `$lookup+$count orders→users (p50)` | **20** |
| huge `project {g,s} i:>=half limit 10000 (p50)` | **84** |
| huge `sort s:-1 limit 100 (p50)` | **20** |
| huge `sort s:1 no limit (p50)` | **20** |

## Reproducing it

```sh
cargo build --release -p kryptondb-cli --example bench_parity --bins
mongod --dbpath <dbpath> --port 27099 --bind_ip 127.0.0.1 &
scripts/perf-campaign/per-op-campaign.sh 3
target/bench-venv/bin/python scripts/perf-campaign/per_op_medians.py \
    --results-dir scripts/perf-campaign/results/2026-12-13
target/bench-venv/bin/python scripts/perf-campaign/bench_per_op_weak.py \
    --rounds 9 --kryptondb-port 27199 --mongo-port 27099 \
    --out scripts/perf-campaign/results/2026-12-13/per-op-weak-rows-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/check_per_op_matrix.py \
    --results-dir scripts/perf-campaign/results/2026-12-13
```

`check_per_op_matrix.py` re-derives the row count, the counts above and below
1.00, the closest rows' median/minimum/maximum, the lowest row, the focused
re-measurement, the sample count of every row, the identity of the server the
runs measured, and the figures the front page and the other pages repeat from
this record. A number that stops matching the raw output fails the check.
