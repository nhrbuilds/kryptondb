# The strictness matrix — mongod 8.3.9 vs KryptonDB 1.1.0

**Phase 1a of the 1.1.0 parity plan.** This record measures, against a live server, which command fields mongod accepts and which it refuses, and how KryptonDB answers the same command. It changes no server behaviour. It exists to produce the table Phase 6 enforces.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27099 |
| Reference (KryptonDB) | release binary, `buildInfo.version 8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_strictness_matrix.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/strictness-matrix-raw.txt` (3,650 lines) |
| Machine-readable table | `scripts/perf-campaign/results/2026-12-06/strictness-matrix.json` |
| Recorded | 2026-12-06, re-measured 2026-12-07 |

## What was measured

34 commands × 73 candidate fields = 2,482 command probes against each server, plus 12 aggregation-stage documents, 15 query-operator documents, 20 index specifications, 12 concern shapes, and a driver-field inventory taken from the in-repo `mongodb` 3.10.2 crate.

Each candidate field is sent with a value of a plausible shape, so a refusal is about the **name**, not about a nonsense value. Each refusal is classified:

- `unknown-field` — mongod answered `code 40415`, `BSON field '<IDLTypeName>.<field>' is an unknown field.` This is the IDL closing the field set;
- `known-refused` — mongod refused for another reason (wrong type, unsupported value, wrong database). The field name **is** in the IDL;
- `accepted` — mongod accepted the command.

The IDL type name is read out of mongod's own refusal message — KryptonDB has no such table, and Phase 6's error text must use mongod's spelling.

## The headline numbers

| | count |
|---|---|
| (command, field) pairs where mongod refuses and KryptonDB accepts | **165** |
| … of which the refusal is an **unknown field** (the IDL form) | **2** |
| … of which the refusal is about something **else** | **163** (158 are artifacts of the base body, 5 are real) |
| pairs where mongod refuses as an unknown field and KryptonDB accepts | **2** |
| pairs where mongod accepts and KryptonDB refuses | 90 |
| pairs where **both refuse with the IDL form** (the closed set) | **1,367** |
| pairs where both refuse, but for different reasons | 431 (358 same-reason + 73 where mongod says *unknown field* and KryptonDB refuses for another reason) |
| pairs where both accept | 429 |
| **total pairs** | **2,482** |

The looser pairs are not noise to be ignored — they are measured and classified, because a reader of the raw file must be able to tell them apart. **158 of the 165 are artifacts of the base body**, not strictness differences; the other **7** are real, and they are listed below.

1. **`runtimeStatus` is not a mongod command** — `code 59`, `such command: 'runtimeStatus'` (72 rows). mongod answers every field of it with `59`, so the field set was never exercised;
2. **`txnNumber` must be a long** — `code 14`, the wrong type, one row per command (25 rows);
3. **`shardVersion` needs a populated document** — `code 40414`, `field 'ShardVersion.e' is missing`, one row per command (24 rows);
4. **`writeConcern` is not supported by these commands** — `code 72`, `Command does not support writeConcern` (16 rows);
5. **`listDatabases` is admin-only** — `code 13`, `may only be run against the admin database` (11 rows);
6. **`getMore` refuses anything but a cursor id** — `code 43`, `InvalidCursorOptions` (10 rows).

The **seven real ones** are:

* `querySettings` on `find` and `distinct` (`code 7923000`) and on `aggregate` (`code 7708001`): mongod 8.3.9 refuses the field with a per-command code and the bare name, **no IDL type name**. This is a different refusal shape from the `40415` rows. The field is a real MongoDB 9.0 feature, and KryptonDB implements it against 9.0 (measured in the [9.0 surface record](mongo9-surface.md)), so these three rows differ from **8.3.9** on purpose;
* `commitQuorum` on `createIndexes` (`code 2`): mongod refuses the value `majority` on a standalone; KryptonDB accepts it;
* `arrayFilters` on `findAndModify` (`code 9`): mongod refuses an array filter that the update does not use; KryptonDB accepts it;
* `aggregate.allowPartialResults`: mongod **8.3.9** refuses it as an unknown field, mongod **9.0.8** accepts it. The table follows 9.0, so KryptonDB accepts it;
* `collMod.timeseries`: mongod refuses the NESTED `timeseries.timeField`, not the `timeseries` field itself, so the field is not closed.

