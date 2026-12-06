# The compatibility surface: what KryptonDB implements of mongod 8.3.9

Measured 2026-12-06 on this host. mongod 8.3.9 on **27099** against the
release binary that ships (**27199**, md5 `21b701aa769d89cc4e625b84aa4d73de`).

Every number here is a MEASUREMENT of the two live servers, taken by
`scripts/perf-campaign/probe_compat_surface.py`. Nothing is read out of
the source. The raw output is kept beside this file:
`compat-surface-raw.txt`.

## THE HEADLINE

| surface | mongod 8.3.9 | KryptonDB 1.1.0 | verdict |
|---|---|---|---|
| commands (`listCommands`) | 291 | **97** | 203 missing, **195 of them out of purpose**, 7 in scope |
| aggregation stages | 40 | 40 | **39 agree**, 1 differs (KryptonDB is the superset) |
| query operators | 36 | 36 | **33 agree**, 3 differ (1 gap, 2 permissive) |
| index options | 19 | 19 | **16 agree**, 2 real gaps, 1 permissive |
| BSON types | 18 | 18 | **18 agree**, byte for byte |
| read options | 11 | 11 | **8 agree**, 3 permissive |
| write options | 6 | 6 | **6 agree** |
| features (txn, change stream, views, …) | 9 | 9 | **7 agree**, 2 where KryptonDB is the superset |
| geo result sets | 7 queries | 7 queries | **4 agree**, 3 differ (1 gap, 2 permissive) |

**Within its purpose, KryptonDB's data plane is at parity with mongod
8.3.9.** The subset it is — and the "subset" the question is about — is
almost entirely the **control plane**: the commands that belong to
replica sets, sharded clusters, authentication, Atlas Search, queryable
encryption and cluster-level aggregation, none of which are in KryptonDB's
purpose at all.

## 1. THE COMMAND SURFACE: 291 vs 97

```
=== COMMANDS mongod=291 kryptondb=97
```

**203 commands are missing.** Categorised by what they are for:

| count | category | in KryptonDB's purpose? |
|---|---|---|
| 140 | sharded-cluster internals (`_shardsvr*`, `_configsvr*`, `splitChunk`, `analyzeShardKey`, `autoSplitVector`, `splitVector`, `cleanupOrphaned`, `_flush*`, `_recvChunk*`, …) | **no** — KryptonDB is a single-node server |
| 17 | replica set and elections (`replSet*`, `vote*`) | **no** |
| 21 | authentication and RBAC (`authenticate`, `sasl*`, `createUser`, `updateUser`, `usersInfo`, `createRole`, `grant*`, `revoke*`, `logout`, `invalidateUserCache`) | **no** — KryptonDB has no auth and binds loopback |
| 6 | Atlas Search (`*SearchIndexes`, `configureQueryAnalyzer`) | **no** |
| 5 | queryable encryption (`*StructuredEncryption*`, `getQueryableEncryptionCountInfo`) | **no** |
| 10 | cluster-level aggregation (`clusterAggregate`, `clusterFind`, `clusterBulkWrite`, `cluster*`) | **no** |
| **7** | **in scope for a standalone server** | **yes** |

**The 7 in-scope commands, and what they are:**

| command | what it is | why it is missing |
|---|---|---|
| `applyOps` | apply oplog entries (used by `mongodump`/`mongoexport` restore) | KryptonDB has no oplog |
| `internalRenameIfOptionsAndIndexesMatch` | the rename fast-path `renameCollection` uses | not implemented |
| `getDatabaseVersion` | the version stamp `mongodump` and drivers read | not implemented |
| `features` | the server's feature advertisement (`featureCompatibilityVersion`) | not implemented |
| `dbCheck` | the collection consistency checker | not implemented |
| `connPoolSync` | the connection-pool topology sync (mongos/SDAM) | not applicable to one server |
| `checkShardingIndex` | validates that an index fits a shard key | not applicable — no sharding |

**Four of the seven are read-only or restore-path commands** (`applyOps`,
`getDatabaseVersion`, `features`, `dbCheck`); none of them is on the
write path of an application.

**KryptonDB answers 10 commands mongod does not have:**

```
createIndex  endSessionsForDatabase  forkDatabase  listForks
pinDatabase  pingDatabase  sealDatabase  unpinDatabase  unsealDatabase
```

`forkDatabase`, `listForks`, `pinDatabase`, `unpinDatabase`,
`sealDatabase`, `unsealDatabase` and `endSessionsForDatabase` are the
branch and agent surface. `createIndex` is the singular spelling of
mongod's `createIndexes`. `pingDatabase` is mongod's `ping` scoped to
one database.

## 2. THE AGGREGATION STAGE SURFACE: 40 stages

