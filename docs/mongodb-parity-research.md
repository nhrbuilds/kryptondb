# KryptonDB ↔ MongoDB parity research (full feature surface)

> **Historical research snapshot (2026-11-12), superseded.** This was an
> exploratory MongoDB 8.x feature inventory and is not an authoritative list of
> current KryptonDB support or launch requirements. Use [README](../README.md) for
> supported product claims and [readiness](readiness.md) for current scope.

*Compiled 2026-11-12. MongoDB side grounded in the official 8.x docs (URLs cited per section, retrieved on that date); KryptonDB side was checked against the source and then-current README. "Probed" marks behavior additionally pinned against live mongod 8.3.9 reference instances during earlier phases. This is archived research material, not a current feature checklist.*

Legend: **EXACT** — matches mongod semantics, backed by tests and/or probes · **PARTIAL** — implemented with a documented deviation · **ABSENT** — not implemented (KryptonDB errors loudly on the command name per its never-a-silent-wrong-answer rule, unless noted) · **EXCLUDED** — out of scope by design (disposable in-memory store).

---

## 1. Database commands

Source: <https://www.mongodb.com/docs/manual/reference/command/>

### Implemented
| Command | Status | Evidence |
|---|---|---|
| find, insert, update, delete, findAndModify, getMore, killCursors, count, distinct, aggregate | EXACT | `router.rs:216-354`, `commands/crud.rs`; conformance + driver e2e suites |
| explain | EXACT (plan shapes) | `crud.rs` handle_explain; `explain_stats.rs` |
| create, drop, dropDatabase, listCollections, listDatabases, listIndexes, createIndexes, dropIndexes, collMod, renameCollection, compact, validate, reIndex | EXACT | `commands/admin.rs`; `admin_commands.rs`, `catalog_semantics.rs` |
| hello / isMaster, buildInfo, ping, connectionStatus, getParameter, clientMetadata, whatsmyuri | EXACT | `protocol/handshake.rs`, `router.rs:207-214`; `wire_handshake.rs` |
| startSession, endSessions, refreshSessions, killSessions, killAllSessions, killAllSessionsByPattern | EXACT | `router.rs:252-331` |
| startTransaction, commitTransaction, abortTransaction (transactions) | EXACT | `router.rs:140-207, 333`; `transaction.rs`, `transactions.rs` (both core+server) |
| serverStatus | STUB — returns `{ok:1, kryptondb:true}` (`router.rs:358`). mongod returns a large telemetry document. Documented shape difference, not a silent wrong answer for CRUD clients. |

### ABSENT (mongod has, KryptonDB errors/rejects the name)
- **CRUD-adjacent**: `bulkWrite` (the 8.0 dedicated command; KryptonDB supports bulk semantics via the insert/update/delete commands — `bulk_writes.rs` — but not the new command name), `mapReduce` (deprecated upstream since 5.0).
- **Diagnostics**: `currentOp`, `killOp`, `listCommands`, `dataSize`, `dbHash`, `hostInfo`, `top`, `profile`, `lockInfo`, `connPoolStats`, `shardConnPoolStats`, `validateDBMetadata`, `getLog`, `getCmdLineOpts`, `serverInfo` (folded into buildInfo reply).
- **Administration**: `setParameter`, `shutdown`, `fsync`/`fsyncUnlock`, `dropConnections`, `filemd5`, `logRotate`, `rotateCertificates`, `setFeatureCompatibilityVersion`, `setIndexCommitQuorum`, `get/setDefaultRWConcern`, `get/setClusterParameter`, `get/setAuditConfig`, `setUserWriteBlockMode`, `setQuerySettings`/`removeQuerySettings`, `autoCompact`, `convertToCapped`, `cloneCollectionAsCapped`.
- **Query plan cache**: `planCacheClear/Filters/ListFilters/SetFilter` (KryptonDB has no plan cache; `explain` covers plan reporting).
- **EXCLUDED by design**: authenticate/logout, all user-management and role-management commands, all replication commands (`replSet*`, `appendOplogNote`, `applyOps`), all sharding commands (~50), Atlas Search index commands, `logApplicationMessage`.

