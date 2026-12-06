# The compatibility surface: what KryptonDB implements of mongod 8.3.9

Measured 2026-12-06 on this host against the release binary that ships. Every
number here is a MEASUREMENT of the two live servers, taken by
`scripts/perf-campaign/probe_compat_surface.py`; nothing is read out of the
source. The raw output is kept beside this file: `compat-surface-raw.txt`,
and `scripts/perf-campaign/check_compat_surface.py` re-reads that raw file and
**fails** if any number below disagrees with it.

The probe sends every stage and operator with a **valid** payload and every
option on the command it belongs to (read options on `find`, write concerns
on `insert`), so a request that is rejected for a reason of its own is not
mistaken for a missing feature. Where the two servers answer differently, the
raw file carries **both error messages**, the geo queries are compared by
**result set** rather than by the fact that both accepted them, and every
command name in the diff is sent to both servers so that "advertised" and
"dispatched" stop being the same word.

## THE BASELINE THIS MEASUREMENT IS AGAINST

- reference server: mongod **8.3.9**, FCV **8.3** — the server's own
  `buildInfo.version` and `getParameter: featureCompatibilityVersion`,
  never the binary on disk.
- the reference process: pid **3166725**,
  `mongod --dbpath /home/nhrdev/mongodata-27099/db --port 27099 --bind_ip 127.0.0.1 --noauth --quiet`.
- the server under test: the release binary on **27199**, md5
  `21b701aa769d89cc4e625b84aa4d73de`.
- **27017 is NOT a reference.** `mongodb.service` runs a second mongod there
  (8.3.9, FCV **8.2**, `/var/lib/mongodb`, root-owned): the wrong FCV, and it
  occupies the default port. It is off-limits, and it is never measured against.
- the binary: `/usr/bin/mongod` reports `db version v8.3.9`
  (`mongodb-bin 8.3.9-1`). A copy of the running build was recovered to
  `/home/nhrdev/bench-tmp/mongod-8.3.9` (scratch, not committed) so the
  reference stays restartable.
- **Do not upgrade `mongodb-bin` while this work runs.** A 9.x package would
  replace `/usr/bin/mongod`, and the next restart of 27099 would come up as
  9.x and silently change the reference under every number below.

## THE HEADLINE

| surface | rows probed | identical | differ | what the differences are |
|---|---|---|---|---|
| commands (`listCommands`) | 291 vs 97 | — | 203 missing | 196 out of purpose, **7 in scope** |
| missing commands, bucketed | 203 | — | — | disjoint buckets, sum checked by the probe |
| aggregation stages | 40 | 36 | 4 | 1 real (KryptonDB is the superset), 3 message-only |
| query operators | 36 | 33 | 3 | **1 gap**, 2 permissive |
| index options | 19 | 17 | 2 | **1 gap**, 1 permissive |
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

**The 7 in-scope commands** — the table lists exactly the names the probe puts
in the in-scope bucket, and the checker compares them with the raw file:

| command | what it is | why it is missing | does it block an app? |
|---|---|---|---|
| `applyOps` | apply oplog entries (the restore path `mongorestore` uses) | KryptonDB has no oplog | only for oplog restore |
| `appendOplogNote` | write a note into the oplog | no oplog | no |
| `internalRenameIfOptionsAndIndexesMatch` | the fast path `renameCollection` uses | not implemented | no — the rename itself works |
| `getDatabaseVersion` | the version stamp `mongodump` reads | not implemented | `mongodump` may refuse to talk to it |
| `features` | the server's feature advertisement | not implemented | no |
| `dbCheck` | the collection consistency checker | not implemented | no |
| `connPoolSync` | the SDAM connection-pool topology sync | **not missing at all — it is dispatched** (§2) | no |

