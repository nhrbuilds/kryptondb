# The wire, measured directly: the mixed workload at the wire

**RE-MEASURED on the shipped binary (with the decimal128 fix) on
2026-12-06, with every parameter recorded and the driver committed:
`scripts/perf-campaign/results/2026-12-06/wire-round-shipped-binary.md`.**
That round reproduces the row below, and it identifies the parameter this
round did not record — how many cores each server was given. mongod scales
with cores and KryptonDB does not, so mongod on the whole machine answers
1.7x faster than mongod on two cores; the "current ÷ mongod" ratio below
is a two-core KryptonDB against an eight-core mongod, and under EQUAL
resources the mixed workload reads LEVEL with mongod (1.07x at 8 workers,
1.17x at 16). The current ÷ Phase 0 row — the release's own improvement —
reproduces on the shipped binary (1.160x-1.278x at 8 workers,
1.177x-1.182x at 16, the current tree ahead in 24 of 24 paired rounds).

Measured 2026-12-05 on this host, under the headroom budget
(`scripts/perf-campaign/host_budget.py`): the client pinned to 4 of 8
cores, the servers pinned to 2, every run niced, and each round preceded by a
wait for the load average to fall to 3.0 or below.

**Two rounds of this series are recorded here, and the first one was WRONG.**
What made it wrong is recorded too, because it is the kind of mistake that
makes a number look like a result.

## THE MEASUREMENT RULES THIS ROUND USED

  * All three servers were RESTARTED before the round: kryptondb (current,
    HEAD), kryptondb (the Phase 0 tree) and mongod 8.3.9. A server that has
    been running for hours carries a warmed heap and its own accumulated
    state; a fresh one does not, and the two do not measure the same thing.
  * The RUN ORDER was alternated between rounds (current-first, then
    mongod-first), so neither side could benefit from always running second.
  * Medians of six rounds, with the per-round ranges recorded.

## WHY A NEW INSTRUMENT

Every number §6.4 had came through pymongo, which spends ~250 us per command
in its own overhead against a server cost of ~22 us per command. The server's
share was invisible through it: the Python harness read the mixed workload as
LEVEL against the Phase 0 tree, where the wire reads it 1.24x and 1.19x.

The instrument here is a raw OP_MSG client in Rust,
`crates/kryptondb-protocol/examples/rawwire.rs` — COMMITTED, so every number
below is reproducible from the repository. It is built on the repository's own
encoder so the frames are exactly what the server expects, and its cost per
command is a socket read and a memcpy. It speaks the same protocol to mongod,
so the control is the same client.

It does not import `host_budget.py` (it is Rust, and the budget is a Python
module): it is pinned with `taskset -c 0-3` and `nice -n 10` by hand and has
no memory guard. Its own header carries the measurement rules it needs —
restart the servers, alternate the run order, keep the machine quiet, take the
median of at least six rounds and record the ranges — and the rounds here were
paced by a shell loop that waits for the load to fall to 3.0 before each one.

## THE MIXED WORKLOAD, AT THE WIRE

Six paired rounds per worker count; each worker does an indexed find, an
insert, an update and a delete over the wire.

| workers | current | Phase 0 | mongod | current / Phase 0 | current / mongod |
|---:|---:|---:|---:|---:|---:|
| 8 | **15,044** | 12,122 | 32,008 | **1.241x** | 0.470x |
| 16 | **15,032** | 12,602 | 27,512 | **1.193x** | 0.546x |

(Re-measured on the shipped binary, same protocol shape: 1.160x and
1.182x of the Phase 0 tree, 0.615x and 0.638x of mongod — see the 2026-12-06
record above.)

(commands/s, median of six.) Per-round ranges, so the medians can be judged:

| workers | current | Phase 0 | mongod |
|---:|---|---|---|
| 8 | 13,795 - 16,961 | 10,616 - 13,056 | 24,742 - 33,445 |
| 16 | 14,315 - 16,022 | 12,184 - 13,302 | 24,169 - 35,718 |

The current tree IMPROVES on the Phase 0 baseline at both worker counts, and
the ranges do not overlap at either. The Python harness read the same
comparison as level (1.025x and 0.971x) because pymongo's own cost buried
the server's share; that harness cannot resolve a difference of this size,
and it is not evidence about the servers.

## SPLIT BY OPERATION

16 workers, four rounds each, fresh servers:

| operation | current | Phase 0 | mongod | current / Phase 0 |
|---|---:|---:|---:|---:|
| find only | 7,030 | 5,252 | 28,125 | **1.338x** |
| write only (insert+update+delete) | 55,510 | 52,844 | 50,670 | 1.050x |

The reads carry the win (1.338x, ranges 6,686-7,076 against 4,850-5,359), and
the writes are level with Phase 0 and 1.096x of mongod.

Re-measured on the shipped binary (16 workers, six rounds, equal server
resources): the reads read **1.159x** of the Phase 0 tree (16,550 against
14,277) and the writes **1.041x** (57,804 against 55,543) — the reads
still carry the win against the baseline, at a smaller margin than this
round's 1.338x. Against mongod under equal resources the reads read 1.098x
and the writes 2.307x.

## THE KNOWN GAP: RANGE FINDS AGAINST MONGOD

Eight workers, four rounds, an equality find against a range find with a
batch of one:

| query | kryptondb | mongod | ratio |
|---|---:|---:|---:|
| exact find (one key) | **11,142** | 7,355 | **1.515x** (we are faster) |
| range find, batchSize 1 | 5,978 | **26,084** | **0.229x** (we are 4.4x slower) |

Re-measured on the shipped binary, same protocol shape: the exact find is
**11,382 against mongod's 7,356 (1.548x**, we are faster — mongod's own
figure is the same measurement to the command) and the range find
**8,060 against 24,523 (0.329x**, we are 3.0x slower — the shipped binary
is faster here than the binary this round used, so the gap is smaller than
the 4.4x recorded above). Under EQUAL server resources the same two rows
read 2.618x and 0.530x.

We are FASTER than mongod on the equality find and 4.4x slower on the range
find, and the difference is the batch limit.
`crates/kryptondb-server/src/commands/crud.rs` pushes a limit down to the
engine only when the request carries an explicit `limit`:

    let small_limit = limit.filter(|l| *l > 0 && (*l as usize) <= MAX_BATCH);
    let (lane_limit, lane_skip) = match small_limit {
        Some(_) => (small_limit, skip),
        None => (None, None),
    };
    ...
    if lane_limit.is_none() { ...materialize everything... }

A find with only a `batchSize` therefore takes the MATERIALIZED lane: the
engine returns EVERY match under the range, and the server splits off the
first batch afterwards. mongod stops at the batch limit and keeps the scan
position.

The engine already has the fast path, and the in-process probe (the same
`find_documents` call timed inside the engine, on both trees, 300
iterations) shows what the server is leaving on the table:

| engine call | current | Phase 0 |
|---|---:|---:|
| range find, no limit (500 matches) | 520 us | 568 us |
| equality find (1 match) | 2.2 us | 2.4 us |
| **range find, limit 1** | **2.6 us** | 2.9 us |

The same range find costs 520 us without a limit and 2.6 us with one — a
200x difference — and the engines of the two trees are equal. The waste is
entirely the server not passing the limit down.

**This is NOT fixed in 1.1.0.** The fix has two shapes:

  * The contained one: push the batch limit down for the first batch and
    let `getMore` re-run the query with a skip. The engine's reads are
    snapshot-consistent (`snapshot_for` in the find handler), so a re-query
    under the same snapshot is stable. The cursor store holds no engine
    handle today, so the cursor needs one, and the re-query has to carry
    the filter, the sort, the projection and the extras.
  * The structural one: a streaming cursor that holds the scan position,
    the way mongod does.

Both are changes to the cursor path, in release code, with paging, sort,
projection, `maxTimeMS` and cursor-timeout behaviour to keep. Neither is a
change to slip into this release unverified.

## THE FIRST ROUND OF THIS SERIES WAS WRONG, AND HERE IS WHY

The first round of this series read 0.796x at 8 workers and 0.811x at 16 —
the current tree BEHIND the Phase 0 tree — and it localised the gap to the
reads (0.569x). It was wrong, and the reason is the measurement, not the
code:

  * the current server had been RESTARTED shortly before the round and the
    Phase 0 server had been running for hours, with a warmed heap;
  * the run order was fixed, not alternated.

Restarting both servers and alternating the order reversed the result: the
current tree is 1.24x and 1.19x AHEAD, and the reads are 1.338x rather than
0.569x. Nothing in the code changed between the two rounds — the server's
find handler, the cursor code and the wire protocol are byte-identical
between the two trees, and the engines measure equal in-process (520 us
against 568 us for the same range find).

The in-process probe is what settled it: with the wire out of the picture,
the two engines are the same speed, which no code difference could explain
away and a server-state difference explains completely.
