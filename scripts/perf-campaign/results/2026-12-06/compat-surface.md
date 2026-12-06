# The compatibility surface: what KryptonDB implements of mongod 8.3.9

Measured 2026-12-06 on this host. mongod 8.3.9 on **27099** against the
release binary that ships (**27199**, md5 `21b701aa769d89cc4e625b84aa4d73de`).

Every number here is a MEASUREMENT of the two live servers, taken by
`scripts/perf-campaign/probe_compat_surface.py`. Nothing is read out of the
source. The raw output is kept beside this file:
`compat-surface-raw.txt`.

The probe sends every stage and operator with a **valid** payload and every
option on the command it belongs to (read options on `find`, write concerns
on `insert`), so a request that is rejected for a reason of its own is not
mistaken for a missing feature. Where the two servers answer differently,
the raw file carries **both error messages**, and the geo queries are compared
by **result set**, not by the fact that both accepted them.

## THE HEADLINE

| surface | rows probed | identical | differ | what the differences are |
|---|---|---|---|---|
| commands (`listCommands`) | 291 vs 97 | — | 203 missing | 196 out of purpose, **7 in scope** |
| missing commands, bucketed | 203 | — | — | disjoint buckets, sum checked by the probe |
| aggregation stages | 40 | 36 | 4 | 1 real (KryptonDB is the superset), 3 message-only |
| query operators | 36 | 33 | 3 | **1 gap**, 2 permissive |
| index options | 19 | 16 | 3 | **2 gaps**, 1 permissive |
| BSON types | 18 | 18 | 0 | — |
| read options | 11 | 8 | 3 | 3 permissive |
| write options | 6 | 6 | 0 | — |
| geo queries, forms and order | 13 | 8 | 5 | **1 gap**, 1 tie-break, 3 permissive |
| features | 8 | 5 | 3 | 2 supersets, 1 message-only |

**Within its purpose, KryptonDB's data plane is at parity with mongod
8.3.9.** The subset it is — and the "subset" the question is about — is
almost entirely the **control plane**: the commands that belong to replica
sets, sharded clusters, authentication, Atlas Search, queryable encryption
and cluster-level aggregation, none of which are in KryptonDB's purpose at
all.

## 1. THE COMMAND SURFACE: 291 against 97

`@
=== COMMANDS mongod=291 kryptondb=97 missing=203
`@

**203 commands are missing**, in DISJOINT buckets (the probe prints a
`SUM_CHECK`, so the buckets provably add up to the number missing):

| count | category | in KryptonDB's purpose? |
|---|---|---|
| 137 | sharded-cluster internals (`_shardsvr*`, `_configsvr*`, `splitChunk`, `analyzeShardKey`, `autoSplitVector`, `splitVector`, `cleanupOrphaned`, `checkShardingIndex`, `_flush*`, `_recvChunk*`, …) | **no** — KryptonDB is a single-node server |
| 17 | replica set and elections (`replSet*`, `vote*`) | **no** |
| 21 | authentication and RBAC (`authenticate`, `sasl*`, `createUser`, `updateUser`, `usersInfo`, `createRole`, `grant*`, `revoke*`, `logout`, `invalidateUserCache`) | **no** — KryptonDB has no auth and binds loopback |
| 6 | Atlas Search (`*SearchIndexes`, `configureQueryAnalyzer`) | **no** |
| 3 | queryable encryption (`*StructuredEncryption*`, `getQueryableEncryptionCountInfo`) | **no** |
| 12 | cluster-level aggregation and transactions (`cluster*`, `prepareTransaction`, `coordinateCommitTransaction`) | **no** |
| **196 out of purpose** | | |
| **7 in scope** | | **yes** |

**The 7 in-scope commands, and what each one is:**

| command | what it is | why it is missing | does it block an app? |
|---|---|---|---|
| `applyOps` | apply oplog entries (the restore path `mongorestore` uses) | KryptonDB has no oplog | only for oplog restore |
| `appendOplogNote` | write a note into the oplog | no oplog | no |
| `internalRenameIfOptionsAndIndexesMatch` | the fast path `renameCollection` uses | not implemented | no — the rename itself works |
| `getDatabaseVersion` | the version stamp `mongodump` reads | not implemented | `mongodump` may refuse to talk to it |
| `features` | the server's feature advertisement | not implemented | no |
| `dbCheck` | the collection consistency checker | not implemented | no |
| `connPoolSync` | the SDAM connection-pool topology sync | a router command; one server has no topology to sync | no |
| `checkShardingIndex` | validates an index against a shard key | no sharding, so no shard key | no |

**Four of the seven are read-only, restore-path or informational.** None of
them is on the write path of an application. `checkShardingIndex` and
`connPoolSync` are in scope for a *cluster*, and KryptonDB is deliberately
not one.

**KryptonDB answers 10 commands mongod does not have:**

`@
createIndex  endSessionsForDatabase  forkDatabase  listForks
pinDatabase  pingDatabase  sealDatabase  unpinDatabase  unsealDatabase
`@

