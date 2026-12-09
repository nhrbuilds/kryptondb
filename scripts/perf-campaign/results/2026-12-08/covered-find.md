# The covered / index-only find, and the result path behind it

**What this is.** The roadmap carried a Tier 2 line this round closes:

> a covered / index-only `find` — no such path exists, every lane fetches
> and re-checks

and the result path a projected find pays for every document it returns.
Both are measured here, with the `explain` parity that came with them.

| | |
|---|---|
| Reference | mongod **8.3.9**, `127.0.0.1:27099`, the same host |
| KryptonDB | the **1.1.0** release binary, `127.0.0.1:27199` |
| Harness | `scripts/perf-campaign/bench_covered_find_raw.py` (raw BSON cursors, so the number is the server's own work, not the driver's) |
| Corpus | `scripts/perf-campaign/bench_covered_find.js` seeds it: 500,000 documents, indexes on `i` and `s` |
| Raw output | `covered-find-raw.txt` and `explain-shapes-raw.txt` in this directory |
| Measured | 2026-12-09, on the binary that carries the shared index scan: **five** alternating rounds inside the host budget (the harness refuses to start above the 0.6-per-core load ceiling, pins itself to 4 of 8 cores, nices itself, and paces every round until the load is back under the ceiling), the p50 of five reps after a warm run, at a load of 3.18--3.79. The in-process attribution figures in *Why the covered rows were behind* date from 2026-12-08 and were not re-measured. |

## What was wrong, and what changed

Three things, in the order the profile found them:

1. **A limit above one batch walked the whole collection.** The bounded
   lane was capped at `MAX_BATCH` (10,000 documents), so `limit(100000)` over
   a 500,000-document collection fetched 500,000 records and truncated
   afterwards: the first batch arrived **201 ms** late, where mongod answers
   its first batch in **1.2 ms**. Every positive limit now rides the engine's
   bounded walk, which stops at the limit and applies the skip itself.
2. **The reply was built twice per document.** A projected document was
   built in a buffer of its own, copied into a scratch buffer, and copied
   again into the reply; the batch named every element with a `String` it
   allocated to write six bytes. The reply is now written in ONE pass, in
   wire order, with the three length prefixes patched in afterwards: one
   allocation for the batch, one copy per document, and no per-document
   allocation at all.
3. **There was no covered lane.** A projection whose every field is in the
   index is now answered from the index's own keys: no record is read, and
   `explain` says `PROJECTION_COVERED` with `totalDocsExamined: 0`.
4. **The covered lane walked the index itself, and eagerly.** It collected
   every key in the range before applying skip and limit, so a small limit
   over a wide range read the whole range. It rides the shared index scan now;
   see *The covered lane's own walk* below, with the shape that found it.

## The measurement

| shape | mongod 8.3.9 | KryptonDB 1.1.0 | ratio (median of 5) | worst round |
|---|---:|---:|---:|---:|
| `find({i:{$gte:0}}, {i:1,_id:0}).limit(100000)` | 452.5 ms | 420.4 ms | **1.08x** | 1.04x |
| `find({s:{$gte:"v1"}}, {s:1,_id:0}).limit(100000)` | 457.0 ms | 411.1 ms | **1.11x** | 1.08x |
| `find({i:{$gte:0}}, {pad:1,_id:0}).limit(100000)` | 538.4 ms | 457.2 ms | **1.18x** | 1.11x |
| `find({i:{$ne:0}}, {i:1,_id:0}).limit(100000)` | 475.8 ms | 425.9 ms | **1.12x** | 1.09x |
| `find({s:{$ne:"v0"}}, {s:1,_id:0}).limit(100000)` | 463.6 ms | 433.0 ms | **1.07x** | 1.02x |

Read the rows honestly:

* **Both covered rows win**: the string one 1.11x and the numeric one 1.08x.
  The numeric row was 0.59x before this round's changes and 0.92x-0.96x
  while the lane still built a `Document` per result; the lane now answers
  with each result's own BYTES, and the reply carries them without a second
  encode.