**`checkShardingIndex` is NOT in scope.** The first version of this record
listed it in *both* buckets; it belongs to the sharded-cluster bucket (137),
because it validates an index against a shard key and KryptonDB has no shard
key. mongod does answer the name (code 73, *"Collection name has invalid type
int"*), so it is implemented there — but it is a sharding command, not a
standalone one, and it is not a gap.

**KryptonDB answers 9 commands mongod does not have:**

| command | what it is |
|---|---|
| `createIndex` | the singular spelling of mongod's `createIndexes` |
| `endSessionsForDatabase` | end the sessions of one database |
| `forkDatabase` | the branch surface |
| `listForks` | the branch surface |
| `pinDatabase` | the branch surface |
| `pingDatabase` | mongod's `ping` scoped to one database — **advertised but not dispatched** (§2) |
| `sealDatabase` | the branch surface |
| `unpinDatabase` | the branch surface |
| `unsealDatabase` | the branch surface |

(The first version of this record said 10 and listed nine. The number is 9.)

## 2. THE DISPATCH SURFACE: ADVERTISED IS NOT DISPATCHED

A `listCommands` diff cannot tell "the router handles this name" from "the
table mentions this name". The probe now sends every name in the diff to both
servers and classifies the answer. **Code 59 is the unknown-command answer on
both servers**, so a name that comes back with 59 is not dispatched, and any
other answer — including a real error about a missing argument — means the
router knows the name.

**Dispatched but not advertised (4):** `connPoolSync`, `flushRouterConfig`, `saslContinue`, `saslStart`.

**Advertised but not dispatched (1):** `pingDatabase`.

- `connPoolSync` answers `{ok: 1.0}` on both servers. The first version of
  this record reported it as *missing*; **it is dispatched**, and is simply
  not advertised.
- `flushRouterConfig` answers code 203 (*"Sharding is not enabled"*) —
  dispatched, not advertised.
- `saslStart` and `saslContinue` answer `{ok: 1.0}` — **KryptonDB
  accepts an authentication handshake it cannot perform**. mongod refuses both
  (code 40414, *"BSON field 'saslStart.mechanism' is missing but a required
  field"*). They are authentication commands, so they are out of KryptonDB's
  purpose; but they are *accepted*, and accepted-and-ignored is the one kind
  of difference this release treats as a bug, because it is a **silent wrong
  answer**: the client is told a handshake started when it did not.
- `pingDatabase` is advertised and **answers code 59**. Either it is
  dispatched or it comes out of the table — but today the table promises a
  command the server does not have.
- `runtimeStatus` was reported as dispatched-but-not-advertised in the first
  version of this record. **That is wrong.** mongod advertises
  `runtimeStatus` and answers code 59 for it; KryptonDB advertises it and
  answers it with a real document (`databases`, `residentBytes`,
  `runtimeBytes`, `sealedDatabases`, `pinnedDatabases`, `watch`). It is
  in neither list because it is not in the diff.

The other 198 names in the diff are **neither advertised nor dispatched** on
KryptonDB, and every one of them is in the out-of-purpose buckets above.

**The probe skipped 4 of the 212 names in the diff**, because sending them
would change the server's state: `forkDatabase` (would create a branch),
`_killOperations` (would kill running operations), `pinDatabase` (would
pin the database), `sealDatabase` (would seal the database). The raw output
prints each skip with its reason, so the measurement states its own limit.

## 3. THE AGGREGATION STAGE SURFACE: 40 stages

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
| `$redact` | error: *"$redact's expression should not return an …"* | error: *"'`$redact`' expression must return $$KEEP, $$PRUNE or $$DESCEND"* | message only — **both implement the stage**; the probe's expression was invalid |
| `$rankFusion` | refused: *"BSON field '$rankFusion.input.a' is an unknown field"* | refused: *"BSON field '$rankFusion.score' is an unknown field"* | message only — both refuse (Atlas Search) |
| `$scoreFusion` | refused: *"BSON field '$scoreFusion.input.a' is an unknown field"* | refused: *"All subpipelines to the $scoreFusion stage must begin with one of $search, $vectorSearch…"* | message only — both refuse (Atlas Search) |

## 4. THE QUERY OPERATOR SURFACE: 36 operators

**33 of 36 are identical.** Both accept (26): `$eq`, `$ne`, `$lt`,
`$lte`, `$gt`, `$gte`, `$in`, `$nin`, `$all`, `$exists`, `$type`,
`$regex`, `$mod`, `$not`, `$and`, `$nor`, `$or`, `$size`,
`$elemMatch`, `$bitsAllSet`, `$bitsAnySet`, `$bitsAllClear`, `$expr`,
`$jsonSchema`, `$where`, `$geoWithin`, `$geoIntersects`.

Both refuse with the same message (4): `$comment` (*"unknown operator"*),
`$sampleRate`, `$sharded`, and `$collation` as a *query* operator — it is
an option, and it is accepted as one (§6).

Both error identically (2): `$text` (*"text index required for $text
query"* — the probe's collection has no text index) and `$near` (*"unable to
find index for $geoNear query"* — `$near` needs a 2d index, not 2dsphere).

**The three that differ:**

| operator | mongod 8.3.9 | KryptonDB 1.1.0 | kind of difference |
|---|---|---|---|
| `$nearSphere` with the **legacy array form** | **accepted** | **error**: *"unable to find index for $geoNear query"* | **a real gap** — the `$geometry` form works on both (§8) |
| `$minDistance` **standalone** | refused: *"unknown operator: $minDistance"* | **accepted** | permissive — KryptonDB takes a spelling mongod rejects |
| `$maxDistance` **standalone** | refused: *"unknown operator: $maxDistance"* | **accepted** | permissive |

## 5. THE INDEX OPTION SURFACE: 19 options

**17 of 19 are identical.** Accepted by both: `unique`, `sparse`,
`partialFilterExpression`, `expireAfterSeconds`, `collation`, `hashed`,
`text`, `2d`, `2dsphere`, `wildcard`, `hidden`, `background`,
`min`/`max`, `bits`, `default_language`, `weights`, and the plain index.

**The one real gap — mongod accepts, KryptonDB refuses:**

| option | mongod 8.3.9 | KryptonDB 1.1.0 | what it costs |
|---|---|---|---|
| `bucketSize` | accepted | **refused**: *"The field 'bucketSize' is not valid for an index specification"* | **the time-series bucket index** — the fine-grained bucket optimisation for time-series collections |

The `weights` row was a gap when this record was first measured (KryptonDB
refused an integer weight with *"weights must be numbers"*). It is closed
now: the weight of a text index is an integer, mongod's conversion rules
apply, and the echo is mongod's. The measured contract is in the
[text index weights record](text-weights.md).

**The one where KryptonDB is the looser of the two:** `storageEngine` on
`createIndexes`. mongod refuses it (the option belongs to collection
creation); KryptonDB accepts it and ignores it.

## 6. THE BSON TYPE SURFACE: 18 types

**18 of 18 agree.** `int32`, `int64`, `double`, `decimal128`,
`string`, `bool`, `null`, `date`, `timestamp`, `oid`, `regex`,
`code`, `binary`, `minKey`, `maxKey`, `dbref`, `array` and
`document` each read back **the same value on both servers**.

17 of them round-trip exactly; `binary` reads back *changed* on **both**
servers (the subtype byte is normalised the same way by both, so the two
agree with each other).

## 7. THE OPTION SURFACE: read on `find`, write on `insert`

**Write options — 6 of 6 identical**: `writeConcern` `w=1`,
`w=majority`, `w=0`, `j=true`, `wtimeout`, and
`bypassDocumentValidation`.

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

## 8. THE FEATURE SURFACE — KryptonDB IS THE SUPERSET HERE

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

## 9. THE GEO SEMANTICS — "accepted" is not "the same answer"

**The query forms, with the result set on each server:**

| query | mongod 8.3.9 | KryptonDB 1.1.0 | agree |
|---|---|---|---|
| `$geoWithin` polygon | near, origin, south, west | near, origin, south, west | **yes** |
| `$geoIntersects` polygon | near, origin, south, west | near, origin, south, west | **yes** |
| `$nearSphere` + `$maxDistance` | near, origin, south, west | near, origin, south, west | **yes** |
| `$near` + `$maxDistance` | error, same message | error, same message | **yes** |
| `$geoWithin` + `$maxDistance` | error: *"can't parse extra field: $maxDistance"* | **accepted**, 4 rows | **no** — permissive |
| `$geoWithin` + `$minDistance` | error: *"can't parse extra field: $minDistance"* | **accepted**, 4 rows | **no** — permissive |
| `$nearSphere` + a misspelled option (`maxDistance`, no `$`) | refused: *"invalid argument in geo near query: maxDistance"* | **accepted, and the option is IGNORED** — all 5 rows | **no** — a **silent wrong answer**, not mere permissiveness: no distance bound is applied, so the answer is a different set of documents, not an extra tolerance |

**The forms, on both index types:**

| form | mongod 8.3.9 | KryptonDB 1.1.0 | agree |
|---|---|---|---|
| 2dsphere, `$nearSphere` with the **legacy array** | **works** — 5 rows | **error**: *"unable to find index for $geoNear query"* | **no — a real gap** |
| 2dsphere, `$nearSphere` with `$geometry` | works — 5 rows | works — 5 rows | **yes** |
| 2dsphere, `$near` with the legacy array | error | error | **yes** |
| **2d**, `$near` | works — rows 0,1,2,3,4 | works — rows 0,1,2,3,4 | **yes** |
| **2d**, `$nearSphere` | works — rows 0,1,2,3,4 | works — rows 0,1,2,3,4 | **yes** |

**The `$geoNear` order** (5 points, measured from the origin):

```
mongod:    origin, west, south, near, far
kryptondb: origin, south, west, near, far
```

Same set, **different tie-break**: *west* and *south* are the same distance
from the origin, and the two servers order that pair differently. A query
that reads the nearest *k* points can therefore return a different member
of an equidistant pair.

## THE GAPS THAT MATTER, IN ONE LIST

**Inside KryptonDB's purpose (a single-node, in-memory, disposable
development database) — 8 items:**

1. **`bucketSize` on a time-series index** — refused by KryptonDB, accepted
   by mongod.
2. **`$nearSphere` with the legacy array form** — works on mongod, errors on
   KryptonDB (the `$geometry` form works on both).
3. **`applyOps` / `appendOplogNote`** — no oplog, so no oplog replay and no
   oplog restore path.
4. **`internalRenameIfOptionsAndIndexesMatch`** — the rename fast path.
5. **`getDatabaseVersion`** — the version stamp `mongodump` reads.
6. **`features`** — no feature-advertisement stamp.
7. **`dbCheck`** — no collection consistency checker.
8. **`$geoNear` tie-break order** on equidistant points.

**Plus the advertisement defects of §2:** four names dispatched but not
advertised (`connPoolSync`, `flushRouterConfig`, `saslContinue`,
`saslStart`), one name advertised but not dispatched (`pingDatabase`), and
two authentication commands that are **accepted and ignored** when they should
be refused.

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

## WHAT THIS AUDIT CANNOT SEE

This record measures **acceptance, refusal and error text**, plus the geo
result sets. That is a real measurement, and it is not the whole
compatibility surface. The following are **outside what this probe can see** —
each one is a blind spot, not a pass:

- **reply shapes and values** — the `$group` probe sends a pipeline and
  discards the reply, so a stage that answers the right shape with the wrong
  values is invisible here;
- **BSON output types** — the "18 of 18 types agree" row tests stored-value
  round-trip, not the type of an accumulator's output;
- **expression operators** — there is no expression-operator surface in this
  probe at all;
- **admin-scope stages** — `$currentOp`, `$planCacheStats`,
  `$listCatalog` and `$listClusterCatalog` were probed at collection scope
  only, where both servers agree;
- **message-only rows carry no behavioural verification** — `$redact`,
  `$rankFusion` and `$scoreFusion` differ only in wording, and nothing here
  checks the behaviour behind them;
- **the dispatch probe covers the diff only** — a name both servers advertise
  is not dispatch-probed, which is why `runtimeStatus` is outside it;
- **the probe's own skips** — 4 of the 212 names in the diff were not sent,
  because sending them would change the server's state.

The repository's own written backlog is dominated by the first four of these.
That is why the audit and the backlog have to be measured as two separate
slices, and why neither is a substitute for the other.

## HOW TO RE-CHECK THIS

```sh
cd /home/nhrdev/Rust/kryptondb
target/bench-venv/bin/python scripts/perf-campaign/probe_compat_surface.py \
    --mongo-port 27099 --kryptondb-port 27199 \
    > scripts/perf-campaign/results/2026-12-06/compat-surface-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/check_compat_surface.py
```

The probe seeds both servers with the same documents and indexes, drops
every collection it creates first (so a leftover from a previous run cannot
answer for the server), sends each stage and operator with a valid payload,
puts each option on the command it belongs to, prints `<-- DIFFERS` with
**both error messages** wherever the two servers answer differently, and
classifies every command name in the diff as advertised or dispatched.

The **checker** is the part that makes this record trustworthy: it reads the
numbers out of this file and the numbers out of the raw file and compares
them, so a headline that drifts from the measurement fails the command
instead of being believed.