The artifact rows are **not** strictness differences, and nothing acts on them. The `querySettings` rows were a different matter — mongod 8.3.9 refuses the field and **KryptonDB accepted it** — and they are now **closed against the 9.0 reference**, where the field is a real feature: KryptonDB accepts the document, refuses a `maxTimeMS` of the wrong type with code 14 and a knob that may not be set with code 12194501, exactly as mongod 9.0.8 does (measured in the [9.0 surface record](mongo9-surface.md)). Those rows therefore differ from **8.3.9** on purpose: this surface is matched to **9.0**, and the other rows keep their 8.3.9 measurement.

## Where KryptonDB is looser than mongod, per command

`mongod refuses the field` counts the candidates mongod refuses **as unknown**. `mongod does not refuse` counts the candidates mongod does not refuse as unknown — these are the fields the command's IDL accepts. `KryptonDB looser` splits the rows mongod refuses and KryptonDB accepts into the IDL form (the unknown field) and the other reasons. The last column is the base-body artifact count: the rows where mongod refused the command for a reason that has nothing to do with the field under test.

| command | IDL type name | mongod refuses the field | mongod does not refuse | KryptonDB looser (IDL form) | KryptonDB looser (another reason) |
|---|---|---|---|---|---|
| `aggregate` | `aggregate` | 52 | 21 | 1 | 3 |
| `appendOplogNote` | not measured | 0 | 73 | 0 | 0 |
| `applyOps` | not measured | 0 | 73 | 0 | 0 |
| `buildInfo` | `buildInfo` | 61 | 12 | 0 | 3 |
| `checkShardingIndex` | not measured | 0 | 73 | 0 | 0 |
| `collMod` | `collMod` | 54 | 19 | 1 | 4 |
| `connPoolSync` | not measured | 0 | 73 | 0 | 3 |
| `connectionStatus` | `connectionStatus` | 61 | 12 | 0 | 3 |
| `count` | `count` | 55 | 18 | 0 | 3 |
| `create` | `create` | 49 | 24 | 0 | 0 |
| `createIndexes` | `createIndexes` | 59 | 14 | 0 | 3 |
| `dbCheck` | _(empty)_ | 61 | 12 | 0 | 3 |
| `delete` | `delete` | 58 | 15 | 0 | 2 |
| `distinct` | `distinctCommandRequest` | 56 | 17 | 0 | 4 |
| `drop` | `drop` | 61 | 12 | 0 | 2 |
| `dropIndexes` | `dropIndexes` | 60 | 13 | 0 | 0 |
| `features` | `features` | 61 | 12 | 0 | 3 |
| `find` | `FindCommandRequest` | 40 | 33 | 0 | 4 |
| `findAndModify` | `findAndModify` | 47 | 26 | 0 | 3 |
| `flushRouterConfig` | not measured | 0 | 73 | 0 | 0 |
| `getDatabaseVersion` | `getDatabaseVersion` | 61 | 12 | 0 | 0 |
| `getMore` | `getMore` | 59 | 14 | 0 | 13 |
| `getParameter` | not measured | 0 | 73 | 0 | 0 |
| `hello` | not measured | 0 | 73 | 0 | 3 |
| `insert` | `insert` | 59 | 14 | 0 | 2 |
| `internalRenameIfOptionsAndIndexesMatch` | `internalRenameIfOptionsAndIndexesMatch` | 73 | 0 | 0 | 0 |
| `killCursors` | `killCursors` | 60 | 13 | 0 | 3 |
| `listCollections` | `listCollections` | 58 | 15 | 0 | 3 |
| `listDatabases` | `listDatabases` | 59 | 14 | 0 | 13 |
| `listIndexes` | `listIndexes` | 60 | 13 | 0 | 3 |
| `ping` | `ping` | 61 | 12 | 0 | 3 |
| `runtimeStatus` | not measured | 0 | 73 | 0 | 72 |
| `serverStatus` | not measured | 0 | 73 | 0 | 3 |
| `update` | `update` | 57 | 16 | 0 | 2 |
| **total** | | **1442** | **1040** | **2** | **163** |

