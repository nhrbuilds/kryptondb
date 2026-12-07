# KryptonDB ↔ MongoDB 9.0 re-audit: what still differs

> **Historical audit snapshot (2026-11-12), superseded.** This report records
> findings against KryptonDB and mongod 8.3.9 at that date. Its remaining-gap lists
> and implementation recommendations are not current product status. See
> [readiness](readiness.md) and [roadmap](roadmap.md) for current scope.

*Re-verified 2026-11-12 against the **current official docs** (now MongoDB **9.0**, released 2026-09-28; 9.1 upcoming) and against the live **mongod 8.3.9** reference instance on `:27099`. The previous audit (`docs/mongodb-parity-research.md`) was written against the 8.x docs; the plan arc P1–P9 has since landed most of its gaps, and the doc baseline itself has moved forward. This file records what remains, re-probed from scratch.*

*Method: official docs fetched today (commands reference, aggregation-operator reference, aggregation-stage reference, query-operator reference, update-operator reference, 9.0/8.3/8.2 release notes) + 21 probe scripts against the live mongod (`<probe-workspace>/probe21.js` … `probe41.js`) run against **both** mongod 8.3.9 and a freshly built KryptonDB. Every claim below is either a doc citation or a byte-level observed difference between the two servers.*

*Excluded from this audit (out of scope by design, unchanged from the prior audit): authentication/user/role management, TLS, replication & oplog, sharding & balancer, persistence/WiredTiger-specific behavior, Queryable Encryption, Atlas Search / vector search, clustered collections, audit logging. `kryptondb` also excludes the `client`-side encryption surface.*

---

## 0. Headline

The P1–P9 arc closed the *bulk* of the previously-listed gaps. What remains splits into three very different buckets:

1. **Three genuine correctness bugs** in code that *is* implemented, `$group`'s count fast path returns the wrong document shape; the 2dsphere distance uses the wrong formula; `$percentile`/`$median` use the wrong `p` scale and ignore a required `method`. These produce **silently wrong answers**, which is the class the project treats as most serious.
2. **A long tail of small, mechanical gaps**, ~20 expression operators, ~8 commands, a handful of find options, several type-level mismatches (int64 vs int32). Each is a few lines.
3. **A few genuinely 9.0-only features** that cannot be probed on the 8.3.9 reference (`querySettings` as a command field, `queryKnobs`, the `constraint` validation level, per-shape `maxTimeMS`, the 9.0 `$queryStats` output shape). These are doc-read only, not probe-pinned.

---

## 1. Silent wrong answers (highest severity: implemented, but incorrect)

### 1.1 `$group` count fast path returns the wrong document shape: **CONFIRMED, both servers**

`aggregation.rs` detects a "pure count pipeline" (`$group` with a constant `_id` and a single `{$sum: 1}` / `{$count: {}}` accumulator) and short-circuits it to an index count. The short-circuit builds the reply document as `doc! { "n": n, "count": n }` and inserts the accumulator field, but **never emits the `_id`**, and adds a spurious `count` field.

`crates/kryptondb-server/src/commands/aggregation.rs:485-518` (fast path), `:4532` (`detect_pure_count_pipeline`).

Observed (probe38, probe41), 2 docs in the collection:

| pipeline | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `{$group:{_id:null,n:{$sum:1}}}` | `[{"_id":null,"n":2}]` | `[{"n":2,"count":2}]` |
| `{$group:{_id:1,n:{$sum:1}}}` | `[{"_id":1,"n":2}]` | `[{"n":2,"count":2}]` |
| `{$group:{_id:"x",n:{$sum:1}}}` | `[{"_id":"x","n":2}]` | `[{"n":2,"count":2}]` |
| `{$group:{_id:null,c:{$count:{}}}}` | `[{"_id":null,"c":2}]` | `[{"n":2,"count":2,"c":2}]` |
| `{$group:{_id:null,n:{$sum:1}}},{$project:{n:1}}` | `[{"_id":null,"n":2}]` | `[{"n":2,"count":2}]` |

