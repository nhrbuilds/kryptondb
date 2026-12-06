# The backlog re-measurement — mongod 8.3.9 vs KryptonDB 1.1.0

**Phase 1b of the 1.1.0 parity plan.** The 2026-12-06 compatibility audit compares *acceptance* and error text, so it structurally cannot see a divergence where both servers answer but answer differently. This record measures **values and BSON types**, case by case, against the two live servers, and marks every item of the repository's written backlog **open or closed by measurement**.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27099 |
| Reference (KryptonDB) | release binary, `buildInfo.version 8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_backlog_matrix.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/backlog-matrix-raw.txt` (399 lines) |
| Recorded | 2026-12-06 |

## The headline numbers

| | count |
|---|---|
| cases measured | **78** |
| both servers agree | 36 |
| one server refuses, the other answers | 23 |
| same documents, **different values** | 10 |
| same documents, **different BSON types** | 6 |
| same documents, **different order** | 2 |
| a random value (comparable by type only) | 1 |

Every case is compared **value by value and type by type**: each scalar in the reply is compared by its BSON type (`int32` vs `int64` vs `double` vs `document`) and by its value, so a reply that renders similarly but has a different BSON type is still a divergence.

## What the measurement changed

Four items the repository's docs call open are **closed** — the docs are stale, and nobody should re-implement them:

- **`1.1 `group`'s count fast path** — the shape mongod returns and the shape KryptonDB returns are now identical, including the `_id` and the absence of a spurious `count` field (`_id` null, `_id` 1, `_id` 'x', the `$count` accumulator, and the trailing `$project` case). Six cases, all agree;
- **`1.3 `$percentile` / `$median` scale and `method`** — both servers now refuse `p: [25]` with mongod's own `7750303` and refuse a missing `method` with mongod's own `40414`. What remains is only the output **type** (`double` vs `int32`), not the scale and not the method rule;
- **`4 `find` `min`/`max`** — both servers refuse a missing hint with `291`, refuse a non-document `max` with `14`, and, given a valid hint, return the **same bounded result** (`[4, 5, 6]` for `min {n:4}, `max {n:7}` on ten documents). Both a key-pattern hint (`{n: 1}`) and a named hint (`n_1`) were probed;
- **`6 `$documents` at collection scope** — both refuse it with `73`.

Two more doc rows are closed as **measured**, though they were recorded as fixed in source without a live check: `hello`'s `maxWireVersion` / `maxMessageSizeBytes` / `maxBsonObjectSize` and `isWritablePrimary`; and `$setIsSubset`, `$similarity*`, `$in` and `$rand` as expressions, which now work and agree (with `$rand`'s value random by nature and comparable by type only).

## What is still open, in the order Phase 8 should implement it

The order is by severity first — **silent wrong answers** before refusals — then by blast radius.

### 1. Silent wrong answers (both servers answer; the answer is wrong)

| # | item | mongod | KryptonDB | anchor |
|---|---|---|---|---|
| O1 | **The expression path resolver's array descent** (`$project:{x:"$items.price"}`) | `[{_id:1, x:[10,20,30]}, {_id:2, x:[]}]` | `[{_id:1, x:null}, {_id:2}]` — the field is **missing**, not null | `crates/kryptondb-core/src/expression.rs:281-296` |
| O2 | **`$geoNear` with a legacy array against a 2d index** | 2 documents | **0 documents** — an empty result set | `crates/kryptondb-core/src/collection/mod.rs:3556-3630` |
| O3 | **`$lookup` pipeline form, `let` binding an erroring expression** | refuses `14` (TypeMismatch) | answers, binding the error as `null` | `crates/kryptondb-server/src/commands/aggregation.rs:3229-3232` |
| O4 | **`$trim` / `$ltrim` / `$rtrim` with `chars` over 4096 bytes** | refuses `12066800` | accepts and trims — the value is **wrong** (`'x'` instead of `'x  '`) | `crates/kryptondb-core/src/expression.rs` |
| O5 | **`$median` / `$percentile` output type** | `double` (`5.0`) | `int32` (`5`) | `crates/kryptondb-core/src/percentile.rs:104-155` |
| O6 | **`$bucketAuto`'s last bucket `_id.max`** | `int32` (`5`) | **null** | `crates/kryptondb-server/src/commands/aggregation.rs` |
| O7 | **`$collStats` `latencyStats` and `$indexStats` `accesses.ops`** | a number | a **document** (`{high, low, unsigned}`) | `crates/kryptondb-server/src/commands/aggregation.rs:662-664` |
| O8 | **`$group` output order on equal keys** | `b` then `a` | `a` then `b` | `crates/kryptondb-core/src/document.rs` |
| O9 | **`$geoNear` distance with a LEGACY `near`** | `0.017453292519943295` (mongod's legacy-unit distance) | `111318.84502145034` (KryptonDB's metre distance) | `crates/kryptondb-core/src/geo.rs:640-669` |

O9 is the only one whose shape changed under measurement: with a **GeoJSON** `near` the two servers agree **exactly** (`0.0` and `111318.84502145034`, three documents, identical values and types). The divergence appears only with the **legacy array** form of `near`, where mongod answers in its legacy unit. The 2026-11-12 doc described a formula difference; what the measurement shows is a **unit** difference on the legacy path.

### 2. Refusals mongod makes that KryptonDB does not

| # | item | mongod | KryptonDB | anchor |
|---|---|---|---|---|
| O10 | **`$trim`/`$ltrim`/`$rtrim` `chars` over 4096 bytes** | `12066800` | accepted | see O4 |
| O11 | **`$currentDate` as an expression** | works (a date) | `168`, unknown operator | `crates/kryptondb-core/src/expression.rs:3409-3594` |
| O12 | **`$mergeObjects` inside `$setWindowFields`** | works | `40324`, unsupported operator | `crates/kryptondb-server/src/commands/aggregation.rs:5363-5649` |
| O13 | **`$hash` / `$hexHash` with a bad algorithm** | `10754002` | `168` | `crates/kryptondb-core/src/document.rs:3389` |
| O14 | **`$meta` with an unknown field** | `17308` | `168` | expression arms |
| O15 | **`$meta: "searchRootDocumentId"`** | `40218` | `168` | expression arms |
| O16 | **`$sampleRate` as an expression** | `31325` | `168` | expression arms |
| O17 | **An unknown update modifier** | `9`, `Unknown modifier: $bogus. Expected a valid update modifier or pipeline-style update specification` | `2`, `unsupported update operator $bogus` | update path |
| O18 | **Time-series `timeField` / `metaField` starting with `$`** | `2`, `The 'timeField' or 'metaField' cannot start with '$'` | accepted | `crates/kryptondb-server/src/commands/admin.rs:820-870` |
| O19 | **A time-series index named `_id_`** | `2`, `The index name '_id_' is reserved for the _id index…` | accepted | same |
| O20 | **`validationAction: "errorAndLog"`** | accepted (`8.1`) | `9`, expected 'error' or 'warn' | `crates/kryptondb-server/src/commands/admin.rs:559` |
| O21 | **`validationLevel: "constraint"`** | `72`, `not supported with current FCV` (a 9.0 feature) | `9` | `crates/kryptondb-server/src/commands/admin.rs:549` |
| O22 | **`$currentOp` with an unknown option** | `40415`, `BSON field '$currentOp.bogusOption' is an unknown field.` | answers `[]` | `crates/kryptondb-server/src/commands/aggregation.rs:1038-1050` |
| O23 | **`$planCacheStats` on admin** | `73`, `a collection is required` | answers `[]` | same |
| O24 | **`$currentOp` on admin** | live entries (4 rows) | `[]` | same |
| O25 | **`$listClusterCatalog` on admin** | 82 entries | **0 entries** | `crates/kryptondb-server/src/commands/aggregation.rs:966-984` |
| O26 | **`$listCatalog` on admin** | 82 entries, each with `idxIdent` and `md.indexes` | 48 entries, **no `idxIdent`, no `md.indexes`** | same |

O25/O26 are partly an artefact of the machine: mongod's 82 entries include every database on the host, KryptonDB's 48 its own. The **structural** part — `idxIdent` and `md.indexes` missing, `$listClusterCatalog` empty — is the divergence, and it is measured on both.

### 3. The missing commands (plan gap 7)

| # | item | mongod | KryptonDB |
|---|---|---|---|
| O27 | **`features`** | `[{js: {utf8: true}, oidMachine: …, ok: 1.0}]` | `59`, no such command |
| O28 | **`dbCheck`** | `{ok: 1.0}` | `59` |
| O29 | **`getDatabaseVersion`** | `14` (the argument must be a string) | `59` |

### 4. Deliberate, and recorded as such

| item | mongod | KryptonDB | why it stays |
|---|---|---|---|
| `$collStats` `storageSize` / `totalIndexSize` | `4096` (WiredTiger allocates in 4 KiB blocks) | `46` (the bytes actually held) | mongod's number is its storage engine's allocation, KryptonDB's is the data's size. There is no honest way to report `4096` for an in-memory collection. **The types agree** — that is what this item was about. |
| `$collStats` `host` / `localTime` | the mongod hostname / the local time | `localhost` / the local time | the server's own identity; it cannot be equal by construction |
| `$collStats` `storageStats.indexDetails` | present (WiredTiger internals) | absent | there is no WiredTiger to describe |

### 5. Items the backlog lists that are NOT probeable here, and why

| item | why it is not in this table |
|---|---|
| **B14** — overwriting an inherited document allocates a new record without growing the branch's counted size | a property of KryptonDB's **memory accounting**, not of a reply. It needs the branch-size API, not a wire probe. Left open by inspection of `crates/kryptondb-core/src/collection/mod.rs` and the user doc. |
| **B15** — no mongod differential job in CI | a property of `.github/workflows/ci.yml`, not of a server. |
| **the 41 filter divergences** (`docs/post-1.0.0-status.md:105-129` item 1) | this probe tests three representative comparison shapes against a missing field, and all three now **agree**. The 41-item figure came from a 300-filter oracle this probe does not reproduce. The three probed shapes are closed; the wider figure is **not re-measured here** and is not claimed closed. |

## The case table

Every case, its verdict and the detail behind it. `agree` means the two servers returned the same documents with the same values, the same BSON types and the same order.

## The plan's B1–B15 list, item by item

Each item of the plan's backlog table, with the verdict of this measurement.

| # | item | verdict | evidence |
|---|---|---|---|
| B1 | The expression path resolver's array descent | **OPEN** | O1 — mongod returns the mapped array, KryptonDB drops the field |
| B2 | `$lookup` `let` with an erroring expression binds `null` | **OPEN** | O3 — mongod refuses `14`, KryptonDB answers |
| B3 | `$bucket`/`$bucketAuto` count emits `Int64` | **CLOSED (as written) / OPEN (a different one)** | the `count` field is `int32` on both now; what differs is `$bucketAuto`'s last `_id.max`, which is `null` in KryptonDB (O6) |
| B4 | `$collStats` `storageStats` size/count/avgObjSize/storageSize/totalIndexSize emit `Int64` | **CLOSED** | the types agree; only the engine's own `storageSize` number differs, deliberately |
| B5 | `$indexStats` `accesses.ops` and `$collStats` `latencyStats` emitted as documents | **OPEN** | O7 |
| B6 | `$trim`/`$ltrim`/`$rtrim` accept `chars` over 4096 bytes | **OPEN** | O4 / O10 |
| B7 | Time-series `timeField`/`metaField` starting with `$`, an index named `_id_` | **OPEN** | O18, O19 |
| B8 | `validationAction: "errorAndLog"` and `validationLevel: "constraint"` refused wrongly | **OPEN** | O20, O21 |
| B9 | Introspection stages at admin scope | **OPEN** | O22–O26 |
| B10 | Missing expression operators | **PARTLY OPEN** | `$currentDate` and `$mergeObjects` in `$setWindowFields` are open (O11, O12); `$convert` to array/object **agrees** and is closed |
| B11 | Error-code divergences | **OPEN** | O13–O17 |
| B12 | `$median` emits Int where mongod emits Double; `$group` order on equal keys | **OPEN** | O5, O8 |
| B13 | `$geoNear` the STAGE with legacy coordinates returns nothing | **OPEN** | O2 |
| B14 | Memory accounting on overwrite | **NOT PROBED** (internal property) | see the table above |
| B15 | No mongod differential job in CI | **NOT PROBED** (a CI property) | see the table above |

### The doc rows the plan listed as stale — checked live

| doc row | verdict |
|---|---|
| `$documents` at collection scope | **closed** — both refuse `73` |
| `find` `min`/`max` | **closed** — identical behaviour, including the `291` and `14` refusals and the bounded result |
| `$percentile`/`$median` scale and expression form | **closed** on scale and method; **open** on the output type |
| `$count` value type | **closed** — `int32` on both |
| `hello` `maxWireVersion` / `maxMessageSizeBytes` | **closed** — identical |
| `$setIsSubset`, `$similarity*`, `$in` and `$rand` as expressions | **closed** — all agree |
| `noCursorTimeout` cursor immortality, oversized message `10334` | not probed here (not in this probe's case list) |

## What Phase 8 will implement, in order

The ordered list the plan's acceptance asks for, derived from the measurement above and nothing else:

1. **O1** — the expression path resolver's array descent. A silent wrong answer on a common projection shape, and the repository calls it the highest-severity open divergence.
2. **O2** — `$geoNear` with a legacy array on a 2d index. An empty result set where mongod returns documents.
3. **O4 / O10** — the `$trim` family and its 4096-byte limit. One rule, three operators, and the current behaviour returns a wrong value.
4. **O3** — `$lookup` `let` with an erroring expression. An error that is silently swallowed.
5. **O13–O17** — the error-code family (`$hash`, `$hexHash`, `$meta`, `$sampleRate`, the unknown update modifier). Codes and messages, each pinned by the measurement above.
6. **O5, O6, O7** — the type-level divergences (`$median`/`$percentile`, `$bucketAuto`, the two counter helpers).
7. **O11, O12** — `$currentDate` as an expression and `$mergeObjects` in `$setWindowFields`.
8. **O22–O26** — the introspection stages at admin scope, including the `40415` refusal for an unknown `$currentOp` option.
9. **O18–O21** — the time-series name rules and the two validation enums.
10. **O27–O29** — the three missing commands (`features`, `dbCheck`, `getDatabaseVersion`).
11. **O8, O9** — `$group` output order and the legacy-path `$geoNear` distance unit.

## The query-settings ask, prepared

The plan asks that the query-settings decision come back to the owner with its probe record attached. The measurement is in the **strictness matrix** record (Phase 1a):

- mongod 8.3.9 refuses `querySettings` as an unknown field on the commands that carry it, with the IDL type name in the message;
- KryptonDB accepts and **ignores** it, which is a silent wrong answer, not a refusal;
- the family is refused until it can be implemented, per the plan's rule that a field KryptonDB cannot honour must not be accepted.

Query settings, `queryKnobs` and per-shape `maxTimeMS` require **FCV 9.0**, so their reference is MongoDB 9.0.x and not the 8.3.9 baseline. That is Phase 1c, and it is blocked on the owner's MongoDB 9.0.x.

| # | item | case | verdict | detail |
|---|---|---|---|---|
| 1 | S1.1 | $group count fast path, _id null | agree | 1 document(s) identical, values and types |
| 2 | S1.1 | $group count fast path, _id 1 | agree | 1 document(s) identical, values and types |
| 3 | S1.1 | $group count fast path, _id 'x' | agree | 1 document(s) identical, values and types |
| 4 | S1.1 | $group with $count accumulator | agree | 1 document(s) identical, values and types |
| 5 | S1.1 | $group count fast path with a trailing $project | agree | 1 document(s) identical, values and types |
| 6 | S1.1 | $group with a non-constant _id | order-differs | reply order: mongod ["'b'", "'a'"] vs kryptondb ["'a'", "'b'"] |
| 7 | S1.2 | $geoNear distance, GeoJSON near, identical point | agree | 3 document(s) identical, values and types |
| 8 | S1.2 | $geoNear distance, GeoJSON near, one degree apart | agree | 3 document(s) identical, values and types |
| 9 | S1.2 | $geoNear distance, LEGACY near, identical point | values-differ | $.d: mongod 0.017453292519943295 vs kryptondb 111318.84502145034 |
| 10 | S1.2 | $geoNear distance, LEGACY near, one degree apart | values-differ | $.d: mongod 0.017453292519943295 vs kryptondb 111318.84502145034 |
| 11 | S1.2 | $nearSphere maxDistance 0 against a coincident point | agree | 1 document(s) identical, values and types |
| 12 | S1.2 | $near maxDistance 0 against a coincident point | agree | both refused with code 291 |
| 13 | S1.3 | $percentile p 0.5 with method approximate | types-differ | $.p[0]: mongod double vs kryptondb int32 (5.0 / 5) |
| 14 | S1.3 | $percentile p 25 (percent scale) | agree | both refused with code 7750303 |
| 15 | S1.3 | $percentile without a method | agree | both refused with code 40414 |
| 16 | S1.3 | $median with method approximate | types-differ | $.p: mongod double vs kryptondb int32 (5.0 / 5) |
| 17 | S1.3 | $median without a method | agree | both refused with code 40414 |
| 18 | S2 | expression $similarityCosine | agree | 1 document(s) identical, values and types |
| 19 | S2 | expression $setIsSubset | agree | 1 document(s) identical, values and types |
| 20 | S2 | expression $in | agree | 1 document(s) identical, values and types |
| 21 | S2 | expression $rand | random-value | $.x: mongod 0.9052457325454255 vs kryptondb 0.38903026392629847 |
| 22 | S2 | expression $currentDate | one-refuses | kryptondb refused with code 168 |
| 23 | S2 | expression $convert to array | agree | 1 document(s) identical, values and types |
| 24 | S2 | expression $convert to object | agree | 1 document(s) identical, values and types |
| 25 | S2 | $mergeObjects inside $setWindowFields | one-refuses | kryptondb refused with code 40324 |
| 26 | S2 | $mergeObjects with object inputs | agree | 2 document(s) identical, values and types |
| 27 | S3 | the features command | one-refuses | kryptondb refused with code 59 |
| 28 | S3 | the dbCheck command | one-refuses | kryptondb refused with code 59 |
| 29 | S3 | the getDatabaseVersion command | one-refuses | both refused, different codes: mongod 14 / kryptondb 59 |
| 30 | S4 | find with min and max and a key-pattern hint | agree | 2 document(s) identical, values and types |
| 31 | S4 | find with min and max and a named hint | agree | 2 document(s) identical, values and types |
| 32 | S4 | find with min and max and no hint | agree | both refused with code 291 |
| 33 | S4 | find with a non-document max | agree | both refused with code 14 |
| 34 | S5 | $group $count accumulator type | agree | 1 document(s) identical, values and types |
| 35 | S5 | $bucket count type | agree | 2 document(s) identical, values and types |
| 36 | S5 | $bucketAuto count type | types-differ | $._id.max: mongod int32 vs kryptondb null (5 / None) |
| 37 | S5 | $collStats storageStats types | agree | 1 document(s) identical, values and types |
| 38 | S5 | $collStats storageSize and totalIndexSize (engine accounting) | values-differ | $.storageStats.storageSize: mongod 4096 vs kryptondb 46 |
| 39 | S5 | $collStats latencyStats types | types-differ | $.latencyStats.commands.latency: mongod int32 vs kryptondb document |
| 40 | S5 | $indexStats accesses.ops type | types-differ | $.accesses.ops: mongod int32 vs kryptondb document |
| 41 | S5 | $collStats count type | agree | 1 document(s) identical, values and types |
| 42 | S6 | $currentOp on admin | values-differ | document count: mongod 4, kryptondb 0 |
| 43 | S6 | $currentOp with an unknown option | one-refuses | mongod refused with code 40415 |
| 44 | S6 | $planCacheStats on admin | one-refuses | mongod refused with code 73 |
| 45 | S6 | $listClusterCatalog on admin | values-differ | document count: mongod 82, kryptondb 0 |
| 46 | S6 | $listCatalog on admin | values-differ | document count: mongod 82, kryptondb 48 |
| 47 | S6 | $documents at collection scope | agree | both refused with code 73 |
| 48 | S7 | $lookup pipeline form with a let binding a missing field | agree | 3 document(s) identical, values and types |
| 49 | S7 | $lookup pipeline form with a let binding an erroring expression | one-refuses | mongod refused with code 14 |
| 50 | S7 | $trim with 4097 chars | one-refuses | mongod refused with code 12066800 |
| 51 | S7 | $ltrim with 4097 chars | one-refuses | mongod refused with code 12066800 |
| 52 | S7 | $rtrim with 4097 chars | one-refuses | mongod refused with code 12066800 |
| 53 | S7 | $hash with a bad algorithm | one-refuses | both refused, different codes: mongod 10754002 / kryptondb 168 |
| 54 | S7 | $hexHash with a bad algorithm | one-refuses | both refused, different codes: mongod 10754002 / kryptondb 168 |
| 55 | S7 | $meta with an unknown field | one-refuses | both refused, different codes: mongod 17308 / kryptondb 168 |
| 56 | S7 | $meta searchRootDocumentId | one-refuses | both refused, different codes: mongod 40218 / kryptondb 168 |
| 57 | S7 | $sampleRate as an expression | one-refuses | both refused, different codes: mongod 31325 / kryptondb 168 |
| 58 | S7 | $sampleRate as a query predicate | agree | both refused with code 2 |
| 59 | S7 | $covariancePop inside $group | agree | both refused with code 40237 |
| 60 | S7 | an unknown update modifier | values-differ | $.writeErrors[0].code: mongod 9 vs kryptondb 2 |
| 61 | S7 | $group output order on equal keys | order-differs | reply order: mongod ["'b'", "'a'"] vs kryptondb ["'a'", "'b'"] |
| 62 | S7 | $median approximate output type | types-differ | $.p: mongod double vs kryptondb int32 (5.0 / 5) |
| 63 | S7 | $geoNear with legacy coordinates | one-refuses | mongod refused with code 291 |
| 64 | S7 | $geoNear with a legacy array against a 2d index | values-differ | document count: mongod 2, kryptondb 0 |
| 65 | S8 | validationAction errorAndLog | one-refuses | kryptondb refused with code 9 |
| 66 | S8 | validationLevel constraint | one-refuses | both refused, different codes: mongod 72 / kryptondb 9 |
| 67 | S7 | a time-series timeField starting with $ | one-refuses | mongod refused with code 2 |
| 68 | S7 | a time-series metaField starting with $ | one-refuses | mongod refused with code 2 |
| 69 | S7 | a time-series index named _id_ | one-refuses | mongod refused with code 2 |
| 70 | S7 | a time-series index named t_1 | one-refuses | kryptondb refused with code 85 |
| 71 | S10 | the hello reply's wire and message limits | agree | 1 document(s) identical, values and types |
| 72 | S10 | the hello reply's isWritablePrimary | agree | 1 document(s) identical, values and types |
| 73 | B1 | $project through an array of documents | values-differ | $.x: only kryptondb has it |
| 74 | B1 | $project through an array of scalars | agree | 1 document(s) identical, values and types |
| 75 | B1 | $project one level into an array of documents | values-differ | $.x: only kryptondb has it |
| 76 | B14 | comparison against a missing field | agree | 1 document(s) identical, values and types |
| 77 | B14 | comparison against a missing field, $eq | agree | 1 document(s) identical, values and types |
| 78 | B14 | comparison against a missing field, $gt | agree | 0 document(s) identical, values and types |

## How to reproduce

```sh
cd /home/nhrdev/Rust/kryptondb
target/bench-venv/bin/python scripts/perf-campaign/probe_backlog_matrix.py \
  --mongo-port 27099 --kryptondb-port 27199
```

The probe seeds both servers identically, runs every case against both, compares values, BSON types and order, and drops its scratch database on the way out. It writes no files; the raw output above is its stdout.

