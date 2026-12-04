# 2026-12-04 — `count` byte lane and `distinct` read path, measured

> ## CORRECTION — the numbers in this file were measured on a DEBUG build
>
> Re-measured on 2026-12-03/04 against a **release** binary
> (`cargo build --release -p kryptondb-cli`), the same script on the same
> corpus gives 15–28× lower numbers on every path this file reported, and a
> **debug** build reproduces the recorded figures almost exactly:
>
> | shape | recorded here | debug build, re-measured | **release build, re-measured** |
> |---|---:|---:|---:|
> | `count({pad:{$exists:true}})` | 4853 ms | 3846 ms | **252 ms** |
> | `count({s:{$regex:/^v1/}})` | 6619 ms | 9046 ms | **331 ms** |
> | `distinct("s")` | 1246 ms | 1344 ms | **149 ms** |
> | `distinct("i")` | 8338 ms | 8475 ms | **863 ms** |
>
> `distinct("s")` and `distinct("i")` are within 8% and 2% of the recorded
> values on a debug build and 8–10× off on a release build. mongod's own
> numbers reproduce in the same session (197 / 220 / 28 / 290 ms against the
> recorded 210 / 179 / 23 / 273), so the host is comparable — the difference
> is the binary, not the machine.
>
> **I cannot prove which binary the original run used**; what I can show is
> that a debug build reproduces these figures and a release build does not.
> The recorded "18–288× behind mongod" and "2.0–2.6× behind on `distinct`"
> conclusions are therefore **not kryptondb's standing**. They are a build
> artifact. (The 18–288× range is the gap column of the table below: 29×, 30×,
> 18× and 288× on the four `count` rows.) Every table below is left as recorded, with the corrected
> release-build figures in §"Corrected standing".
>
> The "1.50–1.88× byte-lane speedup" is likewise a debug-build ratio.

## Corrected standing — release build, same session, same corpus

| shape | mongod 8.3.9 | kryptondb (release) | verdict |
|---|---:|---:|---|
| `count({i:{$ne:0}})` | 197 ms | **21 ms** | kryptondb **9× faster** |
| `count({s:{$ne:"v0"}})` | 220 ms | **6 ms** | kryptondb **37× faster** |
| `count({pad:{$exists:true}})` | 290 ms | **252 ms** | kryptondb **1.15× faster** |
| `count({s:{$regex:/^v1/}})` | 28 ms | **331 ms** | kryptondb **12× slower** |
| `distinct("s")` — 100k values | 856 ms | **149 ms** | kryptondb **5.7× faster** |
| `distinct("i")` — 500k values | 3527 ms | **863 ms** | kryptondb **4.1× faster** |

p50 of 5 reps after one warm run, both servers on this host, kryptondb
unpinned. The two `$ne` rows include the new index-entry complement path
(§"`$ne`/`$nin` answered from index entries"); the other four rows are
unchanged code, so their improvement is the build alone.

**The one real remaining gap is the prefix `$regex`: 331 ms against mongod's
28 ms.** mongod answers it with an index range and no fetch; kryptondb still
scans all 500k. The debug-build figures made that look like 288×; it is 12×.

---

## Original record (debug build — see the correction above)

500,000 documents, 100,000 distinct string values, two indexes (`{s:1}`,
`{i:1}`). Both servers on this host.

```sh
mongosh --quiet --port 27099 scripts/perf-campaign/bench_count_distinct.js   # mongod 8.3.9
mongosh --quiet --port 27199 scripts/perf-campaign/bench_count_distinct.js   # kryptondb
```

## `count` with a non-indexable filter — the byte lane

`count_matching_extras` used to parse every record and run the parsed matcher.
It now runs `filter_matches_extras_bytes` over the record's bytes and
materializes only when the filter needs the document (`$text`, a geo
predicate). The two matchers carry identical guards, so the answers agree.

Measured by reverting **only** the count lane, rebuilding, re-seeding the same
corpus, measuring, then restoring — same data, same method, same host.

| shape | before (parse every record) | after (byte lane) | speedup |
|---|---:|---:|---:|
| `count({i: {$ne: 0}})` | 9065 ms | **6059 ms** | **1.50×** |
| `count({s: {$ne: "v0"}})` | 9468 ms | **5287 ms** | **1.79×** |
| `count({pad: {$exists: true}})` | 9106 ms | **4853 ms** | **1.88×** |

**Method, corrected.** `bench_count_distinct.js:44-57` does **one untimed warm
call and 5 timed reps**, and reports `p50 = samples[2]` after sorting — the
median of 5. The mongosh API-call logs from the runs that produced this table
show 6 calls per shape, which agrees with the script. An earlier version of
this file said "p50 of 3 runs after one warm run"; that was wrong about the
method.

