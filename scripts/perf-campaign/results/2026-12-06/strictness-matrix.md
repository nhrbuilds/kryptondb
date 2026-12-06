# The strictness matrix — mongod 8.3.9 vs KryptonDB 1.1.0

**Phase 1a of the 1.1.0 parity plan.** This record measures, against a live server, which command fields mongod accepts and which it refuses, and how KryptonDB answers the same command. It changes no server behaviour. It exists to produce the table Phase 6 enforces.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27099 |
| Reference (KryptonDB) | release binary, `buildInfo.version 8.3.9`, featureCompatibilityVersion `8.3`, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_strictness_matrix.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/strictness-matrix-raw.txt` (5,203 lines) |
| Machine-readable table | `scripts/perf-campaign/results/2026-12-06/strictness-matrix.json` |
| Recorded | 2026-12-06 |

## What was measured

34 commands × 71 candidate fields = 2,414 command probes against each server, plus 12 aggregation-stage documents, 15 query-operator documents, 20 index specifications, 12 concern shapes, and a driver-field inventory taken from the in-repo `mongodb` 3.10.2 crate.

Each candidate field is sent with a value of a plausible shape, so a refusal is about the **name**, not about a nonsense value. Each refusal is classified:

- `unknown-field` — mongod answered `code 40415`, `BSON field '<IDLTypeName>.<field>' is an unknown field.` This is the IDL closing the field set;
- `known-refused` — mongod refused for another reason (wrong type, unsupported value, wrong database). The field name **is** in the IDL;
- `accepted` — mongod accepted the command.

The IDL type name is read out of mongod's own refusal message — KryptonDB has no such table, and Phase 6's error text must use mongod's spelling.

## The headline numbers

| | count |
|---|---|
| (command, field) pairs where mongod refuses and KryptonDB accepts | **1,203** |
| … of which the refusal is genuinely about **that field** | **1,020** |
| … of which the refusal is about the **base body** (an artifact of how the probe was built, not a strictness difference) | **183** |
| pairs where mongod refuses as an unknown field and KryptonDB accepts | **984** |
| pairs where mongod accepts and KryptonDB refuses | 104 |
| pairs where both refuse, but for different reasons | 709 (356 same-reason + 353 where mongod says *unknown field* and KryptonDB refuses for another reason) |
| pairs where both accept | 398 |

The 183 artifact rows are not noise to be ignored — they are measured and classified, because a reader of the raw file must be able to tell them apart. They fall into four groups:

1. **`runtimeStatus` is not a mongod command** — `code 59`, `such command: 'runtimeStatus'` (70 rows). mongod answers every field of it with `59`, so the field set was never exercised;
2. **`killCursors` / `getMore` need a long, not an int** — `cursors`/`getMore` sent as int32, mongod wants int64 (`code 14`). 79 rows;
3. **`listDatabases` is admin-only** — `code 13`, `may only be run against the admin database` (11 rows);
4. **`shardVersion` needs a populated document** — `code 40414`, `field 'ShardVersion.e' is missing`, one row per command (21 rows), plus two one-off value refusals (`expireAfterSeconds` on a non-clustered collection, an unused `arrayFilters`).

Those rows are **not** strictness differences and Phase 6 must not act on them.

## Where KryptonDB is looser than mongod, per command

`mongod refuses the field` counts the candidates mongod refuses **as unknown**. `mongod does not refuse` counts the candidates mongod does not refuse as unknown — these are the fields the command's IDL accepts. `KryptonDB looser` splits the 1,203 into the field-level part and the base-body artifacts.

| command | IDL type name | mongod refuses the field | mongod does not refuse | KryptonDB looser (field-level) | KryptonDB looser (base-body artifact) |
|---|---|---|---|---|---|
| `aggregate` | `aggregate` | 51 | 20 | 52 | 1 |
| `appendOplogNote` | not measured | 0 | 71 | 0 | 0 |
| `applyOps` | not measured | 0 | 71 | 0 | 0 |
| `buildInfo` | `buildInfo` | 59 | 12 | 61 | 1 |
| `checkShardingIndex` | not measured | 0 | 71 | 0 | 0 |
| `collMod` | `collMod` | 52 | 19 | 54 | 2 |
| `connPoolSync` | not measured | 0 | 71 | 2 | 1 |
| `connectionStatus` | `connectionStatus` | 59 | 12 | 61 | 1 |
| `count` | `count` | 53 | 18 | 55 | 1 |
| `create` | `create` | 47 | 24 | 0 | 0 |
| `createIndexes` | `createIndexes` | 57 | 14 | 59 | 1 |
| `dbCheck` | _(empty)_ | 59 | 12 | 0 | 0 |
| `delete` | `delete` | 56 | 15 | 57 | 1 |
| `distinct` | `distinctCommandRequest` | 55 | 16 | 57 | 1 |
| `drop` | `drop` | 59 | 12 | 60 | 1 |
| `dropIndexes` | `dropIndexes` | 58 | 13 | 0 | 0 |
| `features` | `features` | 59 | 12 | 0 | 0 |
| `find` | `FindCommandRequest` | 39 | 32 | 41 | 1 |
| `findAndModify` | `findAndModify` | 45 | 26 | 46 | 2 |
| `flushRouterConfig` | not measured | 0 | 71 | 0 | 0 |
| `getDatabaseVersion` | `getDatabaseVersion` | 59 | 12 | 0 | 0 |
| `getMore` | `getMore` | 57 | 14 | 58 | 12 |
| `getParameter` | not measured | 0 | 71 | 0 | 0 |
| `hello` | not measured | 0 | 71 | 2 | 1 |
| `insert` | `insert` | 57 | 14 | 58 | 1 |
| `internalRenameIfOptionsAndIndexesMatch` | `internalRenameIfOptionsAndIndexesMatch` | 71 | 0 | 0 | 0 |
| `killCursors` | not measured | 0 | 71 | 2 | 68 |
| `listCollections` | `listCollections` | 56 | 15 | 58 | 1 |
| `listDatabases` | `listDatabases` | 57 | 14 | 58 | 12 |
| `listIndexes` | `listIndexes` | 58 | 13 | 60 | 1 |
| `ping` | `ping` | 59 | 12 | 61 | 1 |
| `runtimeStatus` | not measured | 0 | 71 | 0 | 70 |
| `serverStatus` | not measured | 0 | 71 | 2 | 1 |
| `update` | `update` | 55 | 16 | 56 | 1 |
| **total** | | **1337** | **2414** | **1020** | **183** |

## Stage documents, operator documents, index specifications, concerns

### Aggregation stage documents

An unknown key inside a stage document. mongod closes these too, with the same `40415`, and its message names the **stage**, not an IDL type: `BSON field '$lookup.zzUnknown' is an unknown field.`

| stage | mongod | KryptonDB |
|---|---|---|
| `$match`, `$project`, `$group`, `$sort`, `$addFields`, `$limit` | accepted | accepted |
| `$unwind` | **refused** — `code 28811`, `unrecognized option to $unwind stage: zzUnknown` | accepted |
| `$bucket` | **refused** — `code 40197`, `Unrecognized option to $bucket: zzUnknown.` | accepted |
| `$geoNear` | **refused** — `code 2`, `Unknown argument to $geoNear: zzUnknown` | accepted |
| `$lookup` | **refused** — `code 40415`, `BSON field '$lookup.zzUnknown' is an unknown field.` | accepted |
| `$setWindowFields` | **refused** — `code 40415`, `BSON field '$setWindowFields.zzUnknown' is an unknown field.` | accepted |
| `$merge` | **refused** — `code 40415`, `BSON field '$merge.zzUnknown' is an unknown field.` | accepted |

Six of twelve stages accept an unknown key that mongod refuses. The three `40415` rows are the cheap ones to close — the same closed-set mechanism as Phase 6, applied to the stage name. The three code-2/28811/40197 rows need mongod's exact message.

### Query operator documents

| case | mongod | KryptonDB |
|---|---|---|
| `$eq` unknown key | refused | refused (same) |
| `$gt` wrong type | accepted | accepted |
| `$in` wrong arity | refused | refused (same) |
| `$not` unknown key | refused | refused (same) |
| `$elemMatch` unknown key | accepted | accepted |
| `$text` unknown key | refused `code 2`, `extra fields in $text` | refused `code 27` (text index missing — a different reason) |
| `$near` unknown key | refused `code 34413`, `invalid argument in geo near query: zzUnknown` | refused `code 2`, `unknown operator: zzUnknown` (a different reason) |
| `$near` with sibling `$maxDistance` | refused | refused (same) |
| `$nearSphere` with sibling `$maxDistance` | accepted | accepted |
| `$nearSphere` with **misspelled** `maxDistance` | **refused** — `code 2`, `invalid argument in geo near query: maxDistance` | **accepted** |
| `$geoWithin` with sibling `$maxDistance` | **refused** — `code 2`, `can't parse extra field: $maxDistance: 1` | **accepted** |
| `$geoWithin` unknown key | refused | refused (same) |
| `$geoWithin` `$geometry` unknown key | accepted | accepted |
| standalone `$minDistance` | **refused** — `code 2`, `unknown operator: $minDistance` | **accepted** |
| standalone `$maxDistance` | **refused** — `code 2`, `unknown operator: $maxDistance` | **accepted** |

