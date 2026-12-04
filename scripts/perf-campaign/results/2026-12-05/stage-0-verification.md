# 2026-12-04 — Stage 0 verification, and two live wrong answers found

The tree had **40 modified tracked files** across two interleaved work threads
and **no gate run since the last edit** (2026-12-04 06:33). This is the
verification pass: the gates, the headline performance number that had never
been measured on a release build, the differential sweep, and the two items the
handover plan had flagged as "probe before you edit".

Everything here was measured on this host (8 cores, 31 GiB, Manjaro
6.18.55) against **mongod 8.3.9** on `127.0.0.1:27099` and **KryptonDB
1.0.0 (release, LTO)** on `127.0.0.1:27199`.

Two probes speak the wire protocol directly
(`scripts/perf-campaign/mongo_raw.py`), because **mongosh serialises
JavaScript `undefined` as BSON null** — no shell probe can store or query a
real BSON `undefined`, and two of the questions below are exactly about it.

---

## 1. Gates

| Gate | Command | Result |
|---|---|---|
| fmt | `cargo fmt --all -- --check` | **PASS** |
| check | `cargo check --workspace --all-targets --locked` | **PASS** |
| clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | **PASS** |
| test | `cargo test --workspace --locked` | **PASS** — 110 targets, 935 tests, 0 failed, 0 ignored |
| doc | `cargo doc --no-deps --workspace --locked` | **PASS** |
| release | `cargo build --release --locked -p kryptondb-cli` | **PASS** |

The test gate's exit status is cargo's own, captured without a pipe:

```sh
cargo test --workspace --locked > scripts/perf-campaign/results/2026-12-05/gates-test.log 2>&1
echo "CARGO_TEST_EXIT=$?"      # 0
```

The full log is `gates-test.log` in this directory. The first run of this
gate **failed** (exit 101): the sort fix below moved the descending order, and
`crates/kryptondb-server/tests/sort_stream.rs` was still pinning the old one.
That is recorded rather than hidden — a piped `| tail` would have reported
*tail's* exit status and shown a green-looking tail.

`cargo deny check` was **not** run: it is not installed on this host (CI
installs it).

The test count moved from 934 to 935 because the sort fix added one
regression test.

---

## 2. The prefix-`$regex` count — the headline number, now measured

**The standing "12× slower" figure was stale.** The two-interval prefix-`$regex`
count lane lives in `crates/kryptondb-core/src/collection/queries.rs:1177-1233`,
last modified **2026-12-04 00:29**. The record that reported 331 ms against
mongod's 28 ms was written **2026-12-03 23:20 — 70 minutes earlier**. The
lane had never been measured.

Corpus: 500,000 documents, 100,000 distinct string values (`s: "v" + (i % 100000)`),
indexes `{s:1}` and `{i:1}`. p50 of 5 timed reps after one warm run, both
servers on this host.

```sh
mongosh --quiet --port 27099 scripts/perf-campaign/bench_count_distinct.js   # mongod
mongosh --quiet --port 27199 scripts/perf-campaign/bench_count_distinct.js   # kryptondb
```

| shape | mongod 8.3.9 | kryptondb (release) | verdict |
|---|---:|---:|---|
| `count({i:{$ne:0}})` | 225 ms | **20 ms** | kryptondb **11× faster** |
| `count({s:{$ne:"v0"}})` | 255 ms | **5 ms** | kryptondb **51× faster** |
| `count({s:{$regex:/^v1/}})` | 33 ms | **2 ms** | kryptondb **16× faster** |
| `count({pad:{$exists:true}})` | 333 ms | **253 ms** | kryptondb **1.3× faster** |
| `distinct("s")` — 100k values | 1042 ms | **191 ms** | kryptondb **5.5× faster** |
| `distinct("i")` — 500k values | 3364 ms | **1056 ms** | kryptondb **3.2× faster** |