The script also prints `min` and `max` beside `p50`, and **only `p50` was
recorded here**, so the run-to-run spread on these rows is not recoverable from
this file. The raw console output of those runs was not preserved.

**The lane also removes a memory cost, not just a CPU one.** `StoredDoc::parse`
caches into a `OnceLock<Box<Document>>` retained for the record's lifetime, so a
count over 500k records pinned a parsed copy of every one of them. The byte lane
pins none.

### Where kryptondb still stands against mongod

| shape | mongod 8.3.9 | kryptondb (byte lane) | gap | comparable? |
|---|---:|---:|---:|---|
| `count({i: {$ne: 0}})` | 210 ms | 6059 ms | **29×** | **no** — mongod is index-only |
| `count({s: {$ne: "v0"}})` | 179 ms | 5287 ms | **30×** | **no** — mongod is index-only |
| `count({pad: {$exists: true}})` | 273 ms | 4853 ms | **18×** | **yes** — COLLSCAN on both |
| `count({s: {$regex: /^v1/}})` | 23 ms | 6619 ms | **288×** | **no** — mongod is index-only |

**Three of these four rows are not scan-vs-scan, and the reason is the
planner, not the matcher.** A follow-up probe
(`index-shapes-probe.md`, same directory) recorded mongod's actual plans:

* `count({s:{$ne:"v0"}})` → `COUNT > IXSCAN[s_1] bounds=["[MinKey, \"v0\")",
  "(\"v0\", MaxKey]"]` — **no FETCH, no residual**. mongod counts index
  entries and never touches a document.
* `count({s:{$regex:/^v1/}})` → `COUNT > IXSCAN[s_1] bounds=["[\"v1\",
  \"v2\")", "[/^v1/, /^v1/]"]` — again no FETCH.
* `count({pad:{$exists:true}})` → `COLLSCAN` on both servers (`pad` is
  unindexed on both), and even with an index mongod answers `$exists: true`
  with `FETCH residual > IXSCAN [MinKey, MaxKey]` — it fetches every document
  too.

KryptonDB's `component_constraint_collated` returns `None` for `$ne`, `$nin`,
`$exists`, `$not` and `$regex` on any secondary index
(`collection/mod.rs:1399-1401`), and `count_constraint` refuses the same
shapes (`queries.rs:1160-1164`), so it never touches `{i:1}` or `{s:1}` and
scans 500,000 records.

**An earlier version of this file attributed the 29×/30× rows to matcher
speed. That was wrong: they are planner gaps, exactly like the `$regex` row.**
The byte matcher gap is real but it is only visible in the `$exists` row, the
one honest scan-vs-scan comparison.

The byte lane is a real 1.5–1.9× step, **not** a fix. Two separate gaps remain:

1. **The `$exists` row: 9.7 µs/document against mongod's 0.55 µs.** The
   enumerable per-document work — a `Vec<Element>` malloc, a `Vec<Bson>`
   malloc, a 40-byte `String` malloc plus UTF-8 revalidation that `$exists`
   then discards, a per-document `$options` SipHash lookup, a per-document
   `filter_needs_document` re-walk, three TLS deadline reads — plausibly totals
   0.3–1 µs. **That does not account for 9.7 µs, and this file does not claim
   it does.** The remaining cost is unprofiled; a `perf record` on the same
   corpus is the next step, not a guess.
2. **The planner gaps above.** A `$ne`/`$nin` complement and a prefix-regex
   range are both index paths mongod has and kryptondb does not. They are
   worth far more than the byte lane was: mongod's 210 ms and 23 ms are
   index-entry counts, not document scans.

## `distinct` on a high-cardinality indexed field — the raw read path

`distinct_via_index` read the representative document with
`get_path_values(doc.parse(), key)`. It now reads
`raw::get_path_values_raw(doc.as_bytes(), key)` + `Element::to_bson()`, and the
`read_log` pass uses `raw::id_key_of_stored` instead of re-walking the index and
re-parsing every representative document.

| shape | mongod 8.3.9 | kryptondb |
|---|---:|---:|
| `distinct("s")` — 100k values | 633 ms | 1246 ms (2.0×) |
| `distinct("i")` — 500k values | 3186 ms | 8338 ms (2.6×) |

**No before/after was measured for this one.** The revert-and-remeasure method
was applied to the count lane only; the distinct numbers above are a single
build against mongod. Treat the 2.0–2.6× gap as the current standing, not as a
measured improvement.

### Why not a key decoder