Four operator rows diverge. The three geo ones are the known plan gaps 4 and 5 — including the **silent wrong answer**: a misspelled `maxDistance` inside `$nearSphere` is accepted by KryptonDB and the distance bound is simply **not applied**, so KryptonDB returns all matching rows where mongod refuses the query. The `$text`/`$near` rows differ only in *which* refusal comes first; both refuse, which is acceptable, but the codes differ.

### Index specifications

| specification | mongod | KryptonDB |
|---|---|---|
| unknown field | refused | refused (same) |
| `weights` with an **int** value | **accepted** | **refused** `code 67`, `weights must be numbers` |
| `weights` with a double value | accepted | accepted |
| `storageEngine` | **refused** `code 2` (wiredTiger config invalid) | **accepted** |
| `bucketSize` | **accepted** | **refused** `code 197` |
| `hidden`, `partialFilterExpression`, `expireAfterSeconds`, `collation`, `sparse`, `unique`, `2dsphere`, `2d`, `text`, `wildcard`, `default_language`, `bits`, `min`/`max`, `background`, `hashed` | accepted | accepted |

The int-weight row was re-measured on its own after the first probe timed out on it (`weights` was measured twice: the first run hit a 15 s socket timeout and reported `unreachable`; a dedicated probe then accepted `weights: {a: 5}` and `listIndexes` echoed `weights: {a: 5}` as an int). This is plan gap 1 — the server parses weights with `bson`'s `as_f64`, which matches only `Bson::Double`, while the repo's own `kryptondb_core::document::as_f64` matches Int32, Int64, Double and Decimal128. The `bucketSize` row is plan gap 2.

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