**The answer was checked, not just the clock.** The benchmark script prints
timings and a spot-check of `countDocuments({})` and `distinct("s").length`; it
does **not** compare the regex count between servers, so a lane that returned
the wrong `n` would have looked exactly like this. Both servers were queried
directly on the same seeded corpus:

| | mongod | kryptondb |
|---|---:|---:|
| `countDocuments({s:{$regex:/^v1/}})` | 55555 | **55555** |
| `count({s:{$regex:/^v1/}})` | 55555 | **55555** |

**55555 is the independently computed expectation**: 11,111 distinct strings
match `/^v1/` (`v1`, `v10`–`v19`, `v100`–`v199`, `v1000`–`v1999`,
`v10000`–`v19999`), and each of the 100,000 values appears exactly 5 times in
500,000 documents.

**The one measured remaining gap on this corpus is gone.** It was a gap only
because it was measured before the lane landed.

---

## 3. The differential sweep

```sh
python3 scripts/perf-campaign/diff_random.py --n 300 --seed 1
```

300 filters, generated from a fixed seed, against an identical 60-document
corpus on both servers (including a real BSON `undefined`), with an `{s:1}`
index so the index lanes are reachable. Each filter compares the `_id` set a
`find` returns, the `count` the `count` command returns, and the error when
either server refuses.

**67 of 300 filters differ, and they are not 67 defects:**

| class | count | what it is |
|---|---:|---|
| both servers refuse, same code 22, different message | **26** | **harness noise** — the harness encoded BSON the drivers reject; the harness's own `decode_doc` check is lenient and let them through |
| exactly one server refuses | **10** | **real divergence** |
| both answer, with different answers | **31** | **real divergence** |

**41 real divergences out of 300 filters — 13.7%.** That is the differential
oracle's standing **at the time of this measurement, before the fixes of
§5**. It is now **0**: every one of the 41 was one of four families, and
§5 fixes all four. The shapes:

| shape | count | example |
|---|---:|---|
| comparison operators (`$lt`/`$lte`/`$gt`/`$gte`) | 17 | `s $eq decimal AND s $lte null` → mongod `[]`, kryptondb `[3]` |
| `$not` | 3 | `s.a $eq int32(11) AND s.a $not {$eq bool(False)}` → mongod `[]`, kryptondb all 60 |
| `$exists` | 3 | `s $lt bool(False) AND s $exists True` |
| `$eq`/`$ne` | 2 | `s $all [maxKey] AND s $ne minKey` |
| `$in`/`$nin` | 2 | `nope $all [maxKey] AND nope $nin [minKey]` |
| ...and **10 of the 31** name the field `nope`, which is absent from every document | | `nope $gte null` → mongod matches all 60, kryptondb matches none |

**The largest single class is a missing field.** mongod's query matcher treats
an absent field as `null` for the comparison family, so `nope $gte null`
matches every document; KryptonDB's does not. The expression resolver already
does the right thing (`CmpOperand::Missing` in
`crates/kryptondb-core/src/expression.rs`), which is why the **expression**
probes agree and the **query** ones do not.

**These divergences are pre-existing.** The sort fix below touches only the
sort path — `cmp_sort_parts`, `sort_key_of_element` and `EMPTY_ARRAY_SORT_KEY`
are called from `topk_cmp`, `apply_sort_collated`, `sort_keys_bytes` and
`sort_key`, and from nowhere in the matcher (`crates/kryptondb-core/src/document.rs`
references none of them). The differential's queries carry **no sort**, so the
sort path is not exercised by this sweep at all.

The `count`/`distinct` and the nullish probes were re-run after the fix and
are unchanged.

---

## 4. The two items the plan flagged for a probe before editing

### 4.1 The nullish index lane — **not** a live wrong answer

The plan escalated this because `component_constraint_collated`
(`crates/kryptondb-core/src/collection/mod.rs`) still expands a nullish
predicate to **both** index keys, while the matcher no longer treats
`undefined` and `null` as equal. The worry was that the index lane's
candidates are never re-checked, so `{a: null}` would keep a stored
`undefined`.

