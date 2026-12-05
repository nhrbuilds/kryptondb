# The wire, measured directly: where the mixed workload stands

Measured 2026-12-05 on this host, under the headroom budget
(`scripts/perf-campaign/host_budget.py`): the client pinned to 4 of 8
cores, the servers pinned to 2, every run niced, and each round preceded by
a wait for the load to fall to 3.0 or below.

**These numbers were taken on a QUIET host.** An earlier round of the same
series was taken while an unrelated Go build was saturating the machine, and
it read LOW across the board (mongod's ping read 56 us there against 36.7 us
here); the load average was 6-10 during those rounds. The quiet numbers are
the record. The harness refuses to run on a busy machine, and the rounds were
paced to let it settle — that is the discipline the budget exists for.

## WHY A NEW INSTRUMENT

Every number so far in §6.4 came through pymongo, which spends ~250 us per
command in its own overhead. The server's own cost is ~22 us per command
(measured inside the server), so a wire harness cannot resolve a
server-side difference of the size this release made — and it did not: the
Python harness read the mixed workload as LEVEL, and the wire harness reads
it 20% BEHIND the Phase 0 tree.

The instrument here is a raw OP_MSG client in Rust
(`/home/nhrdev/bench-tmp/rawwire.rs`, TEMPORARY, not committed), built on
the repository's own encoder so the frames are exactly what the server
expects. Its cost per command is a socket read and a memcpy. It speaks the
same protocol to mongod, so the control is the same client.

## THE WIRE ROUND TRIP

One connection, sequential pings, six rounds of 1000 samples each, medians:

| server | median round trip |
|---|---:|
| kryptondb (current, HEAD) | 34.1 us |
| kryptondb (Phase 0 tree) | 34.8 us |
| mongod 8.3.9 | 36.7 us |

The fixed cost of a command on the wire is the same on all three servers.
The server's own handling, measured inside the server (frame read to reply
written, a temporary instrumented build): **21.5-22.2 us** per command for a
ping. So roughly 60% of a round trip is the server and the rest is the
socket and the kernel — that is the headroom a wire-visible win works in.

## THE MIXED WORKLOAD, AT THE WIRE

Six paired rounds per worker count; each worker does an indexed find, an
insert, an update and a delete over the wire.

| workers | current | Phase 0 | mongod | current / Phase 0 | current / mongod |
|---:|---:|---:|---:|---:|---:|
| 8 | 13,194 | 16,568 | 25,566 | **0.796x** | 0.516x |
| 16 | 14,244 | 17,564 | 25,339 | **0.811x** | 0.562x |

(commands/s, median of six. The Python harness read 1.025x and 0.971x on the
same comparison — it cannot see the difference, and the wire harness can.)

## WHERE IT IS: READS

The same run split by operation, 16 workers, four rounds each:

| operation | current | Phase 0 | mongod | current / Phase 0 |
|---|---:|---:|---:|---:|
| find only | 6,232 | 10,946 | 25,209 | **0.569x** |
| write only (insert+update+delete) | 55,981 | 47,812 | 39,322 | **1.171x** |

The writes are BETTER than Phase 0 (1.171x) and better than mongod (1.424x).
The reads are 43% worse than Phase 0 and 4x worse than mongod.

## WHY THE READS COST SO MUCH: THE BATCH LIMIT

Eight workers, four rounds, an equality find against a range find with a
batch of one, over the same 1000-document collection:

| query | kryptondb | mongod | ratio |
|---|---:|---:|---:|
| exact find (one key) | **10,376** | 6,470 | **1.604x** (we are faster) |
| range find, batchSize 1 | 5,729 | **24,986** | **0.229x** (we are 4.4x slower) |

We are FASTER than mongod on the equality find and 4.4x SLOWER on the range
find. The difference is the batch limit.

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
position. A range find with a batch of one costs us a whole range
materialization; mongod costs one index entry.

The Phase 0 tree has the same lane, so this is not a regression against
Phase 0 — it is the reason the mixed workload cannot beat Phase 0 at the
wire. Fixing it is a win over BOTH trees, and it is the wire-visible win
§6.4's second half is asking for.

## WHAT IS NOT DONE

This is NOT fixed in 1.1.0. The fix has two shapes:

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
change to slip into this release unverified, so the row stays a recorded
shortfall and this file is the record of where the win is.
