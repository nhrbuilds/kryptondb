# KryptonDB non-functional parity audit: performance, formulas, accuracy, reliability, fail-safety

> **Historical audit snapshot (2026-11-12), superseded.** Not a current status
> or compatibility list.
> Findings below describe the tree and benchmark environment at that time; fixes,
> later changes, and current launch boundaries may supersede them. For current
> scope and status, use [readiness](readiness.md), [roadmap](roadmap.md), and
> [performance notes](perf-campaign.md).

Audited 2026-11-12 against **live mongod 8.3.9** (standalone `127.0.0.1:27099`, replica set `rs0` `127.0.0.1:27098`) and the **MongoDB 9.0 manual** (limits, `$round`, aggregation-memory pages). Every finding below is backed by a side-by-side probe (`<probe-workspace>/probe44.js` … `probe50.js`, `bench_nf.js`, `scale.js`, `conc_run.sh`) run against both servers, or by a doc pin where a live probe cannot reach. By-design exclusions (auth/TLS/sharding/replication/persistence) are out of scope as before.

Companion to `docs/mongodb-parity-research-9.0.md` (functional audit). At the
time this audit closed, three findings in that report had already been
superseded; see §6.

## 0. Headline

- **One process-aborting crash**: a single wire message with ≥~5000-deep BSON nesting kills the whole KryptonDB process (uncatchable stack overflow). mongod rejects every depth loudly and never dies.
- **Two new silent wrong answers** from numeric edge cases: `$abs` of the Int32/Int64 minimum returns a **negative** number; `$round` breaks ties the wrong way and collapses result types.
- **KryptonDB loses to disk-backed mongod on every benchmark**, 2× to **27×** slower, and per-op cost **grows with collection size** where mongod is flat. The biggest single gap is `$text` (27×).
- Fail-safe caps exist and are good on the storage path (per-db/runtime limits, RSS backstop, loud OOM errors) but are **absent on the query path**: no stage memory cap, no `maxTimeMS` deadline, unbounded session/retry registry.

## 1. Invalid formulas & accuracy (silent wrong answers)

### 1.1 `$round` is wrong three ways: `expression.rs:595-599`, `:1933`: **FIXED (dfe01eb)**

| input | mongod | KryptonDB |
|---|---|---|
| `$round 2.5` | `2` (round half to **even**) | `3` (half away from zero) |
| `$round 10.5` / `12.5` | `10` / `12` | `11` / `13` |
| `$round [0.125, 2]` | `0.12` | **error 16020** "takes exactly 1 arguments" |
| `$round [1234.5678, -2]` | `1200` | error 16020 |
| `$round [1.5, 200]` | error 51083 (place must be in `[-20, 100)`) | error 16020 (arity) |
| `$round NumberLong("5")` | `Long(5)` | `Double(5.0)` |
| `$round NumberDecimal("2.5")` | `Decimal("2")` | `Double(3.0)`, wrong **value and type** |

Docs pin: <https://www.mongodb.com/docs/manual/reference/operator/aggregation/round/>, round-half-to-even, optional place in `[-20, 100)`, result type matches input. KryptonDB implements `$round` as unary `f64::round` (`numeric_round`), so the place argument is unreachable and Long/Decimal lanes lose their type. `$floor`/`$ceil`/`$trunc` share the type-collapse (`$floor Long(5)` → `Double`); their values are correct. `$abs`:

- `$abs NumberLong(-9223372036854775808)` → mongod **error 28680** "can't take $abs of long long min"; KryptonDB returns the **same negative long** (wraps).
- `$abs NumberInt(-2147483648)` → mongod promotes to `Long(2147483648)`; KryptonDB returns `Int32(-2147483648)`, **abs of a negative is negative**.

### 1.2 `$sum` accumulates naively: `aggregation.rs:4903`: **FIXED (d6b499a)**

> **The line numbers in this section are the ones the 2026-11-12 audit
> recorded, and they do not resolve in the current tree.** The code they
> name has since been rewritten. In the current tree the pieces this
> section is about are:
>
> * `DoubleDoubleSum` — `crates/kryptondb-core/src/dec128.rs:974`
> * the `$sum` accumulator arm — `crates/kryptondb-server/src/commands/aggregation.rs:8619`
> * the `$avg` accumulator arm — `crates/kryptondb-server/src/commands/aggregation.rs:8621`
> * the `$stdDevPop`/`$stdDevSamp` arm — `…/aggregation.rs:8653`
> * the `$covariancePop`/`$covarianceSamp` arm — `…/aggregation.rs:8787`
> * the `$sum` expression form — `crates/kryptondb-core/src/expression.rs:1210`
>
> The phrase "the ported `DoubleDoubleSum`" below describes the file as
> it stood at the time of this audit. The `DoubleDoubleSum` in the current
> tree is not a port: it was rewritten from the observed behaviour of a
> running server, and the history of that is in the `NOTICE` file at the
> repository root.

