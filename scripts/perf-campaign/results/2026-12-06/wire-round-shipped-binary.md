# The wire round on the SHIPPED binary, and what the earlier round's parameters were

Measured 2026-12-06 on this host, after the decimal128 index-lane fix
(so the binary under test is the one that ships, md5
`21b701aa769d89cc4e625b84aa4d73de`).

The earlier round
(`scripts/perf-campaign/results/2026-12-05/wire-batch-limit.md`) was
measured on the pre-fix build (md5 `61d9a88569df039c58c9a94315d391b7` —
rebuilt from `3973d39` in isolation and **bit-identical** to the binary
that round used, so the two rounds differ by exactly the decimal fix and by
the protocol). That round did not record its parameters, so this one
records all of them, and its driver is committed.

## THE DRIVER, AND WHY IT IS COMMITTED

`scripts/perf-campaign/wire_round.sh` runs the repository's own raw
OP_MSG client (`crates/kryptondb-protocol/examples/rawwire.rs`) against
three servers — the current tree's release binary, a second KryptonDB
binary, and mongod 8.3.9 — and prints the per-round numbers and the
medians. Every parameter is an environment variable, so a round is
described by its command line, not by what someone remembers.

## THE MEASUREMENT RULES (unchanged, and each has caught one wrong result)

  * All three servers are RESTARTED before the round. A server that has
    run for hours carries a warmed heap and its own accumulated state.
  * The RUN ORDER is ALTERNATED between rounds.
  * The machine is kept quiet: the client is pinned to cores 0-3, the
    servers to their own cores (below), everything niced, and each round
    waits for the load average to fall under the ceiling before it starts
    (the wait is bounded, and the load each round saw is recorded with it).
  * The MEDIAN of six rounds, with the per-round ranges.

## THE PARAMETERS, AND THE ONE THAT WAS MISSING

    client      : cores 0-3, nice 10
    iterations  : 2000 per worker
    seed        : 1000 documents
    rounds      : 6 per worker count
    workers     : 8 and 16

and the servers' cores, which is the parameter the earlier round did not
record:

| round | kryptondb servers | mongod |
|---|---|---|
| **A** (equal resources) | cores 4-5 | cores 4-5 |
| **B** (the earlier round's shape) | cores 4-5 | all cores |

**mongod scales with cores and KryptonDB does not, and that is what the
earlier round's mongod ratio was measuring.** With mongod on the same two
cores as KryptonDB it answers 15,966 cmd/s; on all eight it answers
27,378 — a 1.7x difference from the core allotment alone. The earlier
round's mongod figure (32,008 cmd/s) is only reachable with the whole
machine, so its "current ÷ mongod = 0.470x" is the ratio of a
two-core KryptonDB against an eight-core mongod. Both round A and round B
are recorded below; the equal-resources round is the fair comparison, and
round B is what the earlier round measured.

## THE MIXED WORKLOAD

Six paired rounds per worker count; each worker does an indexed find, an
insert, an update and a delete over the wire.

**Round B — the earlier round's shape (mongod on all cores):**

| workers | current | Phase 0 | mongod | current / Phase 0 | current / mongod |
|---:|---:|---:|---:|---:|---:|
| 8 | 16,873 | 14,232 | 27,378 | **1.160x** | 0.615x |
| 16 | 16,368 | 13,811 | 25,486 | **1.182x** | 0.638x |

Per-round ranges (current / Phase 0 ratio): 1.086-1.420 at 8 workers,
1.084-1.235 at 16. The current tree was faster than the Phase 0 tree in
**12 of 12** paired rounds.

**Round A — equal resources (every server on cores 4-5):**

| workers | current | Phase 0 | mongod | current / Phase 0 | current / mongod |
|---:|---:|---:|---:|---:|---:|
| 8 | 17,452 | 13,388 | 15,966 | **1.278x** | 1.073x |
| 16 | 17,513 | 14,655 | 14,594 | **1.177x** | 1.169x |

Per-round ranges (current / Phase 0 ratio): 1.157-1.332 at 8 workers,
1.167-1.225 at 16. The current tree was faster in **12 of 12** paired
rounds.

**The release's row holds on the shipped binary.** The earlier round read
1.241x at 8 workers and 1.193x at 16; these rounds read 1.160x-1.278x and
1.177x-1.182x. The current tree is ahead of its own baseline in every
paired round of every protocol tried.

## THE SPLIT BY OPERATION

16 workers, six rounds each, equal resources (round A):

| operation | current | Phase 0 | mongod | current / Phase 0 | current / mongod |
|---|---:|---:|---:|---:|---:|
| find only | 16,550 | 14,277 | 15,072 | **1.159x** | 1.098x |
| write only | 57,804 | 55,543 | 25,060 | 1.041x | 2.307x |

The reads carry the win against the baseline (1.159x, against the writes'
1.041x), and against mongod it is the writes that lead, because mongod's
write path is the slower half for it.

## THE KNOWN GAP: THE BATCH LIMIT

Eight workers, four rounds. Round B (mongod on all cores):

| query | current | Phase 0 | mongod | current / mongod |
|---|---:|---:|---:|---:|
| exact find (one key) | 11,382 | 10,779 | 7,356 | **1.548x** (we are faster) |
| range find, batchSize 1 | 8,060 | 5,747 | 24,523 | **0.329x** (we are 3.0x slower) |

Round A (equal resources): the exact find is 10,812 against mongod's
4,130 (**2.618x**, we are faster) and the range find 7,901 against 14,919
(**0.530x**, we are 1.9x slower).

The earlier round read 1.515x and 0.229x. The exact-find row reproduces
almost exactly (mongod's own figure was 7,355 cmd/s then and 7,356 cmd/s
now — the same measurement). The range-find row is better on the shipped
binary (8,060 against the earlier 5,978), so the gap to mongod there is
3.0x instead of 4.4x.

**The gap is still the batch limit**, and the analysis in
`wire-batch-limit.md` stands: a find that carries only a `batchSize`
takes the materialised lane, the engine returns every match under the
range, and the server splits off the first batch afterwards, while mongod
stops at the batch limit and keeps the scan position. The engine already
has the fast path — the same range find costs 520 us without a limit and
2.6 us with one — so the waste is entirely the server not passing the
limit down. **This is NOT fixed in 1.1.0**: it is a cursor-path change
(paging, sort, projection, `maxTimeMS`, cursor timeouts), and it does not
belong in a release whose other changes are already gated and measured.

## THE DECIMAL FIX IS PERFORMANCE-NEUTRAL (measured, not assumed)

The current tree was measured against its OWN pre-fix build, in the same
round and under the same protocol (servers on cores 4-7, six rounds each,
1,000 iterations):

| workers | current / pre-fix | range | rounds the fix was faster in |
|---:|---:|---|---:|
| 8 | 0.978x | 0.933-1.065 | 3 of 6 |
| 16 | 0.990x | 0.827-1.022 | 2 of 6 |

Overall: median 0.99x, the fix ahead in 5 of 12 paired rounds — a fair
coin's reading, and a 1-2% median difference that twelve noisy rounds
cannot resolve. The workload's keys are integers and the fix touches only
the decimal path, so no systematic difference is expected, and none is
measurable.

## THE REMAINING CEILING, SEEN AT THE WIRE

The same rounds show the server's concurrency headroom, which the Python
harness could not see at all (pymongo's own cost buried it): doubling the
client workers from 8 to 16 buys **-3.0%** and **+0.3%** on two server
cores (two protocols, flat) and **+7.3%** and **+9.7%** on four. That is
a server close to saturation, and it is a located gap that 1.1.0 does not
fix: the two causes this release removed (the TTL write lock and the
per-record work) are gone, and what is left is the engine's per-command
cost under concurrency.

## HOW TO REPRODUCE

    scripts/perf-campaign/wire_round.sh 6 8 16

with the second binary named by `PHASE0_BIN` (and its label by
`SECOND_NAME`), the core allotment by `SERVER_CPUS` and `MONGO_CPUS`,
and the workload by `ITERATIONS`, `SEED` and `MODE` (`mixed`,
`find`, `write`, `exact`).
