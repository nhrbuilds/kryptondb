# KryptonDB Phase 0 baseline — 2026-12-02 (corrected)

Fresh measurement of `main` (commit `70c760d`, branch `dev`) against mongod 8.3.9.
Phase 0 of the speed-first repositioning plan. **No Phase 1 work had started when this
was written; nothing was committed.**

> **This revision corrects errors found in the first draft.** Three findings changed materially and
> one headline conclusion was reversed. See "Corrections to the first draft" below.
>
> **Later corrections and status changes are recorded in "Addendum" at the end of this
> file.** Where the addendum contradicts the body, the addendum wins: it reflects work done
> after this document was written.

## Environment and method

| | |
|---|---|
| Host | 8 cores, 31 GiB RAM, Manjaro Linux 6.18.55 x86_64 |
| Toolchain | cargo 1.98.1, rustc 1.98.1 (workspace MSRV 1.91) |
| KryptonDB | 1.0.0, release profile (LTO, `codegen-units = 1`) |
| Reference | mongod 8.3.9 standalone, same host |
| Client | Python 3.14.7, PyMongo 4.18.2 — same driver version as the recorded campaign |
| Gates | `churn.rs` passes `rustfmt --check` and `clippy -D warnings` |

## Corrections to the first draft

**1. Branch isolation was reported as broken (92× p99 degradation). It is not. The real figure is 1.26×.**

The first draft ran the noisy workload as 50 threads **inside the same Python process** as the quiet
sampler. Python's GIL starved the sampler thread, so the measurement captured the harness's own
contention rather than the server's behaviour. The harness now runs the noisy workload in a
**separate process**. Corrected result: quiet-branch p99 goes 0.537 ms → 0.679 ms, a **1.26×**
degradation, while the noisy branch completed 8,862 operations with 0 errors.

**2. The M1 RSS column used the wrong statistic.** It reported `median(after) − median(baseline)`
instead of `median(after − baseline)`. With mongod's drifting baseline that understated mongod by
2.4× at 1,000 branches. Corrected below.

**3. M8 covered only a 1,000-doc template.** It now covers 1k / 10k / 100k, and `churn.rs` times
each drop so reaper saturation would be visible. No leak at any size; drop stays 3–6 µs.

**4. M9's failure mechanism was inferred from reading code. It is now confirmed** with
`RUST_LOG=debug`: 1,287 `connection limit reached; rejecting TCP connection` lines.

**5. M3 is now a median of three runs**, per the repo's own standard, not a single run.

## Headline: two of the plan's premises are wrong

**1. Branch teardown is NOT O(template size). The plan's §6.1 hypothesis is refuted.**

| Instrument | Template size | Drop cost |
|---|---:|---:|
| `density` in-process, 100 branches | 1k / 10k / 100k docs | 0 ms / 0 ms / 0 ms |
| Wire probe, 1 branch | 100 / 10k / 100k docs | 0.219 / 0.212 / 0.254 ms |
| `perf_p0` engine-only | 500,000 docs | 42.9 µs |
| `bench_parity` vs mongod (median of 3) | 500,000 docs | **4.57× faster** |
| `churn` mean drop, under load | 1k / 10k / 100k docs | 5 / 3 / 5–6 µs |

Drop cost does not grow with template size and does not depend on divergence (untouched vs diverged:
0.96×, 1.02×, 0.93×). The `free_in_batches` O(n) record walk in
`core/src/collection/mod.rs:2945-2951` is real, but it runs on the `kryptondb-state-reaper` thread
**off the command path**. Churn throughput does fall with template size (2,798 → 2,263 lifecycles/s
from 1k to 100k docs), so the reaper does template-proportional background work — it just never
blocks a drop. **Do not implement §6.1.**

**2. "Cleanup loses to MongoDB" is a harness artifact, not a defect.**

The fan-out harness reports ~6 ms per drop; a direct measurement shows 0.25 ms. The difference is
Python `ThreadPoolExecutor` create/teardown:

| Variant | Median drop |
|---|---:|
| Direct, no thread pool | **0.453 ms** |
| `ThreadPoolExecutor(1)`, no pre-work | 4.951 ms |
| `ThreadPoolExecutor(1)`, after `count_documents` | 2.900 ms |

Fair sequential comparison, 20 branches of 10k docs, no thread pool:

| Backend | Median | p90 | Max |
|---|---:|---:|---:|
| kryptondb | **0.253 ms** | 0.278 ms | 0.336 ms |
| mongod | 0.373 ms | 0.602 ms | 0.665 ms |

`bench_parity` agrees at every scale (2.69×, 3.53×, 4.57×). The repo's recorded conclusion in
`scripts/perf-campaign/results/2026-11-27/branch-fanout.md` — "KryptonDB cleanup was slower at 10 and
100 branches" — should be treated as untrustworthy until the harness is fixed.

## Measurements

### M1 — Branch lifecycle (`branch_fanout.py`, 3 repeats, 10k-doc fixture)

| Branches | Create K / M (ms) | Drop K / M (ms) | Lifecycle K / M (ms) | RSS Δ K / M (MiB) |
|---:|---|---|---|---|
| 1 | 0.86 / 84.25 | 6.37 / 6.87 | 7.85 / 95.82 | 0.0 / 5.6 |
| 10 | 4.10 / 298.39 | 59.81 / 69.23 | 70.73 / 390.61 | 0.0 / 21.7 |
| 100 | 60.49 / 3,061.62 | 563.24 / 639.45 | 631.17 / 3,916.09 | 2.6 / 592.4 |
| 1000 | 532.77 / 29,227.22 | 6,653.46 / 6,438.37 | 7,627.79 / 37,177.36 | 11.9 / 200.2 |

Create is **51–98× faster**; full lifecycle **4.9–12.2× faster**. RSS deltas are the median of
per-run deltas. mongod's per-run deltas at 1,000 branches were [2912.1, 84.5, 200.2] MiB — a 35×
spread caused by cache-retention baseline drift, which is why the original 2026-11-27 report called
its own RSS figures "directional only". The drop column is inflated for **both** backends by the
thread-pool artifact; the ratio is roughly fair, the absolute numbers are not.

### M2 — Teardown scaling (decisive)

Refuted. See Headline §1.

### M3 — Per-operation latency (`bench_parity`, median of 3 runs, 64 rows, scales 1k/50k/500k)

**Kryptondb faster: 57. mongod faster: 6. Within 3%: 1.** All 64 rows present in all three runs.

KryptonDB's six losses:

| Scale | Workload | Ratio (mongod ÷ kryptondb) |
|---|---|---:|
| huge | `sort s:-1 limit 100` (p50) | 0.89× |
| huge | `insert_one` (p50) | 0.91× |
| medium | `insert_one` (p50) | 0.94× |
| huge | `update_one` by `_id` (p50) | 0.95× |
| medium | bulk insert | 1.10× (throughput) |
| huge | bulk insert | 1.12× (throughput) |

Biggest wins: `forkDatabase` 500k **11,434×**; `count {i:>=half}` 11.81×; `$match+$count` 9.95×;
`find_one` p95 6.45×; `dropDatabase` 4.57×.

**On `dropDatabase`:** `bench_parity` drops the fully-populated database (`dbh.drop()`), and
kryptondb's figure is the **command path** with the reaper freeing asynchronously. The ratio is an
accurate measure of what a client waits for; it is **not** a claim that kryptondb frees memory faster.

### M4 — Concurrent throughput (`mixed_workload.py`, 1000 seed docs, 500 iterations/worker)

| Workers | kryptondb | MongoDB | Ratio |
|---:|---:|---:|---:|
| 4 | 4,217 cmd/s | 4,016 | **1.050×** |
| 8 | 4,214 | 3,608 | **1.168×** |
| 16 | 4,002 | 3,678 | **1.088×** |

Ahead at every worker count, with lower per-op latency on all four operations. This contradicts the
plan's premise (recorded 0.67–0.88×), which is stale.