### KryptonDB-only extensions (no mongod counterpart; harmless unless a client enumerates commands)
`forkDatabase`, `listForks`, `pinDatabase`, `unpinDatabase`, `runtimeStatus` (`router.rs:359-371`). Note: KryptonDB does not implement `listCommands`, so clients cannot discover these anyway.

---

## 2. Query (matcher) operators

Source: <https://www.mongodb.com/docs/manual/reference/operator/query/>

**Every documented query operator is implemented.**
- Comparison: `$eq $gt $gte $lt $lte $ne $in $nin` — with mongod's type-bracketing (`document.rs`, `expression_parity.rs`, `mongodb_conformance.rs`).
- Logical: `$and $or $not $nor`.
- Element: `$exists`, `$type` (all aliases incl. `number`, numeric codes — `expression.rs:2019+`).
- Evaluation: `$regex` (PCRE via fancy-regex, `$options i m s x`, invalid pattern = loud error), `$text`, `$expr`, `$mod`, `$jsonSchema`, `$where` (sandboxed boa JS, code 139 on script error).
- Array: `$all` (incl. `$elemMatch` form), `$elemMatch`, `$size`.
- Bitwise: `$bitsAllSet $bitsAnySet $bitsAllClear $bitsAnyClear`.
- Geospatial: `$near`, `$nearSphere`, `$geoWithin` (`$box/$center/$centerSphere/$geometry/$polygon` — `geo.rs:527-602`), `$geoIntersects`. Spherical edge cases (antimeridian, both ring windings, radians caps, boundary inclusivity, ring validation messages) probed against live mongod — `geo_edges.rs`.

---

## 3. Projection operators

Source: <https://www.mongodb.com/docs/manual/reference/mql/projection/>

| Operator | Status |
|---|---|
| `$` (positional), `$elemMatch`, `$slice` (skip/limit form), inclusion/exclusion rules, nested dot paths, aggregation-expression projections | EXACT (`document.rs`, `projection_power_features.rs`) |
| `$meta` | PARTIAL — only `"textScore"` is supported (`document.rs:1863`, `expression.rs:989`). mongod also has `"indexKey"`, `"sortKey"`, `"searchScore"` (Atlas) etc. |

---

## 4. Update operators

Source: <https://www.mongodb.com/docs/manual/reference/operator/update/>

**All implemented**: field (`$inc $mul $rename $set $unset $setOnInsert $min $max $currentDate`), array (`$addToSet $pop $pull $pullAll $push` with `$each/$slice/$sort/$position`), bitwise `$bit`, positional `$` / `$[]` / `$[id]` + arrayFilters, upsert semantics — `document.rs` (operator names), `array_update_semantics.rs`, `pipeline_updates.rs`.
Pipeline updates accept exactly mongod's six stage families (`$addFields/$set`, `$project`, `$unset`, `$replaceRoot/$replaceWith`) — verified in `pipeline_updates.rs`; disallowed stages error loudly.

---

## 5. Aggregation pipeline stages

Source: <https://www.mongodb.com/docs/manual/reference/mql/aggregation-stages/>

### Implemented (EXACT unless noted)
`$match $project $addFields/$set $unset $replaceRoot/$replaceWith $group $count $sort $skip $limit $unwind $lookup (both forms) $unionWith $graphLookup $facet $bucket $bucketAuto $sortByCount $sample $documents $fill $densify $redact $geoNear $out $merge` — `commands/aggregation.rs:232-1032`; gated by `joins_and_stages.rs`, `window_fill_densify.rs`, `group_accumulators.rs`. `$merge` supports all `whenMatched` keywords AND the pipeline form (`aggregation.rs:1700-1729`). `$out`/`$merge` once-only restrictions, `$geoNear` first-stage rule honored. `$changeStream` — see §12.
- KryptonDB extension: `$hint` stage (validated against real indexes then no-op, `aggregation.rs:1026`) — **mongod does not have a `$hint` pipeline stage**; it is KryptonDB-specific. Harmless but a divergence in accepted surface.

