# `count` and `distinct`: the targets the approved table does not have

**What this is.** The approved target table
(`scripts/perf-campaign/results/2026-12-02/baseline.md`, "Target table -- for
owner approval", approved 2026-12-02) has **no target for `count` or
`distinct`**. The roadmap's Tier 2 asks for one to be proposed:

> Propose `count` and `distinct` targets for approval -- the approved
> target table has none today.

This is that proposal, with the measurement it rests on. **The owner approved
it on 2026-12-08**, and the three rows below are in the approved target table
(`scripts/perf-campaign/results/2026-12-02/baseline.md`).

| | |
|---|---|
| Reference | mongod **8.3.9**, `127.0.0.1:27099`, the same host |
| KryptonDB | the **1.1.0** release binary, `127.0.0.1:27199` |
| Harness | `scripts/perf-campaign/bench_count_distinct.js` (it seeds its own 500k-document corpus) |
| Raw output | `count-distinct-{kdb,mongo}-{a,b,c}.txt` in this directory |
| Measured | 2026-12-09, on the binary that carries the shared index scan: three pairs, the order alternating, inside the host budget's load ceiling (the load ran at 2.88--3.24 against a ceiling of 4.8) |

## The method, and what it can carry

Three pairs, the order alternating (KryptonDB first, then mongod first, then
KryptonDB first), each pair seeding its own corpus on both sides. Each number
is the **p50 of five reps after one warm run**, as the harness takes them.

Two things this measurement cannot carry, stated plainly:

* **The host was quiet this time.** Every run waited for the load to come back
  under the 0.6-per-core ceiling (4.8 here) before it started, and the load
  across the six runs was 2.88--3.24. The 2026-12-08 measurement of these same
  shapes ran at 3.7--5.0 with that guard overridden and read 7.91x to 37.20x on
  the count lanes. The claim is still the **RATIO** -- both servers measured in
  the same session, on the same host, on the same corpus -- and not the absolute
  milliseconds, which are not comparable with the 2026-12-04 figures.
* **The order of a pair matters.** Whichever server runs first in a pair
  reads the faster numbers. The median of the three rounds is reported
  below, and the **worst** round is named beside it, because a target built
  on the best round would be a target built on the order effect.

## The measurement

| shape | mongod 8.3.9 | KryptonDB 1.1.0 | ratio (median of 3) | worst round |
|---|---:|---:|---:|---:|
| `count({i:{$ne:0}})` | 185 ms | 23 ms | **8.04×** faster | 5.71× |
| `count({s:{$ne:"v0"}})` | 194 ms | 6 ms | **32.33×** faster | 27.29× |
| `count({s:{$regex:/^v1/}})` | 23 ms | 2 ms | **11.50×** faster | 10.00× |
| `count({pad:{$exists:true}})` | 252 ms | 132 ms | **1.91×** faster | 1.60× |
| `distinct("s")` -- 100k values | 615 ms | 157 ms | **3.92×** faster | 3.75× |
| `distinct("i")` -- 500k values | 2700 ms | 777 ms | **3.47×** faster | 3.40× |

The medians are the median of each side's three round medians; the worst
round is the slowest ratio any single round produced.

**Every shape is a win, in every round.** The row that was not -- the
unindexed scan -- is a win now: the scan loop was profiled
([`scan-loop-profile.md`](scan-loop-profile.md)), the `$exists` fast path
that profile asked for landed, and the scan went from 1.19× median with a
0.86× worst round to 1.91× with a 1.60× worst round.

## The proposal

Two rows for the approved target table, in the table's own shape:

| Dimension | Measured now | Proposed target | Basis |
|---|---|---|---|
| `count` -- the byte lane and the index lanes | 8.04× to 32.33× mongod (median of 3 rounds) | **≥ 5× mongod, and never slower** | three lanes that answer from an index entry; the margin is there |
| `distinct` | 3.92× and 3.47× mongod (median of 3 rounds) | **≥ 2× mongod** | two shapes, both index-backed |
| `count` -- the unindexed scan | 1.91× mongod (median), 1.60× in the worst round | **≥ 1.00× mongod** | the scan loop's per-document cost, profiled and fixed |

The third row is met today, and the way it was met is the profile:
`$exists` asked whether a field was there, and the byte matcher
materialized the field's value and handed it to the parsed matcher to
answer a question the element's own type byte already answers. The fast
path that answers it from the presence alone took the predicate cost from
187.8 ns/doc to 52.4 ns/doc, and the scan with it.

## What the 2026-12-04 record said, and why it changed

The 2026-12-04 record (`scripts/perf-campaign/results/2026-12-04/count-distinct-perf.md`)
already corrected its own headline: the figures it first reported were taken on
a **debug** build, and the release build is 15--28× faster on every path. Its
corrected standing listed `count({s:{$regex:/^v1/}})` as **12× slower** than
mongod -- with the note that the figure was written *before* the lane it
measured had landed, so it never described the code.

On this tree the same shape reads **11.50× faster** (median) -- the lane is
real, and the row that called it a loss was measuring a binary without it.