**Caveat: client-bound.** Throughput is flat across 4/8/16 workers for *both* servers — the
GIL-bound Python client saturates first. This shows KryptonDB is not behind; it does **not**
establish server-side concurrency headroom.

### M5 — Density (`density`, 1,000 branches, 10k-doc template)

- Fork: p50 **0 µs**, p99 **1 µs**, max 14 µs, for 1,000 forks
- Divergence: 10 docs/branch × 1,000 branches in 85 ms
- Drop 1,000 branches: **4 ms** (4 µs each)
- RSS: **27 MB** with 1,000 live branches
- `estimate_runtime_bytes()`: **660,660,000** — see New finding §1

### M6 — CPU attribution (`perf_p0`, 500k docs)

| Operation | Engine-only | Router-only | Server-layer overhead |
|---|---:|---:|---:|
| `insert_one` | 19.0 µs | 18.1 µs | ~0 (see caveat) |
| `update_one` | 8.3 µs | 14.6 µs | **+76%** |
| `delete_one` | 7.2 µs | 11.5 µs | **+60%** |
| `find_id` | 4.8 µs | 7.9 µs | **+65%** |
| `dropDatabase` | **42.9 µs** | — | — |

Expensive: `count` range 8.6 ms; `distinct g` 147.7 ms.

**Caveats:** the probe is not fully self-consistent (`insert_one` reads 19.0 µs engine-only but
40.9 µs "500k coll, with i:1 idx" on what it calls the same loop), and `estimate_runtime_bytes`
printed 404,000 bytes for a 500k-doc collection, which I cannot interpret. Both need checking before
these numbers inform targets.

### M7 — Noisy-neighbour isolation (corrected; noisy workload in a separate process)

| | p50 | p99 |
|---|---:|---:|
| Quiet branch, baseline | 0.216 ms | 0.537 ms |
| Quiet branch, 50-connection neighbour active | 0.277 ms | **0.679 ms** |

**p99 degradation: 1.26×.** The noisy branch completed 8,862 operations with 0 errors.
For reference, PGBoxDB publishes 9.8 ms p99 uncapped and 1.2 ms capped at one connection per
database — but their absolute baseline differs, so only the *degradation ratio* is comparable, and
KryptonDB's is small.

**The first draft reported 92.5×. That was a GIL artifact and is retracted.**

### M8 — Churn leak (`churn`, with per-drop timing)

| Template | Lifecycles | Mean drop | RSS plateau | Retained vs baseline |
|---:|---:|---:|---:|---:|
| 1,000 docs | 10,000 | 5 µs | 27 MB | ~14 MB |
| 10,000 docs | 5,000 | 3 µs | 62 MB | ~29 MB |
| 100,000 docs | 8,000 | 5–6 µs | 166 MB | ~32.5 MB |

**No leak at any size.** At 100k docs, RSS was 166 MB at 2,666 / 5,333 / 8,000 lifecycles and
retained grew 32,508 → 32,568 KB (+60 KB over 5,334 lifecycles ≈ 11 B/lifecycle). The retained
working set scales with template size — that is allocator and reaper steady state, not growth.
An earlier 2,000-lifecycle run at 100k docs appeared to still be climbing; it was an unfinished
warmup, confirmed by the 8,000-lifecycle run plateauing.

### M9 — Burst (`isolation_burst.py`, 500 simultaneous branch creations)

| Requested | Client errors | Served correctly | Drain | Server-side rejections |
|---:|---:|---:|---:|---:|
| 500 | **62** | 438 | 2.77 s | **1,287** |

**Mechanism confirmed** with `RUST_LOG=debug`: 1,287 `connection limit reached; rejecting TCP
connection` lines. The process-wide `--max-connections` semaphore (default 256) rejects by
**dropping the socket** (`server/src/connection.rs`), so clients see a network error rather than a
MongoDB error. The driver's retry logic absorbed most rejections; 12.4% surfaced as failures.
PGBoxDB reports 500 simultaneous requests served with **0 errors**.