## Stage documents, operator documents, index specifications, concerns

### Aggregation stage documents

An unknown key inside a stage document. mongod closes these too, with the same `40415`, and its message names the **stage**, not an IDL type: `BSON field '$lookup.zzUnknown' is an unknown field.`

| stage | mongod | KryptonDB |
|---|---|---|
| `$match`, `$project`, `$group`, `$sort`, `$addFields`, `$limit` | accepted | accepted |
| `$unwind` | **refused** — `code 28811`, `unrecognized option to $unwind stage: zzUnknown` | accepted |
| `$bucket` | **refused** — `code 40197`, `Unrecognized option to $bucket: zzUnknown.` | accepted |
| `$geoNear` | **refused** — `code 2`, `Unknown argument to $geoNear: zzUnknown` | **refused** — the same code and message |
| `$lookup` | **refused** — `code 40415`, `BSON field '$lookup.zzUnknown' is an unknown field.` | accepted |
| `$setWindowFields` | **refused** — `code 40415`, `BSON field '$setWindowFields.zzUnknown' is an unknown field.` | accepted |
| `$merge` | **refused** — `code 40415`, `BSON field '$merge.zzUnknown' is an unknown field.` | accepted |

Five of twelve stages accept an unknown key that mongod refuses (the `$geoNear` row is closed: the stage refuses an unknown argument with mongod's own code 2 and message). The three `40415` rows are the cheap ones to close — the same closed-set mechanism as Phase 6, applied to the stage name. The three code-2/28811/40197 rows need mongod's exact message.

### Query operator documents

| case | mongod | KryptonDB |
|---|---|---|
| `$eq` unknown key | refused | refused (same) |
| `$gt` wrong type | accepted | accepted |
| `$in` wrong arity | refused | refused (same) |
| `$not` unknown key | refused | refused (same) |
| `$elemMatch` unknown key | accepted | accepted |
| `$text` unknown key | refused `code 2`, `extra fields in $text` | refused `code 27` (text index missing — a different reason) |
| `$near` unknown key | refused `code 34413`, `invalid argument in geo near query: zzUnknown` | **refused (same)** |
| `$near` with sibling `$maxDistance` | refused | refused (same) |
| `$nearSphere` with sibling `$maxDistance` | accepted | accepted |
| `$nearSphere` with **misspelled** `maxDistance` | **refused** — `code 2`, `invalid argument in geo near query: maxDistance` | **refused (same)** |
| `$geoWithin` with sibling `$maxDistance` | **refused** — `code 2`, `can't parse extra field: $maxDistance: 1` | **refused (same)** |
| `$geoWithin` unknown key | **refused** — `code 2`, `can't parse extra field: zzUnknown: 1` | **refused (same)** |
| `$geoWithin` `$geometry` unknown key | accepted | accepted |
| standalone `$minDistance` | **refused** — `code 2`, `unknown operator: $minDistance` | **refused (same)** |
| standalone `$maxDistance` | **refused** — `code 2`, `unknown operator: $maxDistance` | **refused (same)** |

One operator row diverges: the `$text` one, the text-index refusal — both refuse, but for different reasons. The four geo rows that used to diverge are closed: the **sibling** of an unknown key beside `$near` is now refused with mongod's own code 34413 (*"invalid argument in geo near query: zzUnknown"*), a misspelled `maxDistance` inside `$nearSphere` is refused (it used to be **accepted**, and the bound was silently **not applied**, so KryptonDB returned all matching rows where mongod refuses the query), a `$geoWithin` takes no sibling, and a standalone `$minDistance`/`$maxDistance` is refused: a misspelled `maxDistance` inside `$nearSphere` is now refused (it used to be **accepted**, and the bound was silently **not applied**, so KryptonDB returned all matching rows where mongod refuses the query), a `$geoWithin` takes no sibling, and a standalone `$minDistance`/`$maxDistance` is refused.

### Index specifications

| specification | mongod | KryptonDB |
|---|---|---|
| unknown field | refused | refused (same) |
| `weights` with an **int** value | **accepted** | **accepted** |
| `weights` with a double value | accepted | accepted |
| `storageEngine` | **refused** `code 2` (wiredTiger config invalid) | **accepted** |
| `bucketSize` | **accepted** | **accepted** |
| `hidden`, `partialFilterExpression`, `expireAfterSeconds`, `collation`, `sparse`, `unique`, `2dsphere`, `2d`, `text`, `wildcard`, `default_language`, `bits`, `min`/`max`, `background`, `hashed` | accepted | accepted |

The int-weight row was re-measured on its own after the first probe timed out on it (`weights` was measured twice: the first run hit a 15 s socket timeout and reported `unreachable`; a dedicated probe then accepted `weights: {a: 5}` and `listIndexes` echoed `weights: {a: 5}` as an int). It was plan gap 1 — the server parsed weights with `bson`'s `as_f64`, which matches only `Bson::Double`, while the repo's own `kryptondb_core::document::as_f64` matches Int32, Int64, Double and Decimal128. **It is closed now**: a text index's weight is an integer everywhere, mongod's conversion rules apply, and the echo is mongod's. The measured contract is in the [text index weights record](text-weights.md). The `bucketSize` row was plan gap 2 and is **closed now**: it is accepted on any index, validated (a number, or mongod's TypeMismatch), stored with the index and echoed as a double. The measured contract is in the [bucket size record](bucket-size.md).

