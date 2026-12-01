# Local branch fan-out comparison (2026-11-27)

## Result

This is a same-host, disposable-fixture workload comparison. In this run, KryptonDB
completed fixture branch creation, one insert in every branch, and cleanup
faster than a local MongoDB copy workflow at all three tested fan-out levels.
The result supports the local branch-fan-out hypothesis; it is not a general
MongoDB speed claim or a production capacity guarantee.

| Concurrent branches | Backend | Branch creation (ms) | Worker writes (ms) | Cleanup (ms) | Full measured lifecycle (ms) |
|---:|---|---:|---:|---:|---:|
| 1 | KryptonDB | 0.64 | 0.62 | 3.89 | 5.12 |
| 1 | MongoDB | 36.62 | 1.22 | 3.20 | 41.39 |
| 10 | KryptonDB | 2.57 | 2.67 | 32.87 | 39.48 |
| 10 | MongoDB | 105.50 | 6.36 | 26.25 | 138.53 |
| 100 | KryptonDB | 22.71 | 25.23 | 327.67 | 379.35 |
| 100 | MongoDB | 1,196.94 | 64.09 | 270.45 | 1,537.21 |

Each value is the median of three runs. At 100 branches, KryptonDB was about 4.1×
faster for the measured lifecycle, though its concurrent drop phase took longer
than MongoDB's (328 ms vs 270 ms). Branch creation was the largest measured
difference (23 ms vs 1,197 ms).

Observed full-lifecycle ranges across the three runs were 4.96–5.36 ms for KryptonDB
and 36.36–44.68 ms for MongoDB at one branch; 37.79–41.45 ms and
137.90–161.31 ms at ten branches; and 373.94–383.03 ms and
1,523.11–1,548.47 ms at 100 branches.

Creation-time RSS change (process RSS after branch creation minus the baseline
RSS before it) was:

| Concurrent branches | KryptonDB range (MiB) | MongoDB range (MiB) |
|---:|---:|---:|
| 1 | 0.0–0.1 | 4.6–16.8 |
| 10 | 0.0 | 34.4–125.4 |
| 100 | 0.0 | 415.2–888.5 |

These are the observed ranges across three sequential runs on a reused server.
MongoDB retained cache allocations after branch drops, which changed the
baseline for later samples; treat the RSS figures as directional only.

## Method

- KryptonDB binary reporting version `1.0.0` and standalone MongoDB `8.3.9` ran on the same
  Manjaro Linux host (kernel `7.2.9`, Intel i7-7700K, 4 cores/8 threads, 32 GiB
  RAM); PyMongo `4.18.2` drove both servers. The separate shell recipe smoke
  used `mongosh` `2.8.2`; lifecycle tests use MongoDB Rust driver `2.8.2`.
- Fixture: 10,000 documents, each with a 128-byte payload, one collection, and
  the same `tenant_1` secondary index. Every branch was checked for the full
  fixture, the inherited index, and its own marker document.
- KryptonDB used `forkDatabase`. MongoDB used `$out` into a new database and created
  the same secondary index for each copy. MongoDB's `$out` copies documents;
  the explicit index build makes the fixture shape comparable.
- Branches were requested concurrently (1, 10, or 100 worker threads). The
  measured lifecycle includes branch creation, one marker insert per branch,
  and database drops. It excludes server startup, fixture load/index setup,
  and post-operation correctness checks.
- The same server process was reused across fan-out levels within each repeat.
  RSS deltas are therefore indicative only: MongoDB retains cache allocations
  after drops, and the incremental RSS varied substantially across repeats.
  Do not use these samples as memory capacity estimates.

Raw rows are in [`branch-fanout.jsonl`](branch-fanout.jsonl). Reproduce with:

```bash
cargo build --release --locked -p kryptondb-cli
python3 scripts/perf-campaign/branch_fanout.py \
  --docs 10000 --payload-bytes 128 --branches 1,10,100 --repeats 3 \
  --output scripts/perf-campaign/results/$(date +%F)/branch-fanout.jsonl
```

Requirements: local `mongod`, Python 3, PyMongo 4.x, Linux `/proc` for RSS
sampling, and permission to bind loopback ports. Results are host- and load-
specific. Repeat on representative CI hardware and real team fixtures before
using them for a product-level performance claim.