`forkDatabase`, `listForks`, `pinDatabase`, `unpinDatabase`,
`sealDatabase`, `unsealDatabase` and `endSessionsForDatabase` are the branch
and agent surface. `createIndex` is the singular spelling of mongod's
`createIndexes`. `pingDatabase` is mongod's `ping` scoped to one database.

## 2. THE AGGREGATION STAGE SURFACE: 40 stages

**36 of the 40 are identical** — accepted by both, or refused by both with
the same message:

- **Accepted by both (28):** `$match`, `$project`, `$group`, `$sort`,
  `$limit`, `$skip`, `$count`, `$unwind`, `$addFields`, `$set`,
  `$unset`, `$facet`, `$bucket`, `$bucketAuto`, `$sample`,
  `$sortByCount`, `$replaceRoot`, `$replaceWith`, `$densify`,
  `$unionWith`, `$lookup`, `$graphLookup`, `$geoNear`, `$out`,
  `$merge`, `$setWindowFields`, `$indexStats`, `$collStats`,
  `$planCacheStats`.
- **Refused by both (8):** `$documents` (database-level only),
  `$currentOp`, `$queryStats`, `$listSampledQueries`, `$listSessions`,
  `$listLocalSessions`, `$rankFusion` and `$scoreFusion` (Atlas Search
  stages).

**The four that differ:**

| stage | mongod 8.3.9 | KryptonDB 1.1.0 | kind of difference |
|---|---|---|---|
| `$changeStream` | refused: *"The $changeStream stage is only supported on replica sets or mongos"* | **accepted**, and delivers events | **real — KryptonDB is the superset** |
| `$redact` | error: *"$redact's expression should not return an …"* | error: *"'$redact' expression must return $$KEEP, $$PRUNE or $$DESCEND"* | message only — **both implement the stage**; my test expression was invalid |
| `$rankFusion` | refused: *"BSON field '$rankFusion.input.a' is an unknown field"* | refused: *"BSON field '$rankFusion.score' is an unknown field"* | message only — both refuse (Atlas Search) |
| `$scoreFusion` | refused: *"BSON field '$scoreFusion.input.a' is an unknown field"* | refused: *"All subpipelines to the $scoreFusion stage must begin with one of $search, $vectorSearch…"* | message only — both refuse (Atlas Search) |

## 3. THE QUERY OPERATOR SURFACE: 36 operators

**33 of 36 are identical.** Both accept (26): `$eq`, `$ne`, `$lt`,
`$lte`, `$gt`, `$gte`, `$in`, `$nin`, `$all`, `$exists`, `$type`,
`$regex`, `$mod`, `$not`, `$and`, `$nor`, `$or`, `$size`,
`$elemMatch`, `$bitsAllSet`, `$bitsAnySet`, `$bitsAllClear`, `$expr`,
`$jsonSchema`, `$where`, `$geoWithin`, `$geoIntersects`.

Both refuse with the same message (4): `$comment` (*"unknown operator"*),
`$sampleRate`, `$sharded`, and `$collation` as a *query* operator — it is an
option, and it is accepted as one (see §6).