**Probe:** `scripts/perf-campaign/probe_nullish_index_lane.py`, output
`nullish-index-lane.json`. Every filter is run on an INDEXED and an UNINDEXED
copy of the same corpus, on both servers, and the two answers are compared
with each other as well as with mongod. A refusal is classified as a refusal
and never compared as an answer — mongod and KryptonDB refuse the `undefined`
OPERAND with their own wording, and comparing that wording would manufacture
a mismatch out of two agreeing refusals.

Corpus: id 1 = explicit `undefined`, id 2 = explicit `null`, id 3 = **missing
field**, id 4 = int.

| filter | mongod | kryptondb (indexed) | kryptondb (unindexed) |
|---|---|---|---|
| `{a: null}` | `[2, 3]` | `[2, 3]` | `[2, 3]` |
| `{a: {$ne: null}}` | `[1, 4]` | `[1, 4]` | `[1, 4]` |
| `{a: {$in: [null]}}` | `[2, 3]` | `[2, 3]` | `[2, 3]` |
| `{a: {$nin: [null]}}` | `[1, 4]` | `[1, 4]` | `[1, 4]` |
| `{a: {$exists: true}}` | `[1, 2, 4]` | `[1, 2, 4]` | `[1, 2, 4]` |
| `{a: {$exists: false}}` | `[3]` | `[3]` | `[3]` |
| `{a: undefined}` | refused, code 2 | refused, code 2 | refused, code 2 |
| `{a: {$ne: undefined}}` | refused, code 2 | refused, code 2 | refused, code 2 |

**Verdict: no divergence.** Indexed and unindexed agree on every row, and both
agree with mongod. The index lane over-fetches the `undefined` candidate and
the matcher re-checks it away — the answer is right, the fetch is wasted. The
escalation is downgraded to a **comment fix**, and the comments that claimed
the matcher "treats null, undefined and missing alike" were corrected.

### 4.2 The sort order — **a live wrong answer, found and fixed**

The plan found two files in the same tree stating incompatible rules:
`expression.rs` said a missing path "sorts STRICTLY BELOW `null`", and
`crates/kryptondb-server/tests/sort_byte_lane.rs` said "undefined ties null",
with a passing test asserting the tie. The plan's instruction was to probe,
not to edit.

**Probe:** `scripts/perf-campaign/probe_sort_edge_order.py`, output
`sort-edge-order.json`. Four corpora, each inserted in the order that
separates a strict order from a tie:

| corpus | what it separates |
|---|---|
| `edge` | the byte lane's edge corpus — MinKey, the field's own empty array, `undefined`, missing, `null`, and the type groups |
| `edge_reversed_nullish` | the nullish trio in the opposite insertion order |
| `edge_undefined_first` | `undefined` before the empty array — the corpus that separates "the empty array ties `undefined`" from "the empty array has its own key" |
| `key_set` | the corpus of `regression_audit.rs`'s `index_key_set_parity_undefined_null_empty_array` |

**mongod 8.3.9's order**, ascending:

```text
MinKey  <  { the field's own empty array, an explicit `undefined` }  <  { an explicit `null`, a MISSING field }  <  numbers  <  ...
```

Both groups are TIES, and every tie keeps the INSERTION order, in both
directions. Descending is the exact reverse. The empty array and `undefined`
tie because two corpora that insert them in opposite orders both answer in
insertion order — a strict order would have had to put the empty array first
in one of them and last in the other.

**KryptonDB was wrong.** The byte lane encoded an explicit `undefined` as
`null` (`sort_key_of_element`, `crates/kryptondb-core/src/collection/mod.rs`),
and the parsed lane's empty-array marker sorted it strictly below `undefined`.
Both put `undefined` on the wrong side of the null group.

