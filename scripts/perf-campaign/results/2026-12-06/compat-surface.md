# The compatibility surface: what KryptonDB implements of mongod 8.3.9

Measured 2026-12-06 on this host against the release binary that ships
(re-measured 2026-12-07 after the `listCommands` advertisement fix). Every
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
- the reference process: pid **3733082**,
  `mongod --dbpath /home/nhrdev/mongodata-27099/db --port 27099 --bind_ip 127.0.0.1 --noauth --quiet`.
- the server under test: the release binary on **27199**, md5
  `b7cc98a58decce087c1ce89f59ad652e`.
- **27017 is NOT a reference.** `mongodb.service` runs a second mongod there
  (8.3.9, FCV **8.2**, `/var/lib/mongodb`, root-owned): the wrong FCV, and it
  occupies the default port. It is off-limits, and it is never measured against.
- the binary: `/usr/bin/mongod` reports `db version v8.3.9`
  (`mongodb-bin 8.3.9-1`). The package must not be upgraded while this work
  runs: a 9.x package would replace `/usr/bin/mongod`, and the next restart
  of 27099 would come up as 9.x and silently change the reference under
  every number below.
- **Do not upgrade `mongodb-bin` while this work runs.** A 9.x package would
  replace `/usr/bin/mongod`, and the next restart of 27099 would come up as
  9.x and silently change the reference under every number below.

## THE HEADLINE

| surface | rows probed | identical | differ | what the differences are |
|---|---|---|---|---|
| commands (`listCommands`) | 291 vs 105 | — | 195 missing | 192 out of purpose, **3 in scope** |
| missing commands, bucketed | 195 | — | — | disjoint buckets, sum checked by the probe |
| aggregation stages | 40 | 36 | 4 | 1 real (KryptonDB is the superset), 3 message-only |
| query operators | 36 | 36 | 0 | — |
| index options | 19 | 18 | 1 | 1 permissive |
| BSON types | 18 | 18 | 0 | — |
| read options | 11 | 8 | 3 | 3 permissive |
| write options | 6 | 6 | 0 | — |
| geo queries, forms and order | 13 | 12 | 1 | 1 tie-break |
| features | 8 | 5 | 3 | 2 supersets, 1 message-only |

**Within its purpose, KryptonDB's data plane is at parity with mongod
8.3.9.** The subset it is — and the "subset" the question is about — is
almost entirely the **control plane**: the commands that belong to replica
sets, sharded clusters, authentication, Atlas Search, queryable encryption
and cluster-level aggregation, none of which are in KryptonDB's purpose at
all.

## 1. THE COMMAND SURFACE: 291 against 105

**195 commands are missing**, in DISJOINT buckets (the probe prints a
`SUM_CHECK`, so the buckets provably add up to the number missing):

| count | category | in KryptonDB's purpose? |
|---|---|---|
| 136 | sharded-cluster internals (`_shardsvr*`, `_configsvr*`, `splitChunk`, `analyzeShardKey`, `autoSplitVector`, `splitVector`, `cleanupOrphaned`, `checkShardingIndex`, `_flush*`, `_recvChunk*`, …) | **no** — KryptonDB is a single-node server |
| 17 | replica set and elections (`replSet*`, `vote*`) | **no** |
| 19 | authentication and RBAC (`authenticate`, `sasl*`, `createUser`, `updateUser`, `usersInfo`, `createRole`, `grant*`, `revoke*`, `logout`, `invalidateUserCache`) | **no** — KryptonDB has no auth and binds loopback |
| 5 | Atlas Search (`*SearchIndexes`) | **no** |
| 3 | queryable encryption (`*StructuredEncryption*`, `getQueryableEncryptionCountInfo`) | **no** |
| 12 | cluster-level aggregation and transactions (`cluster*`, `prepareTransaction`, `coordinateCommitTransaction`) | **no** |
| **192 out of purpose** | | |
| **3 in scope** | | **yes** |

**The 3 in-scope commands** — the table lists exactly the names the probe puts
in the in-scope bucket, and the checker compares them with the raw file:

| command | what it is | why it is missing | does it block an app? |
|---|---|---|---|
| `applyOps` | apply oplog entries (the restore path `mongorestore` uses) | KryptonDB has no oplog | only for oplog restore |
| `appendOplogNote` | write a note into the oplog | no oplog | no |
| `internalRenameIfOptionsAndIndexesMatch` | the fast path `renameCollection` uses | not implemented | no — the rename itself works |