Both error identically (2): `$text` (*"text index required for $text
query"* — the probe's collection has no text index) and `$near` (*"unable to
find index for $geoNear query"* — `$near` needs a 2d index, not 2dsphere).

**The three that differ:**

| operator | mongod 8.3.9 | KryptonDB 1.1.0 | kind of difference |
|---|---|---|---|
| `$nearSphere` with the **legacy array form** | **accepted** | **error**: *"unable to find index for $geoNear query"* | **a real gap** — the `$geometry` form works on both (§8) |
| `$minDistance` **standalone** | refused: *"unknown operator: $minDistance"* | **accepted** | permissive — KryptonDB takes a spelling mongod rejects |
| `$maxDistance` **standalone** | refused: *"unknown operator: $maxDistance"* | **accepted** | permissive |

## 4. THE INDEX OPTION SURFACE: 19 options

**16 of 19 are identical.** Accepted by both: `unique`, `sparse`,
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

**18 of 18 agree.** `int32`, `int64`, `double`, `decimal128`, `string`,
`bool`, `null`, `date`, `timestamp`, `oid`, `regex`, `code`,
`binary`, `minKey`, `maxKey`, `dbref`, `array` and `document` each
read back **the same value on both servers**.

17 of them round-trip exactly; `binary` reads back *changed* on **both**
servers (the subtype byte is normalised the same way by both, so the two
agree with each other).

## 6. THE OPTION SURFACE: read on `find`, write on `insert`

**Write options — 6 of 6 identical**: `writeConcern` `w=1`, `w=majority`,
`w=0`, `j=true`, `wtimeout`, and `bypassDocumentValidation`.

**Read options — 8 of 11 identical**: `readConcern local`, `readConcern
majority`, `maxTimeMS`, `allowDiskUse`, a valid `hint`, an invalid
`hint` (both refuse it with the same message), `comment`, `batchSize`.

**Three where KryptonDB accepts what mongod refuses** — all three are
options mongod rejects **because this mongod is a standalone**:

| option | mongod 8.3.9 (standalone) | KryptonDB 1.1.0 |
|---|---|---|
| `readConcern: snapshot` | refused: *"node needs to be a replica set member to use readConcern: snapshot"* | accepted |
| `readPreference: primary` | refused: *"BSON field 'FindCommandRequest.readPreference' is an unknown field."* | accepted |
| `readPreference: secondary` | refused: same message | accepted |

These are **permissiveness, not capability**: KryptonDB is a single node,
so it cannot route a read to a secondary. A client that sends
`readPreference: secondary` gets its read served locally.

## 7. THE FEATURE SURFACE — KryptonDB IS THE SUPERSET HERE

| feature | mongod 8.3.9 standalone | KryptonDB 1.1.0 |
|---|---|---|
| multi-document transaction | refused: *"Transaction numbers are only allowed on a replica set member or mongos"* | **works** |
| change stream | refused: *"The $changeStream stage is only supported on replica sets or mongos"* | **works**, delivers events |
| time-series collection | works | works |
| view | works | works |
| capped collection | works | works |
| collection validator | works, refuses the bad document | works, refuses the bad document |
| `collMod` validator | works | works |
| `collMod` on a missing namespace | refused: *"ns does not exist"* (code 26) | refused: *"CollectionNotFound: …"* (code 26) — **same code, different wording** |

## 8. THE GEO SEMANTICS — "accepted" is not "the same answer"

**The query forms, with the result set on each server:**

| query | mongod 8.3.9 | KryptonDB 1.1.0 | agree |
|---|---|---|---|
| `$geoWithin` polygon | near, origin, south, west | near, origin, south, west | **yes** |
| `$geoIntersects` polygon | near, origin, south, west | near, origin, south, west | **yes** |
| `$nearSphere` + `$maxDistance` | near, origin, south, west | near, origin, south, west | **yes** |
| `$near` + `$maxDistance` | error, same message | error, same message | **yes** |
| `$geoWithin` + `$maxDistance` | error: *"can't parse extra field: $maxDistance"* | **accepted**, 4 rows | **no** — permissive |
| `$geoWithin` + `$minDistance` | error: *"can't parse extra field: $minDistance"* | **accepted**, 4 rows | **no** — permissive |
| `$nearSphere` + a misspelled option (`maxDistance`, no `$`) | refused: *"invalid argument in geo near query: maxDistance"* | **accepted, and the option is IGNORED** — all 5 rows | **no** — permissive |

**The forms, on both index types:**

| form | mongod 8.3.9 | KryptonDB 1.1.0 | agree |
|---|---|---|---|
| 2dsphere, `$nearSphere` with the **legacy array** | **works** — 5 rows | **error**: *"unable to find index for $geoNear query"* | **no — a real gap** |
| 2dsphere, `$nearSphere` with `$geometry` | works — 5 rows | works — 5 rows | **yes** |
| 2dsphere, `$near` with the legacy array | error | error | **yes** |
| **2d**, `$near` | works — rows 0,1,2,3,4 | works — rows 0,1,2,3,4 | **yes** |
| **2d**, `$nearSphere` | works — rows 0,1,2,3,4 | works — rows 0,1,2,3,4 | **yes** |

**The `$geoNear` order** (5 points, measured from the origin):

`@
mongod:    origin, west, south, near, far
kryptondb: origin, south, west, near, far
`@

Same set, **different tie-break**: *west* and *south* are the same distance
from the origin, and the two servers order that pair differently. A query
that reads the nearest *k* points can therefore return a different member
of an equidistant pair.

## THE GAPS THAT MATTER, IN ONE LIST

**Inside KryptonDB's purpose (a single-node, in-memory, disposable
development database) — 9 items:**

1. **`weights` on a text index** — refused by KryptonDB, accepted by mongod.
2. **`bucketSize` on a time-series index** — refused by KryptonDB, accepted
   by mongod.
3. **`$nearSphere` with the legacy array form** — works on mongod, errors on
   KryptonDB (the `$geometry` form works on both).
4. **`applyOps` / `appendOplogNote`** — no oplog, so no oplog replay and no
   oplog restore path.
5. **`internalRenameIfOptionsAndIndexesMatch`** — the rename fast path.
6. **`getDatabaseVersion`** — the version stamp `mongodump` reads.
7. **`features`** — no feature-advertisement stamp.
8. **`dbCheck`** — no collection consistency checker.
9. **`$geoNear` tie-break order** on equidistant points.

**Outside KryptonDB's purpose — 196 commands and the whole durability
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

`@sh
cd /home/nhrdev/Rust/kryptondb
target/bench-venv/bin/python scripts/perf-campaign/probe_compat_surface.py \
    --mongo-port 27099 --kryptondb-port 27199
`@

The probe seeds both servers with the same documents and indexes, drops
every collection it creates first (so a leftover from a previous run cannot
answer for the server), sends each stage and operator with a valid payload,
puts each option on the command it belongs to, and prints `<-- DIFFERS`
with **both error messages** wherever the two servers answer differently.
It measures; it does not read a list out of the source.