| corpus / direction | mongod | kryptondb (before) |
|---|---|---|
| `edge_reversed_nullish` ascending | `[1, 2, 5, 3, 4, 6, 7, 13, 8, …]` | `[1, 2, 3, 4, 5, 6, 7, 13, 8, …]` |
| `edge` descending | `[…, 4, 5, 2, 3, 1]` | `[…, 3, 4, 5, 2, 1]` |
| `key_set` descending | `[7, 6, 9, 12, 8, 5, 10, 4, 3, 1, 2, 11]` | `[…, 4, 2, 3, 1, 11]` |

**The fix**, in `crates/kryptondb-core/src/collection/mod.rs`:

- `sort_key_of_element` no longer collapses a `0x06` element into null's tag.
  `undefined` keeps `[TAG_UNDEFINED]`, which is `0x02`, strictly below null's
  `[TAG_NULL]`, `0x03`.
- `EMPTY_ARRAY_SORT_KEY` is `[TAG_UNDEFINED]` — the same key an explicit
  `undefined` gets, so the two tie, as mongod's do.
- `cmp_sort_parts` ties the parsed lane's empty-array marker with `undefined`
  (and keeps it below the null group and above MinKey), so the **parsed** lane
  agrees too. The plan's first version of this change inferred the empty
  array's tie from the byte lane alone; a third corpus was added to settle it
  before the key was changed.

**Verified end to end.** After the fix the probe reports **18 of 18** agree
flags true — every corpus, ascending and descending, indexed and unindexed,
**and** the `collation:{locale:"simple"}` path that makes KryptonDB run the
PARSED lane instead of the byte lane:

```text
clean: True
all agree flags true: True | count: 18
```

The nullish probe still reports `clean: True` — 0 index-lane divergences, 0
mismatches against mongod.

**Regression tests**, each pinned to mongod's measured order rather than to a
hand-written guess:

- `crates/kryptondb-server/tests/sort_byte_lane.rs` — the edge order, plus a
  new test that runs the nullish question over **both** insertion orders.
- `crates/kryptondb-server/tests/sort_stream.rs` — the same order through the
  streaming path.
- `crates/kryptondb-core/tests/regression_audit.rs` — the key-set corpus's
  **unindexed** descending order, which moved from `[…, 4, 2, 3, 1, 11]` to
  `[…, 4, 3, 1, 2, 11]`. The **indexed** order did not move.

---

## 5. The Stage 0.3 verdict — the two "fixes" did not hold

The handover plan asked this pass to CONFIRM two pre-existing fixes: the
`cmp_coll` MinKey/MaxKey fallback and the Decimal128 malformed-value
guard. **Neither held.** Probing them against mongod found three real
wrong answers, all now fixed and all pinned by regression tests.

### 5.1 `cmp_coll`'s MinKey/MaxKey fallback was over-broad

The fallback fired when *either* side was MinKey/MaxKey, so a document
holding MaxKey matched `{$gte: 5}` — mongod does not.

mongod's rule, measured over a corpus of MinKey, MaxKey, int, string, null
and missing:

| filter | mongod |
|---|---|
| `{$gte: 5}` | the int only |
| `{$lt: 5}` | nothing |
| `{$gte: MinKey}` | every document |
| `{$lte: MaxKey}` | every document |

mongod's comparison is **TYPE-BRACKETED**: an ordinary bound only ever
matches inside its own type bracket, while a MinKey/MaxKey **operand** is
the global extreme.

**The fix** (`crates/kryptondb-core/src/document.rs`): the fallback now
fires only when the *operand* (`b`, the query side) is MinKey/MaxKey. A
document that HOLDS an extreme no longer matches an ordinary bound.

