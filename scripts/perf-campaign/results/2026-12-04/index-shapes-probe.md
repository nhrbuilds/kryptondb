# 2026-12-04 — what mongod's planner does with the shapes kryptondb scans

Probe-first, against live mongod **8.3.9** on this host.

```sh
mongosh --quiet --port 27099 scripts/perf-campaign/probe_index_shapes.js
```

Three collections over the same logical corpus, so the only difference is the
index:

| collection | index on `s` | `s` holds |
|---|---|---|
| `clean` | `{s:1}`, **clean** (one entry per document) | scalars, missing, `null`, `undefined`, a regex value, a date, a long |
| `multi` | `{s:1}`, **multikey** | the same plus arrays and an embedded document |
| `noidx` | none | the `clean` corpus |

Every row records the matched `_id`s **and** the winning plan with its index
bounds, because a plan alone does not say whether the answer is right, and an
answer alone does not say which lane produced it.

## 1. `$ne` / `$nin` — mongod builds a COMPLEMENT as N intervals

| shape | mongod `find` plan (clean) | mongod `count` plan (clean) |
|---|---|---|
| `{s:{$ne:"v0"}}` | `FETCH > IXSCAN bounds=["[MinKey, \"v0\")", "(\"v0\", MaxKey]"]` | **`COUNT > IXSCAN`** — no FETCH, no residual |
| `{s:{$nin:["v0","v1"]}}` | `FETCH > IXSCAN bounds=["[MinKey, \"v0\")", "(\"v0\", \"v1\")", "(\"v1\", MaxKey]"]` | **`COUNT > IXSCAN`** — no FETCH, no residual |
| `{s:{$ne:5}}` | `FETCH > IXSCAN bounds=["[MinKey, 5)", "(5, MaxKey]"]` | `COUNT > IXSCAN` |
| `{s:{$ne:{a:1}}}` | `FETCH > IXSCAN bounds=["[MinKey, { a: 1 })", "({ a: 1 }, MaxKey]"]` | `COUNT > IXSCAN` |
| `{s:{$ne:null}}` | `FETCH > IXSCAN bounds=["[MinKey, null)", "(null, MaxKey]"]` | `COUNT > IXSCAN` |
| `{s:{$nin:[null]}}` | `FETCH > IXSCAN bounds=["[MinKey, null)", "(null, MaxKey]"]` | `COUNT > IXSCAN` |
| `{s:{$ne:["v0"]}}` | **`COLLSCAN`** — a whole-array operand is not index-answerable | `COUNT > COLLSCAN` |
| `{s:{$ne:/^v1/}}` | **error 2** `Can't have regex as arg to $ne.` | same error |
| `{s:{$nin:[]}}` | `COLLSCAN` | **`RECORD_STORE_FAST_COUNT`** (total, no scan) |

So the shape is: **sort the excluded keys, and take the gaps between them** —
two intervals for `$ne`, three for `$nin` of two values, `N+1` in general.
`MinKey` and `MaxKey` are literally the bounds on the open ends.

**The index-only count is exact only on a CLEAN index.** On `multi` the same
bounds appear but a residual is required:

| shape | mongod plan (multi) |
|---|---|
| `{s:{$ne:"v0"}}` | `COUNT > FETCH residual={"s":{"$not":{"$eq":"v0"}}} > IXSCAN bounds=[two intervals]` |
| `{s:{$nin:["v0","v1"]}}` | `COUNT > FETCH residual={"s":{"$not":{"$in":["v0","v1"]}}} > IXSCAN bounds=[three intervals]` |
| `{s:{$ne:null}}` | **`COUNT > COLLSCAN`** — nullish on a multikey index is not index-served at all |
| `{s:{$nin:[null]}}` | **`COUNT > COLLSCAN`** |

### The nullish answer is not the one people assume

`{s:{$ne:null}}` on `clean` matched `_id`s
`[1,2,3,4,5,6,7,8,9,10,11,15,16,17,18]` — **15 of 18**. Excluded: `s: null`
(12), `s: undefined` (13) **and `s` missing** (14).