`Int32(5)`, `Int64(5)`, `Double(5.0)` and `Decimal128("5.00")` encode to
byte-identical keys by design (`document.rs:1796-1799`), so decoding a key back
to a value would change the returned BSON type — a wrong answer.
`Element::to_bson` decodes one element at a time and preserves the stored type,
which is why the raw read path is the right shape and a decoder is not.
`distinct_index_lane.rs::the_lane_returns_the_stored_numeric_type` is the
anti-decoder regression.

## Correctness defects found while planning the fix

The same probe that recorded mongod's plans found three silent wrong answers
in kryptondb, all in the regex-operand family. Full detail in
`index-shapes-probe.md`; pinned by
`crates/kryptondb-server/tests/regex_value_position.rs`.

| defect | before | after |
|---|---|---|
| A bare regex in value position was **planned as an equality** | `find({s:/^v1/})` on an indexed field returned `[15]` where mongod returns `[2,3,9,15]`; `count` returned 1 where mongod returns 4; reached `update` and `delete` | planner declines the shape (`component_constraint_collated`, `component_constraint_hashed`) |
| A stored regex value was invisible to the **`$regex` operator** form | `{s:{$regex:/^v1/}}` missed it even with no index (`regex_matches` answers `false` for non-strings) | `regex_query_matches` matches a stored regex of equal pattern+options |
| `$ne` accepted a regex operand | answered 17 where mongod raises **code 2 BadValue** | `validate_field_ops` refuses it at any depth |
| The **aggregate streaming head** never validated its `$match` | `aggregate([{$match:<invalid>},$group])` — and therefore the driver's `countDocuments` — silently answered (usually 0) for every invalid filter mongod rejects: unknown operator, bad `$regex` flag, invalid pattern, non-integer `$size`, zero `$mod` divisor, regex `$ne` | the streaming head validates `match_filter` before `plan_extras` |
| An **`undefined` operand** was answered instead of refused | mongod raises code 2 `cannot compare to undefined` (comparison family, `$all`) and `cannot insert undefined into InListData` (`$in`/`$nin` element); `$exists: undefined` coerces to **false** | `validate_filter` refuses it; `$exists` coerces `undefined` to false |

**The sharpest form of the first one: adding `.sort({_id:1})` changed the
answer.** A sort routes `find` through the `_id_` index lane, which walks
every entry and re-checks, so the sorted answer was correct while the
unsorted one was wrong. That is also why the first version of the probe
missed it — its id helper sorted.

The fourth row is the widest: it is not specific to regexes, and the
`countDocuments` shape is what every driver's `count_documents` sends.

The fifth needed a raw OP_MSG client: **mongosh serialises JavaScript
`undefined` as BSON null**, so no shell probe can exercise a real `undefined`
at all. That probe also corrected the `$ne` complement — mongod's
`{$ne: null}` **returns** a document holding an explicit undefined, so the
complement must exclude the null key only.

**The `Undefined`/`Null` divergence was FOUND here and is FIXED** (the fix
landed after this probe was recorded; the table above is the state at the
time). Core BSON equality no longer treats `Undefined` and `Null` as equal,
so `{s: null}` matches an explicit null and a missing field but NOT a stored
`undefined`, and `{$ne: null}` includes it where mongod's does. The matcher
and the index now agree — an explicit `undefined` is keyed under
`encoded_key(Undefined)` and a missing field under `encoded_key(Null)`.

Re-probed against mongod 8.3.9 on 2026-12-04 with a raw OP_MSG client and
matched on every nullish predicate, indexed and unindexed
(`scripts/perf-campaign/results/2026-12-05/nullish-index-lane.json`).

## Correctness guards added at the same time

`single_field_index` matched on `fields.len()==1 && fields[0].0==field` and
nothing else, so `distinct_via_index` accepted index kinds whose keys are not
the field's values or whose document set is short. Probed 8.3.9 — mongod answers
all four with a `COLLSCAN`, so the lane now declines:

| kind | mongod plan | kryptondb before | now |
|---|---|---|---|
| hashed | COLLSCAN | returned **hash values** | declines → scan |
| partial | COLLSCAN | returned only the indexed subset | declines → scan |
| text | COLLSCAN | top component only | declines → scan |
| geo | COLLSCAN | top component only | declines → scan |
| **sparse** | **DISTINCT_SCAN** | correct | **kept** — the answers already match |

Sparse is deliberately not guarded: mongod uses `DISTINCT_SCAN` on one and this
engine's sparse index already omits the same documents, so declining would cost
the fast path for nothing.

The hashed case was a live wrong answer: `distinct` on a hashed index returned
`encoded_key(Int64(hash_value(v)))` values. `distinct_index_lane.rs` pins it.

## Cost of the guards

`distinct` on those four index kinds now falls back to a collection scan —
slower than before and correct, where before it was faster and wrong. Approved
at plan time; `docs/phase-1-plan.md:69-90` is the rule behind it.