### Concern shapes

| shape | mongod | KryptonDB |
|---|---|---|
| `readConcern: {level: 'local' / 'majority'}` | accepted | accepted |
| `readConcern: {level: 'snapshot'}` | refused `code 123` (not a replica-set member) | **accepted** (a deliberate superset) |
| `readConcern` unknown level | refused | refused (same) |
| `readConcern` unknown key | **refused** `code 40415`, `BSON field 'readConcern.zzUnknown' is an unknown field.` | **accepted** |
| `writeConcern` `w=1 / majority / 0`, `j`, `wtimeout` | accepted | accepted |
| `writeConcern` unknown key | **refused** `code 40415`, `BSON field 'WriteConcernOptions.zzUnknown' is an unknown field.` | **accepted** |
| `writeConcern` unknown `w` | **refused** `code 2` | **accepted** |

`readConcern: snapshot` is a kept superset (the owner decided so) and is **not** a defect, but it is recorded here because on this host it is also measured against a standalone mongod: mongod's refusal `code 123` is about replica-set membership, not about the shape of the concern. The unknown-key refusal names a **different IDL type** — `WriteConcernOptions`, not `writeConcern` — which Phase 6 must reproduce exactly.

## The driver-field audit

The in-repo `mongodb` 3.10.2 driver's own option structs were read (`src/coll/options.rs`, `src/operation/update.rs`, `src/operation/aggregate.rs`, `src/cmap/establish/handshake.rs`, `src/client/auth.rs`) and every field it can send was probed. The rule Phase 6 must hold: **a field a real client sends may never be banned.**

Two candidate fields in that inventory are **not** valid at the command top level, and mongod refuses them there:

- `aggregate` — `batchSize` (`40415`) and `readPreference` (`40415`). The driver puts `batchSize` inside `cursor` and names the read preference `$readPreference`;
- `update` — `upsert`, `arrayFilters`, `collation`, `hint`, `sort` (`40415` each). The driver puts them inside the `updates` element;
- `delete` — `collation`, `hint` (`40415` each); `findAndModify` — `projection` (`40415`); `listIndexes` — `batchSize` (`40415`).