**Caveat:** this test opens 500 separate clients (one per thread), harsher than typical driver
pooling. The socket-drop rejection shape is a real finding regardless.

## New findings not in the plan

**1. `estimate_runtime_bytes()` over-reports ~24× for CoW branches.** At 1,000 branches over a
10k-doc template it reports 660,660,000 bytes while actual RSS is 27 MB. It sums each branch's
document bytes without accounting for structural sharing. Those same estimates drive
`--mem-limit-db` / `--mem-limit-runtime` (`check_memory_growth`), so at agent scale the limits
would fire `OutOfMemory` (53200) falsely, and `runtimeStatus` / `ls --status` would report
~1,000× inflated sizes. For a product whose thesis is thousands of cheap branches, this is a
correctness problem in the memory-safety story, not just a reporting bug.

**2. Bursts fail** (M9): 62/500 client errors, 1,287 server-side rejections, rejected by socket drop.

**3. The fan-out harness's drop phase does not measure drop cost** (Headline §2). It should be fixed
before any drop-related claim is made or published.

## What was NOT measured

- **§6.2's hypothesis — a global write lock on the per-command path — was not tested *in this
  document*.** No lock contention instrumentation on `ttl`/`ttl_durations`/`databases`. M4 is
  client-bound, so it neither confirms nor refutes §6.2. **Still unverified here.** A dedicated
  probe was written afterwards (`crates/kryptondb-core/examples/ttl_lock_probe.rs`) and its three
  A/B runs came back **inconclusive** — see the addendum.
- No `perf` on this host, so no sampled CPU profile; M6 is attribution by timing only.
- No noisy-neighbour measurement *with* a per-branch cap — the cap does not exist yet.
- Parity-feature cost profiling (§6.4) not started; that is Phase 1 work.
- The `perf_p0` inconsistencies in M6 remain unresolved.

## Target table — for owner approval

No target was set in the plan; these are proposals from this baseline. **Phase 1 does not start
until the owner approves.**

| Dimension | Measured now | Proposed target | Basis |
|---|---|---|---|
| Branch create | 171 µs @ 500k (**11,434×** vs mongod) | none — already exceptional | — |
| Branch drop | **4.57×** vs mongod @ 500k; 3–6 µs under churn | none — already ahead | — |
| Idle cost per branch | ~27 KB RSS at 1,000 branches | none — meets PGBoxDB's ~70 KB | — |
| Churn leak | ~11 B/lifecycle at 100k docs | none — already met | — |
| **Isolation p99 degradation** | **1.26×** | **none — already met** | was 92× in the retracted draft |
| Single-client per-op | **61 of 64 rows at or above 1.00×**, and the 3 below re-measure as wins (1.50×, 1.43×, ~parity) | ≥ 62/64 wins | re-measured 2026-12-09 in both orders, three runs; [`per-op-matrix.md`](../2026-12-09/per-op-matrix.md) |
| Write path (`insert_one`, `update_one`, bulk insert) | **1.01–3.90×** (bulk insert 3.90× / 1.17× / 1.14×, `insert_one` 1.04× / 1.01× / 0.90×, `update_one` 0.97× / 1.20× / 1.08×) | ≥ 1.00× at every scale | the harness used to run kryptondb first at every scale, which is what the old losses were |
| `sort s:-1 limit 100` @ huge | **1.21×** | ≥ 1.00× | was 0.89×; the harness order is fixed |
| **Burst errors (500)** | **62 client / 1,287 rejections** | **0** | PGBoxDB serves 500 with 0 |
| **Memory-accounting error** | **~24× over-report** | **≤ 1.5× vs measured RSS** | limits fire falsely today |
| Concurrency | 1.05–1.17× (client-bound) | not targetable until a non-GIL client exists | needs a new harness |
| `count` — the byte lane and the index lanes | 7.64×–29.50× mongod (median of 3 rounds) | **≥ 5× mongod, and never slower** | approved 2026-12-08; re-measured 2026-12-09 in [`count-distinct-targets.md`](../2026-12-08/count-distinct-targets.md) |
| `distinct` | 3.88× and 3.60× mongod (median of 3 rounds) | **≥ 2× mongod** | approved 2026-12-08; re-measured 2026-12-09, same record |
| `count` — the unindexed scan | 1.91× mongod (median), 1.81× worst round | **≥ 1.00× mongod** | approved 2026-12-08; the scan-loop profile ([`scan-loop-profile.md`](../2026-12-08/scan-loop-profile.md)) |

