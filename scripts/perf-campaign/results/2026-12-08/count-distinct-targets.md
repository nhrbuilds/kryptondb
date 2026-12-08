# `count` and `distinct`: the targets the approved table does not have

**What this is.** The approved target table
(`scripts/perf-campaign/results/2026-12-02/baseline.md`, "Target table -- for
owner approval", approved 2026-12-02) has **no target for `count` or
`distinct`**. The roadmap's Tier 2 asks for one to be proposed:

> Propose `count` and `distinct` targets for approval -- the approved
> target table has none today.

This is that proposal, with the measurement it rests on. **The proposal needs
the owner's approval; nothing here changes the table until it is given.**

| | |
|---|---|
| Reference | mongod **8.3.9**, `127.0.0.1:27099`, the same host |
| KryptonDB | the **1.1.0** release binary, `127.0.0.1:27199` |
| Harness | `scripts/perf-campaign/bench_count_distinct.js` (it seeds its own 500k-document corpus) |
| Raw output | `count-distinct-{kdb,mongo}-{a,b,c}.txt` in this directory |
| Measured | 2026-12-08, three pairs, the order alternating |

## The method, and what it can carry

Three pairs, the order alternating (KryptonDB first, then mongod first, then
KryptonDB first), each pair seeding its own corpus on both sides. Each number
is the **p50 of five reps after one warm run**, as the harness takes them.

Two things this measurement cannot carry, stated plainly:

* **The host was not quiet.** The harness's own guard refuses to start above a
  load of 0.6 per core (4.8 here); the load sat at 6--7 from the desktop
  sessions on the box, so the guard was overridden. The claim is therefore the
  **RATIO** -- both servers measured in the same session, on the same host, on
  the same corpus -- and not the absolute milliseconds, which are not
  comparable with the 2026-12-04 figures.
* **The order of a pair matters.** Whichever server runs first in a pair reads
  the faster numbers: in the pairs where KryptonDB ran first it read 20 ms
  where it read 31 ms in the pair where it ran second, and mongod read 184 ms
  first against 171 ms second. The median of the three rounds is reported
  below, and the **worst** round is named beside it, because a target built on
  the best round would be a target built on the order effect.

## The measurement

| shape | mongod 8.3.9 | KryptonDB 1.1.0 | ratio (median of 3) | worst round |
|---|---:|---:|---:|---:|
| `count({i:{$ne:0}})` | 184 ms | 22 ms | **8.36×** faster | 5.52× |
| `count({s:{$ne:"v0"}})` | 207 ms | 5 ms | **41.40×** faster | 25.88× |
| `count({s:{$regex:/^v1/}})` | 23 ms | 2 ms | **11.50×** faster | 5.25× |
| `count({pad:{$exists:true}})` | 283 ms | 237 ms | **1.19×** faster | **0.86× -- slower** |
| `distinct("s")` -- 100k values | 608 ms | 223 ms | **2.73×** faster | 2.44× |
| `distinct("i")` -- 500k values | 2902 ms | 1020 ms | **2.85×** faster | 2.54× |

The medians are the median of each side's three round medians; the worst
round is the slowest ratio any single round produced.

Every shape is a win on the median. The one that is not a win in every round
is the **unindexed scan**: `count({pad:{$exists:true}})` reads 0.86× -- slower
than mongod -- in the round where KryptonDB ran second. That row is the
**scan loop**, whose per-document cost is the one thing the roadmap still
lists as never profiled.

## The proposal

Two rows for the approved target table, in the table's own shape:

| Dimension | Measured now | Proposed target | Basis |
|---|---|---|---|
| `count` -- the byte lane and the index lanes | 8.36× to 41.40× mongod (median of 3 rounds) | **≥ 5× mongod, and never slower** | three lanes that answer from an index entry; the margin is there |
| `distinct` | 2.73× and 2.85× mongod (median of 3 rounds) | **≥ 2× mongod** | two shapes, both index-backed |
| `count` -- the unindexed scan | 1.19× mongod (median), 0.86× in the worst round | **≥ 1.00× mongod** | the scan loop's per-document cost; this is the open item, and the target is met only when it is |

The third row is deliberately not met today, and it is the honest one: the
count lanes are ahead, `distinct` is ahead, and the **unindexed scan is at
parity**. The roadmap's "profile the scan loop, which has never been profiled"
is the work that would move it.

## What the 2026-12-04 record said, and why it changed

The 2026-12-04 record (`scripts/perf-campaign/results/2026-12-04/count-distinct-perf.md`)
already corrected its own headline: the figures it first reported were taken on
a **debug** build, and the release build is 15--28× faster on every path. Its
corrected standing listed `count({s:{$regex:/^v1/}})` as **12× slower** than
mongod -- with the note that the figure was written *before* the lane it
measured had landed, so it never described the code.

On this tree the same shape reads **11.5× faster** (median) -- the lane is
real, and the row that called it a loss was measuring a binary without it.