**The probe:** `scripts/perf-campaign/probe_minmax_operand_rules.py` →
`results/2026-12-05/minmax-operand-rules.json`. **35 filters** over MinKey,
MaxKey, null, int, string and a missing field, on an INDEXED and an
UNINDEXED copy: `clean: True`, 0 mismatches, 0 index-lane divergences. (A
refusal is not counted as a mismatch — two servers refusing with different
wording agree — and the probe's verdict reports no refusal list, so no
refusal count is claimed here.) The probe also pins the rule mongod actually
has — MinKey and
MaxKey are LITERAL values in the equality family (`$eq`, `$ne`, `$in`,
`$nin`, `$all` match only a document holding that extreme) and GLOBAL
EXTREMES in the range family (`$lt MaxKey` matches every document except
the one holding MaxKey).

### 5.2 The Decimal128 guard was the wrong fix site

The old guard refused to INDEX a decimal128 whose coefficient is wider than
the type's 34 digits. That was papering over a decoder that disagreed with
mongod.

The canonical `bson` 3.1.0 implementation is the oracle: it rejects a
coefficient above `10^34 - 1` and `ParsedDecimal128::new` replaces it with
zero — "Invalid coefficients get silently replaced with zero". Probed
against mongod 8.3.9 with raw bytes: a decimal128 with coefficient `10^34`
matches `{a: {$eq: 0}}` and `{a: {$lte: 0}}` and does NOT match
`{a: {$gt: 0}}`. mongod STORES the bytes verbatim and READS them as zero.
The large form behaves the same way (a large-form coefficient is
`>= 2^113 > 10^34 - 1`).

**The fix** (`crates/kryptondb-core/src/dec128.rs`): `decode` maps an
over-wide coefficient to zero. `fits_digits34` and `has_malformed_decimal`
became dead code and were **removed** — the index guard is gone, because
mongod indexes such a value as zero.

**The test:** `probed_over_wide_coefficient_reads_as_zero` pins the small
form, the legal 34-nine maximum, and the large form.

### 5.3 A missing field compares as NULL

This is the family the sweep's biggest class pointed at — 10 of the 31
differing rows named a field absent from every document.

mongod's rule, measured exhaustively: **a missing field compares as NULL,
and the comparison operators are type-bracketed.**

| filter | matches a missing field? |
|---|---|
| `{$gte: null}`, `{$lte: null}` | yes |
| `{$gt: null}`, `{$lt: null}` | no |
| `{$gte: MinKey}`, `{$gt: MinKey}` | yes (null is above MinKey) |
| `{$lt: MaxKey}`, `{$lte: MaxKey}` | yes |
| `{$gte: 5}`, `{$gte: "s"}`, `{$gte: <date>}` | no |

**The fix** (`crates/kryptondb-core/src/document.rs`): the missing-field
branch hands the field to the same comparator as `Bson::Null`, which reuses
the existing type-bracketing. **The test:** `a_missing_field_compares_as_null`
in `crates/kryptondb-core/tests/raw_match.rs` pins all 23 cases across
**both** the parsed and the byte lane.

### 5.4 The last family: a filter that names the same field twice

After 5.1–5.3 the sweep still differed on 20 of 300 filters. Every one of
them decomposed to the same shape: **the filter document named the same
field twice.**

mongod builds a predicate for EVERY element of a filter document, so the
predicates are ANDed. Measured on a corpus of `s` = 5, 7, 9, indexed and
unindexed:

| filter | mongod | kryptondb (before) |
|---|---|---|
| `{s: {$eq: 5}, s: {$ne: 100}}` | `[5]` | all three documents |
| `{s: {$ne: 100}, s: {$eq: 5}}` | `[5]` | `[5]` (last wins, coincidentally right) |
| `{s: {$eq: 5}, s: {$eq: 7}}` | `[]` | `[7]` |
| `{s: {$eq: undefined}, s: {$eq: 5}}` | refuses | `[5]` |

A BSON document is a MAP, so the second predicate REPLACED the first: the
query answered WIDER than it was asked, and a filter that names a field
twice with an `undefined` in it did not refuse where mongod refuses.