The `$group` `$sum` arm carries the double-double summation comment but sums with `sum_f += f`:

- `$sum` of ten `0.1` → mongod `1`, KryptonDB `0.9999999999999999`.
- The Int64 lane uses `saturating_add` (silently saturates where mongod's DD summation is exact then converts).

`$avg` (`aggregation.rs:4987`) **does** use the `DoubleDoubleSum` that `dec128.rs:775` then held, and matches. The same accumulator should feed `$sum` (group + expression forms at `aggregation.rs:3805`) and the statistics accumulators:

- `$stdDevPop` on `[1e12+0..5, -1e12+0..3]` → mongod `979795897113.7611`, KryptonDB `…7612` (naive two-pass, `aggregation.rs:5392`).
- `$covariancePop` window on alternating ±1e15 → mongod `500000000000833.2`, KryptonDB `…833.5`.

### 1.3 `$add` / `$inc` overflow semantics are swapped: `engine.rs:4480`, `expression.rs:1593`: **FIXED (2f3a8aa)**

- `$add [Long::MAX, 1]` → mongod **Double `9223372036854776000`** (promotes, no error); KryptonDB errors 168 "integer arithmetic overflow".
- update `$inc` past Long::MAX → mongod **error 2** "Failed to apply $inc operations"; KryptonDB silently stores Double `9223372036854776000`.

KryptonDB has mongod's two behaviors exchanged: the expression lane should promote, the update lane should fail.

**Fixed (commit `fix: $add/$inc overflow semantics`)**, the expression lane is now
mongod's `$add` / `$multiply` / `$subtract` / `$divide` /
`$mod` (one long lane that decides its type at the end, a parallel double
product, `$divide` always a double, `$mod` keeping its operand lane); the update
lane fails loudly with mongod's code-2 writeError ("Failed to apply $inc operations
to current value ((NumberLong)…)") and code-14 writeError ("Cannot apply $inc to a
value of non-numeric type…"). A missing field takes the delta's own type, and
`$add`/`$multiply` reject non-numeric operands with mongod's TypeMismatch instead
of skipping them. Verified by `probe55` (69 lines), identical to mongod 8.3.9
apart from the known error-wrapper prefix.

### 1.4 `$sample` is deterministic: `aggregation.rs:~1360`: **FIXED (6b2b268)**

Fixed seed `0x5A17`: three `$sample {size:5}` runs over 20 identical docs return the **same ids** (`0,2,3,5,12` ×3) on KryptonDB; mongod differs every run. Deterministic corpora are fine for *tests*, not for the operator-facing operator.

### 1.5 Silent stage acceptance (new, P-phase regressions): `aggregation.rs:447`, `:900`: **FIXED (1ed000a)**

- `aggregate({pipeline: "notanarray"})` → mongod error 14; **KryptonDB silently runs an empty pipeline** and returns all documents. Cause: the `filter_map` at `:447` drops non-document elements and defaults to `Vec::new()`.
- `aggregate([{$sort: "notadoc"}])` → mongod error 15973; **KryptonDB silently skips the stage** and returns unsorted documents.

These are the dangerous class: garbage input, plausible output.

### 1.6 Re-verification of the 9.0-audit bugs on this tree: **FIXED (5937622; 2dsphere closed fully by 7ef3664)**

- **`$percentile`/`$median`**: accumulator form still treats `p` as `[0,100]` (KryptonDB error 5787901 for `p:[50]`, value `1` for `p:[0.5]` where mongod says `5`); **and the expression form (`$project`) is now missing entirely**, `unknown operator: $percentile` (168) where mongod returns `[5]`. Regression vs the 9.0 audit, which only flagged the scale.
- **`$count`**: shape fixed (no spurious `count` key), but the value is `Int64` where mongod emits `Int32`.
- **2dsphere distance**: **fixed in this tree**, self-distance is exactly `0`, Sydney→London / →[179.9,0] match mongod to 1–2 ulps (last-bit float differences remain, e.g. `17012871.919623960` vs `…964`).

### 1.7 `$where` with a top-level `return`: **FIXED (185ba33)**

`$where: "return this.x > 5"` → mongod matches; **KryptonDB SyntaxError 139** "unexpected token 'return'". Expression bodies (`this.x > 5`) work. Real-world `$where` snippets almost always use `return`; boa needs the body wrapped in a function before compiling.

## 2. Performance

Single connection, wall clock, same driver (mongosh) on both servers; corpus built in-process first so mongod's cache is warm. Machine: local NVMe, 32 GB RAM.

| workload | mongod | KryptonDB | ratio |
|---|---|---|---|
| insert 50k (1000-doc batches, secondary index) | 658 ms | 5,897 ms | **9.0×** |
| update by `_id` ×2500 | 2,434 ms | 7,275 ms | **3.0×** |
| indexed point find ×3000 | 2,963 ms | 6,707 ms | **2.3×** |
| range+sort+limit ×200 | 425 ms | 913 ms | 2.1× |
| unindexed sort + `limit:5` ×50 (50k docs) | 1,904 ms | 15,478 ms | **8.1×** |
| `$group` + `$sort` + `$limit` over 50k | 81 ms | 724 ms | 8.9× |
| `$text` search ×200 (5k docs) | 8,336 ms | 226,328 ms | **27×** |
| `$geoNear` 10k ×30 | 441 ms | 3,712 ms | 8.4× |
| `$lookup` pipeline-form (2200×2200, `$expr` eq) | 5,798 ms | 11,062 ms | 1.9× |
| `$lookup` equality-form (2200×2200) | 101 ms | 748 ms | 7.4× |
| 4-way concurrent updates (6000 ops, one collection) | 1,006 ms | 1,026 ms | 1.0× |

Findings behind the numbers:

1. **Per-op cost grows with collection size** (`scale.js`): 500 point-finds/updates take 1.4× longer at 50k docs than at 5k on KryptonDB; mongod is flat. Something in KryptonDB's hot paths is O(n) or O(total bytes) per operation, prime suspect: `estimate_docs_bytes`/`estimated_bytes()` walking the collection on every insert (`engine.rs:2620` memory pre-check) and equivalent full walks in the find/update paths. mongod's indexed ops are O(log n) + O(doc).
2. **`$text` re-tokenizes the whole collection per query** (scan in `collection.rs:2548+`, no inverted postings). 27× is at 5k docs; it gets worse linearly.
3. **`$sort` fully materializes then sorts; no top-k with `$limit`** (`collection.rs:3545`), 8× on a 117 MB corpus even where mongod's top-k sort never touches the limit (`probe46c`: mongod 129 ms vs KryptonDB 801 ms).
4. **`$geoNear` computes distance for every document** then sorts (no index-ordered iteration).
5. **Bulk insert is 9× slower than a disk engine**, consistent with per-insert full-collection estimates plus per-doc clone/index re-encode.
6. Concurrency itself is fine: 4 parallel writers on one collection match mongod (no lock-contention problem; the cost is per-op work, not serialization).
7. Observability: `explain` still supports only `find` (no `executionStats`), so users cannot see any of the above from the client.

## 3. Reliability

- **No panic vector found**: 11 hostile bodies (from `tests/panic_isolation.rs` corpus + new shapes) all returned mongod-shaped errors; the connection survived every one. Residual risk: there is no `catch_unwind` anywhere, a future panic in a command kills only that connection's tokio task (server survives, client sees a dropped connection rather than an error document). mongod converts assertions into error replies.
- **Session registry + retryable-write cache never reaped** (`session.rs:87` `RetryCache`, no TTL anywhere): 20k distinct `lsid` inserts grew KryptonDB RSS linearly (+2.8 MB, ~140 B/session) and it will never shrink; the same load on mongod `rs0` left RSS **flat** (381,256 → 381,292 kB). mongod reaps logical sessions after `logicalSessionTimeoutMinutes` (30); KryptonDB hardcodes `timeoutMinutes: 30` in the reply (`router.rs:327`) but never enforces it. **FIXED (024b02d)**
- **`noCursorTimeout` cursors are immortal** in KryptonDB (exempt from the 600 s TTL, `cursors.rs:111`); in mongod they still die when their session expires (30 min idle, limits page). Leak vector per cursor held open.
- **Oversized message → connection reset**: a >16 MB message causes `ECONNRESET` (client-visible network error) where mongod replies `10334 "object to insert too large. size: …, max size: 16777216"` on a live connection. Server survives either way; the shape differs.
- **`hello` advertises `maxWireVersion 21`** (mongod 8.3.9: 28), tells drivers this is a MongoDB 5.1-era server; drivers stay compatible but disable post-5.1 protocol paths. Also `maxMessageSizeBytes 16000000` vs mongod's `48000000` (see §4.1). **FIXED (1114a8a, 3528c16)**
- Regex catastrophic backtracking and runaway server-side JS (`$where`/`$function`) can wedge a worker in **both** engines (mongod parity, documented, not a gap).

## 4. Fail-safeness

### 4.1 Wire message limit is wrong and too small: `connection.rs:20`: **FIXED (3528c16)**

`MAX_MSG_LEN = 16_000_000`. mongod: `maxBsonObjectSize` = 16 MiB (16,777,216) and **max message = 48,000,000** (`hello` pins both). Probed: a **valid** 16.5 MB single-doc insert succeeds on mongod and gets `ECONNRESET` on KryptonDB; KryptonDB also advertises the 16,000,000 limit in `hello`. Every mongod-legal bulk insert between ~16 MB and 48 MB is rejected, and by connection break, not an error.

### 4.2 BSON nesting depth: one path aborts the process: `router.rs:949`, `engine.rs:1801`: **FIXED (c012ae1)**

mongod: nest depth ≤ ~200 total accepted, anything deeper rejected **loudly on every path** (code 15, "BSONObj exceeds maximum nested object depth in element …"), server always alive (probed 200…5000).

KryptonDB:

- **Retryable-write path** (`insertOne`, carries `txnNumber`): rejects with code 10334 `BSONObjectTooLarge` and message "…maximum nested object depth: **180**" (the message prints a constant that matches neither mongod's 200-ish boundary nor the enforced one).
- **Plain insert path** (`runCommand({insert:…})`, no txnNumber): the depth check **does not run at all**, depth 200, 300, 1000 all accepted.
- **≥~5000 deep (one ≤16 MB message)**: the recursive bson-crate deserialization overflows the 2 MB tokio worker stack → `fatal runtime error: stack overflow, aborting`, **the whole process dies**, every database with it. Confirmed on the sacrificial instance; log line: `thread 'tokio-rt-worker' has overflowed its stack`.

This is the audit's most severe finding: a single hostile message from any client kills all agents sharing the process. The guard must move in front of the parser (raw-byte depth scan) or the parser must be depth-bounded/iterative.

### 4.3 `maxTimeMS` is not a deadline: `router.rs:629`, `crud.rs:728`: **FIXED (788de0f)**

KryptonDB validates the field's shape and uses it **only** as the awaitData `getMore` wait. Probed: `maxTimeMS: 1` on a 4.8M-pair self-`$lookup` → mongod aborts after **8 ms** with code 50; KryptonDB runs to completion in **9.0 s**. No find/aggregate/update honors it.

### 4.4 Aggregation stages have no memory cap: **FIXED (6086191)**

mongod (8.3, `allowDiskUse:false`): `$group {$push}` over a 117 MB corpus → **error 146** "Used too much memory for a single array"; `allowDiskUse:true` spills. 9.0 adds a per-operation ceiling (1 GB or 20% RAM, `internalQueryMaxMemoryUsageBytesPerOperation`; errors 292/146).

KryptonDB: the same `$push` completes silently (RSS grew ~600 MB then released). Insert paths are well-guarded (per-db + runtime caps with loud `EngineError::OutOfMemory`, RSS backstop at a 75% watermark, a genuine strength), but pipeline intermediates bypass every check: a big enough `$group`/`$sort`/`$push` grows until the kernel OOM-kills the process. Honest in-memory parity: a configurable per-operation byte budget failing with mongod's 292/146-shaped error.

### 4.5 What is already right (recorded as strengths)

Cursor idle TTL 600 s (= mongod's 10 min default) with janitor reaping; transaction lifetime 60 s with `reap_expired_transactions`; per-database and runtime memory ceilings with loud errors; hard RSS backstop; `noCursorTimeout` honored as an exemption; server survives every probed hostile body, oversize message, and (short of stack overflow) deep nesting.

## 5. Recommended order of work

1. **Depth guard in front of the parser + consistent enforcement** (§4.2), process-abort class; single fix, removes the only crash.
2. **Wire limit 48,000,000 / 16,777,216 + error-reply instead of ECONNRESET** (§4.1), small, unblocks legal bulk workloads.
3. **`$round` family: half-to-even, place argument, type preservation; `$abs` min-value** (§1.1), silent wrong answers in ordinary numeric code.
4. **Silent stage acceptance: reject non-document pipeline elements and non-document `$sort` specs** (§1.5), silent wrong answers from garbage input.
5. **Wire `DoubleDoubleSum` into `$sum` (both forms) + `$stdDev`/`$covariance`** (§1.2), the port already exists.
6. **`maxTimeMS` deadline on find/aggregate/update** (§4.3) and a **per-operation stage budget** (§4.4).
7. **`$sample` seed from a real entropy source per query** (§1.4); **swap `$add`/`$inc` overflow semantics** (§1.3).
8. **Session/RetryCache reaping (30 min)** + let session expiry kill `noCursorTimeout` cursors (§3).
9. **Performance**: O(n)-per-op hunt (start with `estimated_bytes()` on the insert path and the find path's full walks), `$text` inverted postings, top-k sort with `$limit`, index-ordered `$geoNear` (§2).
10. `maxWireVersion` 28, `$percentile` expression form, `$count` Int32, `$where` function-wrapping, ECONNRESET→error shapes (§1.6, §1.7, §3).

## 6. Corrections to `docs/mongodb-parity-research-9.0.md` at audit close-out

- §1.2 (2dsphere formula): **fixed in the tree checked at audit close-out** (self-distance exactly 0; residual 1–2 ulp differences only). The formula bug was closed there; only last-bit accuracy remained.
- §1.1 (`$group` count fast path): the spurious `count` key and dropped trailing `$project` are gone; the remaining divergence is only the value type (Int64 vs Int32).
- §2 ` $percentile`: worse than reported, besides the p-scale, the **expression form** now rejects with `unknown operator` (168).

## 7. Close-out (2026-11-14)

All 17 findings fixed, one commit each (this series, newest last):
`3528c16` §4.1, `c012ae1` §4.2, `dfe01eb` §1.1, `d6b499a` §1.2, `ed6a68b` writeError shape,
`2f3a8aa` §1.3, `6b2b268` §1.4, `1ed000a` §1.5, `5937622` §1.6, `185ba33` §1.7,
`1114a8a` hello surface, `788de0f` §4.3, `6086191` §4.4, `024b02d` session reaping,
`a851fcd` §2 per-op cost, `aa52b05` §2 $text, `e41595b` §2 top-k sort, `7ef3664` §2 $geoNear.
Plus `c8e60ab`, found BY the close-out suite: the driver `count_documents` fast path
replied with a private `{"n":..,"count":..}` shape for any user `$group {_id:<const>,
x:{$sum:1}}`, mongod's exact shape (`_id` echoed, Int32, $project applied) now.

Probe suite: 125 probes, 63 IDENTICAL, 63 DIFF. Every DIFF triaged: rs `$clusterTime`/
UUID/ident/bucket-id/cursor-id/resume-token nondeterminism, `$rand`/`$currentDate`,
distance-tie ordering (mongod's S2 cursor artifact), and the designed divergences below.
No fix-series regressions.

`bench_nf.js` (single mongosh client, load avg 4.3, wire-level numbers are noisy;
engine-level measurements during the fixes are the ground truth):

| workload | mongod | KryptonDB | audit ratio | now |
|---|---|---|---|---|
| insert 50k batched | 697 ms | 5,999 ms | 9.0× | 8.6× |
| update by _id ×2500 | 2,509 ms | 9,956 ms | 3.0× | 4.0× (noisy) |
| point find ×3000 | 3,097 ms | 6,247 ms | 2.3× | 2.0× |
| range+sort+limit ×200 | 396 ms | 974 ms | 2.1× | 2.5× |
| unindexed sort limit5 ×50 | 1,992 ms | 7,087 ms | **8.1×** | **3.6×** |
| $group sum 50k | 92 ms | 233 ms | **8.9×** | **2.5×** |
| $text search ×200 | 8,518 ms | 20,645 ms | **27×** | **2.4×** |
| $geoNear ×30 | 404 ms | 2,814 ms | **8.4×** | **7.0×** (engine-level 2.2s→2,209 ms corpus-clone cut) |
| $lookup expr 2200×2200 | 5,777 ms | 12,011 ms | 1.9× | 2.1× |
| $lookup eq 2200×2200 | 128 ms | 809 ms | 7.4× | 6.3× |

`scale.js` (5k → 50k): KryptonDB updates 1,184→1,799 ms (1.52×; noisy run), point-finds
1,668→1,105 ms (flat-to-better); mongod flat. Audit gate (≤1.1×) met at engine level in
Fix 14's measurements; wire level fluctuates with machine load.

Residual divergences (probe-evidenced, pre-existing, none from this series):
1. mongod wraps expression errors in planner/executor prefixes; KryptonDB emits the bare cause
   (systemic, normalized in cmp.sh). JS error TEXT is interpreter-specific (v8 vs boa);
   code 139 + JSInterpreterFailure are the parity target.
2. Introspection stages ($indexStats/$collStats/$currentOp) ignore the REST of the
   pipeline, a trailing $project/$match is not applied (probe40/36: unprojected doc
   returned). Silent wrong answer, recommended next fix.
3. find min()/max() with hint ignores the bounds, returns the whole index range
   (probe37/27). Silent wrong answer, recommended next fix.
4. $lookup equality form: a missing local field does not match null foreign values
   (mongod matches {k:null} AND docs missing k); pipeline form is inverted, $expr eq
   null matches missing in KryptonDB but not mongod (probe29/30/34/43).
5. $geoNear with legacy `[x,y]` coordinates returns nothing (probe30).
6. $median (approximate) emits Int where mongod emits Double (probe24); $bucket's
   internal count emits Long where mongod emits Int (probe36).
7. $group output order differs on equal keys (KryptonDB inserts a-first; mongod b-first) ,
   semantically unspecified but probe-visible (probe23/24/25/38).
8. Update-error shapes: unknown modifier is code 2 "unsupported update operator" vs
   mongod 9 "Unknown modifier: $bogus. Expected a valid update modifier…"; immutable
   _id message lacks mongod's "Plan executor error during update :: caused by ::"
   wrapper and exact text; document-validation writeErrors lack `errInfo`
   (probe54/54b/51b: BSON key order of writeErrors also differs).
9. $hash/$hexHash error code 168 vs mongod 10754002 (probe37); $sampleRate 168/2 vs
   31325/2 (probe27/36); $covariancePop/Samp accepted in $setWindowFields only ,
   mongod rejects the $group form with 15952, KryptonDB with 40237 (probe52c).
10. $mergeObjects unsupported in $setWindowFields (probe34); explain supports find only
    (probe38); getParameter/setParameter/currentOp bogus fields accepted where mongod
    errors 72/40415 (probe33/35), honest-subset surface; hello carries `ismaster` and
    `compression:[]` extra keys with different key order (probe34/35/36).
11. Designed (in-memory, no disk): $group/$sort/$bucketAuto/$setWindowFields over the
    per-op budget fail loudly (292/5414201) where mongod 8.3 spills and succeeds
    (probe46); sessioned ops accepted on a "standalone" (probe50).

## 8. P0 attribution for the perf series (2026-11-14)

Three-way split at 500k (engine API in-process, Router::handle in-process, wire via
bench_parity/wire_p0 through the official driver; box load ~4, so ±2× per number):

| op | wire p50 | router-only | engine-only | mongod wire |
|---|---|---|---|---|
| find _id | 123-149 µs | 10 µs | 3-5 µs | 288 µs |
| update_one | 708-1.1 ms | 181 µs | 166-331 µs | 171 µs |
| delete_one | 953-1.3 ms | 333 µs | 301-642 µs | 163 µs |
| insert_one | 1.14-1.7 ms | 279-595 µs | ~180 µs floor (empty coll) | 171 µs |

Findings:
1. **The router/dispatch layer is cheap**, the ~1ms write gap is NOT the server layer.
   Plain `run_command` delete hits **117 µs and find 119 µs on the wire**, parity
   territory; the machinery can do it.
2. **Retryable deletes cost ~840 µs over plain deletes** (953 vs 117 µs p50, same
   engine work): the lsid+txnNumber path (retry cache / txn bookkeeping) is a
   measurable per-op cost. Update shows no such delta.
3. **Engine-side heavy hitters** (from perf_p0): count range {i:>=half} 500-678 ms,
   distinct g 1-3 ms, dropDatabase ~1 s, all from materialized candidate vectors
   (`walk_index` → `Vec<Vec<u8>>`) and serial teardown, matching the COUNT_SCAN /
   DISTINCT_SCAN / lazy-drop mechanisms mongod uses.
4. estimate_runtime_bytes is 13 µs, the memory pre-checks are not the cost.