None of these is a driver break: the driver does not send them at the top level, and mongod refuses them there too. They are listed so Phase 6 does not mistake the top level for the driver's layout.

Two rows initially looked like driver breaks — `dropIndexes` with `writeConcern` and with `comment` — because KryptonDB answered `code 27`, `index not found with name [a_1]`, while mongod accepted. A dedicated probe showed this is an **artifact of the probe, not a divergence**: the first `dropIndexes` call in the pair drops the index, so the second call finds it gone. Run against a fresh collection with the index present, KryptonDB accepts `writeConcern` and `comment` on `dropIndexes`. The raw file keeps the original rows because they are the measurement; this paragraph is the correction.

## The query-settings family, measured

`querySettings` and `queryKnobs` are MongoDB 9.0 features, so mongod 8.3.9 must refuse them — and it does, in **two different shapes**:

| field | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `querySettings` on `find` | `code 7923000`, `BSON field 'querySettings' is an unknown field` | **accepted** |
| `querySettings` on `distinct` | `code 7923000`, same message | **accepted** |
| `querySettings` on `aggregate` | `code 7708001`, same message | **accepted** |
| `queryKnobs` on `find` | `code 40415`, `BSON field 'FindCommandRequest.queryKnobs' is an unknown field.` | **refused** `code 40415`, `BSON field 'find.queryKnobs' is an unknown field.` |
| `queryKnobs` on `distinct` | `code 40415`, `BSON field 'distinctCommandRequest.queryKnobs' is an unknown field.` | **refused** `code 40415`, `BSON field 'distinct.queryKnobs' is an unknown field.` |
| `queryKnobs` on `aggregate` | `code 40415`, `BSON field 'aggregate.queryKnobs' is an unknown field.` | **refused** `code 40415`, `BSON field 'aggregate.queryKnobs' is an unknown field.` |

Two consequences for Phase 6:

1. **`querySettings` is refused without an IDL type name**, with a per-command code and the bare field name. It is the only refusal in this table that is not the `40415` IDL form, so the validator needs a second message shape for it;
2. **`querySettings` is still accepted and ignored** by KryptonDB, which is a silent wrong answer rather than a refusal -- but the field is a real MongoDB 9.0 feature and KryptonDB implements it against 9.0 (see the [9.0 surface record](mongo9-surface.md)), so this row differs from **8.3.9** on purpose. `queryKnobs` is now refused with the IDL form, the same way mongod refuses it.
## What Phase 6 enforces, from this table

1. **A per-command closed field set, per reference version.** For each command, the fields mongod does **not** refuse as unknown are the ones the command accepts; everything mongod refuses as unknown (1,442 measured pairs) must be refused by KryptonDB too. The set is per command — `readPreference` is unknown on `aggregate` but known on `find` — so a single shared allowlist is wrong.
2. **The message must carry mongod's IDL type name** (`FindCommandRequest` for `find`, `distinctCommandRequest` for `distinct`, `WriteConcernOptions` for `writeConcern`). 24 of the 34 commands have a measured IDL type name; `dbCheck` has an **empty** one (mongod writes `BSON field '.afterClusterTime' is an unknown field.`); the other 9 are listed as *not measured* rather than guessed (see the appendix). `querySettings` is the one refusal mongod makes **without** an IDL type name, with a per-command code instead.
3. **Driver-sent fields stay accepted** — the `$readPreference` / `lsid` / `$db` / `$clusterTime` / `comment` / `readConcern` / `writeConcern` / `maxTimeMS` / `apiVersion` set, plus `allowDiskUse` and `allowPartialResults` on `find`, plus the handshake fields `backpressure`, `loadBalanced`, `compression`, `client`, `speculativeAuthenticate`, `saslSupportedMechs`.
4. **The per-reference rule.** This table is measured against 8.3.9. Where the owner moved a surface to MongoDB 9.0 (the eleven 9.0-only items), Phase 6 uses the 9.0 set instead. A 9.0 measurement that contradicts a row closed here is a stop-and-ask, not a silent re-target.