## What Phase 6 enforces, from this table

1. **A per-command closed field set, per reference version.** For each command, the fields mongod does **not** refuse as unknown are the ones the command accepts; everything mongod refuses as unknown (1,337 measured pairs) must be refused by KryptonDB too. The set is per command — `readPreference` is unknown on `aggregate` but known on `find` — so a single shared allowlist is wrong.
2. **The message must carry mongod's IDL type name** (`FindCommandRequest` for `find`, `distinctCommandRequest` for `distinct`, `WriteConcernOptions` for `writeConcern`). 23 of the 34 commands have a measured IDL type name; `dbCheck` has an **empty** one (mongod writes `BSON field '.afterClusterTime' is an unknown field.`); the other 10 are listed as *not measured* rather than guessed (see the appendix).
3. **Driver-sent fields stay accepted** — the `$readPreference` / `lsid` / `$db` / `$clusterTime` / `comment` / `readConcern` / `writeConcern` / `maxTimeMS` / `apiVersion` set, plus `allowDiskUse` and `allowPartialResults` on `find`, plus the handshake fields `backpressure`, `loadBalanced`, `compression`, `client`, `speculativeAuthenticate`, `saslSupportedMechs`.
4. **The per-reference rule.** This table is measured against 8.3.9. Where the owner moved a surface to MongoDB 9.0 (the eleven 9.0-only items), Phase 6 uses the 9.0 set instead. A 9.0 measurement that contradicts a row closed here is a stop-and-ask, not a silent re-target.

## What this record does not say

- It says nothing about **result values** — only about acceptance, refusal, code, codeName and errmsg. The value- and BSON-type-level divergences live in the Phase 1b backlog re-measurement.
- It says nothing about the **out-of-purpose** 196 commands; the 35 probed here are the commands KryptonDB dispatches or is expected to dispatch.
- It does not measure **9.0**; that is Phase 1c and needs the owner's MongoDB 9.0.x.
- The 71 candidate fields are a **candidate set**, not the whole IDL. A field outside it is untested by this probe; `zzUnknownField` is in the set and mongod refuses it everywhere it has an IDL, which is the control that proves the probe works.

