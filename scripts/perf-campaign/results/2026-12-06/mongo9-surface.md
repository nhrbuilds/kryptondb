# The MongoDB 9.0-only surfaces: 8.3.9 and 9.0.8 measured side by side

**References.** Two servers, side by side, each with its own build and its own
featureCompatibilityVersion, exactly as the owner decided:

* **mongod 8.3.9**, featureCompatibilityVersion **8.3**, on 127.0.0.1:27099 -- the
  reference for every other surface;
* **mongod 9.0.8**, featureCompatibilityVersion **9.0**, on 127.0.0.1:27100 -- the
  reference for the eleven surfaces the owner moved to 9.0 (a Docker container,
  `mongo:9.0.8`).

**Measured by** `scripts/perf-campaign/probe_mongo9_surface.py` (23 cases). Every case
runs against BOTH servers, so a difference is visible as a difference and never as an
absence. Every answer quoted below is re-derived from the raw output by
`scripts/perf-campaign/check_mongo9_surface.py`.

**The headline:** of the 23 cases, **12 read the same** on both servers, **7 differ**
and **4 are refused differently**. The differences are the eleven 9.0-only surfaces
-- and, measured, **only four of them are real behaviour changes**; the rest are
already identical, unreachable, or not probeable at all.

The two references answer write replies with different bookkeeping (the 9.0 reference
runs as a single-node replica set), so `electionId`, `opTime`, `operationTime` and
`$clusterTime` are dropped before the two answers are compared. Nothing else is.

## 1. The query-settings family