## What this record does not say

- It says nothing about **result values** — only about acceptance, refusal, code, codeName and errmsg. The value- and BSON-type-level divergences live in the Phase 1b backlog re-measurement.
- It says nothing about the **out-of-purpose** 195 commands; the 35 probed here are the commands KryptonDB dispatches or is expected to dispatch.
- It does not measure **9.0**; the 9.0-only surfaces are measured in the [9.0 surface record](mongo9-surface.md), against mongod 9.0.8 in the Docker container.
- The 73 candidate fields are a **candidate set**, not the whole IDL. A field outside it is untested by this probe; `zzUnknownField` is in the set and mongod refuses it everywhere it has an IDL, which is the control that proves the probe works. `querySettings` and `queryKnobs` are in the set because both are 9.0-only features that mongod 8.3.9 must refuse.

## Appendix — the measured per-command field sets

Each command below lists the 73 candidate fields split by what mongod 8.3.9 did with them. The **refuses** list is the set Phase 6 must refuse in KryptonDB; the **does not refuse** list is the set it must keep accepting. The appendix is generated from `strictness-matrix.json`, which the probe writes in the same run as the raw output.
### `aggregate`

IDL type name mongod uses: `aggregate`

- mongod **refuses as an unknown field** (52): `afterClusterTime`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursors`, `expireAfterSeconds`, `fields`, `filter`, `granularity`, `index`, `indexes`, `key`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `projection`, `query`, `queryKnobs`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (21): `$clusterTime`, `$db`, `$readPreference`, `allowDiskUse`, `apiStrict`, `apiVersion`, `bypassDocumentValidation`, `collation`, `comment`, `cursor`, `explain`, `hint`, `let`, `lsid`, `maxTimeMS`, `pipeline`, `querySettings`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `appendOplogNote`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `applyOps`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `buildInfo`

IDL type name mongod uses: `buildInfo`

- mongod **refuses as an unknown field** (61): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `checkShardingIndex`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `collMod`

IDL type name mongod uses: `collMod`

- mongod **refuses as an unknown field** (54): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `explain`, `fields`, `filter`, `granularity`, `hint`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `zzUnknownField`
- mongod **does not refuse** (19): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `expireAfterSeconds`, `index`, `lsid`, `maxTimeMS`, `pipeline`, `readConcern`, `shardVersion`, `txnNumber`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`

### `connPoolSync`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `connectionStatus`

IDL type name mongod uses: `connectionStatus`

- mongod **refuses as an unknown field** (61): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `count`

IDL type name mongod uses: `count`

- mongod **refuses as an unknown field** (55): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `filter`, `granularity`, `index`, `indexes`, `key`, `let`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (18): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `collation`, `comment`, `fields`, `hint`, `limit`, `lsid`, `maxTimeMS`, `query`, `readConcern`, `shardVersion`, `skip`, `txnNumber`, `writeConcern`

### `create`

IDL type name mongod uses: `create`