* The **uncovered** row is the plain projection over a fetch: 1.18x.
* The two **bounded `$ne`** rows are 1.12x and 1.07x. See the section below
  for the unbounded half.
* **No round of any shape lost.** The worst single round across the five
  rounds is 1.02x, on the bounded `$ne` over `s`.

## Why the covered rows were behind, and what moved them

Three costs, each measured:

1. **Ten round trips instead of one.** The driver asks for the whole
   remainder on `getMore` (`batchSize: 99899`); mongod honours it and answers
   99,899 documents in ONE reply, while KryptonDB clamped the request to one
   10,000-document batch and paid **ten** round trips. The clamp is gone: a
   requested batch size is honoured up to the reply's byte budget, so every
   find shape now pays one `getMore` like mongod.
2. **A `Document` per result, encoded twice.** The lane built a `Document`
   for every result and the reply encoded it again. It now emits each
   result's own BSON bytes, with a direct element encoder for the shapes a
   covered find answers most (an int32, an int64, a string), and the reply
   composes from those bytes.
3. **The element encoder's wrapping document.** `encode_element` wraps a
   value in a one-field document to encode it; the fast path writes an
   integer or a string element straight out.

The measured effect, on one server against its own fetch lane: the covered
lane is now **0.87x** the fetch lane's time on strings and **0.95x** on
numerics — it was 1.09x the fetch lane on numerics before the direct encoder.

In a separate A/B on one server, the covered lane is also the faster of the
two lanes for the SAME query: `{s:1,_id:0}` read 455.0 ms where `{s:1}` —
which keeps `_id` and therefore cannot be covered — read 514.8 ms.

## The covered lane's own walk, and the shape that found it

The covered lane used to walk the index itself, and eagerly: it collected
every key in the range and only then applied skip and limit. On a wide range
with a small limit that is the whole cost — `limit(100)` over half a 500k
collection read 251,000 keys to answer 100 documents, **10.9 ms against
mongod's 0.6 ms**. No harness measured it: the per-op matrix's row projects two
fields and therefore rides the fetch lane, and this record's shapes use
`limit(100000)`, where materialising the range is inherent.

The lane rides the shared index scan now — one walk for every lane, with the
skip/limit arithmetic in a bounded stage above it — and
`bench_covered_limit_variants.py` measures the shape and its neighbours
(`covered-limit-variants-raw.txt`, nine rounds, fifteen reps a side, the two
servers interleaved rep by rep). The harness waited for the load to come back
under the ceiling before every round and each round started at 3.34--4.66; the
run's own work then drove the load up, and it ended at **5.54**, above the 4.8
ceiling. The claim is the ratio between two servers measured in the same
session, alternating, on the same corpus:

| shape | mongod 8.3.9 | KryptonDB 1.1.0 | ratio | worst round |
|---|---:|---:|---:|---:|
| A covered + sort asc + limit 100 | 870.3 µs | 690.9 µs | **1.26×** | 1.07× |
| B covered + limit 100, no sort | 914.8 µs | 689.3 µs | **1.33×** | 1.23× |
| C fetch + sort asc + limit 100 | 1137.1 µs | 829.3 µs | **1.37×** | 1.29× |
| D fetch + limit 100, no sort | 1212.5 µs | 832.1 µs | **1.46×** | 1.27× |
| E covered + sort desc + limit 100 | 924.5 µs | 734.6 µs | **1.26×** | 1.20× |
| F covered + sort asc, no limit | 553.6 ms | 473.5 ms | **1.17×** | 1.13× |

The covered small-limit shapes read 1.26× to 1.33× where they read 0.05× on the
binary before the shared scan, and **no round of any shape is below parity** —
the worst is 1.07×, on the sorted covered shape.

