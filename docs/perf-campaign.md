# Performance measurements

KryptonDB is measured against a live mongod on the same host, one workload at
a time, with the method written down and the raw output committed beside the
numbers. This page says how that is done, what the current campaign recorded,
and how to reproduce it.

## The current campaign

The reference campaign is `scripts/perf-campaign/results/2026-12-13/`: 22
workloads at 1,000 / 50,000 / 500,000 documents, measured against **mongod
9.0.9** on a 4-core Linux host.

* **Every row is the shipped default.** KryptonDB is started with **no store
  flag**, which means **in-memory**: nothing is written to disk and a restart
  clears databases and branches.
* **The opt-in store is measured on its own.** The workflow record carries two
  extra cold-start rows in the **durable** mode (`--data-dir`, durability level
  `buffered`), so what enabling it costs and buys is a committed number. The
  per-operation matrix is the default mode only.
* Each scale is measured **twice per run** — once with KryptonDB running
  first and once with mongod running first — so neither server keeps the
  warm host. Every row is the median of its two orders inside a run, and the
  table's median column is the median across three runs.
* The harness refuses to start above a load of 0.6 × the core count (2.40 on
  that host). Each run started at 0.67, 1.00 and 1.03.
* **64 rows, all 64 at or above 1.00×.** The median of the 64 row medians is
  1.64×, with 35 rows at or above 1.50× and 28 at or above 2.00×. The results
  are in
  [`per-op-matrix.md`](../scripts/perf-campaign/results/2026-12-13/per-op-matrix.md),
  the per-row medians in `per-op-matrix-raw.md`, the three runs in
  `per-op-run{1,2,3}.md`, and the focused re-measurement of the single-query
  rows in `per-op-weak-rows-raw.txt`.

**The closest rows** are named in the record and repeated here as measured:

| row | median | range across runs | what it is |
|---|---:|---:|---|
| small `sort s:-1 limit 100 (p50)` | **1.06×** | 1.06×–1.17× | an in-memory sort that stops after 100 rows |
| huge `range {i:>=half} sort i:1 limit 100 (p50)` | **1.08×** | 1.08×–1.13× | a range read sorted by the index |
| huge `sort s:1 no limit (p50)` | **1.11×** | 1.07×–1.11× | an in-memory sort of 500,000 documents |

No row and no single measurement behind the medians is below parity, and
`dropDatabase` — the row a burst can make expensive if the free lands on the
command path — reads **2.05×** at 500,000 documents, **2.83×** at 50,000 and
**4.21×** at 1,000, because the drop hands the state to an unbounded retire
queue and the reaper frees it off the command path.

## The harnesses

| what | where | what it answers |
| --- | --- | --- |
| the per-operation matrix | `crates/kryptondb-cli/examples/bench_parity.rs` | how fast is one operation, at three scales, against mongod on the same host |
| the workflow measurement | `scripts/perf-campaign/workflow_bench.py` | how long a worker waits for its own copy of a fixture and how long a parallel suite takes, against mongod on the same host |
| the semantic differential | `scripts/perf-campaign/ci_differential.py` | does KryptonDB answer the same as a live mongod, case by case; it fails on any semantic difference |
| the folded measures | `scripts/perf-campaign/per_op_medians.py`, `bench_per_op_weak.py`, `check_per_op_matrix.py`, `check_workflow_record.py` | the medians, the focused single-query rows, and a re-derivation of every count in the record from the raw files |
| the surface probes | `scripts/perf-campaign/check_*.py`, `probe_*.py` | what the command, stage, operator and index-option surface covers, and what each server refuses |

The differential harness is the compatibility check that does not depend on
reading source: every case is sent to both servers and the answers are
compared. It runs against mongod 9.0.9 and reports no divergence; the cases
it does not match are recorded as known gaps or deliberate differences, each
with its reason, in
[`differential-raw.txt`](../scripts/perf-campaign/results/2026-12-13/differential-raw.txt).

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
* **Losses stay in.** A row that loses to mongod is printed in the matrix, in
  the README and here, with its ratio.