`{s:{$ne:"v0"}}` matched 17 — it **includes** null, undefined and missing.

So a nullish `$ne`/`$nin` excludes all three of null / undefined / missing,
while a non-nullish one includes them. That is only index-only-exact because
**mongod keys undefined and missing under the same `null` index key** as an
explicit null — the two-interval complement `[MinKey, null) ∪ (null, MaxKey]`
then excludes all three at once. `exists-false` corroborates it: its bounds
are `["[null, null]"]` and it still needs a residual to separate missing from
an explicit null.

**This is the trap for a kryptondb port.** KryptonDB's `null_undef_keys()`
holds `undefined` and `null` under two distinct keys, so a naive complement
over `[MinKey, null) ∪ (null, MaxKey]` would keep the undefined entry and
over-count by one. A nullish complement has to exclude **both** keys.

## 2. `$regex` — a prefix becomes a range PLUS a regex-value interval

mongod's bounds for a prefix regex are always **two** intervals:

```
{s: {$regex: /^v1/}}   bounds = ["[\"v1\", \"v2\")", "[/^v1/, /^v1/]"]
```

The second interval is not decoration. `clean` holds `_id: 15` with
`s: /^v1/` — a **regex value**, not a string — and mongod matches it:

| shape | `clean` `_id`s | note |
|---|---|---|
| `{s:{$regex:/^v1/}}` | `[2,3,9,15]` | 15 is the stored regex |
| `{s:{$regex:"^v1"}}` | `[2,3,9,15]` | same |
| `{s:/^v1/}` (bare) | `[2,3,9,15]` | same |
| `{s:{$regex:/^v1$/}}` | `[2]` | stored regex is `/^v1/`, not `/^v1$/` |
| `{s:{$regex:/v1/}}` | `[2,3,8,9]` | stored regex is not `/v1/` |
| `{s:{$regex:/^v1/,$options:"i"}}` | `[2,3,7,9]` | options differ |

**Rule: a field holding a regex value matches a `$regex`/`$regex`-literal
query when the stored pattern AND options equal the query's.** KryptonDB's
`$regex` operator arm (`document.rs:1006-1016`) calls `regex_matches`, which
returns `false` for anything but `Bson::String`, so it misses this — while its
**bare**-regex arm (`document.rs:1342-1351`) does handle it. That asymmetry
is a live divergence, and the probe pins it.

### Which patterns get a tight range

| pattern | bounds | residual on clean |
|---|---|---|
| `/^v1/` | `["v1","v2")` + regex interval | **none** — index-only count |
| `/^v1$/` | `["v1","v2")` + regex interval | yes (`{"s":{"$regex":"^v1$"}}`) |
| `/^v\.1/` | `["v.1","v.2")` + regex interval | **none** — the escaped dot is a literal |
| `/^é/` | `["é","ê")` + regex interval | **none** — the successor is the next **code point**, not the next byte |
| `/^v[01]/` | `["v","w")` + regex interval | yes — prefix up to the class |
| `/^v1/s` | `["v1","v2")` + regex interval | **none** |
| `/^v1/x` | `["v1","v2")` + regex interval | **none** |
| `/^v1/i` | `["", {})` + regex interval | yes — case-insensitive loses the range |
| `/^v1/m` | `["", {})` + regex interval | yes — multiline `^` is not a prefix |
| `/^/` | `["", {})` + regex interval | yes |
| `/v1/` | `["", {})` + regex interval | yes |
| `/^(v1\|v2)/` | `["", {})` + regex interval | yes |

`["", {})` is "every string": the lower bound is the empty string and the upper
bound is the end-of-strings marker. It is type-bracketed to strings — `/^/`
matched exactly the 9 string-valued documents, not the number, bool, null,
undefined, missing, regex, date or long ones.

