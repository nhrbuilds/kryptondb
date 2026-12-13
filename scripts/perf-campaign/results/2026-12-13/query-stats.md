# The `$queryStats` surface

What the reference mongod 9.0.9 answers for `$queryStats`, and where KryptonDB
stands. Measured against mongod 9.0.9 (`127.0.0.1:27099`) and the KryptonDB
1.1.1 release binary (`127.0.0.1:27199`).

6 cases, the script `scripts/perf-campaign/probe_query_stats.py`, the raw output
`query-stats-raw.txt`, the checker `scripts/perf-campaign/check_query_stats.py`.

## The stage's own rules

| the command | mongod 9.0.9 | KryptonDB |
|---|---|---|
| the stage with no options | answers, one document per query shape | answers, one document per query shape the analyzer kept |
| the stage with an unknown field | the code 40415 (IDLUnknownField), *BSON field '$queryStats.latencySLO' is an unknown field.* | **the same** |
| the stage with an unknown field on a user database | the code 40415 -- the field is checked **before** the namespace | **the same** |
| the stage on a user database | the code 73 (InvalidNamespace) | the same |
| the stage on a collection | the code 73 | the same |

**The stage takes no options.** Every field of the stage's own document is
refused with the code 40415 and the field own path, and that check comes
**before** the namespace rule: a stage with an unknown field is refused with 40415
even on the wrong database.

## The document mongod answers

One document per query shape, with these top-level fields:

| field | what it is |
|---|---|
| `key` | the query shape and the client's own description |
| `keyHash` | the shape hash (base64) |
| `queryShapeHash` | the shape hash (hex) |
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
| `command` | the command name (`find`, `insert`, `update`, `delete`, `aggregate`, ...) |
| `filter` | the filter in mongod's own normalized form |
| `projection` | the projection, when the query carries one |
| `sort` | the sort, when the query carries one |
| `q` / `u` | the write command's own filter and update |
| `documents` | the documents an insert carried |

**The values are replaced by their type.** A number becomes `?number`, a string
`?string`, a date `?date`, a bool `?bool`, an object `?object`, an
array `?array<?number>`, a null `?null`, an ObjectId `?objectId` -- the placeholders
are strings, not typed values. The filter is normalized the way mongod
normalizes it: an equality becomes an explicit `{$eq: ...}` and several predicates are joined
with `{$and: [...]}`, and an inclusion projection carries the `_id` it implies.

## The sampling

mongod 9.0.9 **samples**: the analyzer records a share of the queries, not all of
them, so a shape `execCount` is far below the number of executions the server
actually served. The probe issues 1000 identical finds per server and the shape count
comes back well under that.

## Where KryptonDB stands

**The stage's own rules are closed.** The unknown field is refused with mongod
code and words, on the admin database and on a user one, and the field is checked
before the namespace.

**The analyzer is implemented.** KryptonDB keeps the query shapes it served and the
counters it computed for them, and the stage answers them the way mongod does: the
top-level fields, the four metric groups and their counter names, and the query
shape with its value placeholders. The analyzer SAMPLES, like mongod: one query in
a hundred is kept, so a shape `execCount` is far below the number of
executions the server served.

Two differences are NAMED, not hidden:

- The examined counts (keysExamined, docsExamined) come from the PLAN KryptonDB
  chose, while mongod reports what the execution actually read; the plan counts the
  candidates an index answers, which can be more than the entries the walk touched.
- The write shapes do not carry the CLIENT's own description (the driver, the platform)
  that the mongod analyzer records.

The counters for the features KryptonDB does not have -- the admission control, the
memory ceilings, the load shedding, the plan cache, the CPU time -- are zero. They are
genuinely zero here, not invented: KryptonDB is a standalone with one planner and no
admission control.
