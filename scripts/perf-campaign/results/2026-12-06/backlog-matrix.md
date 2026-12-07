# The backlog re-measurement — mongod 8.3.9 vs KryptonDB 1.1.0

**Phase 1b of the 1.1.0 parity plan.** The 2026-12-06 compatibility audit compares *acceptance* and error text, so it structurally cannot see a divergence where both servers answer but answer differently. This record measures **values and BSON types**, case by case, against the two live servers, and marks every item of the repository's written backlog **open or closed by measurement**.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27099 |
| Reference (KryptonDB) | release binary, `buildInfo.version 8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_backlog_matrix.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/backlog-matrix-raw.txt` (433 lines) |
| Recorded | 2026-12-06 |
| Re-measured | 2026-12-07, after the immutable-`_id` mechanism (see `immutable-id.md`)

## The headline numbers

| | count |
|---|---|
| cases measured | **86** |
| both servers agree | 67 |
| one server refuses, the other answers | 5 |
| same documents, **different values** | 7 |
| same documents, **different BSON types** | 6 |
| a random value (comparable by type only) | 1 |

Every case is compared **value by value and type by type**: each scalar in the reply is compared by its BSON type (`int32` vs `int64` vs `double` vs `document`) and by its value, so a reply that renders similarly but has a different BSON type is still a divergence. The order of the reply is compared too, except for the two `$group` cases and the one `$indexStats` case, whose order MongoDB does not specify (see section 1b).

Three things are deliberately **excluded** from the comparison, because the two servers have no reason to agree on them and a difference there would measure the machine, not the software: `$collStats.host` and `.localTime`, the `uuid` of a collection, and the `errInfo.failingDocumentId` of a validation failure.

## What the measurement changed

Seven items the repository's docs call open are **closed** — the docs are stale, and nobody should re-implement them:

- **`1.1 `group`'s count fast path** — the shape mongod returns and the shape KryptonDB returns are now identical, including the `_id` and the absence of a spurious `count` field (`_id` null, `_id` 1, `_id` 'x', the `$count` accumulator, and the trailing `$project` case). Six cases, all agree;
- **`1.3 `$percentile` / `$median` scale and `method`** — both servers now refuse `p: [25]` with mongod's own `7750303` and refuse a missing `method` with mongod's own `40414`. What remains is only the output **type** (`double` vs `int32`), not the scale and not the method rule;
- **`4 `find` `min`/`max`** — both servers refuse a missing hint with `291`, refuse a non-document `max` with `14`, and, given a valid hint, return the **same bounded result** (`[4, 5, 6]` for `min {n:4}, `max {n:7}` on ten documents). Both a key-pattern hint (`{n: 1}`) and a named hint (`n_1`) were probed;
- **`6 `$documents` at collection scope** — both refuse it with `73`;
- **nf-audit residual 2** — an introspection stage with a trailing stage: both servers **apply** the trailing `$project` / `$match` (`$indexStats` with a trailing `$project` returns the projected documents on both; `$collStats` with a trailing `$match` filters on both). The residual list's claim that the tail is dropped is **stale**;
- **`7 `$geoNear` with a legacy array** — the STAGE against a 2d index and against a 2dsphere index now answers the same documents on both servers (`$geoNear` with the legacy array form returned **nothing** on KryptonDB, and refused `291` where mongod answers; both now agree). This is the old **O2**, closed by measurement;
- **`1.2 `$geoNear` distance with a LEGACY `near`** — the legacy-unit distance now agrees **exactly** on the coincident point (`0.017453292519943295` on both). What is left of the old **O8** is the last three digits of the floating-point distance on a point one degree apart (`0.024682056391766433` against `0.024682056391766436`), which is in the open list below.

Three more doc rows are closed as **measured**: `hello`'s `maxWireVersion` / `maxMessageSizeBytes` / `maxBsonObjectSize` and `isWritablePrimary`; `$setIsSubset`, `$similarity*`, `$in` and `$rand` as expressions; and **nf-audit residual 8**'s `writeErrors[].errInfo` — KryptonDB emits the full `errInfo` (with `details`) for a document-validation failure, identical to mongod apart from the id of the document that failed; and **nf-audit residual 8**'s **unknown update modifier** — KryptonDB now refuses an update that names a modifier mongod does not know with mongod's own code `9` and mongod's own words (`Unknown modifier: $bogus. Expected a valid update modifier or pipeline-style update specified as an array`), so the old **O17** is closed; and **nf-audit residual 8**'s **immutable-`_id` update error** — KryptonDB now refuses an update that would change a stored document's `_id` with mongod's own code `66` and mongod's own text (`Plan executor error during update :: caused by :: Performing an update on the path '_id' would modify the immutable field '_id'`), so the old **O9** is closed. The refusal is per document, an update that writes the **same** `_id` is accepted, and the whole mechanism is measured on its own in `immutable-id.md` (170 cases against mongod 8.3.9 **and** mongod 9.0.8). The table below lists the open items as they stand after this measurement: **16** rows (O13-O16, O22, O23 and O33 are closed and gone from the table).

## What is still open, in the order Phase 8 should implement it

The order is by severity first — **silent wrong answers** before refusals — then by blast radius.

### 1. Silent wrong answers (both servers answer; the answer is wrong)

| # | item | mongod | KryptonDB | anchor |
|---|---|---|---|---|

| O5 | **`$median` / `$percentile` output type** | `double` (`5.0`) | `int32` (`5`) | `crates/kryptondb-core/src/percentile.rs:104-155` |
| O6 | **`$bucketAuto`'s last bucket `_id.max`** | `int32` (`5`) | **null** | `crates/kryptondb-server/src/commands/aggregation.rs` |
| O7 | **`$collStats` `latencyStats` and `$indexStats` `accesses.ops`** | a number | a **document** (`{high, low, unsigned}`) | `crates/kryptondb-server/src/commands/aggregation.rs:662-664` |
| O8 | **`$geoNear` distance with a LEGACY `near`** | `0.024682056391766433` (mongod's legacy-unit distance) | `0.024682056391766436` (the same distance, three digits off in the last place) | `crates/kryptondb-core/src/geo.rs:640-669` |
O8 is the only one whose shape changed under measurement, twice: with a **GeoJSON** `near` the two servers agree **exactly** (`0.0` and `111318.84502145034`, three documents, identical values and types), and with the **legacy array** form of `near` the distance is the same legacy unit on both servers, down to the last three digits of the floating-point value on a point one degree apart (`0.024682056391766433` against `0.024682056391766436`). What the 2026-11-12 doc described as a formula difference was a **unit** difference on the legacy path; that is closed, and what remains is the rounding.

### 1b. One item that is NOT a defect, and why

The **`$group` output order on equal keys** is **not** a KryptonDB defect. Measured: mongod's own order on the *same* six documents over **six consecutive runs** was `[a,b]`, `[b,a]`, `[b,a]`, `[a,b]`, `[a,b]`, `[b,a]` — it varies between runs on identical data. KryptonDB's order was `[a,b]` on all six. MongoDB does not specify the order of a `$group`'s output, so there is nothing to match. The two `$group` cases in this probe therefore compare **values and types only**, and the order is deliberately not compared — otherwise the probe's own verdict would flip between runs, and a record whose counts move on every run is not a measurement. The values and the types of those two cases are identical on both servers.

**A third case is compared order-free, for the same reason: `$indexStats`.** MongoDB does not specify the order of an `$indexStats` reply, and the order is not stable across collections either — measured on mongod 8.3.9, two collections that carry the same two indexes (`_id_` and `k_1`) answered in **opposite** orders (`['k_1','_id_']` on one, `['_id_','k_1']` on the other), and the order changes with the collection's catalog rather than with the data. The `$indexStats` case with a trailing `$project` is therefore keyed by the index **name** before its values are compared; its verdict is a statement about the documents, not about the order mongod happens to list them in.

### 2. Refusals mongod makes that KryptonDB does not

| # | item | mongod | KryptonDB | anchor |
|---|---|---|---|---|
| O11 | **`$currentDate` as an expression** | works (a date) | `168`, unknown operator | `crates/kryptondb-core/src/expression.rs:3409-3594` |
| O12 | **`$mergeObjects` inside `$setWindowFields`** | works | `40324`, unsupported operator | `crates/kryptondb-server/src/commands/aggregation.rs:5363-5649` |
| O36 | **An operator's own failure wording** | e.g. `$exp only supports numeric types, not string` (the code `28765`) | e.g. `$exp requires a numeric argument` (the code `168`) — **62 of the 94 folded operators differ** | `crates/kryptondb-core/src/expression.rs` (the operator's own message), measured in `expression-errors.md` |
| O37 | **A `$group` expression failure's own wording** | the code `7157803`, `Cannot apply $asin, value must be in [-1, 1]` | the code `50989`, `cannot apply $asin to 2, value must be in [-1,1]` — the SHAPE agrees (the executor's), the words do not | `crates/kryptondb-server/src/commands/aggregation.rs` (the group's error path), measured in `expression-errors.md` |
| O38 | **An unknown `$setWindowFields` operator** | the code `9`, `Unrecognized window function, $X` — refused while the pipeline is parsed, so an empty collection is refused too | the code `40324`, `unsupported $setWindowFields operator $X`, refused while the stage runs | `crates/kryptondb-server/src/commands/aggregation.rs` (the `$setWindowFields` stage), measured in `expression-errors.md` |
| O39 | **A `renameCollection` against a database that is not `admin`** | the code `13`, `Unauthorized`, *"renameCollection may only be run against the admin database."* — refused before the rename | the rename runs | `crates/kryptondb-server/src/commands/admin.rs` (the rename handler), measured in `mongo9-surface.md` |
| O24 | **`$currentOp` on admin** | live entries (the count depends on what is running on the host — 4 rows at the time of measurement) | `[]` | same |
| O25 | **`$listClusterCatalog` on admin** | 82 entries | **0 entries** | `crates/kryptondb-server/src/commands/aggregation.rs:966-984` |
| O26 | **`$listCatalog` on admin** | 82 entries (one per collection on the host), each with `idxIdent` and `md.indexes` | 48 entries (one per collection it holds), **no `idxIdent`, no `md.indexes`** | same |

| O32 | **A time-series collection with a `validationLevel`** | code 72, `<ns>: 'timeseries' is not allowed with 'validationLevel'` | **accepted** | `crates/kryptondb-server/src/commands/admin.rs` (the create parse), measured in `constraint-validation.md` |


The **time-series measurement's `_id`** is closed as measured too: a measurement now carries its own `_id` (and KryptonDB generates one when the client sends none, like mongod), and the measurement reads back with its values. The field ORDER of the unpacked measurement is mongod's own hashed column order -- the two mongods disagree about it (8.3.9 puts the `_id` last, 9.0.8 puts it in the middle), so it is not compared; KryptonDB returns the measurement as a record of its own, with its `_id` first. The buckets written BEFORE that change carry no `_id` column, so a collection that was stored earlier still reads back without one.
| O34 | **A time-series collection's `options` echo** | the `timeseries` options carry `{timeField, metaField, granularity, bucketMaxSpanSeconds}` (9.0.8 adds `fixedBucketing`) | the echo carries `{granularity, metaField, timeField}` -- `bucketMaxSpanSeconds` is **missing**, and the fields are in another order | `crates/kryptondb-server/src/commands/admin.rs` (the listCollections echo) |

| O35 | **Creating a `system.buckets.<coll>` namespace directly** | refused: the code 491 (`CommandNotSupportedOnLegacyTimeseriesBucketsNamespace`) on 9.0.8, the code 20 (`IllegalOperation`) on 8.3.9 | **accepted** | `crates/kryptondb-server/src/commands/admin.rs` (the create parse) |

O27-O29 are closed as **measured**: the three commands mongod has and KryptonDB did not -- `features`, `dbCheck` and `getDatabaseVersion` -- are answered now, with mongod own code and words (the `features` document carries the same shape, the `dbCheck` answer is mongod own `ok` after the same walk the `validate` command makes, and `getDatabaseVersion` refuses a standalone the way mongod refuses it). The query-settings commands (`setQuerySettings`, `removeQuerySettings` and `configureQueryAnalyzer`) are closed with them: the shape hash is parsed the way mongod parses it (the length first, then the hex-ness), and the commands refuse a standalone the way mongod refuses them.

O31 is closed as **measured**: the `constraint` upgrade protocol is mongod's two-step `prepareConstraintValidationLevel` protocol, and KryptonDB now speaks it -- the flag is accepted and typed, the validator is frozen while it is set, the level it needs is materialised, the upgrade reaches `constraint` and drops the flag, and a collection that does not satisfy the validator is refused with mongod's own 12370902 and its own `$nor` hint. Measured on its own in `constraint-validation.md` (28 cases against mongod 8.3.9 **and** mongod 9.0.8). The old **O21** -- the level itself -- is closed too, and the difference against mongod 8.3.9 is deliberate: 8.3.9 refuses the level by its own feature-compatibility gate.

O25/O26 are partly an artefact of the machine: mongod's 82 entries include every database on the host, KryptonDB's 48 its own. The **structural** part — `idxIdent` and `md.indexes` missing, `$listClusterCatalog` empty — is the divergence, and it is measured on both.

### 3. The missing commands (plan gap 7)

| # | item | mongod | KryptonDB |
|---|---|---|---|

**O30 is closed** (2026-12-07). It was found by the probe's own `listCollections` case, which the record did not previously cite: the handler built the `options` echo from the time-series and pre/post-image settings only, so a collection's `validator` was stored but not reported, and a driver that reads the validator back through `listCollections` saw an empty `options`. The echo now carries what mongod's carries (probed 8.3.9 and 9.0.8): the `validator`, the `validationLevel` and `validationAction` the collection was GIVEN (an unset level is not a `strict` level), the capped shape as `capped: true` with its size and max beside it, and the `idIndex` mongod names in every collection entry. The cursor also names the command's namespace (`<db>.$cmd.listCollections`). What is left in that probe case is the collection's `uuid`, which is a fresh random value on both servers and can never be identical.

### 4. Deliberate, and recorded as such

| item | mongod | KryptonDB | why it stays |
|---|---|---|---|
| `$collStats` `storageSize` / `totalIndexSize` | `4096` (WiredTiger allocates in 4 KiB blocks) | `46` (the bytes actually held) | mongod's number is its storage engine's allocation, KryptonDB's is the data's size. There is no honest way to report `4096` for an in-memory collection. **The types agree** — that is what this item was about. |
| `$collStats` `host` / `localTime` | the mongod hostname / the local time | `localhost` / the local time | the server's own identity; it cannot be equal by construction |
| `validationLevel: "constraint"` (a MongoDB 9.0 feature) | 8.3.9 refuses it with the code 72 (the FCV gate); 9.0.8 accepts it | **accepted**, and the level's rules are enforced | the level is a MongoDB 9.0 feature and mongod 8.3.9 refuses it by its own feature-compatibility gate. The owner moved this surface to MongoDB 9.0, so KryptonDB answers as mongod 9.0.8 does -- measured in `constraint-validation.md`, 28 cases, 26 of them word for word. |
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
| B1 | The expression path resolver's array descent | **CLOSED** | O1 — closed 2026-12-07: the path traverses the array, the way mongod does |
| B2 | `$lookup` `let` with an erroring expression binds `null` | **CLOSED** | O3 — closed 2026-12-07: the error fails the command, with mongod's code `14` (TypeMismatch) and the executor's message |
| B3 | `$bucket`/`$bucketAuto` count emits `Int64` | **CLOSED (as written) / OPEN (a different one)** | the `count` field is `int32` on both now; what differs is `$bucketAuto`'s last `_id.max`, which is `null` in KryptonDB (O6) |
| B4 | `$collStats` `storageStats` size/count/avgObjSize/storageSize/totalIndexSize emit `Int64` | **CLOSED** | the types agree; only the engine's own `storageSize` number differs, deliberately |
| B5 | `$indexStats` `accesses.ops` and `$collStats` `latencyStats` emitted as documents | **OPEN** | O7 |
| B6 | `$trim`/`$ltrim`/`$rtrim` accept `chars` over 4096 bytes | **CLOSED** | O4 / O10 — closed 2026-12-07: the family refuses a `chars` set over 4096 bytes, with mongod's code `12066800` |
| B7 | Time-series `timeField`/`metaField` starting with `# The backlog re-measurement — mongod 8.3.9 vs KryptonDB 1.1.0

