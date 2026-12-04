# Driver-facing command shapes — probe 2026-12-03

Re-probed against **mongod 8.3.9** on this host (8 cores, 31 GiB, Manjaro 6.18.55).

Script: `scripts/perf-campaign/probe_driver_shapes.js`
Run: `mongosh --quiet --port <port> scripts/perf-campaign/probe_driver_shapes.js`

**Why this exists.** These are the commands a driver or ORM reads on connect and
during a session. `docs/mongodb-parity-research-9.0.md` recorded several of them as
divergent, and `docs/mongodb-parity-nf-audit.md:241-244` recorded `explain` as
find-only. None of the underlying probes were in the repository, so the shapes were
re-established here and then **differentially run against both servers**.

---

## 1. `hello` / `isMaster` — the two fields are mutually exclusive

| Command | mongod |
|---|---|
| `hello` | `isWritablePrimary: true`, **no** `ismaster` |
| `isMaster` / `ismaster` | `ismaster: true`, **no** `isWritablePrimary` |

KryptonDB returned **both** fields for every spelling, which tells a driver two
things about the same node. Fixed: `hello_response` takes a `legacy` flag and emits
exactly one of the two (`crates/kryptondb-protocol/src/handshake.rs`).

Both replies carry the same remaining fields: `topologyVersion`, `maxBsonObjectSize`,
`maxMessageSizeBytes`, `maxWriteBatchSize`, `localTime`,
`logicalSessionTimeoutMinutes`, `connectionId`, `minWireVersion`, `maxWireVersion`,
`readOnly`, `ok`.

**Deliberate difference:** KryptonDB also returns `compression`, the list of
compressors negotiated on this connection. mongod omits the key entirely.
`crates/kryptondb-server/tests/wire_compression.rs:148,185` pins the field — it
reports what was actually negotiated, including an empty list when nothing was. Not
changed.

## 2. `buildInfo`

mongod's keys: `allocator`, `bits`, `buildEnvironment`, `debug`, `gitVersion`,
`javascriptEngine`, `maxBsonObjectSize`, `modules`, `ok`, `openssl`,
`storageEngines`, `sysinfo`, `version`, `versionArray`.

KryptonDB was missing `bits`, `debug`, `openssl`, `buildEnvironment`,
`maxBsonObjectSize` and `storageEngines`, and reported `sysinfo` as a **document**
(`{deprecated: true}`) where mongod reports the **string** `"deprecated"`. All fixed.

`maxBsonObjectSize` is a 64-bit integer in `buildInfo` (and a 32-bit one in `hello`) —
KryptonDB now matches both.

**Truthful difference:** `storageEngines` is `["devnull"]` for KryptonDB against
mongod's `["devnull","wiredTiger"]`. KryptonDB has no WiredTiger and is not going to
pretend otherwise.

## 3. `getParameter`

| Call | mongod |
|---|---|
| unknown name | `72 InvalidOptions` `"no option found to get"` |
| `{getParameter: 1}` with no names | `72 InvalidOptions` `"no option found to get"` |
| `{getParameter: {name: 1}}` document form | `40415 IDLUnknownField` `"BSON field 'getParameter.<first key>' is an unknown field."` |
| outside the admin database | `13 Unauthorized` `"getParameter may only be run against the admin database."` |
| `{getParameter: "*"}` | every parameter |
| a known name | `{<name>: <value>, ok: 1}` |

KryptonDB answered `{"ok": 1}` for **all** of these — an unknown parameter, no
parameters, the document form, and a non-admin database all looked like success. A
driver probing for a feature could not tell "unsupported" from "supported".

Fixed with a real parameter registry (`parameter_value` in
`crates/kryptondb-server/src/commands/meta.rs`). KryptonDB's parameters are
`featureCompatibilityVersion`, `trafficRecordingDirectory`, `logComponentVerbosity`
and `logLevel`.

**Truthful difference:** `getParameter: 1, maxLogSizeKB: 1` succeeds on mongod and is
refused by KryptonDB, which does not have that parameter. Refusing is the correct
answer.

## 4. `setParameter`

| Call | mongod |
|---|---|
| unknown name | `72 InvalidOptions` `"attempted to set unrecognized parameter [<name>], use help:true to see options "` (trailing space) |
| no names | `72 InvalidOptions` `"no option found to set, use help:true to see options "` |
| document form | `72 InvalidOptions`, same message |
| outside the admin database | `13 Unauthorized` |
| a known name | `{"was": <old>, "ok": 1}` |

KryptonDB answered `{"was": 0, "ok": 1}` for everything, so a typo'd parameter name
looked like a successful set. Fixed. `logLevel` stays accepted (`admin_8x.rs:89` pins
it); `trafficRecordingDirectory` keeps its existing validation.

## 5. `explain` — five more commands are explainable

KryptonDB answered `59 CommandNotFound "explain supports the find command"` for
everything except `find`. mongod explains all of these:

| Command | mongod's `winningPlan` | `queryShapeHash` |
|---|---|---|
| `find` | `FETCH` / `COLLSCAN` | present |
| `count` | `COUNT` over `COUNT_SCAN` | present |
| `distinct` | the read stage | present |
| `aggregate` | the read stage, plus `optimizedPipeline: true` | present |
| `update` | `UPDATE` over the read stage | **absent** |
| `delete` | `BATCHED_DELETE` over the read stage | **absent** |

Refusals, all now matched:

| Call | mongod |
|---|---|
| `explain: {insert: …}` | `20 IllegalOperation` `"Cannot explain cmd: insert"` |
| `explain: {bogusCmd: 1}` | `59 CommandNotFound` `"Explain failed due to unknown command: bogusCmd"` |
| `explain: 1` (not a document) | `14 TypeMismatch` `"BSON field 'explain.explain' is the wrong type 'int', expected type 'object'"` |
| a multi-statement write batch | `16 InvalidLength` `"explained write batches must be of size 1"` |

**`COUNT_SCAN` matters.** An ORM reads explain to decide whether a count is cheap.
When an index serves the whole filter, KryptonDB counts index entries without
fetching a document (`count_via_index`), so reporting `FETCH` would have told the
ORM the count is expensive when it is not. `count_input_stage` emits `COUNT_SCAN`
when the plan is index-served with no residual filter, and the read stage otherwise.

## 6. Differential result

The same script was run against a live mongod 8.3.9 and a live KryptonDB on this
host, and the outputs diffed.

**Every explain row, every parameter row, and every `hello`/`buildInfo` field
matches**, with exactly three differences, all of them truthful or deliberate:

1. `hello`/`isMaster` carry `compression` (KryptonDB) — the negotiated compressor
   list, pinned by `wire_compression.rs`.
2. `buildInfo.storageEngines` is `["devnull"]` — KryptonDB has no WiredTiger.
3. `getParameter`/`setParameter` refuse `maxLogSizeKB` — KryptonDB does not have it.

Nothing else differs.