## Appendix — the measured per-command field sets

Each command below lists the 71 candidate fields split by what mongod 8.3.9 did with them. The **refuses** list is the set Phase 6 must refuse in KryptonDB; the **does not refuse** list is the set it must keep accepting. The appendix is generated from `strictness-matrix.json`, which the probe writes in the same run as the raw output.
### `aggregate`

IDL type name mongod uses: `aggregate`

- mongod **refuses as an unknown field** (51): `afterClusterTime`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursors`, `expireAfterSeconds`, `fields`, `filter`, `granularity`, `index`, `indexes`, `key`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (20): `$clusterTime`, `$db`, `$readPreference`, `allowDiskUse`, `apiStrict`, `apiVersion`, `bypassDocumentValidation`, `collation`, `comment`, `cursor`, `explain`, `hint`, `let`, `lsid`, `maxTimeMS`, `pipeline`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `appendOplogNote`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `applyOps`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `buildInfo`

IDL type name mongod uses: `buildInfo`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `checkShardingIndex`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `collMod`

IDL type name mongod uses: `collMod`

- mongod **refuses as an unknown field** (52): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `explain`, `fields`, `filter`, `granularity`, `hint`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `zzUnknownField`
- mongod **does not refuse** (19): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `expireAfterSeconds`, `index`, `lsid`, `maxTimeMS`, `pipeline`, `readConcern`, `shardVersion`, `txnNumber`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`

### `connPoolSync`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `connectionStatus`

IDL type name mongod uses: `connectionStatus`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `count`

IDL type name mongod uses: `count`

- mongod **refuses as an unknown field** (53): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `filter`, `granularity`, `index`, `indexes`, `key`, `let`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (18): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `collation`, `comment`, `fields`, `hint`, `limit`, `lsid`, `maxTimeMS`, `query`, `readConcern`, `shardVersion`, `skip`, `txnNumber`, `writeConcern`

### `create`

IDL type name mongod uses: `create`

- mongod **refuses as an unknown field** (47): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `skip`, `sort`, `tailable`, `timeField`, `transactionOptions`, `update`, `upsert`, `zzUnknownField`
- mongod **does not refuse** (24): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `capped`, `clusteredIndex`, `collation`, `comment`, `expireAfterSeconds`, `lsid`, `max`, `maxTimeMS`, `pipeline`, `readConcern`, `shardVersion`, `size`, `timeseries`, `txnNumber`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`

### `createIndexes`

IDL type name mongod uses: `createIndexes`

- mongod **refuses as an unknown field** (57): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (14): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `commitQuorum`, `indexes`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `dbCheck`

IDL type name mongod uses: **(empty)**

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `delete`

IDL type name mongod uses: `delete`

- mongod **refuses as an unknown field** (56): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (15): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `bypassDocumentValidation`, `comment`, `let`, `lsid`, `maxTimeMS`, `ordered`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `distinct`

IDL type name mongod uses: `distinctCommandRequest`

- mongod **refuses as an unknown field** (55): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `index`, `indexes`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (16): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `collation`, `comment`, `hint`, `key`, `lsid`, `maxTimeMS`, `query`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `drop`

IDL type name mongod uses: `drop`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `dropIndexes`

IDL type name mongod uses: `dropIndexes`

- mongod **refuses as an unknown field** (58): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (13): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `index`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `features`

IDL type name mongod uses: `features`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `find`

IDL type name mongod uses: `FindCommandRequest`

- mongod **refuses as an unknown field** (39): `afterClusterTime`, `arrayFilters`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `granularity`, `index`, `indexes`, `key`, `maxAwaitTimeMS`, `metaField`, `name`, `nameOnly`, `new`, `ordered`, `pipeline`, `query`, `readPreference`, `remove`, `sessionId`, `size`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (32): `$clusterTime`, `$db`, `$readPreference`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `awaitData`, `batchSize`, `collation`, `comment`, `filter`, `hint`, `let`, `limit`, `lsid`, `max`, `maxTimeMS`, `min`, `noCursorTimeout`, `oplogReplay`, `projection`, `readConcern`, `returnKey`, `shardVersion`, `showRecordId`, `singleBatch`, `skip`, `sort`, `tailable`, `txnNumber`, `writeConcern`

### `findAndModify`

IDL type name mongod uses: `findAndModify`

- mongod **refuses as an unknown field** (45): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `awaitData`, `bucketSize`, `capped`, `clusteredIndex`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `filter`, `granularity`, `index`, `indexes`, `key`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `readPreference`, `returnKey`, `sessionId`, `showRecordId`, `size`, `skip`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (26): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `arrayFilters`, `batchSize`, `bypassDocumentValidation`, `collation`, `comment`, `fields`, `hint`, `let`, `lsid`, `maxTimeMS`, `new`, `query`, `readConcern`, `remove`, `shardVersion`, `singleBatch`, `sort`, `txnNumber`, `update`, `upsert`, `writeConcern`

### `flushRouterConfig`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `getDatabaseVersion`

IDL type name mongod uses: `getDatabaseVersion`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `getMore`

IDL type name mongod uses: `getMore`

- mongod **refuses as an unknown field** (57): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (14): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `batchSize`, `collection`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `getParameter`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `hello`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `insert`

IDL type name mongod uses: `insert`

- mongod **refuses as an unknown field** (57): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (14): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `bypassDocumentValidation`, `comment`, `lsid`, `maxTimeMS`, `ordered`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `internalRenameIfOptionsAndIndexesMatch`

IDL type name mongod uses: `internalRenameIfOptionsAndIndexesMatch`

- mongod **refuses as an unknown field** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`
- mongod **does not refuse** (0): _none of the 71 candidates_