### ABSENT
- Metadata/stats stages: `$collStats`, `$indexStats`, `$planCacheStats`, `$currentOp`, `$listSessions`, `$listLocalSessions`, `$listCatalog`, `$listClusterCatalog`, `$listSampledQueries`, `$querySettings`, `$queryStats`.
- `$changeStreamSplitLargeEvent` (>16 MB event splitting).
- 8.x new: `$rankFusion`, `$score`, `$scoreFusion` (documented on the stages page sidebar).
- Atlas-only (out of scope for any non-Atlas deployment): `$search`, `$searchMeta`, `$vectorSearch`, `$listSearchIndexes`; sharded-only `$shardedDataDistribution` (EXCLUDED with sharding).

---

## 6. Aggregation expression operators

Source: <https://www.mongodb.com/docs/manual/reference/operator/aggregation/>

### Implemented — complete categories
- Arithmetic: `$abs $add $ceil $divide $exp $floor $ln $log $log10 $mod $multiply $pow $round $sqrt $subtract $trunc` (`expression.rs:442-580`).
- Array: `$arrayElemAt $arrayToObject $concatArrays $filter $first $firstN $in $indexOfArray $isArray $last $lastN $map $maxN $minN $objectToArray $range $reduce $reverseArray $size $slice $sortArray $topN $zip`.
- Bitwise: `$bitAnd $bitNot $bitOr $bitXor`. Boolean: `$and $not $or`. Comparison: `$cmp $eq $gt $gte $lt $lte $ne`. Conditional: `$cond $ifNull $switch`.
- Data size: `$binarySize $bsonSize`. Date: **all 22** (`$dateAdd $dateDiff $dateFromParts $dateFromString $dateSubtract $dateToParts $dateToString $dateTrunc $dayOfMonth $dayOfWeek $dayOfYear $hour $isoDayOfWeek $isoWeek $isoWeekYear $millisecond $minute $month $second $toDate $week $year`) with full IANA/DST timezone support.
- Literal `$literal`; variables `$let`, `$$ROOT $$CURRENT $$REMOVE $$NOW $$CLUSTER_TIME $$DESCEND $$PRUNE $$KEEP`.
- Object: `$mergeObjects $objectToArray $setField $getField $unsetField`.
- Set: `$allElementsTrue $anyElementTrue $setDifference $setEquals $setIntersection $setIsSubset $setUnion`.
- String: `$concat $ltrim $rtrim $trim $regexFind $regexFindAll $regexMatch $replaceAll $split $strLenBytes $strLenCP $strcasecmp $substr $substrBytes $substrCP $toLower $toString $toUpper`.
- Conversion: `$convert` + `$toBool $toDate $toDecimal $toDouble $toInt $toLong $toObjectId $toString` — Decimal128 arithmetic is real (rust_decimal, `dec128.rs`, `expression.rs:3150`).
- Types: `$isNumber $type`. Misc: `$rand $meta(textScore)`. Custom: `$function $accumulator` (JS, `js.rs`).
- Group accumulators: `$sum $avg $min $max $push $addToSet $first $last $firstN $lastN $minN $maxN $median $percentile $stdDevPop $stdDevSamp $count $mergeObjects $top $bottom $topN $bottomN $accumulator` (`aggregation.rs:2866-4230`, `group_accumulators.rs`).

### ABSENT ( mongod 8.x docs list, KryptonDB does not)
- **Trigonometry (entire category, 15 ops)**: `$sin $cos $tan $asin $acos $atan $atan2 $sinh $cosh $tanh $asinh $acosh $atanh $degreesToRadians $radiansToDegrees`.
- **String**: `$indexOfBytes`, `$indexOfCP`, `$replaceOne`.
- **Misc (8.x)**: `$createObjectId`, `$hash`, `$hexHash`, `$toHashedIndexKey`, `$sigmoid`.
- **Type conversions (8.x)**: `$toArray`, `$toObject`, `$toUUID`.
- **Timestamp**: `$tsIncrement`, `$tsSecond`.
- `$sampleRate` (random-match filter predicate).
- QE (`$encStr*`) and vector (`$similarity*`) categories — EXCLUDED (Atlas/encryption features).
- Unknown operators already error loudly (`expression.rs:154,425,953`), so these are rejects, not silent wrongs.