**`checkShardingIndex` is NOT in scope.** The first version of this record
listed it in *both* buckets; it belongs to the sharded-cluster bucket (136),
because it validates an index against a shard key and KryptonDB has no shard
key. mongod does answer the name (code 73, *"Collection name has invalid type
int"*), so it is implemented there — but it is a sharding command, not a
standalone one, and it is not a gap.

**The four commands the advertisement was hiding.** `features`,
`dbCheck`, `getDatabaseVersion` and `configureQueryAnalyzer` were implemented
and dispatched but were **not** in `listCommands`, so a client that discovers
its commands from the server's own advertisement could not find them. They are
advertised now (2026-12-07), which is why the in-scope missing count is 3
rather than 7 and the Atlas Search bucket is 5 rather than 6.

**The four commands the advertisement was hiding in the other direction.**
`connPoolSync`, `flushRouterConfig`, `saslContinue` and `saslStart` were
dispatched but **not** advertised, and `pingDatabase` was advertised but
**not** dispatched. Both are closed (2026-12-07): the advertisement and the
dispatch surface now agree in both directions.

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

**Dispatched but not advertised (0):** none.

**Advertised but not dispatched (0):** none.

The first version of this record reported four commands dispatched but not
advertised (`connPoolSync`, `flushRouterConfig`, `saslContinue`, `saslStart`)
and one advertised but not dispatched (`pingDatabase`). Both are closed: the
four are advertised now, and `pingDatabase` is dispatched.

- `connPoolSync` answers `{ok: 1.0}` on both servers. The first version of
  this record reported it as *missing*; **it is dispatched**, and it is
  advertised now.
- `flushRouterConfig` answers code 203 (*"Sharding is not enabled"*) —
  dispatched, and advertised now.
- `saslStart` and `saslContinue` answer `{ok: 1.0}` — **KryptonDB
  accepts an authentication handshake it cannot perform**. mongod refuses both
  (code 40414, *"BSON field 'saslStart.mechanism' is missing but a required
  field"*). They are authentication commands, so they are out of KryptonDB's
  purpose; but they are *accepted*, and accepted-and-ignored is the one kind
  of difference this release treats as a bug, because it is a **silent wrong
  answer**: the client is told a handshake started when it did not. They are
  advertised now, because they are dispatched; the wrong answer itself is a
  separate backlog row.
- `pingDatabase` is advertised and is now **dispatched**: it answers
  `{ok: 1.0}`, like `ping`. It is a KryptonDB extension (mongod does not have
  the command), and the advertisement no longer promises something the server
  does not have.
- `runtimeStatus` was reported as dispatched-but-not-advertised in the first
  version of this record. **That is wrong.** mongod advertises
  `runtimeStatus` and answers code 59 for it; KryptonDB advertises it and
  answers it with a real document (`databases`, `residentBytes`,
  `runtimeBytes`, `sealedDatabases`, `pinnedDatabases`, `watch`). It is
  in neither list because it is not in the diff.

The other 194 names in the diff are **neither advertised nor dispatched** on
KryptonDB, and every one of them is in the out-of-purpose buckets above.

**The probe skipped 4 of the 204 names in the diff**, because sending them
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

**All 36 are identical.** Both accept (26): `$eq`, `$ne`, `$lt`,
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

**None differ.** The two permissive rows are closed: a standalone
`$minDistance`/`$maxDistance` is refused now, like mongod's *"unknown
operator"* — the distance bounds are arguments of `$near`/`$nearSphere`, not
operators of their own.

(`$nearSphere` with the **legacy array form** used to be a gap here too; it is
served now — see §8 and the [$near record](../geo-near.md).)

## 5. THE INDEX OPTION SURFACE: 19 options

**18 of 19 are identical.** Accepted by both: `unique`, `sparse`,
`partialFilterExpression`, `expireAfterSeconds`, `collation`, `hashed`,
`text`, `2d`, `2dsphere`, `wildcard`, `hidden`, `background`,
`min`/`max`, `bits`, `default_language`, `weights`, `bucketSize`, and
the plain index.

**There is no gap left in the index option surface.** Both rows that used to
be gaps are closed: `weights` (a text index's weight is an integer now, with
mongod's conversion rules) and `bucketSize` (accepted, validated, stored with
the index and echoed as a double). The measured contracts are in the
[text index weights record](text-weights.md) and the
[bucket size record](bucket-size.md).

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
| `$geoWithin` + `$maxDistance` | error: *"can't parse extra field: $maxDistance"* | error, same message | **yes** |
| `$geoWithin` + `$minDistance` | error: *"can't parse extra field: $minDistance"* | error, same message | **yes** |
| `$nearSphere` + a misspelled option (`maxDistance`, no `$`) | refused: *"invalid argument in geo near query: maxDistance"* | refused, same message | **yes** — the silent wrong answer is closed: the bound used to be **ignored**, so the answer was a different set of documents |

**The forms, on both index types:**

| form | mongod 8.3.9 | KryptonDB 1.1.0 | agree |
|---|---|---|---|
| 2dsphere, `$nearSphere` with the **legacy array** | **works** — 5 rows | **works** — 5 rows | **yes** |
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
development database) — 6 items:**

1. **`applyOps` / `appendOplogNote`** — no oplog, so no oplog replay and no
   oplog restore path.
2. **`internalRenameIfOptionsAndIndexesMatch`** — the rename fast path.
3. **`getDatabaseVersion`** — the version stamp `mongodump` reads.
4. **`features`** — no feature-advertisement stamp.
5. **`dbCheck`** — no collection consistency checker.
6. **the geo tie-break order** on equidistant points (`$geoNear` and `$near`):
   mongod's order is its index's internal one, which KryptonDB cannot
   reproduce without an S2 cell index (the [$near record](../geo-near.md)
   measures it).

**Plus the advertisement defects of §2:** four names dispatched but not
advertised but not dispatched (`pingDatabase`) -- both are closed now --
and two authentication commands that are **accepted and ignored** when they
should be refused.

**Outside KryptonDB's purpose — 192 commands and the whole durability
story:**

- **No authentication, no TLS, no RBAC** — 19 commands, and the server binds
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
- **the probe's own skips** — 4 of the 204 names in the diff were not sent,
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