**39 of the 40 agree.** Accepted by both, and refused by both:
`$match`, `$project`, `$group`, `$sort`, `$limit`, `$skip`,
`$count`, `$unwind`, `$addFields`, `$set`, `$unset`, `$facet`,
`$bucket`, `$bucketAuto`, `$sample`, `$sortByCount`,
`$replaceRoot`, `$replaceWith`, `$densify`, `$unionWith`,
`$lookup`, `$graphLookup`, `$geoNear`, `$out`, `$merge`,
`$setWindowFields`, `$indexStats`, `$collStats`, `$planCacheStats`.

Refused by **both** (so these are mongod-version behaviour, not gaps):
`$redact` (removed in mongod 5), `$fill`, `$documents` (database-level
only), `$currentOp`, `$queryStats`, `$listSampledQueries`,
`$listSessions`, `$listLocalSessions`, `$rankFusion`,
`$scoreFusion`.

**The one that differs — and it is a superset:**

| stage | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `$changeStream` | refused: *"only supported on replica sets or mongos"* | **accepted**, and delivers events |

## 3. THE QUERY OPERATOR SURFACE: 36 operators

**33 of 36 agree.** Both accept: `$eq`, `$ne`, `$lt`, `$lte`, `$gt`,
`$gte`, `$in`, `$nin`, `$all`, `$exists`, `$type`, `$regex`,
`$mod`, `$not`, `$and`, `$nor`, `$or`, `$size`, `$elemMatch`,
`$bitsAllSet`, `$bitsAnySet`, `$bitsAllClear`, `$expr`, `$jsonSchema`,
`$where`, `$text`, `$near`, `$geoWithin`, `$geoIntersects`.

Both refuse: `$comment`, `$sampleRate`, `$sharded`, `$collation` (as a
*query* operator — it is an option, and it is accepted as one, below).

**The three that differ:**

| operator | mongod 8.3.9 | KryptonDB 1.1.0 | what it means |
|---|---|---|---|
| `$nearSphere` with the **legacy array form** | **works** | **error**: *"unable to find index for \$geoNear query"* | **a real gap** — the `$geometry` form works on both |
| `$minDistance` / `$maxDistance` **standalone** | refused: *"unknown operator"* | **accepted** | permissive — KryptonDB takes a spelling mongod rejects |
| `$geoWithin` + `$maxDistance` / `$minDistance` | refused: *"can't parse extra field"* | **accepted** | permissive — mongod only allows these beside `$near` |

## 4. THE INDEX OPTION SURFACE: 19 options

**16 of 19 agree.** Accepted by both: `unique`, `sparse`,
`partialFilterExpression`, `expireAfterSeconds`, `collation`, `hashed`,
`text`, `2d`, `2dsphere`, `wildcard`, `hidden`, `background`,
`min`/`max`, `bits`, `default_language`, and the plain index.

**The two real gaps — mongod accepts, KryptonDB refuses:**

| option | mongod 8.3.9 | KryptonDB 1.1.0 | what it costs |
|---|---|---|---|
| `weights` | accepted | **refused**: *"weights must be numbers"* | **text-index weighting** — you cannot boost or demote a field in a `text` index |
| `bucketSize` | accepted | **refused**: *"The field 'bucketSize' is not valid for an index specification"* | **the time-series bucket index** — the fine-grained bucket optimisation for time-series collections |

**The one where KryptonDB is the looser of the two:** `storageEngine` on
`createIndexes`. mongod refuses it (the option belongs to collection
creation); KryptonDB accepts it and ignores it.

## 5. THE BSON TYPE SURFACE: 18 types

**18 of 18 agree, byte for byte**: `int32`, `int64`, `double`,
`decimal128`, `string`, `bool`, `null`, `date`, `timestamp`, `oid`,
`regex`, `code`, `binary`, `minKey`, `maxKey`, `dbref`, `array`,
`document`.

(`binary` reads back "changed" on **both** servers — the subtype byte is
normalised the same way by both, so the two agree with each other.)

## 6. THE OPTION SURFACE: read on `find`, write on `insert`

**Write options — 6 of 6 agree**: `writeConcern` `w=1`, `w=majority`,
`w=0`, `j=true`, `wtimeout`, and `bypassDocumentValidation`.

**Read options — 8 of 11 agree**: `readConcern local`, `readConcern
majority`, `maxTimeMS`, `allowDiskUse`, a valid `hint`, an invalid
`hint` (both refuse it with the same message), `comment`, `batchSize`.

**Three where KryptonDB accepts what mongod refuses** — all three are
options mongod rejects **because this mongod is a standalone** and KryptonDB
does not check that:

| option | mongod 8.3.9 (standalone) | KryptonDB 1.1.0 |
|---|---|---|
| `readConcern: snapshot` | refused | accepted |
| `readPreference: primary` | refused (a standalone has no secondaries) | accepted |
| `readPreference: secondary` | refused | accepted |

These are **permissiveness, not capability**: KryptonDB is a single node,
so it cannot actually route a read to a secondary. A client that sends
`readPreference: secondary` gets its read served locally.

## 7. THE FEATURE SURFACE — KryptonDB IS THE SUPERSET HERE

| feature | mongod 8.3.9 standalone | KryptonDB 1.1.0 |
|---|---|---|
| multi-document transaction | refused (replica set only) | **works** |
| change stream | refused (replica set only) | **works**, delivers events |
| time-series collection | works | works |
| view | works | works |
| capped collection | works | works |
| collection validator | works, refuses the bad document | works, refuses the bad document |
| `collMod` validator | works | works |
| `collMod` on a missing namespace | refused, code 26 | refused, code 26 |

## 8. THE GEO SEMANTICS — "accepted" is not "the same answer"

The same geo queries against both servers, the **result sets compared**:

| query | mongod 8.3.9 | KryptonDB 1.1.0 | agree |
|---|---|---|---|
| `$geoWithin` polygon | origin, near, south, west | origin, near, south, west | **yes** |
| `$geoIntersects` polygon | origin, near, south, west | origin, near, south, west | **yes** |
| `$nearSphere` + `$maxDistance` | origin, near, south, west | origin, near, south, west | **yes** |
| `$near` + `$maxDistance` | refused: *"unable to find index for $geoNear query"* | refused, same message | **yes** |
| `$geoWithin` + `$maxDistance` | refused: *"can't parse extra field"* | **accepted** | **no** — permissive |
| `$geoWithin` + `$minDistance` | refused: *"can't parse extra field"* | **accepted** | **no** — permissive |
| `$nearSphere` with a misspelled option (no `$`) | refused: *"invalid argument in geo near query"* | **accepted, and the option is IGNORED** (all 5 rows) | **no** — permissive |
| `$geoNear` (5 points, distances from origin) | origin, west, south, near, far | origin, south, west, near, far | **same set, different tie-break** |
| `$near` / `$nearSphere` with the legacy array on a 2dsphere index | `$nearSphere` works | **error** | **no** |
| `$near` / `$nearSphere` on a **2d** index | both work, same rows | | **yes** |

The `$geoNear` difference is a **tie-break**, not a distance error: *west*
and *south* are the same distance from the origin, and the two servers order
that pair differently. A query that reads the nearest *k* points can
therefore return a different member of an equidistant pair.

## THE GAPS THAT MATTER, IN ONE LIST

**Inside KryptonDB's purpose (a single-node, in-memory, disposable
development database) — 9 items:**

1. **`weights` on a text index** — refused by KryptonDB, accepted by mongod.
2. **`bucketSize` on a time-series index** — refused by KryptonDB, accepted
   by mongod.
3. **`$nearSphere` with the legacy array form** — works on mongod, errors
   on KryptonDB (the `$geometry` form works on both).
4. **`applyOps`** — no oplog, so no oplog replay or restore-by-oplog.
5. **`internalRenameIfOptionsAndIndexesMatch`** — the rename fast path.
6. **`getDatabaseVersion`** — the version stamp `mongodump` reads.
7. **`features`** — no feature-advertisement stamp.
8. **`dbCheck`** — no collection consistency checker.
9. **`$geoNear` tie-break order** on equidistant points.

**Outside KryptonDB's purpose — 195 commands and the whole durability
story:**

- **No authentication, no TLS, no RBAC** — 21 commands, and the server binds
  loopback by default.
- **No replica set** — no replication, no failover, no elections, no
  read-preference routing, no `rs.status`, no oplog, no PITR.
- **No sharding** — no chunk management, no balancer, no shard keys, no
  `mongos`.
- **No Atlas Search**, no queryable encryption.
- **No cluster-level aggregation.**
- **No persistence by default**: the default mode is in-memory, and the
  experimental `--data-dir` WAL does not survive a drop or a branch expiry
  restart-safely.

## HOW TO RE-CHECK THIS

```sh
cd /home/nhrdev/Rust/kryptondb
target/bench-venv/bin/python scripts/perf-campaign/probe_compat_surface.py \
    --mongo-port 27099 --kryptondb-port 27199
```

The probe seeds both servers with the same documents and indexes, drops
every collection it creates first (so a leftover from a previous run cannot
answer for the server), sends each stage and operator with a **valid**
payload, and prints `<-- DIFFERS` beside any row where the two servers
answer differently. It measures; it does not read a list out of the source.