- mongod **refuses as an unknown field** (49): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `skip`, `sort`, `tailable`, `timeField`, `transactionOptions`, `update`, `upsert`, `zzUnknownField`
- mongod **does not refuse** (24): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `capped`, `clusteredIndex`, `collation`, `comment`, `expireAfterSeconds`, `lsid`, `max`, `maxTimeMS`, `pipeline`, `readConcern`, `shardVersion`, `size`, `timeseries`, `txnNumber`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`

### `createIndexes`

IDL type name mongod uses: `createIndexes`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (14): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `commitQuorum`, `indexes`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `dbCheck`

IDL type name mongod uses: **(empty)**

- mongod **refuses as an unknown field** (61): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `delete`

IDL type name mongod uses: `delete`

- mongod **refuses as an unknown field** (58): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (15): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `bypassDocumentValidation`, `comment`, `let`, `lsid`, `maxTimeMS`, `ordered`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `distinct`

IDL type name mongod uses: `distinctCommandRequest`

- mongod **refuses as an unknown field** (56): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `index`, `indexes`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `queryKnobs`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (17): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `collation`, `comment`, `hint`, `key`, `lsid`, `maxTimeMS`, `query`, `querySettings`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `drop`

IDL type name mongod uses: `drop`

- mongod **refuses as an unknown field** (61): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `dropIndexes`

IDL type name mongod uses: `dropIndexes`

- mongod **refuses as an unknown field** (60): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (13): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `index`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `features`

IDL type name mongod uses: `features`

- mongod **refuses as an unknown field** (61): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `find`

IDL type name mongod uses: `FindCommandRequest`

- mongod **refuses as an unknown field** (40): `afterClusterTime`, `arrayFilters`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `granularity`, `index`, `indexes`, `key`, `maxAwaitTimeMS`, `metaField`, `name`, `nameOnly`, `new`, `ordered`, `pipeline`, `query`, `queryKnobs`, `readPreference`, `remove`, `sessionId`, `size`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (33): `$clusterTime`, `$db`, `$readPreference`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `awaitData`, `batchSize`, `collation`, `comment`, `filter`, `hint`, `let`, `limit`, `lsid`, `max`, `maxTimeMS`, `min`, `noCursorTimeout`, `oplogReplay`, `projection`, `querySettings`, `readConcern`, `returnKey`, `shardVersion`, `showRecordId`, `singleBatch`, `skip`, `sort`, `tailable`, `txnNumber`, `writeConcern`

### `findAndModify`

IDL type name mongod uses: `findAndModify`

- mongod **refuses as an unknown field** (47): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `awaitData`, `bucketSize`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `filter`, `granularity`, `index`, `indexes`, `key`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `queryKnobs`, `querySettings`, `readPreference`, `returnKey`, `sessionId`, `showRecordId`, `size`, `skip`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (26): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `arrayFilters`, `batchSize`, `bypassDocumentValidation`, `collation`, `comment`, `fields`, `hint`, `let`, `lsid`, `maxTimeMS`, `new`, `query`, `readConcern`, `remove`, `shardVersion`, `singleBatch`, `sort`, `txnNumber`, `update`, `upsert`, `writeConcern`

### `flushRouterConfig`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `getDatabaseVersion`

IDL type name mongod uses: `getDatabaseVersion`

- mongod **refuses as an unknown field** (61): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `getMore`

IDL type name mongod uses: `getMore`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (14): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `batchSize`, `collection`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `getParameter`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `hello`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `insert`

IDL type name mongod uses: `insert`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (14): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `bypassDocumentValidation`, `comment`, `lsid`, `maxTimeMS`, `ordered`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `internalRenameIfOptionsAndIndexesMatch`

IDL type name mongod uses: `internalRenameIfOptionsAndIndexesMatch`

- mongod **refuses as an unknown field** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`
- mongod **does not refuse** (0): _none of the 73 candidates_

### `killCursors`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `listCollections`

IDL type name mongod uses: `listCollections`

- mongod **refuses as an unknown field** (58): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (15): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `cursor`, `filter`, `lsid`, `maxTimeMS`, `nameOnly`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `listDatabases`

IDL type name mongod uses: `listDatabases`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (14): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `filter`, `lsid`, `maxTimeMS`, `nameOnly`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `listIndexes`

IDL type name mongod uses: `listIndexes`

- mongod **refuses as an unknown field** (60): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (13): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `cursor`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `ping`

IDL type name mongod uses: `ping`

- mongod **refuses as an unknown field** (61): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `runtimeStatus`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `serverStatus`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 73 candidates_
- mongod **does not refuse** (73): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `update`

IDL type name mongod uses: `update`

- mongod **refuses as an unknown field** (57): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `pipeline`, `projection`, `query`, `queryKnobs`, `querySettings`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (16): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `bypassDocumentValidation`, `comment`, `let`, `lsid`, `maxTimeMS`, `ordered`, `readConcern`, `shardVersion`, `txnNumber`, `update`, `writeConcern`