---

## 7. Window functions (`$setWindowFields`)

Source: <https://www.mongodb.com/docs/manual/reference/mql/window-functions/>

Implemented: `$sum $avg $min $max $count $push $addToSet $first $firstN $last $lastN $minN $maxN $median $percentile $stdDevPop $stdDevSamp $mergeObjects $top $topN $bottom $bottomN` + window-only `$rank $denseRank $documentNumber $shift $locf $derivative $integral` — `aggregation.rs:929, 2726-2969`; `window_fill_densify.rs`.
**ABSENT**: `$expMovingAvg`, `$minMaxScaler` (8.1), `$linearFill` (window form; the `$fill` stage's linear fill exists), `$setUnion` as window accumulator (8.1).

---

## 8. Indexes

Source: <https://www.mongodb.com/docs/manual/indexes/>

| Feature | Status |
|---|---|
| Single, compound, multikey | EXACT (`collection.rs`, `compound_index.rs`) |
| Text | EXACT — weights, default_language, language_override, all 15 mongod stemmers + per-language stop words (`text.rs`, `stop_words_data.rs`, `text_search.rs`, probed stems incl. negatives) |
| Wildcard `$**` / `prefix.$**` | EXACT (`collection.rs` wildcard component parsing, `index_features.rs`) |
| 2d | EXACT flat-plane semantics, coordinate-unit distances (`geo_edges.rs`) |
| 2dsphere | EXACT WGS84, mongod's Earth radius, probed edge behavior (§ known deviations for the one documented deviation) |
| Hashed | EXACT equality (`hashed.rs`, `hashed_index.rs`); mongod's hashed *sharding* use is EXCLUDED |
| Clustered | EXCLUDED (a disk/persistence feature; meaningless in memory) |
| unique / sparse / partialFilterExpression / TTL (`expireAfterSeconds`) / hidden / collation-on-index | EXACT (`admin.rs` spec echo + enforcement, `index_features.rs`, `collation_parity.rs`, E11000 shapes) |
| Index name generation, listIndexes cursor pagination, dropIndexes `*`/name/keyPattern, 26/27/48/67/85/86/197 error codes | EXACT (`admin.rs`, `router.rs:696-717`) |

---

## 9. BSON types

Source: <https://www.mongodb.com/docs/manual/reference/bson-types/>

All 19 types represented with mongod's canonical sort order (`document.rs:361-396`: MinKey < Null < Numbers < String < Object < Array < BinData < ObjectId < Boolean < Date < Timestamp < Regex < MaxKey). Decimal128 arithmetic + conversions (`dec128.rs`), Timestamp ordering (`document.rs:229`), `$type` aliases incl. deprecated `undefined/dbPointer/symbol/javascriptWithScope` (`expression.rs:2019+`). BinData subtypes pass through as opaque bytes (correct for a store; subtype 9 vector validation is Atlas-side).

---

## 10. Wire protocol

Source: <https://www.mongodb.com/docs/manual/mongodb-wire-protocol/>; `kryptondb-protocol/src/`

| Feature | Status |
|---|---|
| OP_MSG incl. sections, `flag_bits`, `checksumPresent` (stripped/validated) | EXACT (`op_msg.rs:80-93`) |
| OP_COMPRESSED: snappy (raw blocks), zlib, zstd; negotiated via hello `compression` | EXACT (`compression.rs`; `wire_compression.rs`) |
| OP_QUERY legacy handshake | EXACT (`op_query.rs`; `wire_handshake.rs`) |
| `moreToCome` / exhaustAllowed (exhaust cursors) | **ABSENT** — no moreToCome flag handling found in `kryptondb-protocol/src` or `connection.rs`. Drivers only use it with explicitly opted-in ops (e.g. tailable awaitData streams); official Rust driver does not use exhaust by default. |
| hello handshake fields (maxWireVersion, topology, topologyVersion, connectionId, localTime, compression…) | EXACT (`handshake.rs`) |

---

## 11. Cursors / find options

`batchSize`, `limit`, `singleBatch`, `skip`, `sort`, `projection`, `hint` (validated), `let`, `collation`, `min`/`max` bounds, `comment`, `maxTimeMS` (shape-validated; coarse — single-node in-memory), `tailable` + `awaitData` + `maxAwaitTimeMS` on capped (`cursors.rs:24-251`, `tailable.rs`), idle-TTL cursor store with `killCursors`, `kill_owned_by` on transaction end. mongod's 10-minute idle cursor timeout exists as the store's cursor TTL.
**ABSENT/ignored**: `returnKey`, `showRecordId`, `noCursorTimeout`, `allowDiskUse` (meaningless in RAM; mongod accepts and uses it as a memory-limit escape — KryptonDB neither accepts-with-effect nor errors; low risk since it only changes spill behavior).

---

## 12. Change streams

EXACT, probed on live 8.3.9 replset (`change_stream.rs`, `watch.rs`; `change_stream_history.rs`, `change_stream_images.rs`, `change_stream_scope.rs`): collection/db/cluster scopes, document resume tokens, `resumeAfter`/`startAfter` pinning semantics, `postBatchResumeToken`, `startAtOperationTime` ring replay, probed 8-stage pipeline whitelist with mongod's exact error codes (20/40324), `fullDocument` default/updateLookup/whenAvailable/required, `fullDocumentBeforeChange`, pre/post images via `changeStreamPreAndPostImages`, `insert/update/replace/delete/drop/dropDatabase/rename/invalidate` events, `updateDescription`, drop-before-invalidate ordering, code 47 for missing required images.
**ABSENT**: `showExpandedEvents` extras (`create`, `createIndexes`, `dropIndexes`, `modify` DDL events), `$changeStreamSplitLargeEvent`.

---

## 13. Sessions, transactions, retryable writes

Sessions (lsid registry + commands), multi-statement transactions with snapshot isolation and private engine branching (`transaction.rs`, `cow_branching.rs`), mongod error taxonomy (`NoSuchTransaction`, `TransactionInProgress`, `WriteConflict`, `UnsupportedInTransaction`), retryable-write dedupe via `(lsid, txnNumber, stmtId)` cache incl. batch `stmtIds` (`session.rs:83-128`, `router.rs:103-128`). Causal-consistency metadata is accepted; causal read semantics on a single node are observably trivial.

---

## 14. Collation

Full mongod collation document (locale, strength 1–5, caseLevel, caseFirst, numericOrdering, alternate, maxVariable, backwards, normalization) parsed and enforced through ICU (`collation.rs:1-272`), applied to matcher comparisons, sorts, `$group` keys, `$lookup`, distinct, and index keys; planner honors collation compatibility; `collation_parity.rs`. Locale coverage = whatever ICU ships (all mongod locales).

---

## 15. Collection types

| Feature | Status |
|---|---|
| Views (pipeline, view-on-view to depth limit 165, codes 166/167) | EXACT (`views.rs`, `commands/views.rs`, `views.rs` tests) |
| Capped collections (size/max, FIFO eviction, tailable, `$natural` order, `convertToCapped` ABSENT) | EXACT core (`collection.rs:1755+`) |
| Time-series (`create {timeseries}`, buckets, granularity, metaField auto-index, `expireAfterSeconds`, direct-writes rejection, `collMod` granularity) | EXACT, probed (`timeseries.rs`, `timeseries_buckets.rs`); mongod's bucket *storage* layout is internal — KryptonDB stores what mongod *presents* |
| GridFS | EXACT server-side story: mongod has zero server commands for GridFS; KryptonDB supports the driver-managed `fs.files/fs.chunks` convention end-to-end with the official Rust driver (`gridfs_driver.rs`), including probed index names and doc shapes |

---

## 16. Schema validation & server-side JS

`$jsonSchema`: every documented validator keyword implemented — `bsonType/type required properties patternProperties additionalProperties items additionalItems minimum maximum exclusiveMinimum exclusiveMaximum multipleOf minLength maxLength pattern minItems maxItems uniqueItems enum allOf anyOf oneOf not dependencies` (`json_schema.rs`, `json_schema.rs` tests); `validationLevel` (off/moderate/strict) + `validationAction` (error/warn) on `create`/`collMod`.
JS: `$where`, `$function`, `$accumulator` via sandboxed boa (no host bindings), code 139 shapes (`js.rs`, `js_where.rs`).

---

## 17. Known deviations from mongod (documented, deliberate)

1. **Point-on-LineString is vertex-only** (`geo.rs` `line_contains_point`). S2 is floating-point-inconsistent between symmetric cases (probed: exact-symmetric meridian midpoint matched; (90,0) on the (90,10)-(90,-10) line did not). KryptonDB chose the stricter deterministic rule and documents it.
2. **Text tokenizer delimiters**: Unicode punctuation/space categories vs mongod's additional `Pattern_Syntax` code points (€, ≤, +…) (`text.rs:48-52`).
3. **Text diacritics**: NFD mark-stripping is equivalent for precomposed chars but not for a lone combining mark (`text.rs:53-56`).
4. **`$meta` values**: only `textScore` (§3).
5. **`serverStatus`** is a stub (§1).
6. **Stale doc comment** in `text.rs:45-56` claims only-English stop words and a 9-stemmer subset — the code actually has all 15 stemmers + full per-language stop word lists (Phase J). Comment should be updated (doc-only fix).

---

## 18. Gap summary — what stands between KryptonDB and 100% mongod query-language parity

**Cheap, high-value closes (pure query language):**
1. Trigonometry operator family (15 ops) — mechanical, `expression.rs`.
2. `$indexOfBytes`, `$indexOfCP`, `$replaceOne` — string ops, same file.
3. `$sampleRate`, `$tsSecond`, `$tsIncrement`, `$createObjectId`, `$toHashedIndexKey`, `$hash`, `$hexHash`, `$toArray`, `$toObject`, `$toUUID`, `$sigmoid` — small, independent.
4. Window-only `$expMovingAvg`, `$minMaxScaler`, `$linearFill`, `$setUnion` — `aggregation.rs` window dispatcher.
5. `$meta: "indexKey"` and `"sortKey"`.
6. `bulkWrite` command (reuses existing bulk machinery), `mapReduce` (deprecated; could 411 it like mongod-on-new-versions or implement over aggregation).
7. `returnKey`, `showRecordId`, `noCursorTimeout`, `allowDiskUse` acceptance in find/aggregate.
8. Change-stream `showExpandedEvents` DDL events.

**Medium:**
9. Stats/metadata stages `$collStats`, `$indexStats`, `$planCacheStats`, `$listSessions`/`$listLocalSessions` (KryptonDB has the data; shapes need transcribing).
10. `currentOp`/`killOp` (KryptonDB has a connection registry to report), `listCommands`, `dataSize`, `dbHash`, `hostInfo`, `top`, `filemd5`, `convertToCapped`/`cloneCollectionAsCapped`.
11. `moreToCome`/exhaust cursor support in the wire layer.

**Big / 8.x-new:**
12. `$changeStreamSplitLargeEvent`, `$rankFusion`/`$score`/`$scoreFusion`.
13. `$queryStats`/`$querySettings` (needs a query-settings store).

**Excluded by design (not gaps for a disposable store):** auth/TLS/SCRAM, replication & oplog, sharding & balancer, persistence/WiredTiger features (compact semantics are honest no-ops), Queryable Encryption (`$encStr*`), Atlas Search/vector (`$search*`, `$vectorSearch`, `$similarity*`, search index commands), clustered collections, audit logging.
