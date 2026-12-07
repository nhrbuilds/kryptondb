# The `$queryStats` surface

What MongoDB 9.0 answers for `$queryStats`, and where KryptonDB stands. Measured
against mongod 9.0.8 (`127.0.0.1:27100`, the MongoDB 9.0 reference in Docker) and
kryptondb (`127.0.0.1:27199`).

6 cases, the script `scripts/perf-campaign/probe_query_stats.py`, the raw output
`query-stats-raw.txt`, the checker `scripts/perf-campaign/check_query_stats.py`.

## The stage's own rules

| the command | mongod 9.0.8 | KryptonDB |
|---|---|---|
| the stage with no options | answers, one document per query shape | answers, **no documents** (KryptonDB has no query analyzer) |
| the stage with an unknown field | the code 40415 (IDLUnknownField), *BSON field '$queryStats.latencySLO' is an unknown field.* | **the same** |
| the stage with an unknown field on a user database | the code 40415 -- the field is checked **before** the namespace | **the same** |
| the stage on a user database | the code 73 (InvalidNamespace) | the same |
| the stage on a collection | the code 73 | the same |

**The stage takes no options.** Every field of the stage's own document is
refused with the code 40415 and the field's own path, and that check comes
**before** the namespace rule: a stage with an unknown field is refused with 40415
even on the wrong database.

## The document mongod answers

One document per query shape, with these top-level fields:

| field | what it is |
|---|---|
| `key` | the query shape and the client's own description |
| `keyHash` | the shape's hash (base64) |
| `queryShapeHash` | the shape's hash (hex) |
| `metrics` | the counters |
| `asOf` | the moment the answer was taken |

The `metrics` document carries four groups and the counters beside them:

- **`cursor`**: `firstResponseExecMicros`.
- **`queryExec`**: `docsReturned`, `keysExamined`, `docsExamined`, `bytesRead`, `readTimeMicros`, `delinquentAcquisitions`, `totalAcquisitionDelinquencyMillis`, `maxAcquisitionDelinquencyMillis`, `totalTimeQueuedMicros`, `totalAdmissions`, `wasLoadShed`, `wasDeprioritized`, `wasMarkedNonDeprioritizable`, `numInterruptChecksPerSec`, `overdueInterruptApproxMaxMillis`, `peakTrackedMemBytes`, `clusterPeakTrackedMemBytes`.
- **`queryPlanner`**: `hasSortStage`, `usedDisk`, `fromMultiPlanner`, `fromPlanCache`, `planningTimeMicros`, `costBasedRanker`.
- **`writes`**: `nMatched`, `nUpserted`, `nModified`, `nDeleted`, `nInserted`, `nUpdateOps`, `nDeleteOps`, `keysInserted`, `keysDeleted`.

Beside the groups the counters are `lastExecutionMicros`, `execCount`, `totalExecMicros`, `cpuNanos`, `workingTimeMillis`,
`firstSeenTimestamp` and `latestSeenTimestamp`. A counter is a number; a group of counters is a
`{sum, max, min, sumOfSquares}` document (the sum of squares is a Decimal128); a yes/no counter
is a `{true, false}` pair of counts.

## The shape mongod builds for a query

The `key.queryShape` document names the namespace, the command and the
query's own parts:

| the part | what mongod puts there |
|---|---|
| `cmdNs` | the namespace: `{db, coll}` |
| `command` | the command's name (`find`, `insert`, `aggregate`, ...) |
| `filter` | the filter in mongod's own normalized form |
| `projection` | the projection, when the query carries one |
| `sort` | the sort, when the query carries one |

**The values are replaced by their type.** A number becomes `?number`, a string
`?string`, a date `?date` -- the placeholders are strings, not typed
values. The filter is normalized the way mongod normalizes it: an equality becomes an
explicit `{$eq: ...}` and several predicates are joined with `{$and: [...]}`, and an
inclusion projection carries the `_id` it implies.

## The sampling

Mongod 9.0 **samples**: the analyzer records a share of the queries, not all of
them, so a shape's `execCount` is far below the number of executions the server
actually served. The probe issues 1000 identical finds per server and the shape's
count comes back well under that.

## Where KryptonDB stands

**The stage's own rules are closed.** The unknown field is refused with mongod's
code and words, on the admin database and on a user one, and the field is checked
before the namespace.

**The analyzer itself is not implemented.** KryptonDB answers the stage with no
documents, because it keeps no query analyzer: there is no per-shape counter, no
sampling and no plan statistics to report. That is the whole of the remaining gap
on this surface, and it is a real one: a KryptonDB implementation has to keep a
shape registry (the normalized shape, the counters, the sampling) and the query
path has to report the counts it already computes -- the index entries read, the
documents fetched and the documents returned -- so the numbers are KryptonDB's own
and not invented.