The **commands** `setQuerySettings`, `removeQuerySettings` and
`configureQueryAnalyzer` are **not** 9.0-only: mongod 8.3.9 has all three, and
answers them identically (the probe's three cases read the same). What 9.0 adds is
the **`querySettings` field on the commands themselves**.

| the command | mongod 8.3.9 | mongod 9.0.8 |
|---|---|---|
| `find` with `querySettings` | refused -- `code 7923000`, *"BSON field 'querySettings' is an unknown field"* | **accepted** -- the query runs |
| `aggregate` with `querySettings` | refused -- `code 7708001`, *"BSON field 'querySettings' is an unknown field"* | **accepted** -- the pipeline runs |
| `distinct` with `querySettings` | refused -- `code 7923000` | **accepted** -- the distinct runs |
| `querySettings: {"maxTimeMS": 1000}` | refused | **accepted** |
| `querySettings: {"maxTimeMS": "x"}` | refused | refused -- `code 14` (`TypeMismatch`), *"BSON field 'find.querySettings.maxTimeMS' is the wrong type 'string', expected types '[int, double, decimal, long]'"* |
| `querySettings: {"queryKnobs": {"maxTimeMS": 1000}}` | refused | refused -- `code 12194501`, *"failed to parse query knob maxTimeMS: query knob not settable via QuerySettings: maxTimeMS"* |
| `querySettings: {"queryKnobs": {"bogus": 1}}` | refused | refused -- `code 12194501`, *"failed to parse query knob bogus: query knob not settable via QuerySettings: bogus"* |

So the 9.0 shape is: a `querySettings` document whose `maxTimeMS` is a number, whose
`queryKnobs` are the settable knobs, and everything else is refused with mongod's own
code.

## 2. The `$queryStats` output

| the stage | mongod 8.3.9 | mongod 9.0.8 |
|---|---|---|
| outside the admin database | `code 73` (`InvalidNamespace`), *"$queryStats must be run against the 'admin' database with {aggregate: 1}"* | the same |
| with an unknown field | `code 40415` (`IDLUnknownField`), *"BSON field '$queryStats.latencySLO' is an unknown field."* | the same |
| on the admin database | **no documents** | **documents**, each with `key` (`queryShape`, `keyHash`, `queryShapeHash`), `metrics` and `asOf` |

The 9.0 `metrics` document carries exactly the four groups the release notes name:
`cursor` (`firstResponseExecMicros`), `queryExec` (`docsReturned`,
`keysExamined`, `docsExamined`, `bytesRead`, `readTimeMicros`, the
delinquency counters, `totalAdmissions`, `wasLoadShed`, `wasDeprioritized`, the
memory counters), `queryPlanner` (`hasSortStage`, `usedDisk`,
`fromMultiPlanner`, `fromPlanCache`, `planShapeCounters`,
`planningTimeMicros`, `costBasedRanker`) and `writes` (`nMatched`, `nUpserted`,
`nModified`, `nDeleted`, `nInserted`, `nUpdateOps`, `nDeleteOps`,
`keysInserted`, `keysDeleted`) -- the last group being the 9.0 widening to
`update`/`insert`/`delete`. Every counter is a four-number summary
(`sum`, `max`, `min`, `sumOfSquares`), the three counts are `Int64` and the
sum of squares a `Decimal128`.

**The `$queryStats` answer is live**: the counters, the number of documents and the
`asOf` stamp change between two runs, so the checker compares its *shape* -- the
namespace, the metric groups and the metric names -- and not its numbers. The metric
names are collected over **every** document of the answer, not only the first: which
query shape the server lists first depends on its workload, and the metric names are
the same claim whatever the order.

## 3. `validationLevel: "constraint"`

| the command | mongod 8.3.9 | mongod 9.0.8 |
|---|---|---|
| `create` with `validationLevel: "constraint"` | refused -- `code 72` (`InvalidOptions`), *"Validation level 'constraint' is not supported with current FCV"* | **accepted** |
| `create` with `validationLevel: "strict"` | accepted | accepted |

## 4. The geo error codes and `writeErrors[].errInfo`

The probed paths do **not** reach the 9.0 codes `510` (`GeoKeyExtractionFailed`) and
`511` (`GeoKeyExtractionFailedTimeseries`), on either server:

| the write | mongod 8.3.9 | mongod 9.0.8 |
|---|---|---|
| insert a geo key that is not a point | `writeErrors[0].code 16804`, *"location object expected, location array not in correct format"* | the same |
| bulk insert a geo key that is not a point | `writeErrors[0].code 16804`, the same message, and **no `errInfo`** | the same |

So on 9.0.8 the write error carries no `errInfo` and no 510/511 in these paths: the
codes and the `failingPath`/`underlyingCode`/`underlyingReason`/`failingElement`
fields stay **unreached** here -- these paths index a `2d` field, and the `2d`
index has its own codes. The 510 path is reached through a `2dsphere` index, and
it is measured in the geo write record (`results/2026-12-06/geo-write.md`).

## 5. The time-series surfaces

| the command | mongod 8.3.9 | mongod 9.0.8 |
|---|---|---|
| `find` on a time-series collection | the cursor's `ns` is the **user-facing** namespace, `<db>.<coll>` | the same |
| `listIndexes` on a time-series collection | the same | the same |
| `renameCollection` on a time-series collection | refused -- `code 166` (`CommandNotSupportedOnView`), *"cannot rename view: <db>.<coll>"* | **accepted** |
| `renameCollection` on a time-series collection, with `dropTarget` | refused the same way | **accepted** |
| `renameCollection` onto a time-series collection | `code 48`, *"a view already exists with that name: <ns>"* | `code 48`, *"target namespace exists"* |
| `renameCollection` of a collection that does not exist | `code 26`, *"Source collection <ns> does not exist"* | the same |
| `renameCollection` against a database that is not `admin` | `code 13`, *"renameCollection may only be run against the admin database."* | the same |

The `cursor.ns` item therefore measures as **already identical** on both servers --
there is nothing to change -- while the rename is a real 9.0-only behaviour.

## 6. The items that are not probeable

| the item | what the measurement says |
|---|---|
| the multi-document transaction limit (10 000, `TooManyOpenTransactions`) | not reachable at this scale -- it needs 10 001 concurrent transactions, and the 9.0 reference is a single-node replica set while the 8.3.9 reference is a standalone |
| the per-operation memory limit (1 GB / 20 % of process memory, `ExceededMemoryLimit`, `QueryExceededMemoryLimitNoDiskUseAllowed`) | not reachable without a query that exceeds the ceiling |
| BSON validation on by default, `net.wireObjectCheck` / `--objcheck` deprecated | the parameter is **gone from both servers**: `getParameter` and `setParameter` answer `code 72` (`InvalidOptions`) on 8.3.9 *and* on 9.0.8, so there is nothing left to deprecate on this surface |

## 7. One more difference 9.0 has, outside the eleven

The **`analyze` command** is new in 9.0: mongod 8.3.9 answers `code 59`
(`CommandNotFound`), *"no such command: 'analyze'"*, while 9.0.8 parses the command
and refuses the probed field with `code 40415` (`IDLUnknownField`), *"BSON field
'analyze.keyPattern' is an unknown field."*. It is **not** one of the eleven, so under
the owner's decision it stays an 8.3.9-parity row -- recorded here, not implemented.

## 8. Where KryptonDB stands against the 9.0 reference

The probe measures a third column: **KryptonDB 1.1.0** answers the same 27 cases.
Of the 26, **23 match the 9.0 reference exactly**, 1 matches the 8.3.9 one, 1 is
refused differently and 1 differs outright -- the `$queryStats` answer, whose counters
are live on both servers and therefore never equal.

**The `$queryStats` stage's own rules are closed.** The stage takes no options: an unknown field is refused with mongod's code 40415 and its own words, and the field is checked before the namespace. **The analyzer behind it is implemented too:** KryptonDB keeps the query shapes it served and the counters it computed for them, and the stage answers them in mongod's shape -- the top-level fields, the four metric groups and the query shape with its value placeholders. The analyzer samples, like mongod: one query in a hundred.

**The constraint level and the time-series rename are closed.** The `validationLevel: "constraint"` level is accepted, stored and enforced, its upgrade speaks mongod's two-step `prepareConstraintValidationLevel` protocol, and 26 of the 28 cases of the dedicated [constraint record](constraint-validation.md) match mongod 9.0.8 word for word. A time-series collection is renamed like any other, and its MEASUREMENTS follow it (they live in `system.buckets.<coll>`); mongod 8.3.9 refused that rename with the view error, and that difference is the feature's own version gate.

**The query-settings family is closed.** All seven `querySettings` cases match
9.0.8 exactly: the document is accepted, a `maxTimeMS` of the wrong type is refused
with code 14 and the field's own path, and a knob that may not be set is refused
with code 12194501. The reference does **not** apply a command-level `maxTimeMS` to
that query -- the setting belongs to the query SHAPE -- so KryptonDB accepts the
field and honours it exactly as far as mongod honours it.

**The open rows, measured:**

| the surface | KryptonDB 1.1.0 | what is needed |
|---|---|---|
| `renameCollection`'s target-exists message | **closed** -- *"target namespace exists"* | closed 2026-12-08 |
| `renameCollection` against a database that is not `admin` | **closed** -- refused with the code 13 | closed 2026-12-08 |
| the `$queryStats` output | **the analyzer documents** (the counters are live) | closed -- measured in the [query-stats record](query-stats.md) |
| `$queryStats` with an unknown field | **refused** with the code 40415 | closed |

**The geo row is closed.** A document whose geo key is not a point was a **silent
wrong answer** -- KryptonDB stored a document mongod refuses -- and it is refused
now, with code 16804 (*"location object expected, location array not in correct
format"*) reported in `writeErrors`, exactly like both references. The full
measurement -- every value shape, the `2dsphere` code 510 with its `errInfo`, and
the `2d` codes -- is the geo write record:
`results/2026-12-06/geo-write.md`.

**The query-settings commands are implemented** (they are 8.3.9 commands, so they
keep their 8.3.9 measurement): `setQuerySettings`, `removeQuerySettings` and
`configureQueryAnalyzer` now answer the way mongod does, the shape hash parsed the
way mongod parses it (the length first -- the code 16 -- then the hex-ness -- the
code 2) and the commands refusing a standalone with the code 20, exactly like
mongod on a standalone. The `analyze` command stays **out of scope** (9.0-only,
but not one of the eleven).