Two distinct defects: **the `_id` value is dropped** (mongod echoes the constant `_id`; KryptonDB omits the field entirely), and **an extra `count` field is injected**. The trailing `$project` is also not applied on the fast path (mongod's `$project:{n:1}` keeps `_id`, KryptonDB returns the un-projected doc).

Note the fast path only fires for the *count* shape, `{$group:{_id:null,s:{$sum:"$n"}}}` correctly yields `[{"_id":null,"s":3}]` on both. So this is scoped to the unit-sum/count accelerator.

**Fix:** have the fast path emit `{"_id": <constant>, <accField>: n}` and drop the injected `count`; either apply the trailing `$project` or refuse to fast-path when one is present.

### 1.2 2dsphere distance uses the wrong great-circle formula: **CONFIRMED, both servers**

`geo.rs:640-669` implements `spherical_distance_rad` with the **n-vector / cross-product** form (`acos(cross_prod)`), matching mongod's legacy `spheredist_rad` (`shapes.cpp:618`). But mongod's *2dsphere index* path uses **S2's `S1Angle`** (`S2Distance::distanceRad`, `shapes.cpp:540`), i.e. `atan2(|cross|, dot)` on unit vectors, a numerically different formula.

The difference is small but observable, and it breaks **exact-match** queries:

| probe | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `$geoNear` distance, identical points | `0` | `0.09504109621047974` |
| `$geoNear` distance, 1° apart | `111318.84502145031` | `111318.84502147979` |
| `$nearSphere` `maxDistance: 0` | `[1]` (matches) | `[]` (**no match**) |
| `$near` `maxDistance: 0` | `[1]` (matches) | `[]` (**no match**) |
| `$geoNear` `maxDistance: 0` | `[{"_id":1,"d":0}]` | `[{"_id":1,"d":0.095…}]` |

A `$near`/`$nearSphere` query with `maxDistance: 0` against an exactly-coincident point **finds nothing in KryptonDB but finds the document in mongod**. That is a wrong result set, not just a wrong number.

Fitting the formula against 144 probed (point, point) pairs: the S2 `atan2` formulation reproduces mongod's values **bit-for-bit in 144/144 cases** (max relative error 0), while KryptonDB's current form is off by ~1e-13 relative on ordinary pairs and grossly wrong at zero separation.

**Fix:** implement the S2 `S1Angle` formulation (`atan2` of the cross-product magnitude over the dot product, on the unit-sphere vectors) for the 2dsphere distance, and keep the existing n-vector form only where mongod itself still uses it (`spheredist_rad`, "still needed for non-wrapping `$nearSphere`").

Affected call sites: `crates/kryptondb-core/src/geo.rs:640-669`, `crates/kryptondb-core/src/collection.rs:3287,3325` (`geo_distance`, `$near`/`$nearSphere` bounds), `crates/kryptondb-server/src/commands/aggregation.rs:858,861` (`$geoNear` distanceField).

### 1.3 `$percentile` / `$median` use the wrong `p` scale and ignore the required `method`: **CONFIRMED, both servers**

KryptonDB treats `p` as a **percent** in `[0,100]` and makes `method` optional with `approximate|discrete|continuous` (`aggregation.rs:5257-5340`). mongod 8.3.9 treats `p` as a **fraction** in `[0.0, 1.0]`, requires the `method` field, and accepts **only** `"approximate"`.

| probe (10 values 1..10) | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `p:[0.5]` (median) | `[5]` | `[1]` |
| `p:[0.25]` | `[3]` | `[1]` |
| `p:[50]` | error 7750303 "must be an array of numbers from [0.0, 1.0], but found: 50" | error 5787901 "$percentile 'p' must be in [0.0, 100.0]" |
| `method` omitted | error 40414 "BSON field '$percentile.method' is missing but a required field" | accepted, returns a value |
| `method:"exact"` | error 2 "Currently only 'approximate' can be used as a percentile 'method'" | error 9900100 "unrecognized method 'exact'" |

The `p:[0.5]` case is the sharp one: mongod returns the **median (5)**, KryptonDB returns **1**, a silently wrong number for the most common percentile query. Confirmed against the mongod source (`accumulator_percentile.cpp:88-120`, `parseP`: `p < 0 || p > 1` → 7750303; `accumulator_percentile.idl`: `method` is `optional: false`).

The docs agree with the server: *"$percentile … p … must be numeric values in the range 0.0 to 1.0, inclusive"* and *"The method must be 'approximate'"*.

Note this also invalidates KryptonDB's own test expectations: `crates/kryptondb-server/tests/group_accumulators.rs:276` asserts `p:[25.0,50.0]` → `[30.0,50.0]`, which mongod rejects outright.

**Fix:** convert `p` to a fraction, require `method`, accept only `"approximate"`, and update the test corpus to the mongod scale. (`$median` likewise requires `method`.)

---

## 2. Missing expression operators (mongod has, KryptonDB errors)

All confirmed by running the same expression against both servers (probe21–probe27, probe34, probe36, probe37).

| Operator | mongod 8.3.9 | KryptonDB | Notes |
|---|---|---|---|
| `$similarityCosine` / `$similarityDotProduct` / `$similarityEuclidean` | works (new in **8.3**) | `unknown operator` | vector similarity; **not Atlas-only**, works on self-managed mongod |
| `$setIsSubset` | works (new in **5.0**) | `unknown operator` | set predicate |
| `$in` (aggregation expression) | works | `unknown operator` | see §2.1, KryptonDB has a `$in` arm but it's unreachable |
| `$rand` (as an expression) | works | `unknown operator` | see §2.1, KryptonDB has a `$rand` arm but it's unreachable |
| `$currentDate` (as an expression) | works | `unknown operator` | new in 8.2: "you can use `$currentDate` with `aggregate()`" |
| `$convert` → `"array"` / `"object"` | works (new in **8.3**) | `unknown type name: array` | also `binData`↔array conversion |
| `$mergeObjects` inside `$setWindowFields` | works (new in **8.3**) | `unsupported $setWindowFields operator $mergeObjects` | |
| `$map`/`$filter`/`$reduce` `arrayIndexAs` + `$$IDX` | works (new in **8.3**) | **works** ✓ | already implemented |
| `$convert` with `base` argument | works (new in **8.3**) | **works** ✓ | already implemented |
| `$toString` of object/array/regex/MaxKey/MinKey/Timestamp | works (new in **8.3**) | **works** ✓ | already implemented |
| `$serializeEJSON` / `$deserializeEJSON` / `$hash` / `$hexHash` / `$createObjectId` / `$subtype` | works (new in **8.3**) | **works** ✓ | already implemented |

### 2.1 Two operators are implemented but *unreachable*: a wiring bug, not a missing feature

`$in` and `$rand` each have a working match arm in `expression.rs` (`$in` at :488, `$rand` at :1483) but **neither name appears in the `UNARY`/`BINARY`/`VARIADIC`/`SPECIAL` dispatch tables**. `apply_operator` (`expression.rs:443-470`) resolves arity from the tables and returns `unknown operator` before the match arm is ever reached; `is_known_operator` (`:434`) likewise rejects them. The arms are dead code.

**Fix:** add `"$in"` to `BINARY` and `"$rand"` to `SPECIAL` (or `UNARY`, mongod takes `{$rand:{}}` with an empty document argument).

### 2.2 `$sampleRate` is a query predicate, not an expression: KryptonDB's error differs

mongod: `{$sampleRate:{rate:1.0}}` inside `$project` → error 31325 "Unknown expression $sampleRate"; as a *query predicate* `{ $sampleRate: { rate: 1.0 } }` → error 2 "argument to $sampleRate must be a numeric type". KryptonDB's `$sampleRate` lives only in `document.rs` (the query path), so the expression form is correctly absent, but KryptonDB's query-predicate error text is `"$sampleRate requires a numeric argument"` vs mongod's `"argument to $sampleRate must be a numeric type"`. Cosmetic.

---

## 3. Missing commands

`listCommands` diff, mongod 8.3.9 (291 entries) vs KryptonDB (94). After excluding the design-out scope (auth/users/roles, replication, sharding, Atlas Search, encryption, audit), the remaining gaps:

| Command | mongod | KryptonDB | Note |
|---|---|---|---|
| `features` | `{"js":{"utf8":true},"oidMachine":{…},"ok":1}` | **now the same** | |
| `dbCheck` | code 26 "Collection p33 not found" | `no such command` (59) | DB-level integrity check |
| `getDatabaseVersion` | code 20 "can only be run on shard servers" | `no such command` (59) | |
| `listCommands` entries KryptonDB has but mongod doesn't | n/a | `createIndex`, `forkDatabase`, `listForks`, `pinDatabase`, `unpinDatabase`, `pingDatabase` | KryptonDB extensions, harmless |
| `listCommands` entries mongod has that KryptonDB omits but *implements* | n/a | `findandmodify`, `ismaster`, `isMasterShell`, `clientMetadata`, `driver`, `runtimeStatus`, `startTransaction` | `listCommands` is not a faithful mirror of KryptonDB's own router |

**Note:** `startTransaction` is not a real command, mongod's `listCommands` does not include it, and KryptonDB's router correctly rejects it (code 20, "startTransaction is a session field, not a command"). mongod also does *not* list `listCommands` for `isMaster` under that spelling (it uses `ismaster`). These are `listCommands`-metadata mismatches only; the commands themselves behave correctly.

---

## 4. Missing / divergent find options and query parameters

> **Status update 2026-12-04.** The handshake, parameter and `explain` rows below
> were re-probed against a live mongod 8.3.9 and are now fixed.
>
> The `compression` row was **wrong** and is now corrected. The 2026-12-03 probe
> recorded that mongod omits `compression` from the hello reply — but that probe
> did not send a compressor list. Re-probed over a raw socket: mongod emits
> `compression` **when and only when the client's list contains a name the server
> supports**, echoing that filtered list in client order (duplicates preserved,
> `noop` excluded, case-sensitive) and omitting the key entirely when the
> filtered list is empty. KryptonDB emitted the single negotiated compressor,
> always. Fixed. Record:
> [`scripts/perf-campaign/results/2026-12-04/hello-compression-probe.md`](../scripts/perf-campaign/results/2026-12-04/hello-compression-probe.md).
>
> Two truthful differences remain, both deliberate: `storageEngines` without
> WiredTiger, and `maxLogSizeKB` refused. Both are explained in the rows below.
>
> Earlier record (superseded on the `compression` row):
> [`scripts/perf-campaign/results/2026-12-03/driver-shape-probe.md`](../scripts/perf-campaign/results/2026-12-03/driver-shape-probe.md).

| Feature | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `find` with `min`/`max` bounds | **works** with a `hint` (returns `[4,5,6]` for `min:{n:4},max:{n:7}`); **errors 291** "When using min()/max() a hint of which index to use must be provided" without a hint; errors 14 "Expected field maxto be of type object" if `max` is not a document | `min`/`max` are **ignored entirely**, returns all 10 docs either way, and a non-document `max` is accepted |
| `explain` of `aggregate` / `count` / `distinct` | works for all four (`explainVersion`, `queryShapeHash`, `serverInfo`, …) | ~~only `find`, `explain supports the find command` (code 59)~~ **fixed** — `aggregate`, `count`, `distinct`, `update` and `delete` all explain, with mongod's wrapper stages (`COUNT`/`COUNT_SCAN`, `UPDATE`, `BATCHED_DELETE`), `optimizedPipeline`, and its refusal shapes (`insert` 20, unknown command 59, non-document 14, multi-statement batch 16). A write explain omits `queryShapeHash`, as mongod does |
| `explain` reply shape | `["explainVersion","queryPlanner","executionStats","queryShapeHash","command","serverInfo","serverParameters","ok"]` | ~~`["queryPlanner","ok","executionStats"]`, no `explainVersion`, `queryShapeHash`, `command`, `serverInfo`, `serverParameters`~~ **fixed** — every field present; a write explain omits `queryShapeHash` |
| `getParameter` | returns the full parameter map for `"*"`; **errors 72** "no option found to get" for an unknown name | ~~returns `{"ok":1}` for everything, including unknown names~~ **fixed** — unknown name / no names / document form / non-admin database refuse with mongod's own code (72, 72, 40415, 13) |
| `setParameter` | **errors 72** "no option found to set, use help:true to see options" for an unknown name | ~~returns `{"was":0,"ok":1}` for anything, silently accepts a typo'd parameter~~ **fixed** — an unrecognised name is refused with mongod's message and code; a non-admin database is refused with 13 |
| `hello`/`isMaster` | `isWritablePrimary` / `ismaster` are **mutually exclusive** (`hello` → `isWritablePrimary`, `isMaster` → `ismaster`) | ~~both commands return `isWritablePrimary` **and** `ismaster`~~ **fixed** — exactly one of the two is emitted. `helloOk` is echoed only when the request carried it |
| `hello` `compression` | **the client's list filtered to the names the server supports**, in client order with duplicates preserved (`["zstd","zlib"]` → `["zstd","zlib"]`, `["zlib","bogus"]` → `["zlib"]`, `["zlib","noop"]` → `["zlib"]`); **omitted entirely** when that filtered list is empty (no list, `[]`, `["bogus"]`, `["noop"]`, `["ZSTD"]`). `noop` is never echoed; matching is case-sensitive | ~~the single negotiated compressor, and the key was always present (an empty array when nothing negotiated)~~ **fixed** — the filtered client list, and the key is omitted when empty. The earlier note that "mongod omits the key" came from a probe that sent no compressor list |
| `hello` `maxMessageSizeBytes` | 48000000 | 16000000 |
| `hello` `maxWireVersion` | 28 | 21 |
| `buildInfo` | `version`, `versionArray`, `gitVersion`, `modules`, `allocator`, `javascriptEngine`, `sysinfo`, `openssl`, `buildEnvironment`, `bits`, `debug`, `maxBsonObjectSize`, `storageEngines` | ~~missing `versionArray`, `openssl`, `buildEnvironment`, `bits`, `debug`, `maxBsonObjectSize`, `storageEngines`; `sysinfo` was a document~~ **fixed** — every field present, `sysinfo` is mongod's string, `maxBsonObjectSize` is a 64-bit integer. `storageEngines` is `["devnull"]` against mongod's `["devnull","wiredTiger"]` — see the note below |
| `getParameter` / `setParameter` for `maxLogSizeKB` | `getParameter:1, maxLogSizeKB:1` → `{"maxLogSizeKB": 10, "ok": 1}` (an integer); `getParameter:"*"` lists ~900 parameters including it; `setParameter:1, maxLogSizeKB:100` → `{"was": 10, "ok": 1}` | refused with `72 InvalidOptions` — KryptonDB has no log files, so it has no such parameter. See the note below |

---

## 4a. The two deliberate divergences, and why they stay

Both were re-probed against a live mongod 8.3.9 on 2026-12-04 and both are
**kept**, because aligning them would mean asserting something false. The
`docs/phase-1-plan.md` honesty clause is the rule: *"A disposable database that
returns wrong answers is worthless"* — and a reply that advertises a capability
the server does not have is a wrong answer about the server itself.

### `buildInfo.storageEngines` is `["devnull"]`, not `["devnull","wiredTiger"]`

mongod 8.3.9 answers `["devnull","wiredTiger"]` (probed verbatim). KryptonDB
answers `["devnull"]`.

`devnull` is not a KryptonDB invention — it is one of mongod's own engine
names — so the current value is already the minimum honest claim. Adding
`wiredTiger` would tell a tool that reads the field that this server has
journaling, checkpoints, a write-ahead log and crash durability. KryptonDB has
none of those: the WAL is experimental and explicitly not restart-safe, and
`docs/roadmap.md` lists durability and PITR as outside the goal. A driver or ops
tool that believed the claim could make a decision — accept a write as durable,
skip a backup — that the engine cannot honour.

Nothing asserts the value (`crates/kryptondb-server/tests/driver_shape.rs:105`
checks only that it is an array), so keeping it costs nothing.

### `getParameter` / `setParameter` refuse `maxLogSizeKB`

mongod 8.3.9 answers `getParameter:1, maxLogSizeKB:1` with
`{"maxLogSizeKB": 10, "ok": 1}`, lists it among the ~900 parameters
`getParameter:"*"` returns, and accepts `setParameter:1, maxLogSizeKB:100` with
`{"was": 10, "ok": 1}`. KryptonDB refuses both with `72 InvalidOptions`.

mongod has the parameter because mongod rotates log files. KryptonDB writes no
log files, so it has no such parameter and no value to report. Answering would
mean fabricating a number; accepting `setParameter` would mean accepting a
write to a knob that does nothing.

Refusing is already the probed-correct shape for a parameter a server does not
have — the same `72 InvalidOptions` mongod itself returns for a name it does not
recognise — so a client cannot mistake this for a bug. No in-repo consumer reads
it (`kryptondb-cli` has no reference to `getParameter`, `buildInfo` or `hello`),
and no test names it.

If a future probe shows a real driver reads `maxLogSizeKB` on connect, that is a
separate decision to surface then — not one to pre-empt by inventing a value.

---

## 5. Type-level divergences (same key, different BSON type)

These matter to clients that branch on `$type` or on driver-side integer width.

| Location | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `$group` `{$count:{}}` accumulator | `int` (Int32) | `long` (Int64), `aggregation.rs:4978` `Ok(Bson::Int64(...))` |
| `$bucket` / `$bucketAuto` `count` field | `int` | `long`, `aggregation.rs:2656,2693,2858` |
| `$collStats` `storageStats.size/count/avgObjSize/storageSize/totalIndexSize` | `int` | `long`, `aggregation.rs:218-234` |
| `$indexStats` `accesses.ops` | **Int64** (`$type` → `long`) | a **Document** `{"high":{…},"low":{…},"unsigned":false}`, `aggregation.rs:274` `counter_zero()` |
| `$collStats` `latencyStats.commands.latency` / `.ops` | **Int64** | the same double-wrapped Document, `aggregation.rs:36-42` |

The `counter_zero()` helper is the root of the last two. mongod's counters are plain **Int64** values, which mongosh happens to render as `{"high":0,"low":0,"unsigned":false}`, so the KryptonDB output *looks* similar at a glance, but it is a different BSON type: KryptonDB emits a **Document** whose `high`/`low` members are themselves Int64s (so the rendered shape is `{"high":{"high":0,…},"low":{"high":0,…},"unsigned":false}`). Verified by `$type`: mongod → `long`, KryptonDB → a document.

---

## 6. Introspection / metadata stages

| Stage | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `$currentOp` on `admin` | returns live op entries (3-4 rows, with `type`,`host`,`desc`,`connectionId`,`client`,`clientMetadata`) | `[]`, no live ops reported |
| `$currentOp` with an unknown option | **errors 40415** "BSON field '$currentOp.bogusOption' is an unknown field." | `[]`, silently ignores unknown options |
| `$planCacheStats` on `admin` | **errors 73** "{aggregate: 1} is not valid for '$planCacheStats'; a collection is required." | `[]`, no error |
| `$listClusterCatalog` on `admin` | 143-156 entries (all databases) | `0` entries |
| `$listCatalog` on `admin` | entry keys `["db","name","type","md","idxIdent","ident","ns"]`, `md` keys `["ns","options","indexes"]` | entry keys `["db","name","type","md","ident","ns"]`, `md` keys `["ns","options"]`, `md.indexes[]` and the top-level `idxIdent` are **missing** |
| `$listSampledQueries` | errors 20 "$listSampledQueries is not supported on a standalone mongod" | same error ✓ |
| `$queryStats` on `admin` | `[]` (nothing sampled) | `[]` ✓ |
| `$listSessions` | errors 73 "may only be run against config.system.sessions" | same error ✓ |
| `$documents` at collection scope | **errors 73** "'$documents' can only be run with database or cluster-level aggregation" | **allowed** at collection scope, KryptonDB is more permissive |
| `$changeStreamSplitLargeEvent` | works | works ✓ |

---

## 7. Aggregation-semantics divergences beyond the three bugs above

> **Status update 2026-12-03.** The `$lookup` rows below were re-probed against a
> live mongod 8.3.9 with a reproducible script and are now **fixed**, except the
> last one. The probe also established five cases this table never covered, three
> of which contradicted what a fix would otherwise have assumed. Full record,
> including a differential run of the same script against both servers:
> [`scripts/perf-campaign/results/2026-12-03/introspection-and-null-missing-probe.md`](../scripts/perf-campaign/results/2026-12-03/introspection-and-null-missing-probe.md).
> Script: `scripts/perf-campaign/probe_introspection_and_null_missing.js`.

| Case | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `$lookup` (equality form) with a **missing** local field | matches foreign docs whose foreign field is `null` **or missing** → 2 docs | ~~`[]`, no match~~ **fixed** |
| `$lookup` (equality form) with a `null` local field value | matches foreign `null` **and missing** foreign-field docs → 2 docs | ~~matches only the explicit-`null` foreign doc → 1 doc~~ **fixed** |
| `$lookup` (pipeline form, `$eq`) with a `null` local value | matches only the explicit-`null` foreign doc → 1 doc | ~~matches the `null` **and** the missing-foreign-field docs → 2 docs~~ **fixed** — `$expr` now distinguishes missing from null |
| `$lookup` (equality form) with an `undefined` local field | matches foreign `null`, missing **and undefined** | ~~distinct key from `null`, matches nothing~~ **fixed** |
| `$lookup` (equality form) with an **empty-array** local field | matches foreign `null`, missing and undefined — it is **nullish**, not "matches nothing" | ~~no candidate~~ **fixed** |
| `$lookup` (equality form), foreign field **empty array** | unreachable from any probe | ~~unreachable~~ matches (correct by accident; now pinned) |
| `$lookup` (equality form), foreign field `undefined` | nullish, reachable | ~~no key~~ **fixed** |
| `$lookup` (pipeline form): `let` binding a **missing** local field | binds *missing*, so `$expr $eq` matches only a foreign missing field | **still binds `null`** — matches foreign `null`/`undefined` instead. **Open.** |
| `$expr` `$eq` against `null` (any context, not just `$lookup`) | `null ≡ undefined`, **missing distinct** | ~~missing matches~~ **fixed** across `$project`/`$cond`/`$group`/update pipelines |
| `$type` of a **missing** path | `"missing"` | ~~`"null"`~~ **fixed** |
| `$type` of an explicit `undefined` value | `"null"` | ~~`"unknown"`~~ **fixed** |
| Introspection stage with a trailing stage | applies the tail | ~~silently dropped~~ **fixed** |
| Introspection stage **not** first | `40602` "$X is only valid as the first stage in a pipeline" | ~~`40324` "Unrecognized pipeline stage name"~~ **fixed** |
| Trailing `$documents` / `$geoNear` after an introspection stage | `40602` / `40603` | ~~dropped~~ **fixed** |
| `$documents` not first, on a collection | `40602` | ~~accepted on an empty collection~~ **fixed** |
| Unknown trailing stage after an introspection stage | `40324` | ~~silently dropped~~ **fixed** |
| `$trim` / `$ltrim` / `$rtrim` with `chars` > 4096 bytes | **errors 12066800** "$trim requires 'chars' to be not greater than 4096 bytes, got 4097 bytes instead." | accepted silently, returns the trimmed value (and trims only the chars in `chars`, so `"a"×4097` leaves `" x "` unchanged) |
| `$hash` / `$hexHash` with a bad algorithm | error 10754002, message always says **"$hash"** even for `$hexHash` | error 168, message says "$hexHash" for `$hexHash" |
| `$meta` with an unknown field | error 17308 "Invalid $project :: caused by :: Unsupported $meta field: bogusValue" | error 168 "Unsupported $meta field: bogusValue" |
| `$meta: "searchRootDocumentId"` (8.3) | error 40218 "query requires $search root document id metadata, but it is not available" | error 168 "Unsupported $meta field" |
| `$percentile` / `$median` | see §1.3 | see §1.3 |
| Time-series: `timeField`/`metaField` starting with `$` | **errors 2** "The 'timeField' or 'metaField' cannot start with '$'" | accepted silently |
| Time-series: index named `_id_` | **errors 2** "The index name '_id_' is reserved for the _id index…" | accepted silently |
| `$setWindowFields` with `$mergeObjects` | works (new in 8.3) | unsupported operator |

---

## 8. Schema validation

| Case | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `validationAction: "errorAndLog"` | accepted (new in **8.1**) | **errors 2** "Enumeration value 'errorAndLog' for field 'create.validationAction' is not a valid value." |
| `validationLevel: "constraint"` | errors 72 "Validation level 'constraint' is not supported with current FCV" (needs FCV 9.0) | **accepted** -- the level is a stored option of its own, every write is validated, and the refusals around it carry mongod 9.0.8's own code and words (measured; see the [constraint record](../scripts/perf-campaign/results/2026-12-06/constraint-validation.md)) |

---

## 9. MongoDB 9.0-only features (doc-read; not probeable on 8.3.9)

From the 9.0 release notes and the current docs, these post-date the reference mongod, so they are **not** probe-pinned and are listed for completeness:

- **`querySettings` as a command field** on `find` / `distinct` / `aggregate` (9.0). KryptonDB rejects it (mongod 8.3.9 also rejects it as an unknown field, it's genuinely 9.0-only).
- **`queryKnobs`** query setting (9.0, requires FCV 9.0).
- **Per-shape `maxTimeMS`** via `setQuerySettings` (9.0, requires FCV 9.0).
- **`$queryStats` output** gains `metrics.cursor`, `metrics.queryExec`, `metrics.queryPlanner`, `metrics.writes`; `$queryStats` now covers `update`/`insert`/`delete`; 1% default sampling (9.0). **The stage's own rules are closed** -- it takes no options and an unknown field is refused with mongod's code 40415 -- but the ANALYZER is not implemented: KryptonDB keeps no per-shape counters, so the stage answers with no documents. The whole shape is measured in the [query-stats record](../scripts/perf-campaign/results/2026-12-06/query-stats.md). **The stage's own rules are closed** -- it takes no options and an unknown field is refused with mongod's code 40415 -- and the ANALYZER is implemented too: KryptonDB keeps the query shapes it served and the counters it computed for them, with the same sampling (one query in a hundred) and the same shape. The whole surface is measured in the [query-stats record](../scripts/perf-campaign/results/2026-12-06/query-stats.md).
- **`validationLevel: "constraint"`**, applying rules to *all* inserts and updates with a guarantee every document satisfies them (9.0). **Implemented** against the 9.0.8 reference: the level is stored as a level of its own (mongod's own catalog tells an absent level from an explicit `strict`), every write is validated, the validator is frozen while the level is `constraint`, and the refusals carry mongod's own code and words. The upgrade itself is mongod's two-step protocol (`prepareConstraintValidationLevel` first), and KryptonDB speaks it: the flag is accepted and typed, the validator is frozen while it is set, the level it needs is materialised, the upgrade reaches the level and drops the flag, and a collection that does not satisfy the validator is refused with mongod's own 12370902 and its own `$nor` hint.
- **Multi-document transaction limit**, 10000 concurrent, `TooManyOpenTransactions` (9.0).
- **Per-operation memory limit**, 1 GB / 20% of process memory; `ExceededMemoryLimit` / `QueryExceededMemoryLimitNoDiskUseAllowed` (9.0).
- **BSON validation on by default**; `net.wireObjectCheck` / `--objcheck` deprecated (9.0).
- **Geo error codes 510/511**, `GeoKeyExtractionFailed` / `GeoKeyExtractionFailedTimeseries`; `writeErrors[].errInfo` gains `failingPath`, `underlyingCode`, `underlyingReason`, `failingElement` (9.0).
- **`cursor.ns`** returns the user-facing namespace for `find`/`aggregate`/`listIndexes` on time-series collections (9.0).
- **`renameCollection`** now works on time-series collections (9.0). **Implemented**: a time-series collection is renamed like any other and its MEASUREMENTS follow it (they live in `system.buckets.<coll>`). mongod 8.3.9 refused that rename with the view error, and that difference is the feature's own version gate.
- **`$currentOp` gains `versionContext`** (8.2), **`$queryStats` gains delinquent-ticket metrics** (8.2), **explain spill metrics** `spills`/`spilledBytes`/`spilledRecords`/`spilledDataStorageSize` (8.2), **`validate` gains `repairMode`** (8.2), KryptonDB already emits `repairMode` ✓.
- **9.1 (upcoming)**, listed in the docs sidebar but not yet released; nothing actionable.

Also 8.3-only, not in the 9.0 notes because they were 8.3 features: `$scoreFusion` GA, the 8.3 operator batch (`$serializeEJSON`, `$hash`, `$createObjectId`, `$subtype`, `arrayIndexAs`/`$$IDX`, `$convert` base/array/object, expanded `$toString`), KryptonDB has all of these except the `$convert` array/object targets and `$mergeObjects` in `$setWindowFields`.

---

## 10. Previously-listed gaps that are now closed (verified working)

For completeness, these were gaps in the earlier audit and now match mongod:

- Trigonometry family (`$sin`…`$radiansToDegrees`, `$atan2`), matches.
- `$indexOfBytes` / `$indexOfCP` / `$replaceOne`, match.
- `$sampleRate` query predicate, `$tsSecond`, `$tsIncrement`, `$createObjectId`, `$toHashedIndexKey`, `$hash`, `$hexHash`, `$toArray`, `$toObject`, `$toUUID`, `$sigmoid`, present.
- Window-only `$expMovingAvg`, `$minMaxScaler`, `$linearFill`, `$setUnion`, `$rank`, `$denseRank`, `$documentNumber`, `$shift`, `$locf`, `$derivative`, `$integral`, `$covariancePop/Samp`, `$top`/`$bottom`/`$topN`/`$bottomN`, present.
- `$meta: "indexKey"` and `"sortKey"`, present.
- `bulkWrite`, `mapReduce`, `listCommands`, `dataSize`, `dbHash`, `hostInfo`, `top`, `filemd5`, `convertToCapped`, `cloneCollectionAsCapped`, `currentOp`, `killOp`, `planCache*`, `setQuerySettings`/`removeQuerySettings`, `setParameter`, `getDefaultRWConcern`/`setDefaultRWConcern`, `setClusterParameter`/`getClusterParameter`, `setIndexCommitQuorum`, `fsync`/`fsyncUnlock`, `dropConnections`, `logRotate`, `rotateCertificates`, `autoCompact`, `setUserWriteBlockMode`, `setFeatureCompatibilityVersion`, all present.
- `returnKey`, `showRecordId`, `noCursorTimeout`, `allowDiskUse`, `comment`, `hint`, `let`, `oplogReplay`, `singleBatch`, `maxTimeMS` in `find`, all accepted.
- `bulkWrite` `writeErrors`/`ordered` semantics, retryable-write replay, `listCollections` filters, `collMod`, `renameCollection`, `compact`, `validate`, `reIndex`, `dropIndexes`, present.
- `$rankFusion` / `$score` / `$scoreFusion`, `$changeStreamSplitLargeEvent`, `$collStats`/`$indexStats`/`$planCacheStats`/`$listSessions`/`$listLocalSessions`/`$listCatalog`/`$listClusterCatalog`/`$querySettings`/`$queryStats`/`$currentOp`/`$listSampledQueries` stages, present (shapes still differ; see §6).
- Change streams: `showExpandedEvents` DDL events, `fullDocumentBeforeChange`, `resumeAfter`/`startAfter`, `startAtOperationTime`, pre/post images, present.
- `moreToCome`/exhaust cursors, `OP_COMPRESSED` (snappy/zlib/zstd), pipeline updates, `$setWindowFields`, `$fill`/`$densify`, `$redact`, `$jsonSchema`, `$where`/`$function`/`$accumulator` (boa JS), present.
- Decimal128 arithmetic, native BID128 semantics, byte-parity with mongod.

---

## 11. Recommended order of work

1. **§1.1 `$group` fast path**, a wrong document shape on a very common pipeline shape. Smallest fix, largest blast radius.
2. **§1.3 `$percentile`/`$median`**, silently wrong median value; also invalidates an existing test's expectations.
3. **§1.2 2dsphere distance**, wrong result set for `$near`/`$nearSphere` at zero/short range; the S2 formula is already derived and verified bit-for-bit over 144 cases.
4. **§2.1 unreachable `$in` / `$rand`**, two operators that already work but are wired out of the dispatch tables.
5. **§2 missing operators**, `$similarity*`, `$setIsSubset`, `$currentDate` (expression), `$convert`→array/object, `$mergeObjects` in `$setWindowFields`.
6. **§4 find `min`/`max` + `explain` of aggregate/count/distinct**, real query features that currently silently do the wrong thing (`min`/`max` ignored) or are absent.
7. **§5 type divergences**, `int` vs `long` in `$count`/`$bucket`/`$collStats`; fix `counter_zero()` to emit a real Int64.
8. **§7 `$lookup` null/missing semantics, `$trim` 4096-byte limit, time-series `$`-prefix and `_id_` index rules.**
9. **§8 `validationAction: "errorAndLog"`**; **§3 `features`/`dbCheck`/`getDatabaseVersion` are now implemented** (mongod's own code and words; the query-settings commands with them).
10. **§9 9.0-only features**, implement where cheap (`querySettings` command field, per-shape `maxTimeMS`); the `constraint` validation level is **implemented** -- what is left of it is the two-step upgrade protocol (`prepareConstraintValidationLevel` and the document scan mongod runs before the upgrade completes).