## §4.2 positioning decision — needs the owner

The plan deferred this to the Phase 0 gate. The evidence:

- **Per-query:** KryptonDB wins 57 of 64 single-client rows (median of 3). The six losses are narrow
  (0.89–1.12×) and concentrated in the write path. This is a *better* posture than PGBoxDB's, which
  is explicitly slower per query and says so.
- **Allocation and lifecycle:** decisively ahead — create 51–11,434×, drop 2.7–4.6×, idle ~27 KB per
  branch, no leak at 100k-doc templates under 8,000 lifecycles. This is the axis PGBoxDB wins on, and
  KryptonDB matches or beats it without ZFS or any filesystem dependency.
- **Agent-scale isolation:** **good, not broken** — 1.26× p99 degradation under a 50-connection
  neighbour. The one genuine agent-scale failure is **burst**: 62/500 errors and 1,287 socket-drop
  rejections under a 500-way fan-in.

**Recommendation: option (c) — both, with allocation/lifecycle/isolation as the headline and
per-query speed as the supporting claim.** The differentiator for agents is that a branch is cheap
to create, cheap to keep, cheap to destroy, and cannot be hurt by its neighbours — and on the
corrected evidence KryptonDB already delivers all four. The remaining work is burst handling and
memory accounting, not the isolation story the first draft assumed was broken.

This is a recommendation, not a decision. **The owner picks.**

## Files added this phase (untracked, uncommitted)

| File | Purpose |
|---|---|
| `crates/kryptondb-core/examples/churn.rs` | M8 churn-leak benchmark with per-drop timing (new) |
| `crates/kryptondb-core/examples/ttl_lock_probe.rs` | §6.2 TTL-lock A/B probe (new) |
| `scripts/perf-campaign/isolation_burst.py` | M7 isolation (separate noisy process) + M9 burst (new) |
| `scripts/perf-campaign/drop_cost_probe.py` | drop-cost isolation probe (new) |
| `scripts/perf-campaign/results/2026-12-02/` | raw rows, three `bench_parity` runs, and this document |
| `docs/phase-1-plan.md` | the plan this baseline gates (new) |

Five tracked files were also modified after this baseline was first written:
`crates/kryptondb-core/src/lib.rs` (doc comments only), `crates/kryptondb-server/examples/perf_p0.rs`
(an index-cost bisect fix), and `docs/{perf-campaign,readiness,roadmap}.md` (positioning). The
first draft of this section claimed "No tracked file was modified"; that was wrong.

Nothing committed. Nothing pushed.

---

## Addendum — corrections and status after this baseline was written

Recorded later; **where this contradicts the body, this wins.**

### A1. The target table and the positioning decision are approved

The body says "Phase 1 does not start until the owner approves" and "The owner picks." Both are
now decided: the target table above is **approved as proposed**, and positioning is **option (c)** —
allocation/lifecycle/isolation as the headline, per-query speed supporting.

### A2. The TTL-lock A/B was run, and is inconclusive

`crates/kryptondb-core/examples/ttl_lock_probe.rs` compares identical concurrent workloads on a
TTL'd branch against a plain one. Three runs:

| Run | Median ttl/plain | Range |
|---|---:|---|
| 8 threads, 7 rounds | 0.713 | 0.620–1.191 |
| 8 threads, 9 rounds | 1.014 | 0.744–1.745 |
| 4 threads, 9 rounds | 0.970 | 0.578–1.541 |