### `killCursors`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `listCollections`

IDL type name mongod uses: `listCollections`

- mongod **refuses as an unknown field** (56): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (15): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `cursor`, `filter`, `lsid`, `maxTimeMS`, `nameOnly`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `listDatabases`

IDL type name mongod uses: `listDatabases`

- mongod **refuses as an unknown field** (57): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (14): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `filter`, `lsid`, `maxTimeMS`, `nameOnly`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `listIndexes`

IDL type name mongod uses: `listIndexes`

- mongod **refuses as an unknown field** (58): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (13): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `cursor`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `ping`

IDL type name mongod uses: `ping`

- mongod **refuses as an unknown field** (59): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (12): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `comment`, `lsid`, `maxTimeMS`, `readConcern`, `shardVersion`, `txnNumber`, `writeConcern`

### `runtimeStatus`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `serverStatus`

IDL type name mongod uses: **not measured**

- mongod **refuses as an unknown field** (0): _none of the 71 candidates_
- mongod **does not refuse** (71): `$clusterTime`, `$db`, `$readPreference`, `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `apiStrict`, `apiVersion`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `bypassDocumentValidation`, `capped`, `clusteredIndex`, `collation`, `collection`, `comment`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `let`, `limit`, `lsid`, `max`, `maxAwaitTimeMS`, `maxTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `ordered`, `pipeline`, `projection`, `query`, `readConcern`, `readPreference`, `remove`, `returnKey`, `sessionId`, `shardVersion`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `txnNumber`, `update`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `writeConcern`, `zzUnknownField`

### `update`

IDL type name mongod uses: `update`

- mongod **refuses as an unknown field** (55): `afterClusterTime`, `allowDiskUse`, `allowPartialResults`, `arrayFilters`, `awaitData`, `batchSize`, `bucketSize`, `capped`, `clusteredIndex`, `collation`, `collection`, `commitQuorum`, `cursor`, `cursors`, `expireAfterSeconds`, `explain`, `fields`, `filter`, `granularity`, `hint`, `index`, `indexes`, `key`, `limit`, `max`, `maxAwaitTimeMS`, `metaField`, `min`, `name`, `nameOnly`, `new`, `noCursorTimeout`, `oplogReplay`, `pipeline`, `projection`, `query`, `readPreference`, `remove`, `returnKey`, `sessionId`, `showRecordId`, `singleBatch`, `size`, `skip`, `sort`, `tailable`, `timeField`, `timeseries`, `transactionOptions`, `upsert`, `validationAction`, `validationLevel`, `validator`, `viewOn`, `zzUnknownField`
- mongod **does not refuse** (16): `$clusterTime`, `$db`, `$readPreference`, `apiStrict`, `apiVersion`, `bypassDocumentValidation`, `comment`, `let`, `lsid`, `maxTimeMS`, `ordered`, `readConcern`, `shardVersion`, `txnNumber`, `update`, `writeConcern`