So the tight range needs: `^`-anchored, case-sensitive, not multiline, and a
literal prefix (escapes included, a character class ends it). Anything else
degrades to the whole string range plus a residual — which is still better
than a collection scan, and is what kryptondb should do rather than decline.

### Not probeable from mongosh

`{s:{$regex:"^\u{10FFFF}"}}` and `{s:{$regex:"^\u00ff"}}` both fail in the
shell with `Invalid UTF-8 string in BSON document` before reaching the server,
so the highest-code-point successor bound is **unverified**. Any
implementation must decline (fall back) when it cannot build a successor
rather than assume one.

## 3. `$exists` is never index-only

| shape | plan |
|---|---|
| `{s:{$exists:true}}` | `COUNT > FETCH residual > IXSCAN bounds=["[MinKey, MaxKey]"]` — full index scan **plus a fetch of every document** |
| `{s:{$exists:false}}` | `COUNT > FETCH residual > IXSCAN bounds=["[null, null]"]` |
| on `noidx` | `COLLSCAN` |

So for the benchmark's `count({pad:{$exists:true}})` — `pad` is unindexed on
both servers — the comparison really is COLLSCAN against COLLSCAN. The 18×
row in `count-distinct-perf.md:40` is a fair scan-vs-scan number. Even with an
index, mongod fetches every document for `$exists: true`.

## 4. Bare regex in value position — mongod's plan is identical to `$regex`

mongod's plan for `{s: /re/}` is **identical** to `{s: {$regex: /re/}}` —
same two-interval bounds, same residuals, same answers, in every row probed
(`bare-prefix`, `bare-prefix-exact`, `bare-unanchored`, `bare-with-options`,
`rx-multibyte-bare`).

KryptonDB's planner instead treats it as an equality and looks up
`encoded_key(regex)` = `[TAG_REGEX, pattern, 0, options]`
(`collection/mod.rs:1342`, `document.rs:2007-2013`), while its matcher treats
it as a match expression (`document.rs:1339-1351`). Candidates are therefore
only documents whose field *holds* an equal regex, and the re-check cannot
recover the strings that match.

### A methodological catch that hid half of this

The probe's first version read ids with `.sort({_id:1})`. On kryptondb a sort
routes `find` through the **`_id_` index lane** (`find_arcs`, lane 1:
`index_matching_sort` → `find_via_ordered_index_arcs`), which walks the whole
index and re-checks — so the sorted answer was correct and the bug was
invisible. The **unsorted** answer is the broken one:

| filter on `clean` (`{s:1}`) | mongod | kryptondb unsorted | kryptondb `.sort({_id:1})` |
|---|---|---|---|
| `{s:/^v1/}` | `[2,3,9,15]` | **`[15]`** | `[2,3,9,15]` |
| `{s:/^v1$/}` | `[2]` | **`[]`** | `[2]` |
| `{s:/v1/}` | `[2,3,8,9]` | **`[]`** | `[2,3,8,9]` |
| `{s:/^v1/i}` | `[2,3,7,9]` | **`[]`** | `[2,3,7,9]` |
| `{s:/^é/}` | `[5]` | **`[]`** | `[5]` |

**Adding a sort changes the answer.** That is the sharpest form of the defect,
and it reaches `count`, `update` and `delete` too:

| shape | mongod | kryptondb |
|---|---:|---:|
| `count({s:/^v1/})` clean | 4 | **1** |
| `count({s:/^v1/})` multi | 2 | **0** |
| `count({s:/^v1$/})` clean | 1 | **0** |
| `count({s:/v1/})` clean | 4 | **0** |
| `count({s:/^v1/i})` clean | 4 | **0** |

## 5. `$regex` operator form against a stored regex value

Independent of the planner, the **matcher** is wrong here — this one shows up
on `noidx` too, so no index is involved:

| shape | mongod | kryptondb |
|---|---|---|
| `find({s:{$regex:/^v1/}})` clean | `[2,3,9,15]` | **`[2,3,9]`** |
| `find({s:{$regex:"^v1"}})` clean | `[2,3,9,15]` | **`[2,3,9]`** |
| `count({s:{$regex:/^v1/}})` clean | 4 | **3** |
| `find({s:{$regex:/^v1/}})` noidx | `[2,3,9,15]` | **`[2,3,9]`** |

`_id: 15` holds `s: /^v1/` — a regex **value**. mongod matches it because the
stored pattern and options equal the query's. KryptonDB's `$regex` operator
arm (`document.rs:1006-1016`) calls `regex_matches`, which returns `false`
for anything but `Bson::String`. Its **bare**-regex arm
(`document.rs:1342-1351`) *does* handle it — the asymmetry is the bug.

## 6. `$ne` with a regex operand

mongod rejects it: **error 2, `Can't have regex as arg to $ne.`** KryptonDB
answers (`count` 17 on `clean`, 12 on `multi`). An error-code divergence, not
a wrong answer — lower severity, but it is a shape a client can hit.

## 7. `updateMany` / `deleteMany`

`matchedCount` for every shape equals the `find` id-set size on both
collections, so the candidate-set defect reaches the write path too, not just
reads.

## 8. The aggregate streaming head never validated its `$match`

Chasing §6 through `countDocuments` — which is an aggregate, not the `count`
command — exposed a much wider gap. `run_pipeline` streams
`[$match]? $group` over a plain collection straight into the hashagg
(`group_head`, `aggregation.rs:1379`), and that path never called
`validate_filter`. The `$match` **stage** arm does, and every `find`/`count`
lane does; the streaming head did not.

Probed 8.3.9, same filter through all three commands:

| invalid filter | mongod `find` / `count` / `agg` | kryptondb `find` / `count` | kryptondb `agg` |
|---|---|---|---|
| `{s:{$bogusOp:1}}` | 2 / 2 / **2** | 2 / 2 | **answered 0** |
| `{s:{$ne:/^v1/}}` | 2 / 2 / **2** | 2 / 2 | **answered 17** |
| `{s:{$regex:"v",$options:"q"}}` | 51108 ×3 | 51108 / 51108 | **answered 0** |
| `{s:{$regex:"("}}` | 51091 ×3 | 51091 / 51091 | **answered 0** |
| `{s:{$size:"x"}}` | 2 / 2 / **2** | 2 / 2 | **answered 0** |
| `{s:{$mod:[0,1]}}` | 2 / 2 / **2** | 2 / 2 | **answered 0** |

So every invalid query mongod rejects was silently answered — usually with 0
documents — by `aggregate([{$match: <invalid>}, $group])`. **The driver's
`countDocuments` is exactly that pipeline, so any client could reach it.**

Fixed by validating `match_filter` in the streaming head before `plan_extras`,
pinned by `crates/kryptondb-server/tests/aggregate_match_validation.rs`. The
`[$match]? $sort [$limit]` top-N head goes through the engine's find and
already validated; that is pinned too, so a refactor cannot quietly drop it
the same way.

## 9. A real BSON `undefined` — the shape mongosh cannot express

**mongosh serialises JavaScript `undefined` as BSON `null`**, so every shell
probe above never exercised an `undefined` operand at all. A raw OP_MSG client
(`scripts/perf-campaign/probe_undefined_nullish.py`) sends the real type byte
and gets a very different picture.

Corpus: `_id 1` holds an explicit `undefined`, `2` an explicit `null`, `3` a
missing field, `4` the string `"v0"`. Verified with `$type`:
`undefined / null / missing / string`.

### An `undefined` OPERAND is refused

| shape | mongod 8.3.9 | kryptondb before |
|---|---|---|
| `{s: undefined}`, `{$eq: undefined}`, `{$ne: undefined}` | **code 2** `cannot compare to undefined` | answered |
| `{$gt/$gte/$lt/$lte: undefined}` | **code 2** `cannot compare to undefined` | answered |
| `{$all: [undefined]}` | **code 2** `cannot compare to undefined` | answered |
| `{$in: [undefined]}`, `{$nin: [undefined]}` | **code 2** `cannot insert undefined into InListData` | answered |
| `{$exists: undefined}` | **`[3]`** — coerces to false, matches only the missing field | answered **17 of 18** (coerced to true) |