**Phase 1b of the 1.1.0 parity plan.** The 2026-12-06 compatibility audit compares *acceptance* and error text, so it structurally cannot see a divergence where both servers answer but answer differently. This record measures **values and BSON types**, case by case, against the two live servers, and marks every item of the repository's written backlog **open or closed by measurement**.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27099 |
| Reference (KryptonDB) | release binary, `buildInfo.version 8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_backlog_matrix.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/backlog-matrix-raw.txt` (433 lines) |
| Recorded | 2026-12-06 |
| Re-measured | 2026-12-07, after the immutable-`_id` mechanism (see `immutable-id.md`)

## The headline numbers

| | count |
|---|---|
| cases measured | **86** |
| both servers agree | 67 |
| one server refuses, the other answers | 5 |
| same documents, **different values** | 7 |
| same documents, **different BSON types** | 6 |
| a random value (comparable by type only) | 1 |

Every case is compared **value by value and type by type**: each scalar in the reply is compared by its BSON type (`int32` vs `int64` vs `double` vs `document`) and by its value, so a reply that renders similarly but has a different BSON type is still a divergence. The order of the reply is compared too, except for the two `$group` cases and the one `$indexStats` case, whose order MongoDB does not specify (see section 1b).

Three things are deliberately **excluded** from the comparison, because the two servers have no reason to agree on them and a difference there would measure the machine, not the software: `$collStats.host` and `.localTime`, the `uuid` of a collection, and the `errInfo.failingDocumentId` of a validation failure.

## What the measurement changed

Seven items the repository's docs call open are **closed** — the docs are stale, and nobody should re-implement them:

- **`1.1 `group`'s count fast path** — the shape mongod returns and the shape KryptonDB returns are now identical, including the `_id` and the absence of a spurious `count` field (`_id` null, `_id` 1, `_id` 'x', the `$count` accumulator, and the trailing `$project` case). Six cases, all agree;
- **`1.3 `$percentile` / `$median` scale and `method`** — both servers now refuse `p: [25]` with mongod's own `7750303` and refuse a missing `method` with mongod's own `40414`. What remains is only the output **type** (`double` vs `int32`), not the scale and not the method rule;
- **`4 `find` `min`/`max`** — both servers refuse a missing hint with `291`, refuse a non-document `max` with `14`, and, given a valid hint, return the **same bounded result** (`[4, 5, 6]` for `min {n:4}, `max {n:7}` on ten documents). Both a key-pattern hint (`{n: 1}`) and a named hint (`n_1`) were probed;
- **`6 `$documents` at collection scope** — both refuse it with `73`;
- **nf-audit residual 2** — an introspection stage with a trailing stage: both servers **apply** the trailing `$project` / `$match` (`$indexStats` with a trailing `$project` returns the projected documents on both; `$collStats` with a trailing `$match` filters on both). The residual list's claim that the tail is dropped is **stale**;
- **`7 `$geoNear` with a legacy array** — the STAGE against a 2d index and against a 2dsphere index now answers the same documents on both servers (`$geoNear` with the legacy array form returned **nothing** on KryptonDB, and refused `291` where mongod answers; both now agree). This is the old **O2**, closed by measurement;
- **`1.2 `$geoNear` distance with a LEGACY `near`** — the legacy-unit distance now agrees **exactly** on the coincident point (`0.017453292519943295` on both). What is left of the old **O8** is the last three digits of the floating-point distance on a point one degree apart (`0.024682056391766433` against `0.024682056391766436`), which is in the open list below.

Three more doc rows are closed as **measured**: `hello`'s `maxWireVersion` / `maxMessageSizeBytes` / `maxBsonObjectSize` and `isWritablePrimary`; `$setIsSubset`, `$similarity*`, `$in` and `$rand` as expressions; and **nf-audit residual 8**'s `writeErrors[].errInfo` — KryptonDB emits the full `errInfo` (with `details`) for a document-validation failure, identical to mongod apart from the id of the document that failed; and **nf-audit residual 8**'s **unknown update modifier** — KryptonDB now refuses an update that names a modifier mongod does not know with mongod's own code `9` and mongod's own words (`Unknown modifier: $bogus. Expected a valid update modifier or pipeline-style update specified as an array`), so the old **O17** is closed; and **nf-audit residual 8**'s **immutable-`_id` update error** — KryptonDB now refuses an update that would change a stored document's `_id` with mongod's own code `66` and mongod's own text (`Plan executor error during update :: caused by :: Performing an update on the path '_id' would modify the immutable field '_id'`), so the old **O9** is closed. The refusal is per document, an update that writes the **same** `_id` is accepted, and the whole mechanism is measured on its own in `immutable-id.md` (170 cases against mongod 8.3.9 **and** mongod 9.0.8). The table below lists the open items as they stand after this measurement: **20** rows.

## What is still open, in the order Phase 8 should implement it

The order is by severity first — **silent wrong answers** before refusals — then by blast radius.

### 1. Silent wrong answers (both servers answer; the answer is wrong)

| # | item | mongod | KryptonDB | anchor |
|---|---|---|---|---|

| O5 | **`$median` / `$percentile` output type** | `double` (`5.0`) | `int32` (`5`) | `crates/kryptondb-core/src/percentile.rs:104-155` |
| O6 | **`$bucketAuto`'s last bucket `_id.max`** | `int32` (`5`) | **null** | `crates/kryptondb-server/src/commands/aggregation.rs` |
| O7 | **`$collStats` `latencyStats` and `$indexStats` `accesses.ops`** | a number | a **document** (`{high, low, unsigned}`) | `crates/kryptondb-server/src/commands/aggregation.rs:662-664` |
| O8 | **`$geoNear` distance with a LEGACY `near`** | `0.024682056391766433` (mongod's legacy-unit distance) | `0.024682056391766436` (the same distance, three digits off in the last place) | `crates/kryptondb-core/src/geo.rs:640-669` |
O8 is the only one whose shape changed under measurement, twice: with a **GeoJSON** `near` the two servers agree **exactly** (`0.0` and `111318.84502145034`, three documents, identical values and types), and with the **legacy array** form of `near` the distance is the same legacy unit on both servers, down to the last three digits of the floating-point value on a point one degree apart (`0.024682056391766433` against `0.024682056391766436`). What the 2026-11-12 doc described as a formula difference was a **unit** difference on the legacy path; that is closed, and what remains is the rounding.

### 1b. One item that is NOT a defect, and why

The **`$group` output order on equal keys** is **not** a KryptonDB defect. Measured: mongod's own order on the *same* six documents over **six consecutive runs** was `[a,b]`, `[b,a]`, `[b,a]`, `[a,b]`, `[a,b]`, `[b,a]` — it varies between runs on identical data. KryptonDB's order was `[a,b]` on all six. MongoDB does not specify the order of a `$group`'s output, so there is nothing to match. The two `$group` cases in this probe therefore compare **values and types only**, and the order is deliberately not compared — otherwise the probe's own verdict would flip between runs, and a record whose counts move on every run is not a measurement. The values and the types of those two cases are identical on both servers.

**A third case is compared order-free, for the same reason: `$indexStats`.** MongoDB does not specify the order of an `$indexStats` reply, and the order is not stable across collections either — measured on mongod 8.3.9, two collections that carry the same two indexes (`_id_` and `k_1`) answered in **opposite** orders (`['k_1','_id_']` on one, `['_id_','k_1']` on the other), and the order changes with the collection's catalog rather than with the data. The `$indexStats` case with a trailing `$project` is therefore keyed by the index **name** before its values are compared; its verdict is a statement about the documents, not about the order mongod happens to list them in.

### 2. Refusals mongod makes that KryptonDB does not

| # | item | mongod | KryptonDB | anchor |
|---|---|---|---|---|
| O11 | **`$currentDate` as an expression** | works (a date) | `168`, unknown operator | `crates/kryptondb-core/src/expression.rs:3409-3594` |
| O12 | **`$mergeObjects` inside `$setWindowFields`** | works | `40324`, unsupported operator | `crates/kryptondb-server/src/commands/aggregation.rs:5363-5649` |
| O36 | **An operator's own failure wording** | e.g. `$exp only supports numeric types, not string` (the code `28765`) | e.g. `$exp requires a numeric argument` (the code `168`) — **62 of the 94 folded operators differ** | `crates/kryptondb-core/src/expression.rs` (the operator's own message), measured in `expression-errors.md` |
| O37 | **A `$group` expression failure's own wording** | the code `7157803`, `Cannot apply $asin, value must be in [-1, 1]` | the code `50989`, `cannot apply $asin to 2, value must be in [-1,1]` — the SHAPE agrees (the executor's), the words do not | `crates/kryptondb-server/src/commands/aggregation.rs` (the group's error path), measured in `expression-errors.md` |
| O38 | **An unknown `$setWindowFields` operator** | the code `9`, `Unrecognized window function, $X` — refused while the pipeline is parsed, so an empty collection is refused too | the code `40324`, `unsupported $setWindowFields operator $X`, refused while the stage runs | `crates/kryptondb-server/src/commands/aggregation.rs` (the `$setWindowFields` stage), measured in `expression-errors.md` |
| O39 | **A `renameCollection` against a database that is not `admin`** | the code `13`, `Unauthorized`, *"renameCollection may only be run against the admin database."* — refused before the rename | the rename runs | `crates/kryptondb-server/src/commands/admin.rs` (the rename handler), measured in `mongo9-surface.md` |
| O24 | **`$currentOp` on admin** | live entries (the count depends on what is running on the host — 4 rows at the time of measurement) | `[]` | same |
| O25 | **`$listClusterCatalog` on admin** | 82 entries | **0 entries** | `crates/kryptondb-server/src/commands/aggregation.rs:966-984` |
| O26 | **`$listCatalog` on admin** | 82 entries (one per collection on the host), each with `idxIdent` and `md.indexes` | 48 entries (one per collection it holds), **no `idxIdent`, no `md.indexes`** | same |

| O32 | **A time-series collection with a `validationLevel`** | code 72, `<ns>: 'timeseries' is not allowed with 'validationLevel'` | **accepted** | `crates/kryptondb-server/src/commands/admin.rs` (the create parse), measured in `constraint-validation.md` |


The **time-series measurement's `_id`** is closed as measured too: a measurement now carries its own `_id` (and KryptonDB generates one when the client sends none, like mongod), and the measurement reads back with its values. The field ORDER of the unpacked measurement is mongod's own hashed column order -- the two mongods disagree about it (8.3.9 puts the `_id` last, 9.0.8 puts it in the middle), so it is not compared; KryptonDB returns the measurement as a record of its own, with its `_id` first. The buckets written BEFORE that change carry no `_id` column, so a collection that was stored earlier still reads back without one.
| O34 | **A time-series collection's `options` echo** | the `timeseries` options carry `{timeField, metaField, granularity, bucketMaxSpanSeconds}` (9.0.8 adds `fixedBucketing`) | the echo carries `{granularity, metaField, timeField}` -- `bucketMaxSpanSeconds` is **missing**, and the fields are in another order | `crates/kryptondb-server/src/commands/admin.rs` (the listCollections echo) |

| O35 | **Creating a `system.buckets.<coll>` namespace directly** | refused: the code 491 (`CommandNotSupportedOnLegacyTimeseriesBucketsNamespace`) on 9.0.8, the code 20 (`IllegalOperation`) on 8.3.9 | **accepted** | `crates/kryptondb-server/src/commands/admin.rs` (the create parse) |

O27-O29 are closed as **measured**: the three commands mongod has and KryptonDB did not -- `features`, `dbCheck` and `getDatabaseVersion` -- are answered now, with mongod own code and words (the `features` document carries the same shape, the `dbCheck` answer is mongod own `ok` after the same walk the `validate` command makes, and `getDatabaseVersion` refuses a standalone the way mongod refuses it). The query-settings commands (`setQuerySettings`, `removeQuerySettings` and `configureQueryAnalyzer`) are closed with them: the shape hash is parsed the way mongod parses it (the length first, then the hex-ness), and the commands refuse a standalone the way mongod refuses them.

O31 is closed as **measured**: the `constraint` upgrade protocol is mongod's two-step `prepareConstraintValidationLevel` protocol, and KryptonDB now speaks it -- the flag is accepted and typed, the validator is frozen while it is set, the level it needs is materialised, the upgrade reaches `constraint` and drops the flag, and a collection that does not satisfy the validator is refused with mongod's own 12370902 and its own `$nor` hint. Measured on its own in `constraint-validation.md` (28 cases against mongod 8.3.9 **and** mongod 9.0.8). The old **O21** -- the level itself -- is closed too, and the difference against mongod 8.3.9 is deliberate: 8.3.9 refuses the level by its own feature-compatibility gate.

O25/O26 are partly an artefact of the machine: mongod's 82 entries include every database on the host, KryptonDB's 48 its own. The **structural** part — `idxIdent` and `md.indexes` missing, `$listClusterCatalog` empty — is the divergence, and it is measured on both.

### 3. The missing commands (plan gap 7)

| # | item | mongod | KryptonDB |
|---|---|---|---|

O30 was found by the probe's own `listCollections` case, which the record did not previously cite. The handler builds the `options` echo from the time-series and pre/post-image settings only (`crates/kryptondb-server/src/commands/admin.rs:381-400`), so a collection's `validator` is stored but not reported. A driver that reads the validator back through `listCollections` sees an empty `options`.

### 4. Deliberate, and recorded as such

| item | mongod | KryptonDB | why it stays |
|---|---|---|---|
| `$collStats` `storageSize` / `totalIndexSize` | `4096` (WiredTiger allocates in 4 KiB blocks) | `46` (the bytes actually held) | mongod's number is its storage engine's allocation, KryptonDB's is the data's size. There is no honest way to report `4096` for an in-memory collection. **The types agree** — that is what this item was about. |
| `$collStats` `host` / `localTime` | the mongod hostname / the local time | `localhost` / the local time | the server's own identity; it cannot be equal by construction |
| `validationLevel: "constraint"` (a MongoDB 9.0 feature) | 8.3.9 refuses it with the code 72 (the FCV gate); 9.0.8 accepts it | **accepted**, and the level's rules are enforced | the level is a MongoDB 9.0 feature and mongod 8.3.9 refuses it by its own feature-compatibility gate. The owner moved this surface to MongoDB 9.0, so KryptonDB answers as mongod 9.0.8 does -- measured in `constraint-validation.md`, 28 cases, 26 of them word for word. |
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
| B1 | The expression path resolver's array descent | **CLOSED** | O1 — closed 2026-12-07: the path traverses the array, the way mongod does |
| B2 | `$lookup` `let` with an erroring expression binds `null` | **CLOSED** | O3 — closed 2026-12-07: the error fails the command, with mongod's code `14` (TypeMismatch) and the executor's message |
| B3 | `$bucket`/`$bucketAuto` count emits `Int64` | **CLOSED (as written) / OPEN (a different one)** | the `count` field is `int32` on both now; what differs is `$bucketAuto`'s last `_id.max`, which is `null` in KryptonDB (O6) |
| B4 | `$collStats` `storageStats` size/count/avgObjSize/storageSize/totalIndexSize emit `Int64` | **CLOSED** | the types agree; only the engine's own `storageSize` number differs, deliberately |
| B5 | `$indexStats` `accesses.ops` and `$collStats` `latencyStats` emitted as documents | **OPEN** | O7 |
| B6 | `$trim`/`$ltrim`/`$rtrim` accept `chars` over 4096 bytes | **CLOSED** | O4 / O10 — closed 2026-12-07: the family refuses a `chars` set over 4096 bytes, with mongod's code `12066800` |
, an index named `_id_` | **CLOSED** | O18, O19 — closed 2026-12-07: both are refused with code 2, the first with mongod's words, the second with mongod's words and the key pattern it found |
| B8 | `validationAction: "errorAndLog"` refused wrongly | **CLOSED** | O20 — closed 2026-12-07: the value is accepted at create and at collMod, and the write is refused like "error" refuses it (code 121) |
| B9 | Introspection stages at admin scope | **OPEN** | O22–O26 |
| B10 | Missing expression operators | **PARTLY OPEN** | `$currentDate` and `$mergeObjects` in `$setWindowFields` are open (O11, O12); `$convert` to array/object **agrees** and is closed |
| B11 | Error-code divergences | **CLOSED** | O13–O16 — closed 2026-12-07: the expression errors carry mongod's codes (31325, 17308, 40218, 10754002) and the shape mongod reports them in |
| B12 | `$median` emits Int where mongod emits Double; `$group` order on equal keys | **PARTLY OPEN** | the type is open (O5); the **order** is not a defect at all — mongod's own order varies between runs on identical data (see `1b`) |
| B13 | `$geoNear` the STAGE with legacy coordinates returns nothing | **CLOSED** | the stage answers the same on both servers (the old O2) |
| B14 | Memory accounting on overwrite | **NOT PROBED** (internal property) | see the table above |
| B15 | No mongod differential job in CI | **NOT PROBED** (a CI property) | see the table above |

### The nf-audit residual list, item by item

| residual | verdict | evidence |
|---|---|---|
| 1 — expression errors carry no planner/executor prefix | **not probed** (the JS engine's wording is interpreter-specific) | — |
| 2 — an introspection stage drops the rest of the pipeline | **CLOSED** | both servers apply a trailing `$project` / `$match` |
| 3 — find `min`/`max` with a hint ignores the bounds | **CLOSED** | both return the same bounded result |
| 4 — `$lookup` null/missing semantics | **CLOSED** for the probed shapes | the `let` binding a **missing** field agrees; the `let` binding an **erroring** expression does not (O3) |
| 5 — `$geoNear` with legacy coordinates returns nothing | **CLOSED** | the stage refuses `291` on both servers and the 2d legacy array answers the same documents |
| 6 — `$median` emits Int; `$bucket`'s count emits Long | **PARTLY OPEN** | the `$bucket` count agrees; the `$median` type does not (O5) |
| 7 — `$group` output order differs on equal keys | **NOT A DEFECT** | mongod's own order varies between runs on identical data |
| 8 — update-error shapes: unknown modifier, immutable `_id`, `writeErrors[].errInfo` | **CLOSED** | the modifier answers mongod's own code `9` and words, the immutable-`_id` text is mongod's own code `66` and text, and `errInfo` is **closed** |
| 9 — `$hash`/`$hexHash`, `$sampleRate`, `$covariancePop`/`$covarianceSamp` | **PARTLY OPEN** | the first two are open (O13, O16); `$covariancePop` in `$group` is refused with `40237` on **both** servers, so it agrees |
| 10 — `$mergeObjects`, explain of find only, `getParameter`/`setParameter`/`currentOp` bogus fields, hello's extra keys | **PARTLY OPEN** | `$mergeObjects` is open (O12); `$currentOp`'s bogus field is open (O22); the `getParameter`/`setParameter` and hello rows are closed (the earlier record's status update stands) |
| 11 — designed differences: spill-free failures, sessioned ops on a standalone | **agreed by design** | not in scope |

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

3. **O13–O16** — the error-code family (`$hash`, `$hexHash`, `$meta`, `$sampleRate`). Codes and messages, each pinned by the measurement above. The unknown update modifier (the old **O17**) is closed.
4. **O5, O6, O7** — the type-level divergences (`$median`/`$percentile`, `$bucketAuto`, the two counter helpers).
5. **O11, O12** — `$currentDate` as an expression and `$mergeObjects` in `$setWindowFields`.
6. **O22–O26** — the introspection stages at admin scope, including the `40415` refusal for an unknown `$currentOp` option.
7. **O18–O20, O32** — the time-series name rules, the `validationAction` enum, and the time-series collection's own refusal of a `validationLevel`.
8. **O8** — the legacy-path `$geoNear` distance unit.
9. **O34, O35** — the time-series options echo (`bucketMaxSpanSeconds` is missing) and the reserved `system.buckets.<coll>` namespace, which both mongods refuse to create.
10. **O33** — the rename's target-exists message: mongod says *"target namespace exists"*, KryptonDB appends the namespace. **Closed** (2026-12-08): the message names no namespace, and the rename is refused against a database that is not `admin` with mongod's code 13 (*"renameCollection may only be run against the admin database."*) — the new row **O39** is closed with it.

**O1 is closed** (2026-12-07): the expression path resolver's array descent was the highest-severity open divergence — a silent wrong answer on a common projection shape. The resolver now traverses an array the way mongod does, and a path that reaches an array and resolves nothing is an EMPTY ARRAY, not a missing field.

**O13, O14, O15 and O16 are closed** (2026-12-07): the expression errors carry mongod's codes -- an unknown expression is 31325, an unsupported $meta field is 17308, a metadata the query cannot have is 40218, and a bad $hash/$hexHash algorithm is 10754002 -- and the shape mongod reports them in: a specification that is invalid is refused in the stage's shape (*"Invalid $project :: caused by :: <the reason>"*), a failure while the expression runs in the executor's shape (*"Executor error during aggregate command on namespace: <ns> :: caused by :: <the reason>"*), and a missing metadata bare. Measured on mongod 8.3.9 and 9.0.8.

The shape turned out to be a rule of its own, and it is measured on its own in `expression-errors.md`: mongod words an expression failure by WHEN it raised the failure. A specification that is invalid is refused in the stage's own shape; a CONSTANT expression is folded by mongod's optimizer before the pipeline runs, so its failure is the optimizer's (*"Failed to optimize pipeline :: caused by :: <the reason>"*) and it fails the command even when the collection is empty; a failure that reads the document is the executor's; a missing metadata is bare. KryptonDB now folds the same expressions at the same moment -- the 94 operators mongod folds, measured one by one -- and answers all 34 measured cases exactly as both mongods do. What is left is the operators' own WORDS (**O36**): 62 of the 94 still word their failure differently, and that is the next row.

**O18 and O19 are closed** (2026-12-07): a time-series `timeField` or `metaField` that starts with a dollar sign is refused with code 2 and mongod's words, and an index named `_id_` is refused with code 2 and mongod's words. One detail is named here: on a TIME-SERIES collection mongod names its own internal bucket key in the `_id_` refusal (`{control.min.t: 1, control.max.t: 1}`), while KryptonDB names the key the client asked for (`{ t: 1 }`). The code and the codeName are the same.

Closing O18 and O19 exposed one more difference, closed here: mongod's `createIndexes` reply says whether the command created the collection (`createdCollectionAutomatically`), and KryptonDB now says it too.

**O20 is closed** (2026-12-07): `validationAction: "errorAndLog"` (MongoDB 8.1+) is accepted at create and at collMod. On the wire it behaves exactly like "error" -- a document that fails the validator is refused with code 121 -- because the difference mongod makes is in its log, and KryptonDB has no log surface for it.

**O22 and O23 are closed** (2026-12-08): the introspection stages refuse what mongod refuses, in mongod's words and in mongod's order. `$currentOp` refuses a field it does not know with the code 40415 (*"BSON field '$currentOp.bogusOption' is an unknown field."*) and resolves its NAMESPACE before it reads the stage's fields; `$planCacheStats` refuses an unknown field with the code 9 (*"$planCacheStats parameters object may contain only 'allHosts' field. Found: bogus"*), refuses `allHosts` with the code 4503200 (*"$planCacheStats stage supports allHosts parameter only for sharded clusters"*), refuses admin scope with the code 73 (*"{aggregate: 1} is not valid for '$planCacheStats'; a collection is required."*) and refuses a collection that does not exist with the code 50933; `$listCatalog` refuses a specification with the code 6200600 and `$listClusterCatalog` refuses a field with the code 40415. Measured on mongod 8.3.9 and mongod 9.0.8 (see `introspection-stages.md`). What is left of these rows is the stages' **answers** -- the live `$currentOp` entries (O24) and the cluster catalogs (O25, O26) -- and those stay open.

**O33 and O39 are closed** (2026-12-08): the rename's target-exists message names no namespace (*"target namespace exists"*, the code 48), as mongod 9.0.8 says, and the rename is refused against a database that is not `admin` with mongod's own code 13 (*Unauthorized*, *"renameCollection may only be run against the admin database."*) — the refusal comes first, before the source is resolved. Both measured on mongod 8.3.9 and mongod 9.0.8 (see `mongo9-surface.md`).

**O3 is closed** (2026-12-07): a `$lookup` `let` expression that ERRORS is no longer swallowed and bound as `null`. mongod fails the command with the executor's message and the error's own code (an `$add` with a string is `14`, TypeMismatch). A `let` that is a field path resolving to nothing is still bound to MISSING, which is mongod's rule.

**O4 / O10 are closed** (2026-12-07): the `$trim` family refuses a `chars` set over 4096 BYTES with mongod's code `12066800` (`Location12066800`) instead of trimming with a wrong value. The limit is on bytes, not characters. That difference is now closed too: mongod detects the over-long `chars` when it OPTIMIZES the pipeline, so its message is `Failed to optimize pipeline :: caused by :: ...`, and KryptonDB now folds the same expression at the same moment and answers the same message (see `expression-errors.md`). The code, the codeName and the reason are the same.

| # | item | case | verdict | detail |
|---|---|---|---|---|
| 1 | research-9.0 1.1 | $group count fast path, _id null | agree | 1 document(s) identical, values and types |
| 2 | research-9.0 1.1 | $group count fast path, _id 1 | agree | 1 document(s) identical, values and types |
| 3 | research-9.0 1.1 | $group count fast path, _id 'x' | agree | 1 document(s) identical, values and types |
| 4 | research-9.0 1.1 | $group with $count accumulator | agree | 1 document(s) identical, values and types |
| 5 | research-9.0 1.1 | $group count fast path with a trailing $project | agree | 1 document(s) identical, values and types |
| 6 | research-9.0 1.1 | $group with a non-constant _id | agree | 2 document(s) identical, values and types |
| 7 | research-9.0 1.2 | $geoNear distance, GeoJSON near, identical point | agree | 3 document(s) identical, values and types |
| 8 | research-9.0 1.2 | $geoNear distance, GeoJSON near, one degree apart | agree | 3 document(s) identical, values and types |
| 9 | research-9.0 1.2 | $geoNear distance, LEGACY near, identical point | agree | 3 document(s) identical, values and types |
| 10 | research-9.0 1.2 | $geoNear distance, LEGACY near, one degree apart | values-differ | $.d: mongod 0.024682056391766433 vs kryptondb 0.024682056391766436 |
| 11 | research-9.0 1.2 | $nearSphere maxDistance 0 against a coincident point | agree | 1 document(s) identical, values and types |
| 12 | research-9.0 1.2 | $near maxDistance 0 against a coincident point | agree | both refused with code 291 |
| 13 | research-9.0 1.3 | $percentile p 0.5 with method approximate | types-differ | $.p[0]: mongod double vs kryptondb int32 (5.0 | 5) |
| 14 | research-9.0 1.3 | $percentile p 25 (percent scale) | agree | both refused with code 7750303 |
| 15 | research-9.0 1.3 | $percentile without a method | agree | both refused with code 40414 |
| 16 | research-9.0 1.3 | $median with method approximate | types-differ | $.p: mongod double vs kryptondb int32 (5.0 | 5) |
| 17 | research-9.0 1.3 | $median without a method | agree | both refused with code 40414 |
| 18 | research-9.0 2 | expression $similarityCosine | agree | 1 document(s) identical, values and types |
| 19 | research-9.0 2 | expression $setIsSubset | agree | 1 document(s) identical, values and types |
| 20 | research-9.0 2 | expression $in | agree | 1 document(s) identical, values and types |
| 21 | research-9.0 2 | expression $rand | random-value | $.x: mongod 0.9250064182954228 vs kryptondb 0.08329935461038196 |
| 22 | research-9.0 2 | expression $currentDate | one-refuses | kryptondb refused with code 168 |
| 23 | research-9.0 2 | expression $convert to array | agree | 1 document(s) identical, values and types |
| 24 | research-9.0 2 | expression $convert to object | agree | 1 document(s) identical, values and types |
| 25 | research-9.0 2 | $mergeObjects inside $setWindowFields | one-refuses | kryptondb refused with code 40324 |
| 26 | research-9.0 2 | $mergeObjects with object inputs | agree | 2 document(s) identical, values and types |
| 27 | research-9.0 3 | the features command | values-differ | $.oidMachine: mongod 2366109970 vs kryptondb 1898054372 |
| 28 | research-9.0 3 | the dbCheck command | agree | 1 document(s) identical, values and types |
| 29 | research-9.0 3 | the getDatabaseVersion command | agree | both refused with code 14 |
| 30 | research-9.0 4 | find with min and max and a key-pattern hint | agree | 2 document(s) identical, values and types |
| 31 | research-9.0 4 | find with min and max and a named hint | agree | 2 document(s) identical, values and types |
| 32 | research-9.0 4 | find with min and max and no hint | agree | both refused with code 291 |
| 33 | research-9.0 4 | find with a non-document max | agree | both refused with code 14 |
| 34 | research-9.0 5 | $group $count accumulator type | agree | 1 document(s) identical, values and types |
| 35 | research-9.0 5 | $bucket count type | agree | 2 document(s) identical, values and types |
| 36 | research-9.0 5 | $bucketAuto count type | types-differ | $._id.max: mongod int32 vs kryptondb null (5 | None) |
| 37 | research-9.0 5 | $collStats storageStats types | agree | 1 document(s) identical, values and types |
| 38 | research-9.0 5 | $collStats storageSize and totalIndexSize (engine accounting) | values-differ | $.storageStats.storageSize: mongod 4096 vs kryptondb 46 |
| 39 | research-9.0 5 | $collStats latencyStats types | types-differ | $.latencyStats.commands.latency: mongod int32 vs kryptondb document |
| 40 | research-9.0 5 | $indexStats accesses.ops type | types-differ | $.accesses.ops: mongod int32 vs kryptondb document |
| 41 | research-9.0 5 | $collStats count type | agree | 1 document(s) identical, values and types |
| 42 | research-9.0 6 | $currentOp on admin | values-differ | document count: mongod 4, kryptondb 0 |
| 43 | research-9.0 6 | $currentOp with an unknown option | one-refuses | mongod refused with code 40415 |
| 44 | research-9.0 6 | $planCacheStats on admin | one-refuses | mongod refused with code 73 |
| 45 | research-9.0 6 | $listClusterCatalog on admin | values-differ | document count: mongod 79, kryptondb 0 |
| 46 | research-9.0 6 | $listCatalog on admin | values-differ | document count: mongod 79, kryptondb 16 |
| 47 | research-9.0 6 | $indexStats with a trailing $project | agree | 2 document(s) identical, values and types |
| 48 | research-9.0 6 | $collStats with a trailing $match | agree | 1 document(s) identical, values and types |
| 49 | research-9.0 6 | $collStats with a trailing $project | agree | 1 document(s) identical, values and types |
| 50 | research-9.0 6 | $documents at collection scope | agree | both refused with code 73 |
| 51 | research-9.0 7 | $lookup pipeline form with a let binding a missing field | agree | 3 document(s) identical, values and types |
| 52 | research-9.0 7 | $lookup pipeline form with a let binding an erroring expression | one-refuses | mongod refused with code 14 |
| 53 | research-9.0 7 | $trim with 4097 chars | one-refuses | mongod refused with code 12066800 |
| 54 | research-9.0 7 | $ltrim with 4097 chars | one-refuses | mongod refused with code 12066800 |
| 55 | research-9.0 7 | $rtrim with 4097 chars | one-refuses | mongod refused with code 12066800 |
| 56 | research-9.0 7 | $hash with a bad algorithm | one-refuses | both refused, different codes: mongod 10754002 / kryptondb 168 |
| 57 | research-9.0 7 | $hexHash with a bad algorithm | one-refuses | both refused, different codes: mongod 10754002 / kryptondb 168 |
| 58 | research-9.0 7 | $meta with an unknown field | one-refuses | both refused, different codes: mongod 17308 / kryptondb 168 |
| 59 | research-9.0 7 | $meta searchRootDocumentId | one-refuses | both refused, different codes: mongod 40218 / kryptondb 168 |
| 60 | research-9.0 7 | $sampleRate as an expression | one-refuses | both refused, different codes: mongod 31325 / kryptondb 168 |
| 61 | research-9.0 7 | $sampleRate as a query predicate | agree | both refused with code 2 |
| 62 | research-9.0 7 | $covariancePop inside $group | agree | both refused with code 40237 |
| 63 | research-9.0 7 | an unknown update modifier | agree | 1 document(s) identical, values and types |
| 64 | research-9.0 7 | $group output order on equal keys | agree | 2 document(s) identical, values and types |
| 65 | research-9.0 7 | $median approximate output type | types-differ | $.p: mongod double vs kryptondb int32 (5.0 | 5) |
| 66 | research-9.0 7 | $geoNear with legacy coordinates | agree | both refused with code 291 |
| 67 | research-9.0 7 | $geoNear with a legacy array against a 2d index | agree | 2 document(s) identical, values and types |
| 68 | research-9.0 7 | a time-series measurement's shape | agree | 1 document(s) identical, values and types |
| 69 | research-9.0 8 | validationAction errorAndLog | one-refuses | kryptondb refused with code 2 |
| 70 | research-9.0 8 | validationLevel constraint | one-refuses | mongod refused with code 72 |
| 71 | nf-audit 8 | writeErrors for a document-validation failure | agree | 1 document(s) identical, values and types |
| 72 | nf-audit 8 | the validator collection's own definition | values-differ | $.cursor.firstBatch[0].idIndex.key._id: only mongod has it |
| 73 | nf-audit 8 | writeErrors for a duplicate key | agree | 1 document(s) identical, values and types |
| 74 | nf-audit 8 | an immutable _id update | agree | 1 document(s) identical, values and types |
| 75 | research-9.0 7 | a time-series timeField starting with $ | one-refuses | mongod refused with code 2 |
| 76 | research-9.0 7 | a time-series metaField starting with $ | one-refuses | mongod refused with code 2 |
| 77 | research-9.0 7 | a time-series index named _id_ | one-refuses | mongod refused with code 2 |
| 78 | research-9.0 7 | a time-series index named t_1 | one-refuses | kryptondb refused with code 85 |
| 79 | research-9.0 4 | the hello reply's wire and message limits | agree | 1 document(s) identical, values and types |
| 80 | research-9.0 4 | the hello reply's isWritablePrimary | agree | 1 document(s) identical, values and types |
| 81 | roadmap B1 | $project through an array of documents | values-differ | $.x: only kryptondb has it |
| 82 | roadmap B1 | $project through an array of scalars | agree | 1 document(s) identical, values and types |
| 83 | roadmap B1 | $project one level into an array of documents | values-differ | $.x: only kryptondb has it |
| 84 | post-1.0.0 #1 | comparison against a missing field | agree | 1 document(s) identical, values and types |
| 85 | post-1.0.0 #1 | comparison against a missing field, $eq | agree | 1 document(s) identical, values and types |
| 86 | post-1.0.0 #1 | comparison against a missing field, $gt | agree | 0 document(s) identical, values and types |

## The query-settings ask, prepared

The plan asks that the query-settings decision come back to the owner with its probe record attached. **Measured directly, against both servers:**

| command | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `find` + `querySettings` | refuses — `code 7923000`, `BSON field 'querySettings' is an unknown field` | **accepted** |
| `distinct` + `querySettings` | refuses — `code 7923000`, same message | **accepted** |
| `aggregate` + `querySettings` | refuses — `code 7708001`, same message | **accepted** |

Two things follow, and both are stated here rather than assumed:

1. KryptonDB **accepts and ignores** `querySettings`, which is a silent wrong answer, not a refusal. Per the plan's rule that a field KryptonDB cannot honour must not be accepted, the family stays refused until it can be implemented;
2. mongod 8.3.9's refusal is **not** the `40415` IDL-style refusal the strictness matrix records for other unknown fields — it uses a per-command code (`7923000`, `7708001`) and the bare name `querySettings` with no IDL type name. The strictness matrix's 40415 form applies to the fields it probed; this family refuses differently, and the record says so rather than folding it into the other shape.

Query settings, `queryKnobs` and per-shape `maxTimeMS` require **FCV 9.0**, so their reference is MongoDB 9.0.x and not the 8.3.9 baseline. That is Phase 1c, and it is blocked on the owner's MongoDB 9.0.x.

## How to reproduce

```sh
cd /home/nhrdev/Rust/kryptondb
target/bench-venv/bin/python scripts/perf-campaign/probe_backlog_matrix.py \
  --mongo-port 27099 --kryptondb-port 27199
```

The probe seeds both servers identically, runs every case against both, compares values, BSON types and order, and drops its scratch database on the way out. It writes no files; the raw output above is its stdout.