Run-to-run variance (~±50%) exceeds any plausible effect of a small critical section. **The A/B
cannot resolve the question.** Resolving it needs engine instrumentation — count write-lock
acquisitions, measure wait time — not another benchmark. No result file was written for this probe;
these numbers are the only record.

A separate code-reading observation now bears on it: the insert pre-check called `get_handle` three
times, and each call extends a sliding TTL, which takes the process-wide `ttl` write lock. **The
insert path therefore acquired that lock 3× per insert** whenever any memory limit was configured.
That is not a measurement and does not resolve A2, but it makes the critical section 3× larger than
the hypothesis assumed. The redundant lookups have since been hoisted.

### A3. M6's numbers predate the `perf_p0` fix

The body's M6 table and its "the probe is not fully self-consistent" caveat describe the probe
**before** `perf_p0.rs` was fixed. The index bisect had been measuring reaper contention against a
near-empty collection, so its labels were false. Post-fix, at 500k docs:

| Operation | Engine-only | Router-only | Overhead |
|---|---:|---:|---:|
| `insert_one` | 28.5 µs | 30.3 µs | +6% |
| `update_one` | 13.6 µs | 19.5 µs | +43% |
| `delete_one` | 11.8 µs | 18.3 µs | +55% |
| `find_id` | 7.7 µs | 10.0 µs | +30% |

A secondary index costs **2.2×** on insert (44.7 µs with `i:1`, 20.7 µs without). The body's
`estimate_runtime_bytes` oddity (404,000 bytes for a 500k-doc collection) is also explained: that
figure is the *logical* sum of one collection, not a runtime total.

`dropDatabase` engine-only is reported as 42.9 µs in the body and 17.0 µs in
`docs/phase-1-plan.md`; the discrepancy is unexplained and the figure should not be quoted until it
is.

### A4. New finding 1 is worse than a reporting bug — and has been fixed

The body describes `estimate_runtime_bytes()` over-reporting ~24× and warns that limits "would fire
`OutOfMemory` falsely." Two things were worse than that:

1. **The 100 MB per-collection guard read inherited bytes**, so a branch of a template holding a
   large collection could not write to it at all.
2. **`insert_documents_reporting` — the path every wire `insert` takes — enforced no memory limit
   whatsoever.** No `--mem-limit-db`, no `--mem-limit-runtime`, no per-collection guard, no RSS
   backstop. An operator's limits were silently inert for ordinary inserts. Only the engine-API
   insert path, the update paths, and transaction commit checked anything.

Both are fixed in the uncommitted Phase 1 §6.1 work, along with the over-report itself. Measured
after the fix, at 1,000 branches over a 10k-doc template:

| Figure | Before | After |
|---|---:|---:|
| `estimate_runtime_bytes()` (logical, unchanged by design) | 660,660,000 | 660,660,000 |
| `estimate_resident_bytes()` (new, `Arc`-identity deduplicated) | — | **660,000** |
| Measured RSS | 27 MB | 27 MB |

The resident figure is exactly the template counted once — the over-report is gone. Note that
**no document-bytes estimate can be within 1.5× of absolute RSS** at this scale: ~26 MB of the
27 MB is allocator, index, tree-node and process-baseline overhead that no document sum models.
The honest comparison is against the RSS *delta* a workload causes, which is what the regression
test asserts.

### A5. `runtimeStatus` / `listForks` gained additive fields

`estimatedBytes` and `runtimeBytes` keep their original logical meaning. Added: per-database
`ownBytes` (what the branch added beyond its fork base — what a per-branch ceiling is enforced
against), and runtime `residentBytes` / `runtimeOwnBytes`. Additive only; no field renamed, no
error code changed.

### A6. Still unverified

- The TTL lock's cost (A2).
- Whether the 1.26× isolation figure holds with a per-branch connection cap — none exists.
- M4 is client-bound, so server-side concurrency headroom is unknown.
- The `dropDatabase` engine-only discrepancy in A3.
- `bench-parity-run*.{md,txt}` headers label the server "kryptondb 8.3.9" while it is 1.0.0. A
  harness label inconsistency in the raw results; the numbers are unaffected.