**Fixed.** `validate_field_ops` refuses the comparison family and `$all` with
`cannot compare to undefined`, and an `$in`/`$nin` element with `cannot insert
undefined into InListData`; the bare-value position refuses it too; `$exists`
now coerces `undefined` to `false`. Pinned by
`crates/kryptondb-core/tests/count_complement.rs`.

### A stored `undefined` is NOT null — **found here, FIXED since**

The table below is the state **at the time of this probe**. The divergence
was found by this probe and fixed afterwards; the matcher and the index now
agree.

| shape | mongod 8.3.9 | kryptondb (at the time) |
|---|---|---|
| `{s: null}` | `[2, 3]` — null + missing | **`[1, 2, 3]`** — also the undefined |
| `{$ne: null}` | `[1, 4]` — **includes** the undefined | **`[4]`** — excludes it |
| `{$in: [null]}` | `[2, 3]` | **`[1, 2, 3]`** |
| `{$nin: [null]}` | `[1, 4]` | **`[4]`** |
| `{$exists: true}` | `[1, 2, 4]` | `[1, 2, 4]` ✓ |

KryptonDB's core BSON equality used to treat `Undefined` and `Null` as equal
(`bson_equal`), so every nullish predicate swept an explicit `undefined` in
with null. mongod does not. It needed a change to core value equality,
because the index already contradicted the matcher — `index_paths_checked_raw`
keys an explicit `undefined` under `encoded_key(Undefined)` and a missing field
under `encoded_key(Null)`.

**Fixed.** `bson_equal` now compares them as the distinct values they are.
`crates/kryptondb-core/tests/regression_audit.rs` now asserts mongod's answer
on the `{a: null}` assertion — it used to pin kryptondb's divergent answer —
and an `undefined` OPERAND is refused with mongod's code 2, "cannot compare
to undefined".

Re-probed against mongod 8.3.9 on 2026-12-04 with a raw OP_MSG client:
kryptondb matches mongod on every nullish predicate, indexed and unindexed
(`scripts/perf-campaign/results/2026-12-05/nullish-index-lane.json`).

### What this did to the `$ne` complement

The first version of the complement excluded **both** the null key and the
undefined key for a nullish operand, on the assumption that mongod's
`{$ne: null}` drops all three of null / undefined / missing. The raw probe
shows it does not: `{$ne: null}` **returns** the undefined document. A
complement for a `null` operand must exclude the null key only — which covers
an explicit null and a missing field, because this engine keys a missing field
as `encoded_key(Null)` — and must leave the undefined key alone.

## Not comparable

`{s:{$regex:"^\u{10FFFF}"}}` and `{s:{$regex:"^\u00ff"}}` fail in mongosh with
`Invalid UTF-8 string in BSON document` before reaching mongod, while the
shell does send them to kryptondb. The bare-regex spelling of the same
patterns does reach mongod, and those rows are real (see §4).

## What this means for kryptondb

1. **The 29×/30× rows are a planner gap.** mongod answers `$ne`/`$nin` from
   index entries with no document fetch; kryptondb returns `None` from
   `component_constraint_collated` (`collection/mod.rs:1399-1401`) and scans.
2. **The 288× row is a planner gap too**, and the fix is a two-interval bound
   — a string range *plus* a regex-value range — not a single range.
3. **A nullish complement must exclude both the null and the undefined key**,
   because kryptondb holds them apart and mongod does not.
4. **`$regex` against a stored regex value is a live wrong answer** in the
   matcher, with or without an index (§5).
5. **A bare regex in value position is a live wrong answer** in the planner,
   on `find`, `count`, `update` and `delete`, and **only when the query is
   unsorted** (§4).
6. **`$ne` with a regex operand must raise error 2** (§6).