**The fix** (`crates/kryptondb-core/src/dupkeys.rs`, hooked in
`crates/kryptondb-protocol/src/op_msg.rs`): the command's bytes are patched
BEFORE the command is parsed, so the repeated names are still visible. Only
the repeated names move, into ONE `$and` element; every element whose name
appears once stays at the top level, so a unique field keeps its place (an
index can still answer it) and a top-level operator (`$comment`, `$text`)
stays a top-level operator.

```text
{a: 1, s: {$eq: 5}, s: {$ne: 100}, $comment: "x"}
  →  {a: 1, $and: [{s: {$eq: 5}}, {s: {$ne: 100}}], $comment: "x"}
```

mongod's answer to the rewritten form was measured too, and it is the same
answer — the rewrite changes the spelling, not the meaning.

Both filter carriers are rewritten: `filter` (`find`, `update`, `delete`)
and `query` (`count`, `distinct`, `findAndModify`).

**The tests:** `crates/kryptondb-core/src/dupkeys.rs` (unit) and
`crates/kryptondb-server/tests/duplicate_filter_keys.rs` (the wire path —
a `Document` cannot hold a repeated field name, so the test drives
`decode_from_bytes`). The server test covers the two-repeated-names shape,
which the sweep cannot reach: its filters carry at most two conjuncts, so
only one name can repeat, and only the test holds that case.

### 5.5 The sweep after the fixes

```sh
python3 scripts/perf-campaign/diff_random.py --n 300 --seed 1
```

**300 filters, 26 differ, and every one of the 26 is a refusal on BOTH
servers with the SAME error code** — the harness encoded BSON the drivers
reject. **0 real divergences**, down from 41.

The 41 divided into the four families above: the missing-field rule (the
largest class), the MinKey/MaxKey operand rule, the decimal rule, and the
duplicate-field-name rule.

### 5.6 What the duplicate-key check costs the parse — UNMEASURED

The check runs on every OP_MSG, so its cost belongs on the record. A timing
harness was written and run, and **it did not produce a usable number**: on
this host every line reported `0 ns/op`, because the optimizer elided the
work (the frames varied per iteration and the results were black-boxed, and
it still reported zero). The ratios such a run prints are meaningless.

**So the cost is UNMEASURED.** What IS true of the implementation:

- one `RawIter` pass over the command body, in the same pass that finds
  the carriers;
- the carriers sit in fixed slots (two of them), so an ordinary command
  allocates NOTHING on this path;
- a filter is rewritten only when it really names a field twice, and only
  then is a buffer allocated.

A real figure needs a harness the optimizer cannot defeat (a criterion
benchmark, or a driver-level measurement). Until then, treat the check's
share of the parse as an open question.

---

## 6. Measured vs. not measured

**Measured here:** the six gates on the final tree (all exit 0; 948 tests
across 111 targets, 0 failed); the `count`/`distinct` rows on a release
build with their answers checked against both servers and against an
independently computed expectation; the differential sweep over 300 filters
before and after the fixes (41 real divergences → **0**); the nullish index
lane over eight filters on indexed and unindexed copies; the sort order
over four corpora in both directions, indexed and unindexed, and on both the
byte and the parsed lane; the MinKey/MaxKey and `undefined` operand rules
over 35 filters on indexed and unindexed copies; the array-descent and
dotted-path rules over 17 filters (9 top-level, 8 dotted) on indexed and
unindexed copies; and the
duplicate-field-name rule over seven filter shapes.

**Not measured here, and still open:**

- The **duplicate-key check's cost on the parse path** (§5.6): the harness
  could not produce a number, so there is no figure.
- The **expression array-descent resolver**, the highest-severity open
  divergence — `$project:{x:"$items.price"}` answers `null` where mongod
  answers an array, because `resolve_doc_path` indexes an array numerically
  instead of mapping over its elements.
- The **`$lookup` `let`-with-missing** divergence.
- A **covered / index-only `find** — no such path exists.
- The **scan loop**, which has never been profiled.
- Any figure on **CI hardware or a real fixture**: every number here is one
  host.