* **One host, one server version.** A different machine or mongod release can
  move these numbers. Nothing here is a claim about general throughput, and
  an operation row is not end-to-end evidence: the
  [workflow measurement](#the-workflow-measurement) is what answers startup
  and test-suite wall time.

## Reproducing it

```sh
cargo build --release -p kryptondb-cli --example bench_parity --bins
mongod --dbpath ~/.capy/work/mongod-bench/db --port 27099 --bind_ip 127.0.0.1 --fork
scripts/perf-campaign/per-op-campaign.sh 3

target/bench-venv/bin/python scripts/perf-campaign/per_op_medians.py \
    --results-dir scripts/perf-campaign/results/<date>
target/bench-venv/bin/python scripts/perf-campaign/bench_per_op_weak.py \
    --rounds 5 --kryptondb-port 27199 --mongo-port 27099 \
    --out scripts/perf-campaign/results/<date>/per-op-weak-rows-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/check_per_op_matrix.py \
    --results-dir scripts/perf-campaign/results/<date>
```

`per-op-campaign.sh` starts the server itself, refuses to run if anything
else already listens on the port, checks that the pid it started is the one
serving it, and writes the binary's digest, its size, that pid and the start
time to `server-identity.txt` beside the run files — a campaign cannot
silently measure a process from an earlier session.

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

## The workflow measurement

The operation rows answer "how fast is one command". A worker that needs its
own copy of a fixture asks two other questions: how long until that copy
answers a read, and how long a suite takes when many workers each need one.
`scripts/perf-campaign/workflow_bench.py` measures both against mongod 9.0.9
on the same host, starting every server itself, from a process that has never
served a benchmark.

* **Cold startup** — from starting the server process to the first document
  read answered on a fresh copy of the seeded fixture, with a new process and
  an empty directory per measurement. The default mode holds nothing, so
  KryptonDB loads the fixture in that window with its own `--seed`; mongod
  loads the same files and builds its indexes, which is what a fresh CI host
  does. Two further cold rows run in the opt-in durable mode: an empty store,
  whose seed is written through the log, and a store that already holds the
  fixture against a mongod dbpath that holds it — the restored-image case on
  both sides.
* **Warm startup** — the server is already running and holds the template:
  copy, then first read, twelve samples per order.
* **The suite** — one fixed pymongo suite, the same code for both servers and
  parameterised only by URI, run as 1, 10 and 50 worker processes, each on its
  own copy, with setup and teardown inside the wall time.

The fixture is app-shaped: **50,000 documents** across users, orders and
sessions, eight secondary indexes, dates, arrays and nested documents, and a
**70-operation** mix of point reads, range reads, a small aggregation and
writes. KryptonDB's copy is `forkDatabase` on the template, which inherits the
indexes; mongod's is `$out` per collection plus a rebuild of every index.

The [record](../scripts/perf-campaign/results/2026-12-13/workflow-bench.md) holds the full tables, the
phase breakdown and the raw files. Medians of three runs, both orders inside
each run:

| | KryptonDB | mongod 9.0.9 | median |
|---|---:|---:|---:|
| cold start to first read, empty host | 606 ms | 2260 ms | **3.77×** |
| warm: copy, then first read | 0.479 ms | 344 ms | 681× |
| suite, 1 worker | 157 ms | 514 ms | **3.21×** |
| suite, 10 workers | 351 ms | 1490 ms | **4.13×** |
| suite, 50 workers | 1566 ms | 7124 ms | **4.55×** |
| setup share of a worker's own run | about 1% | 69%–86% | |

In the opt-in durable mode, two cold rows of its own:

| | KryptonDB | baseline | median |
|---|---:|---:|---:|
| cold start, `--data-dir`, empty store | 669 ms | 606 ms, the default mode | **0.91×** |
| cold start, `--data-dir`, the fixture already in the store | 135 ms | 789 ms, mongod dbpath holding it | **5.84×** |

A ratio in that second table is the baseline's time divided by the durable
mode's, so 0.91× is the price of keeping the data (about 10% on a cold start)
and 5.84× is what a restored store buys: its checkpoint carries the built
index levels, so the restart installs them instead of rebuilding them. Its durability level is `buffered`: a
write's log buffer reaches the operating system within 100 ms, so a crash can
lose the last moment of acknowledged writes.

The win is the copy, not the queries, and on this host the queries are not a
loss either: every one of the mix's seven shapes reads between 1.04× and
1.55× on its median, including the filter-on-one-field-plus-sort-on-another
shape the mix runs 20 times per worker, which plans the filter's index and
sorts its matches (0.211 ms against mongod's 0.358 ms). Each shape is timed one call at a time
with the two servers interleaved and the order alternating, because a window
of a few hundred repetitions is one sample of a host that moves more than the
gap between the servers on a sub-millisecond row. No startup or suite row in
the workflow record loses to mongod.

**What it does not answer.** The fixture is generated, not a real team's
suite, so the mix's composition decides how much of the suite is setup; the
host is four cores and fifty workers oversubscribe it; the durable rows run at
the `buffered` level, so a crash can lose the last moment of acknowledged
writes, and no row measures the `fsync` level or cuts power. Nothing here
covers failing tests, partial suites or cleanup after a killed worker.

**Reproducing it.**

```sh
cargo build --release -p kryptondb-cli
python3 -m venv ~/.capy/work/benchvenv
~/.capy/work/benchvenv/bin/pip install "pymongo>=4.6,<5"

~/.capy/work/benchvenv/bin/python scripts/perf-campaign/workflow_bench.py run \
    --kryptondb-bin target/release/kryptondb \
    --mongod-bin /path/to/mongod-9.0.9/bin/mongod \
    --scales 1,10,50 --runs 3 --warm-samples 12 \
    --out-dir scripts/perf-campaign/results/2026-12-13
~/.capy/work/benchvenv/bin/python scripts/perf-campaign/workflow_bench.py shapes \
    --kryptondb-bin target/release/kryptondb \
    --mongod-bin /path/to/mongod-9.0.9/bin/mongod \
    --out-dir scripts/perf-campaign/results/2026-12-13
~/.capy/work/benchvenv/bin/python scripts/perf-campaign/workflow_bench.py summarize \
    --out-dir scripts/perf-campaign/results/2026-12-13
~/.capy/work/benchvenv/bin/python scripts/perf-campaign/check_workflow_record.py \
    --results-dir scripts/perf-campaign/results/2026-12-13
```

The checker re-derives every number in the record from `workflow-raw.jsonl`
and `workflow-mix-shapes.jsonl` and fails on disagreement.

## v1.2.0 verification summary

Pre-release verification of the `v1.2.0` branch against a live **mongod 9.0.9**
on the same host recorded the following **3-run medians** in default in-memory
mode (with durable crash recovery exercised separately):

* **Per-operation parity matrix:** all **64/64 rows at or above 1.1×**, with a
  median ratio of **1.63×**. The previously tight projection row
  `huge | project {g,s} i:>=half limit 10000` measured **1.64×**.
* **O(write-set) multi-document transaction commit (1k / 10k / 100k docs):**
  **0.253 / 0.222 / 0.405 ms** versus mongod 9.0.9's **0.388 / 0.397 / 0.966 ms**
  (**1.53× / 1.79× / 2.39× faster**).
* **`$lookup` join acceleration (10k × 10k):** pipeline `$lookup` measured
  **83.0 ms** versus **282.6 ms** (**3.41× faster**; pipeline + `$count`
  **3.85× faster**), and `localField`/`foreignField` `$lookup` measured
  **47.5 ms** versus **56.2 ms** (**1.18× faster**).
* **Multi-client concurrency:** 4-thread mixed workload measured **1.02×**
  (**6,121** vs **5,994 ops/s**, up from 0.65× in v1.1.1); 4-process mixed
  workload measured **1.16×** (**25,366** vs **21,822 ops/s**).
* **Memory and branching:** 500,000-document marginal RSS held stable at
  **334 B/doc** (down from 530 B/doc in v1.1.1), and 30-branch copy-on-write
  fan-out measured **1.39× faster** than mongod's copy-based workflow.
* **Drivers & crash durability:** Python, Node.js, and Go drivers returned
  identical results across the verification suite, `ci_differential.py` passed
  **694/694** in both in-memory and durable modes, and forced `SIGKILL`
  restarts followed by `kryptondb fsck` verified store integrity cleanly.

## v1.2.1 read-path note

The maintenance release changed one measured read shape. A find sorted on
`_id` used to sort the matched documents in memory; it now walks the primary
key, in either direction, with `skip` and `limit` folded into the scan and its
bounds taken from an `_id` predicate. At 200,000 documents,
`find({}).sort({_id: 1}).limit(5)` measured **35.7 ms** before the change and
**0.20 ms** after it, against **0.24 ms** for mongod 9.0.9 on the same machine
and build (median of seven, the two engines measured back to back). A
collection with a collation walks the same way in collator order, and the
`_id` walk stands down in favour of the blocking sort when the filter is
selective enough that sorting is cheaper — the break-even rule a secondary
sort index already used.

The per-operation and workflow figures above are the 1.2.0 record. The other
changes in 1.2.1 are correctness and compatibility work, and this release did
not re-measure them.