Two measurement changes made that legible, and both are in the harness rather
than the engine. The two servers are interleaved rep by rep: measured as a burst
against one and then the other, a round read 0.61× while KryptonDB's own numbers
were stable (370–531 µs across nine rounds) and mongod's swung 450–1050 µs — the
round was measuring the host's drift. And each round takes fifteen reps instead
of five, so a round's estimate is the difference between the servers rather than
a five-sample draw. The statistic is unchanged: the p50 of a round's reps.

## What the covered lane answers, and what it declines

The lane answers only when the answer is the fetch lane's answer:

* the index holds every document (not sparse, not partial) and one entry per
  document (not multikey), and its keys are the field's own encoded values
  (not hashed, wildcard, text, geo or collated);
* the predicate is one the bounds answer EXACTLY, which is the same
  condition that leaves mongod's plan without a residual filter;
* the projection keeps one top-level field with `_id` out (`_id` is not in a
  secondary index's key);
* every key walked decodes back to the value it was written from.

**A numeric field is covered when its index keyed exactly one integer type.**
KryptonDB's numeric index key is type-erased by design — `Int32(5)`,
`Int64(5)`, `Double(5.0)` and `Decimal128("5")` share one key, which is what
gives the index mongod's cross-type numeric equality — and mongod returns the
STORED type from a covered projection (probed on 8.3.9 and 9.0.8: a field
holding an int32, an int64, a double and a decimal returns all four types).
So each index carries a sticky mask of the numeric types it has ever keyed,
and the lane answers a numeric key only when that mask names exactly one type
and that type is an integer. A mixed index, a double, a decimal, or an index
whose history this build did not see all decline, and the fetch lane answers.

The decode itself is self-checking: a candidate value is accepted only when
re-encoding it reproduces the key byte for byte, so a wrong answer cannot
reach a client.

## `explain`: the plan shapes it now answers

`scripts/perf-campaign/probe_explain_shapes.py` asks mongod 8.3.9, mongod
9.0.8 and KryptonDB the same 13 questions and compares the stage chain, the
`executionStats` counts AND the documents the query returns. Before this
round **8 of 10** shapes diverged; now **13 of 13 agree**, with no deliberate
divergence left — the numeric covered projections that used to be the two
exceptions are served by the lane.

What was fixed:

* a **LIMIT** stage for a plain find with a limit (there was none);
* a **SKIP** stage where mongod puts it, between the fetch and the scan;
* a **PROJECTION_SIMPLE** / **PROJECTION_COVERED** stage when a projection is
  given (there was none, in the sorted branch either);
* `executionStats` from the **bounded walk**: a limit of 5 reads 5 keys and
  returns 5 documents, a skip reads `skip + limit` keys and fetches only what
  it returns, and a COLLSCAN examines **0** keys.

One behaviour changed with it: when the index answers the whole predicate, a
skipped entry is now read and **never fetched**, which is what mongod's SKIP
stage below the FETCH does.

## The correctness that came with it

* `crates/kryptondb-core/tests/covered_find.rs` — the key decoder reads a
  key back as the value it was written from (strings, booleans, null,
  undefined, min/max key, ObjectId, date, timestamp, binary, regex, document,
  array) and declines a number and the code/symbol/dbpointer tag; the covered
  lane answers exactly what the fetch lane answers, in the same order, for a
  range, an equality, a limit, a skip, an `$in` and both sort directions; and
  it declines a numeric field, a projection that keeps `_id`, a second
  projected field and a predicate the bounds do not answer exactly.
* `scripts/perf-campaign/probe_explain_shapes.py` compares the returned
  documents as well as the plan, so a covered answer that differed from
  mongod's would fail the probe.

## The count byte lanes for `find`, `update` and `delete`, measured

The roadmap's last Tier 2 line asks for the `count` byte lanes — the
index-entry paths `count` uses for `$ne`, `$in` and a prefix `$regex` — to be
extended to `find`, `update` and `delete`. The two bounded `$ne` rows above
are the `find` half on the 500k corpus: **1.06x and 1.10x**, without a
complement lane, because a bounded `$ne` stops as soon as the page is full.

The unbounded half is measured separately, on a 100k corpus that is re-seeded
before every shape and before every rep of the two write shapes
(`scripts/perf-campaign/bench_ne_unbounded.py`, raw output
`ne-unbounded-raw.txt`, five alternating rounds):

| shape | mongod 8.3.9 | KryptonDB 1.1.0 | ratio (median of 5) | worst round |
|---|---:|---:|---:|---:|
| `find({i:{$ne:0}}, {i:1,_id:0})`, no limit | 455.4 ms | 413.4 ms | **1.10x** | 1.03x |
| `updateMany({i:{$ne:0}}, {$set:{t:1}})` | 3132.7 ms | 1586.3 ms | **1.97x** | 1.95x |
| `deleteMany({i:{$ne:0}})` | 2992.2 ms | 1524.4 ms | **1.96x** | 1.91x |

**All three shapes win on this measurement.** The unbounded find was a real
loss when this record was first written: it read **0.75x**, below parity in
four of five rounds. The cause was not the engine — in process the same query
walks 99,999 documents in ~19 ms and composes the reply in ~30 ms — it was the
CURSOR: a `getMore` that named no `batchSize` drained 101 documents, the
`find`'s first-batch size, so an unbounded find paid **990 round trips** where
mongod answers the same cursor in **one** (probed: mongod's `getMore` with no
`batchSize` returns 99,898 documents, 1,198,776 bytes, in a single reply).

`getMore` now fills a batch by BYTES, up to mongod's 16 MB reply limit, and
honours a requested `batchSize` the way mongod does instead of clamping it
to one 10,000-document batch. KryptonDB's reply for the probed cursor is now
99,898 documents and 1,198,776 bytes in ONE reply, the same counts and the
same size as mongod's, and every find shape pays one `getMore`.

Measured inside the host budget on 2026-12-09, the unbounded find reads
**1.10x** with a **1.03x** worst round, so no round of it lost either. The
row's ratio does move with the host's load — the 2026-12-08 run of the
pre-refactor binary read 1.08x with a 0.92x worst round, taken at a load of
6.8--7.7 — which is why the harness now refuses to start above the budget's
ceiling, paces every round, and writes the load into the raw output.

## Reproducing it

```sh
# seed both servers (the harness seeds its own corpus)
mongosh --quiet --port 27199 scripts/perf-campaign/bench_covered_find.js
mongosh --quiet --port 27099 scripts/perf-campaign/bench_covered_find.js

# the server-side measurement, and the explain shapes
target/bench-venv/bin/python scripts/perf-campaign/bench_covered_find_raw.py \
    --rounds 5 --out scripts/perf-campaign/results/2026-12-08/covered-find-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/bench_ne_unbounded.py \
    --rounds 5 --out scripts/perf-campaign/results/2026-12-08/ne-unbounded-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/probe_explain_shapes.py \
    --out scripts/perf-campaign/results/2026-12-08/explain-shapes-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/bench_covered_limit_variants.py \
    --rounds 9 --out scripts/perf-campaign/results/2026-12-08/covered-limit-variants-raw.txt

# and the checker, which re-derives every number in this record
target/bench-venv/bin/python scripts/perf-campaign/check_covered_find.py
```

This measurement ran **inside** the host budget. The harness imports
`host_budget`: it refuses to start above the 0.6-per-core load ceiling, pins
itself to four of the eight cores, nices itself, waits before every round
until the load is back under the ceiling, and writes the budget line and the
load before each round into the raw output. The load across this run was
3.18--3.79 against a ceiling of 4.8. The claim is still the **ratio** between
two servers measured in the same session, alternating, on the same corpus —
not the absolute milliseconds.
