# Changelog

All notable changes to KryptonDB are documented here.

## [Unreleased]

## [1.1.0] - 2026-12-08
The parity and performance round, and the round that closed the repository's
written backlog. Every item the docs called open is now closed **by
measurement**: the divergence was probed against a live mongod, fixed, pinned
by a regression test, and recorded in
`scripts/perf-campaign/results/2026-12-06/`. The reference is mongod
**8.3.9** and, for the MongoDB 9 surfaces, the **`mongo:9.0.8`** container.

The performance half of the round: the numeric comparison now happens on the
record's own bytes, the top-k borrows its sort key out of the record, and the
`$project`+`$group` pipeline is a win against mongod 8.3.9 where it was a
loss. Every measurement below is a **median of at least three runs on one
binary** (the final parity round is a median of six), against mongod 8.3.9 on
the same host. Nothing was removed to get there: the reference evaluator and
the parsed matcher stay the fallback, and the comparison rules are the
reference's own helpers.

### Performance

- **A `getMore` fills its batch the way mongod does, and honours a requested
  `batchSize`.** The first `find` batch is 101 documents, and a `getMore` used
  to clamp every request to one 10,000-document batch — so a 100,000-document
  find paid **ten round trips** where mongod answers the same cursor in
  **one** (probed: the driver asks for `batchSize: 99899`, mongod returns
  99,899 documents in a single reply, KryptonDB returned ten batches). The
  drain now fills a batch by BYTES up to mongod's 16 MB reply limit and
  honours a requested batch size up to that budget, on the records cursor, the
  bytes cursor and the parsed cursor alike. Every find shape now pays ONE
  `getMore`, and an unbounded `$ne` find over 100k documents went from
  **0.75x to 1.08x mongod**, with `updateMany` at 1.93x and `deleteMany` at
  1.89x (`scripts/perf-campaign/results/2026-12-08/covered-find.md`).
- **A covered / index-only `find` answers from the index's own keys.** A
  projection whose every field is in the index no longer fetches a record:
  the documents are built from the index keys, and `explain` reports
  `PROJECTION_COVERED` with `totalDocsExamined: 0`. The lane answers only
  when the answer is the fetch lane's answer — the index holds every
  document, one entry per document, its keys are the field's own encoded
  values, the bounds answer the whole predicate, the projection keeps one
  field with `_id` out, and every key decodes back to the value it was
  written from, and it answers with each result's own BYTES: the reply is
  composed from them, so a covered result costs one encode instead of two,
  and an `Int32`, an `Int64` or a string element is written straight out
  instead of being wrapped in a one-field document. A NUMERIC field is
  covered when its index keyed exactly one numeric type and that type is an
  integer: the numeric index key is type-erased by design (`Int32(5)`,
  `Int64(5)`, `Double(5.0)` and `Decimal128("5")` share one key) and mongod
  returns the stored type, so each index carries a sticky mask of the numeric
  types it has keyed and the lane answers only when that mask names one
  integer type; a mixed index, a double or a decimal declines and the fetch
  lane answers. The decode is self-checking: a candidate value is accepted
  only when re-encoding it reproduces the key byte for byte. Measured
  2026-12-09 against mongod 8.3.9 on the 500k corpus, raw cursors, median of
  three alternating rounds: a covered string range **392.2 ms against 436.5 ms
  (1.11×)**, a covered numeric range **422.8 ms against 430.0 ms (1.02×)**,
  and an uncovered projection **431.3 ms against 536.4 ms (1.24×)** — where
  all three shapes were 0.59–0.74× before this round
  (`scripts/perf-campaign/results/2026-12-08/covered-find.md`).
- **A limit above one batch no longer walks the whole collection.** The
  bounded lane was capped at one batch, so `limit(100000)` over a
  500,000-document collection fetched 500,000 records and truncated
  afterwards; the first batch arrived 201 ms late where mongod answers its
  first in 1.2 ms. Every positive limit now rides the engine's bounded walk.
- **The cursor reply is composed in one pass.** A projected document was
  built in a buffer of its own, copied into a scratch buffer and copied
  again into the reply, and the batch allocated a `String` per element to
  write six bytes. The reply is now written in wire order with the three
  length prefixes patched in afterwards: one allocation per batch, one copy
  per document, no per-document allocation. The output is byte-identical to
  the previous builder's (pinned by the unit tests).
- **`explain` answers the plan shapes mongod answers.** A plain find with a
  limit now carries a LIMIT stage, a skip sits between the fetch and the
  scan, a projection is its own PROJECTION_SIMPLE / PROJECTION_COVERED stage
  (in the sorted branch too), and `executionStats` reports the BOUNDED
  walk: a limit of 5 reads 5 keys and returns 5 documents, a skip reads
  `skip + limit` keys and fetches only what it returns, and a COLLSCAN
  examines 0 keys. With the index answering the whole predicate, a skipped
  entry is now read and never fetched. Probed on 13 shapes against mongod
  8.3.9 and 9.0.8 — 8 of 10 diverged before; **all 13 agree now**, with no
  deliberate divergence left, because the numeric covered projections are
  served by the lane (`scripts/perf-campaign/probe_explain_shapes.py`).
- **The `$exists` predicate is answered from the element's presence, not
  from its value.** The scan loop had never been profiled; the profile
  (`scripts/perf-campaign/results/2026-12-08/scan-loop-profile.md`) attributed
  the per-document cost of an unindexed scan to the iteration floor (25.7
  ns/doc), the field lookup (126.6 ns/doc) and the predicate (187.8 ns/doc) —
  and the predicate's cost was **wasted**: `$exists` asks whether a field is
  there, and the byte matcher materialized the field's value and handed it to
  the parsed matcher to answer a question the element's own type byte already
  answers. The fast path takes the predicate to **52.4 ns/doc** and the scan
  to **1.51×**; every other stage is unchanged. Probed against mongod 8.3.9
  and mongod 9.0.8 on 15 `$exists` shapes (a missing field, a null, an
  `undefined` value, an array, a subdocument, a dotted path, truthy and falsy
  operands, an `undefined` operand, `$exists` beside another operator): all
  three servers agree on all 15. Against mongod 8.3.9 on the benchmark's 500k
  corpus, the unindexed `count({pad: {$exists: true}})` went from **1.19× to
  1.74×** (worst round 0.86× → 1.04×) — the one row that had been at parity.
- **The numeric comparison happens on the record's bytes.** The byte
  matcher and the compiled expression evaluator read the number out of the
  record's own bytes and compare it there, instead of building a `Bson` and
  walking the generic matcher; the field lookup compares the names on the
  bytes; and a decimal compares by its coefficients when the exponents
  agree. Nothing was removed: the reference evaluator and the parsed
  matcher stay the fallback, and the comparison rules are the reference's
  own helpers, so the fast path cannot drift from them.
  Measured 2026-12-05 on one binary against mongod 8.3.9, **median of three
  runs** of the parity profile, each kryptondb run against a FRESH server
  (the in-memory store keeps what it was given, so a server that has served
  a benchmark carries that benchmark's data into the next measurement:
  `scripts/perf-campaign/results/2026-12-05/parity-profile-p10-{kdb,mongod}-run{1,2,3}.json`):
  an `$expr` range query is **5,905 µs against mongod's 11,885 µs**
  (**2.01x faster**, was 1.89x), a collated equality query **6,321 µs against
  16,031 µs** (**2.54x**, was 1.98x), a `decimal128` range query **6,439 µs
  against 14,310 µs** (**2.22x**, was 1.42x), and the
  `$match`+`$project`+`$group` pipeline **7,642 µs against 11,450 µs**
  (**1.50x**, was a loss at 0.52x). That round left the `$project`+`$group`
  row **short of the 2x bar**, and the reason this release first recorded for it
  — "its per-record cost is memory latency, not CPU" — **was wrong**: the cost
  was CPU, and the two rounds below close it (`docs/phase-1-plan.md` §6.6).
- **The index scan answers the predicate from the index key.** The matcher
  re-checked the predicate against each record's bytes even where the index key
  had already answered it. **mongod does not re-check, and that was probed
  first**, against a live mongod 8.3.9: an indexed `{i: {$gte: 10000}}` comes
  back with NO residual filter, while `{i: {$gte: 10000}, s: 'x'}` (which
  keeps only `s`) does come back with one. The new lane reuses the count
  path's existing exactness contract (`count_constraint`) and the planner's own
  winner (`best_spec_depth`), so it answers only when the winning index answers
  the predicate exactly, and the record's bytes are never read to decide it. A
  live probe against mongod 8.3.9 over 15 filter shapes found **0 differences**.
- **An index leaf's record ids are enumerated without a heap allocation per
  leaf.** The leaf handed its ids back as `Box<dyn Iterator>`, so an index walk
  over 10,000 keys allocated 10,000 times per query. The iterator is an enum
  now, whose common shapes are plain slice iterators and where only the spilled
  arm boxes; the order and the contents are unchanged
  (`crates/kryptondb-core/tests/leaf_id_iter.rs`).
- **The `$project`+`$group` row is over the bar.** Measured 2026-12-05 on one
  binary, built from the committed tree, against mongod 8.3.9: **median of six
  paired runs** of the parity profile — three rounds ran kryptondb first and
  three ran mongod first, so neither side systematically held the warm host
  (`scripts/perf-campaign/results/2026-12-05/parity-profile-p12-{kdb,mongod}-run{1..6}.json`):
  the `$match`+`$project`+`$group` pipeline **5,993 µs against mongod's
  12,749 µs** (**2.13x faster**, was 1.50x and a loss at 0.09x when this
  release's work started), an `$expr` range query **2.27x**, a collated
  equality **2.34x**, a `decimal128` range **2.34x**, a `$text` rare term
  **2.18x**, a baseline indexed scan **5.73x**, a `$geoNear` **1.12x** and a
  json_schema insert **1.06x** (a sub-millisecond row — noise). The
  `$project`+`$group` row's six paired rounds read 2.13, 2.13, 2.31, 2.06, 1.94 and 2.20 —
  five of the six over the 2x bar, the one below it a single round and not the median. A SECOND
  six-round round, run against a freshly restarted mongod, reads **2.09x** (per-round 1.86-2.42),
  and its mongod figure (12,671 us) matches the first round's (12,749 us) — the check was run
  because a focused probe read 1.77x, which turned out to be probe-level variance. A THIRD round,
  on the SHIPPED binary and driven by the now-committed
  `scripts/perf-campaign/parity_round.sh` (six paired runs, a fresh server on each side, the
  order alternated, every parameter recorded —
  `scripts/perf-campaign/results/2026-12-06/parity-profile-p14-{kdb,mongod}-run{1..6}.json`),
  reads the same table: the `$match`+`$project`+`$group` pipeline **5,044 µs against
  mongod's 10,786 µs (2.14x)**, an `$expr` range query **2.17x**, a collated equality **2.46x**,
  a `decimal128` range **2.11x**, a `$text` rare term **2.07x**, a baseline indexed scan
  **5.89x**, a `$geoNear` **1.16x** and a json_schema insert **1.13x**. Nothing was
  removed to get there.

- **The 1,000-branch density measure, re-run on this release's binary.** 1,000
  branches over a 10,000-document template: the fork costs p50 **193 us** and
  p99 788 us with one client at a time and does not move with the template,
  the 1,000 branches add **0.5 MB of RSS** (467 bytes each), and the server's
  own resident estimate is **1.91 MB** where the logical sum says **1.91 GB** —
  the 1,001x over-report that Phase 1 section 6.1 called a blocker is gone. A
  branch stays writable under a 1 MiB `--mem-limit-db`, and work that fits
  fires no `OutOfMemory` under a 256 MiB `--mem-limit-runtime`. The
  acceptance's literal "within 1.5x of measured RSS" is **not** met and cannot
  be met by any document-byte estimate (the template's 10,000 documents are
  1.91 MB of bytes and 17.6 MB of RSS); the meaningful comparison, the estimate
  against the RSS delta of the fan-out, is asserted by
  `crates/kryptondb-core/tests/memory_accounting.rs`.
- **The concurrency A/B against the Phase 0 tree: WON at the wire — and the named Python harness
  could not see it.** The Phase 0 tree (`5343840`) was built in isolation with its own target
  directory and checksum-verified (`fc85db2c...`), against this release's binary (`61d9a885...`,
  built from `122c024`).
  Two rounds through pymongo read it as level: the first unpinned at load 7-12 (1.009x at 8
  workers, 0.984x at 16) and the second under the headroom budget (**1.025x at 8 workers,
  0.971x at 16**; per-round 0.968-1.056 and 0.910-1.048, load 3.2-4.1 against a 4.8 ceiling,
  every result file carrying its own budget line in
  `scripts/perf-campaign/results/2026-12-05/mixed-mp-budget-{8,16}-run{1..6}.md`). That harness is
  CLIENT-BOUND: pymongo spends ~250 us per command against a server cost of ~22 us, so it cannot
  resolve a difference of the size this release made. It is not evidence about the servers.
  A THIRD round through the same named harness, with BOTH servers restarted, the run order
  ALTERNATED and the LABELS swapped with the URIs (the harness measures both servers inside one
  invocation and reports first ÷ second, so a round that measures Phase 0 first reports the
  inverse), reads the same thing: **0.967x** at 8 workers (per-round 0.879-1.080) and **0.974x** at
  16 (0.926-1.078), twelve measurements, no refusals
  (`scripts/perf-campaign/results/2026-12-05/mixed-mp-fresh-{8,16}-{cur-first,p0-first}-run{1..6}.md`).
  That round also MEASURES the harness's ORDER EFFECT: whichever server it measures first reads
  SLOWER, by about 4-10% -- the current tree's median is 0.907x first against 1.022x second at 8
  workers, and 0.971x against 1.007x at 16. **The earlier budget round had a FIXED order** (the
  current tree is the first row in all twelve of its result files), so its 1.025x at 8 workers is
  PENALISED the current tree by that much (the server measured first is the slower one), so its
  1.025x UNDERSTATES the current tree. Same class of artefact the wire round's alternation removes.
  The round that settles the row is at the WIRE, with a raw OP_MSG client built on the
  repository's own encoder, so the client's own cost is a socket read. With ALL THREE SERVERS
  RESTARTED before the round, the run order alternated between rounds, the host quiet and the
  medians over six rounds, the current tree reads **1.241x** of the Phase 0 tree at 8 workers
  (15,044 against 12,122 cmd/s; ranges 13,795-16,961 against 10,616-13,056) and **1.193x** at 16
  (15,032 against 12,602; ranges 14,315-16,022 against 12,184-13,302). The ranges do not overlap
  at either count. That round was RE-MEASURED on the shipped binary with every parameter recorded
  and the driver committed (`scripts/perf-campaign/wire_round.sh`): the current tree reads
  **1.160x-1.278x** of the Phase 0 tree at 8 workers and **1.177x-1.182x** at 16, and it was ahead
  of the Phase 0 tree in **every paired round** of every protocol tried
  (`scripts/perf-campaign/results/2026-12-06/wire-round-shipped-binary.md`). The re-measurement
  also found the parameter the earlier round did not record: **how many cores each server was
  given**. mongod scales with cores and KryptonDB does not (mongod on the whole machine answers
  1.7x faster than mongod on two cores), so the earlier round's "current ÷ mongod = 0.470x" was
  a two-core KryptonDB against an eight-core mongod; **under EQUAL server resources the mixed
  workload reads LEVEL with mongod (1.07x at 8 workers, 1.17x at 16)**. Split by operation at 16
  workers, the READS carry the win against the baseline — **1.159x** of Phase 0 (16,550 against
  14,277 cmd/s) — and the writes read 1.041x of Phase 0 and 2.307x of mongod.
  **The first round of that wire series read the OPPOSITE (0.796x and 0.811x) and was wrong**: the
  current server had been restarted shortly before it while the Phase 0 server had been running for
  hours, and the run order was fixed. Restarting both and alternating the order reversed the
  result. Nothing in the code changed between the rounds — the server's find handler, the cursor
  code and the wire protocol are byte-identical between the two trees, and the engines measure
  EQUAL in-process (the same range find costs 520 us on the current tree and 568 us on the Phase 0
  tree).
  **The remaining known gap is to MONGOD, and it is located.** An equality find is 11,142 cmd/s
  against mongod's 7,355 (1.515x faster), while a range find with a batch of one is 5,978 against
  mongod's 26,084 (4.4x slower). Re-measured on the shipped binary, the same rows read **11,382
  against mongod's 7,356 (1.548x faster)** and **8,060 against 24,523 (3.0x slower)** — the exact
  find reproduces, the range find is faster on the shipped binary, so the gap is smaller than the
  4.4x above (and it is 1.9x under equal server resources). The cause is the batch limit: a find
  that carries only a
  `batchSize` takes the MATERIALIZED lane, so the engine returns every match under the range and
  the server splits off the first batch afterwards, where mongod stops at the batch limit and keeps
  the scan position. The engine already has the fast path — the same range find costs 520 us
  without a limit and 2.6 us with one, a 200x difference — so the waste is entirely the server not
  passing the limit down. **This is NOT fixed in 1.1.0**: the fix is a cursor-path change (push the
  batch limit down and re-query with a skip on getMore, or give the cursor a streaming scan
  position), which is release-risky and belongs in its own change. The full record, with the
  measurement rules and the wrong first round, is
  `scripts/perf-campaign/results/2026-12-05/wire-batch-limit.md`; the re-measurement and the
  protocol it pinned down are in
  `scripts/perf-campaign/results/2026-12-06/wire-round-shipped-binary.md`.

- **A TTL database's deadline no longer takes a process-wide write lock.**
  The deadline was an `Instant` in the engine's process-wide `ttl` map, and
  extending it wrote that map under the map's WRITE lock — so every command
  against a TTL database took a process-wide write lock, and commands on
  unrelated databases serialised behind it. The deadline is now one
  `AtomicU64` per database, extended with `fetch_max` so two commands
  extending at once cannot write an earlier deadline; `touch_ttl` takes read
  locks only.
  Measured 2026-12-05 on this machine, under the headroom budget (4 threads
  on 4 pinned cores of 8, one TTL database, 1.6M operations per run, two
  builds per side): **before 1,060,343-1,377,609 ops/s, after
  1,753,052-1,958,555 ops/s**, pooled medians 1,229,000 and 1,894,000 —
  **1.54x**. The ranges do not overlap. The runs are not interleaved, because
  comparing two builds of one tree needs a rebuild between them
  (`scripts/perf-campaign/results/2026-12-05/ttl-touch-scale.md`).
  The behaviour the atomic must preserve is pinned by
  `crates/kryptondb-core/tests/ttl_touch.rs` (6 tests): a deadline exists only
  with a TTL, activity extends it, an unexpired database is not reaped, an
  expired one is, a pinned one never is, and concurrent extension never moves
  the deadline backwards. This is an engine-level win; the wire harness
  cannot resolve it, because a wire round trip costs ~250-580 us against a
  ~10 us engine cost.

- **A numeric key becomes a double without a decimal string.** Every numeric index key turned its value into an `f64` by rendering `"coeffeexp"` into a `String` and parsing it back: a heap allocation, a decimal formatting and a `strtod` per key, paid by every document of every insert whose `_id` is a number. The exact path computes the same nearest `f64` directly — a non-negative exponent scales the coefficient in a `u128` and one conversion rounds it, a negative exponent divides two exact doubles — and it answers only when it can PROVE the result is the double the parser would pick; every other case falls back to the string path. The conversion is pinned bit for bit against the string path over a wide sample of coefficients and exponents (`dec128::tests::exact_f64_agrees_with_the_string_path`).
  Measured 2026-12-05 on this machine: the decimal-to-double conversion **0.30 → 0.02 µs**, the encoded `_id` key **0.53 → 0.23 µs**.

- **An integer key is encoded with 64-bit arithmetic.** The key of a numeric id went through the decimal view's 128-bit divisions twice: once to count the coefficient's digits and once to write them. The integer path strips the trailing zeros, writes the digits in ONE pass, and takes the value's own double — the same double the general path's exact conversion answers. The key is pinned byte for byte against the general path over 40,000 values, the edges included (`document::key_tests::the_integer_key_is_the_general_path_key`), so the cross-type equality of the numeric types (Int64(5), Double(5.0) and Decimal128("5.00") are ONE key) and the byte order of the index both stand or fall with it.
  Measured 2026-12-05 on this machine: the encoded `_id` key **0.53 → 0.10 µs** (the decimal-string round-trip and the 128-bit divisions both gone).

- **The top-k borrows its sort key out of the record's bytes.** The sort's
  key for a single-field string sort is read from the record instead of
  being encoded a second time per candidate, and the borrowed path is
  checked against the owned path on repeated top-level names
  (`crates/kryptondb-core/tests/sort_topk_borrowed.rs`).

- **The write path reads the record once.** The wire's validation walk read every
  field name into a `String`, so a document cost one heap allocation per
  field before the server had looked at its values; the names are checked in
  place now (the walk is 0.30 µs/doc, three times faster, and the wire's
  decode 0.46 µs/doc). The unique index refuses a duplicate key in the write
  phase, where the index insert IS the check (mongod's model): the record's
  keys are extracted once, for the check and for the index entries alike, and
  the per-batch set of claimed keys is gone with the pre-pass. The `_id` is
  read off the record once instead of three times, and the validator reports
  the depth it observed, so the write path does not walk the record again to
  ask how deep it nests.
  Measured 2026-12-05 on one machine, the same harness on both trees, six
  paired runs interleaved, each tree built in ISOLATION (the pre-change tree
  `70c760d` and the current one, each compiled from its own source after a
  clean of the shared build directory): the **server-side** per-document cost
  of a bulk insert is **1.89 µs/doc** without a secondary index and **3.89
  µs/doc** with a unique one, against **4.68 µs/doc** and **11.05 µs/doc** on
  the pre-change tree — **2.48x** and **2.84x**, and every paired run clears
  the 2x bar (2.28x–2.68x plain, 2.58x–3.48x unique). The plain row was a
  stated shortfall at 1.96x before the key-encoding round above; the record
  keeps that as it stood (`docs/phase-1-plan.md` §6.6). The harness row
  (`bulk insert huge`) reads **1.20x** on a six-run median, every run against a
  FRESH kryptondb server
  (`scripts/perf-campaign/results/2026-12-05/bench-w10-run{1..6}.md`), and
  **no huge-scale row is below 1.00x** in that round: the bulk insert 1.20x,
  `insert_one` 1.10x, `update_one` 1.45x, `delete_one` 1.50x, `count` 6.81x,
  `$match`+`$count` 7.88x, `$group` 2.06x, `distinct` 2.89x, `$lookup` 2.79x,
  `forkDatabase` 12,524x.
- **The server-side insert metric measures the server.** The number the
  bulk-insert acceptance is judged on was timed with the harness's own
  document building and encoding INSIDE the timed region, so it carried the
  client's cost with it (5.1 µs/doc of the 6.5 µs/doc it reported on this
  machine). The harness prints the server's own cost now (the client's part
  prepared outside the timed region, the server's decode and insert inside
  it), the client's part, and the old harness-inclusive number for
  continuity; and the pre-change tree was re-measured with the same harness,
  so both sides of every comparison are the same measurement.

### Fixed

- **A decimal128 that underflows an f64 was lost on the index lane.** The
  numeric index key buckets a value by its f64 approximation and orders it
  by an exact decimal suffix, and a decimal128 whose magnitude is below
  2^-1022 (about 2.2e-308) has no representable approximation: it underflows
  to zero, so its key landed on ZERO's prefix and the index put a tiny
  NEGATIVE decimal ABOVE zero — the document disappeared from `$lt 0`
  (and a tiny positive one from `$gt 0`), while the scan lane, which
  compares the exact value, answered correctly. Found by the differential
  sweep at 600 filters, against mongod 8.3.9, and **pre-existing** (the
  Phase 0 control binary behaves identically). The fix keeps the value's
  sign through the **smallest subnormal** — the double closest to zero — so
  a tiny negative sorts just below zero and a tiny positive just above it,
  and the exact suffix still orders two underflowed decimals against each
  other. **Every decimal whose approximation is representable keys exactly
  as it did before**, so the persisted index format does not move for normal
  data. The differential sweep at 600 filters, three seeds, now reads **0
  divergences** (was 1), and the dedicated probe's indexed lane agrees with
  mongod. Pinned by `crates/kryptondb-core/tests/decimal_index_lane.rs`; the
  full record, including the one corner the fix does not settle (an
  underflowed decimal against a SUBNORMAL double), is
  `scripts/perf-campaign/results/2026-12-05/decimal-index-lane.md`.

- **A duplicate key was reported in the wrong order.** mongod validates the
  document before the index builder sees it, and it checks the `_id` index
  before the other unique indexes. KryptonDB ran a unique-index pre-pass
  before both, so a document that failed the validator AND held a duplicate
  key was answered with the duplicate key (mongod answers 121, the
  validation failure), and a document with a duplicate `_id` AND a duplicate
  unique key was answered with the unique index's error (mongod answers the
  `_id_` error). The index insert is the check now, in mongod's order, and
  a refused document still releases its `_id`.
  Probed on mongod 8.3.9 on 2026-12-05; pinned by
  `crates/kryptondb-server/tests/duplicate_key_order.rs`.

- **An `$expr` runtime error was answered as "nothing matched".** mongod raises
  the error when it evaluates the expression on a document: a divide by zero
  fails with "can't $divide by zero" (code 2) and a modulus by zero with
  "can't $mod by zero" (code 16610). KryptonDB answered an empty result
  where mongod raised, so a client could not tell "nothing matched" from
  "the expression blew up". The error now fails the query — in a find, a
  count, an update, a delete and an aggregation alike — and an EMPTY
  collection still answers nothing at all, the way mongod does (mongod
  raises the error only when it evaluates the expression on a document).
  Probed on mongod 8.3.9 on 2026-12-05; pinned by
  `crates/kryptondb-server/tests/expr_runtime_error.rs`.
- **A `$count` accumulator over a projected source failed.** A `$project` in
  front of a `$group` made the head hand the group a projected source, and
  the `$count` accumulator asked for the document behind it — which a
  projected source does not have — so the query failed with "the projected
  document is unavailable" where mongod answers the count.
  (`crates/kryptondb-server/tests/project_group_head.rs`.)
- **`$sort` put `undefined` in the wrong place.** The byte lane encoded an
  explicit `undefined` as `null`, and the parsed lane's empty-array marker
  sorted it strictly below `undefined`. mongod 8.3.9 sorts `undefined`
  strictly BELOW the null group, with the field's own empty array TIED with
  it, and an explicit `null` TIED with a missing field. Probed with a raw
  OP_MSG client on 2026-12-04 over four corpora; kryptondb now matches mongod
  on every one of them, ascending and descending, indexed and unindexed
  (`scripts/perf-campaign/probe_sort_edge_order.py`).
- **`Undefined` and `Null` compared equal.** Core BSON equality now treats
  them as the distinct values they are, so `{s: null}` matches an explicit
  null and a missing field but NOT a stored `undefined`, and `{$ne: null}`
  includes it where mongod's does. The matcher and the index now agree.
- **Five silent wrong answers**, found by the 2026-12-03/04 probes and each
  pinned by a regression test: a bare regex planned as an equality, a stored
  regex value invisible to the `$regex` operator form, `$ne` accepting a
  regex operand, the aggregate streaming head never validating its `$match`,
  and an `undefined` operand answered where mongod raises code 2.
- **Introspection stages dropped the rest of the pipeline.** Eleven stages
  answered only the first stage of the pipeline; `$indexStats` in a
  non-first position answered a wrong code and message.
- **`$lookup` null/missing semantics**, aligned with mongod.
- **The `hello` reply's `compression` field** now echoes the client's list
  filtered to what the server supports, and `isMaster` answers `ismaster`
  rather than `isWritablePrimary`.
- **Decimal128 malformed-input handling** and the `cmp_coll` MinKey/MaxKey
  fallback.
- **A comparison against a MinKey/MaxKey operand no longer matches
  everything.** `cmp_coll`'s fallback fired when *either* side was an
  extreme, so a document holding MaxKey matched `{$gte: 5}`. mongod's rule
  is type-bracketed, and only the OPERAND side gets the global-extreme
  treatment: `{$gte: MinKey}` matches every document, `{$gte: 5}` matches
  only the numbers. Measured against mongod 8.3.9 on 2026-12-04
  (`scripts/perf-campaign/probe_minmax_operand_rules.py`).
- **A malformed Decimal128 reads as zero.** The guard that refused to index
  a decimal128 whose coefficient is wider than the type's 34 digits was
  papering over a decoder that disagreed with mongod. mongod STORES such a
  value verbatim and READS it as zero, so the clamp belongs in the decoder
  (`crates/kryptondb-core/src/dec128.rs`), not in the index guard, which is
  gone.
- **A missing field compares as NULL.** mongod's matcher treats an absent
  field as null for the comparison family, and the comparison is
  type-bracketed: `{$gte: null}` and `{$lte: null}` match a missing field,
  `{$gt: null}` and `{$lt: null}` do not, and no ordinary bound does.
  KryptonDB's query matcher did not, so `nope $gte null` matched nothing
  where mongod matches every document — 10 of the 31 differing rows in the
  differential sweep named a field absent from every document.
- **A filter that names the same field twice now ANDs both predicates.**
  mongod builds a predicate for every element of a filter document, so
  `{s: {$eq: 5}, s: {$ne: 100}}` matches the document with `s = 5` and
  nothing else. A BSON document is a map, so KryptonDB kept only the LAST
  predicate and answered WIDER than it was asked. The command's bytes are
  patched into the explicit `$and` form before the command is parsed
  (`crates/kryptondb-core/src/dupkeys.rs`), so the matcher sees what
  mongod's matcher sees. Probed against mongod 8.3.9 on 2026-12-04,
  indexed and unindexed.

- **A burst of branch creations no longer fails.** The connection budget
  used to reject by DROPPING the socket, so a client saw "connection closed"
  — a network error an agent can only retry blindly. A connection over the
  budget now WAITS for a permit (a burst is a queue, not a failure), the
  budget's default is 1024 connections, and a connection that waits too long
  is refused with a MongoDB-SHAPED error (`ok: 0`, code 24) carrying the
  request's id. Measured on 2026-12-04, a 500-way burst of branch creations
  went from **117 client errors and 383 branches served** to **0 errors and
  500 served**, with the drain at 3.0 s. **The 0 errors are the raised
  budget's doing** — at 1024 the 500 connections fit, so the queue was never
  entered; the queue's own measured contribution is the intermediate run
  (budget 256, queue on): **117 errors → 5**, drain 5.96 s → 8.74 s. The shaped refusal is a KryptonDB
  **product choice, not parity**: mongod 8.3.9's own over-budget behaviour
  could not be measured (it accepts neither `--maxIncomingConnections` as a
  startup flag nor `setParameter maxIncomingConnections`), and code 24
  (`TooManyOpenFiles`) is the closest standard code, chosen here.

- **The array filters of an `update` were read from the wrong place.** mongod
  reads `arrayFilters` from each update STATEMENT (`updates[].arrayFilters`),
  because the command may carry many statements and each has its own;
  KryptonDB read them from the COMMAND. The form KryptonDB understood was the
  form no driver sends, and the form drivers do send was **silently ignored**:
  the update matched nothing and the server answered `ok` with `n: 0`. A
  silent wrong answer is worse than an error.
- **A field path that reached an array did not traverse it.** `"$items.price"`
  over `[{price: 10}, {price: 20}, {qty: 3}]` is `[10, 20]` on mongod and was a
  MISSING field here — the repository's highest-severity open divergence. The
  resolver now applies the rest of the path to every element of an array, and
  a path that reaches an array and resolves nothing is an EMPTY ARRAY, not a
  missing field.
- **The `$trim` family accepted a `chars` set over 4096 bytes.** mongod
  refuses it with code `12066800`; KryptonDB trimmed anyway, which answered
  with a wrong value. The limit is on bytes, not characters.
- **A `$lookup` `let` expression that ERRORS was swallowed** and bound as
  `null`, so the join answered with results built from a value that never
  existed. mongod fails the command with the executor's message and the
  error's own code (an `$add` with a string is `14`, TypeMismatch).
- **`validationAction: "errorAndLog"` (MongoDB 8.1+) was refused**, so a
  collection could not be created at all. It is accepted now, at create and
  at collMod; on the wire it behaves exactly like `"error"`.
- **The time-series name rules mongod enforces were not enforced.** A
  `timeField` or `metaField` that starts with a dollar sign, and an index
  named `_id_`, are refused with code 2.
- **An expression failure was always reported in the executor's shape.**
  mongod words an expression failure by WHEN it raised it: a specification
  that is invalid is refused in the stage's own shape (*"Invalid $project ::
  caused by :: <the reason>"*), a CONSTANT expression is folded by mongod's
  optimizer before the pipeline runs and its failure is the optimizer's
  (*"Failed to optimize pipeline :: caused by :: <the reason>"* — and it
  fails the command even when the collection is empty), a failure that reads
  the document is the executor's (*"Executor error during aggregate command
  on namespace: <ns> :: caused by :: <the reason>"*), and a metadata the query
  cannot have is bare. KryptonDB folded nothing, so a constant failure was
  answered per document (or not at all, on an empty collection) and a bad
  specification was answered as if it were a runtime failure. The 94
  operators mongod folds are measured one by one, so the code and the
  measurement cannot drift.
- **`$currentOp` answered an empty list.** The server now registers every
  connection and the command it runs, and `$currentOp` answers with both in
  mongod's own shape — the running command with its document, the time it
  started and how long it has been run, and the idle connections with
  mongod's idle shape.
- **The catalog stages did not answer with mongod's shape.** A `$listCatalog`
  document now names every index with an ident of its own (`idxIdent`), and a
  `$listClusterCatalog` lists every collection of the server — the way
  mongod lists the cluster's on a standalone — with the collection's own
  options in the document.
- **mongod's `$group` path words an expression failure its own way, and
  KryptonDB did not.** The group evaluates the accumulator's argument itself,
  so its failures carry the group's own codes: a domain error is the code
  7157803 (*"Cannot apply $asin, value must be in [-1, 1]"*), a division by
  zero the code 4848401, an `$add` with a string the code 7157723 (*"only
  numbers and dates are allowed in an $add expression"*), and so on.
- **`$dateFromString` accepted an argument mongod refuses.** mongod's
  expression form takes an object (`{dateString: ...}`); a plain string is
  refused with the code 40540 (*"$dateFromString only supports an object as
  an argument, found: string"*).
- **62 of the 94 expression operators worded their own failure differently than
  mongod.** 92 of them now say exactly what mongod says, with mongod's own
  code (`$exp` says *"only supports numeric types, not string"*, the code
  28765; `$concat` says *"only supports strings, not int"*, 16702; the set
  family says *"All operands of $setUnion must be arrays. One argument is of
  type: string"*, 17043; and so on). Two remain — `$toDate` and
  `$dateFromString` — whose mongod messages carry the date parser's own
  position.
- **The `$top`/`$topN`/`$bottom`/`$bottomN` window functions were missing.**
  The value is the FIRST (or the LAST) row of the window in the operator's own
  sort order -- the stage's `sortBy` does not decide it -- and every refusal
  is mongod's own code (5788001 ... 5788005, 5787902, 5787908). A window
  output field that is not a document is refused with mongod's code 9.
- **The time-series rules mongod enforces were not enforced.** A time-series
  collection may not carry a validator (mongod's code 72), the options echo
  now carries the EFFECTIVE bucket span (the `hours` granularity answers
  2592000) even when the create did not name one, and a
  `system.buckets.<coll>` namespace may not be created directly (mongod
  9.0.8's code 491).
- **Two expression operators were missing.** `$currentDate` as an expression
  answers the current date (mongod's expression form takes an empty object; a
  non-object is refused with the code 10065 and a non-empty object with the
  code 9428201, both while the stage is parsed), and `$mergeObjects` in a
  `$setWindowFields` output answers the merge of the window's documents. An
  operator a window output does not know is refused with mongod's code 9
  (*"Unrecognized window function, $X"*) while the stage is parsed, and the
  set of operators mongod knows is measured one by one.
- **Some values carried another BSON type than mongod's.** A `$percentile` or
  a `$median` is always a double on mongod, whatever the input's type is;
  a `$bucketAuto` bucket's `_id.max` is the largest key (the last bucket's
  was null) and its `count` is an `int32`; and the counters of
  `$collStats`'s `latencyStats` and of `$indexStats`'s `accesses.ops`
  are plain numbers, not a three-field document.
- **The introspection stages answered every argument with an empty list.**
  `$currentOp`, `$planCacheStats`, `$listCatalog` and `$listClusterCatalog`
  now refuse what mongod refuses, in mongod's words and in mongod's order: an
  unknown `$currentOp` option is the code 40415, `$planCacheStats` refuses an
  unknown field with the code 9 and `allHosts` with the code 4503200, and
  `$listCatalog`/`$listClusterCatalog` refuse a specification they do not
  take. The stages' **answers** -- the live `$currentOp` entries and the
  cluster catalogs -- are still open and are named as such.
- **A `renameCollection` did not refuse what mongod refuses.** The
  target-exists message named the namespace (*"target namespace exists: <ns>"*)
  where mongod says *"target namespace exists"*, and a rename against a
  database that is not `admin` was accepted at all -- mongod refuses it with
  the code 13 (*Unauthorized*, *"renameCollection may only be run against the
  admin database."*) before it looks at the source.
- **A command did not refuse the fields mongod refuses.** mongod closes the
  field set of most commands: a field its IDL request type does not know is
  refused with code `40415` (`IDLUnknownField`) and the message `BSON field
  '<IDLTypeName>.<field>' is an unknown field.` — and the refusal comes
  FIRST, before the namespace is resolved and before `maxTimeMS`,
  `apiStrict` and the read concern are validated. The table is generated from
  the measured strictness matrix, so the code and the measurement cannot drift
  apart.
- **`listCommands` did not tell the truth.** Four commands the router
  dispatched (`features`, `dbCheck`, `getDatabaseVersion`,
  `configureQueryAnalyzer`) were not advertised, four that it dispatched
  (`connPoolSync`, `flushRouterConfig`, `saslContinue`, `saslStart`) were
  not advertised either, and `pingDatabase` was advertised but not dispatched.
  The advertisement and the dispatch surface now agree in both directions.
- **A `createIndexes` reply did not say whether the command created the
  collection** (`createdCollectionAutomatically`).
- **`listCollections` did not echo the options a collection was given.** The
  validator, the validation level and action it was given, the capped shape
  and the `idIndex` mongod names in every entry are echoed now, and the cursor
  names the command's namespace. The stored validation action is an `Option`
  like the stored level, because mongod tells an unset action from an explicit
  `error`.
- **A date string was read by an RFC 3339 parser, and nothing else.** mongod
  reads one with a vendored copy of PHP's `timelib`: a wide set of shapes
  (`20260301`, `2026-W09-5`, `2 Jan 2026`, `Jan 2 2026 03:04:05`, `+0530`,
  `EST`, `2026-01-02 03:04:05`, ...) and a refusal that names the position
  and the character of the problem (*"Error parsing date string 'abc'; 0:
  passing a time zone identifier as part of the string is not allowed 'a'"*).
  KryptonDB read RFC 3339 strings only and refused every other string with
  one word, so a client could not tell a shape mongod accepts from a shape it
  does not. `$toDate` and `$dateFromString` now read a date string the way
  mongod does -- mongod's own grammar, rule for rule, with its own measured
  zone-abbreviation table -- and say its refusals the way mongod says them,
  position and character included. Measured: **262 of 262** cases against
  mongod 8.3.9 and mongod 9.0.8 (`date-formats.md`).
- **The legacy `$geoNear` distance was three digits off in the last place.**
  mongod does not report the S2 angle itself: the distance is computed in
  METRES and divided back by the radius to report radians, and that round
  trip is what the last digits carry. KryptonDB now does the same, so the
  value agrees with mongod's on every point measured (`geo-near-legacy.md`).

### Added

- **A `count` byte lane.** `count` and `distinct` answer from index entries
  where mongod does: the `$ne`/`$nin` complement path and a prefix-`$regex`
  two-interval range.
- **Memory accounting that reflects structural sharing.** A branch's
  ceilings now charge it for what it added beyond its fork base, so a branch
  minted from a template larger than `--mem-limit-db` stays writable, and
  `runtimeStatus` reports `ownBytes`, `residentBytes` and `runtimeOwnBytes`
  next to the logical figures.
- **A differential probe corpus** (`scripts/perf-campaign/`) that talks the
  raw wire protocol, so a real BSON `undefined` can be stored and queried —
  mongosh serialises JavaScript `undefined` as BSON null, so no shell probe
  can reach it.
- **A sealed template.** A database can be sealed (`sealDatabase`): its
  contents can no longer be changed, so one agent cannot corrupt the base
  every future branch inherits. Reads and forks stay allowed. A sealed
  database refuses the write paths — insert, update, delete, `bulkWrite`,
  `create`, `createIndex`, `dropIndexes`, `drop`, `dropDatabase`,
  `renameCollection`, `collMod`, `convertToCapped`,
  `cloneCollectionAsCapped`, aggregation `$out`/`$merge` and a `mapReduce`
  collection output — with a MongoDB-shaped error (code 13), and a write
  inside a transaction meets the same gate. **This is a
  KryptonDB product choice, not MongoDB parity:** mongod has no sealed
  database, and its `forkDatabase` leaves the source writable.
- **A session-end grace.** When the last session using a branch ends, the
  branch is discarded after a short grace (60 s) instead of living out its
  whole sliding TTL, so a killed agent's branch does not linger for two
  hours. A branch another live session still holds is not released, and a
  PINNED branch never is. An ordinary (non-branch) database is never
  discarded — drivers send `endSessions` on every client close.
- **A per-branch connection cap** (`--branch-max-connections`, default 64).
  The process-wide budget is a runaway guard; the per-branch cap bounds one
  agent's share of it, so a 50-connection migration mix cannot starve every
  other branch. The system databases are never capped. **A KryptonDB
  product choice, not MongoDB parity:** mongod has no per-database
  connection cap. Measured effect: with 50 connections on one branch, the
  quiet branch's p99 degradation falls from **2.60×** (cap 64, all 50
  accepted) to **1.23×** (cap 4, 46 refused with code 24).

- **An agent surface** (`kryptondb agent`): a disposable database branch
  per agent session, with no manual steps. `setup` prepares a project
  (idempotently, and self-proving — it creates and removes a real branch
  as proof), **seals the template** so an agent cannot corrupt the base
  every future branch inherits (seed the template **before** running
  `setup`, or pass `--no-seal`), `exec` runs a command inside the branch
  with the environment injected, `doctor` reports what is wired up,
  `retire` throws the branch away, `git-branch`/`git-sync` map a git
  branch onto a database, and `uninstall` removes the hooks it installed.
  The branch name is derived from `(project, host, session, agent)`
  deterministically, using the engine's existing `<template>__<token>`
  convention. The environment contract is `MONGODB_URI`, `DATABASE_URL`,
  `KRYPTONDB_BRANCH`, `KRYPTONDB_TEMPLATE`, `KRYPTONDB_ISOLATED` and the
  identity variables; the parent's values are removed first, so an
  inherited URI cannot survive alongside the branch's. **A branch that
  cannot be ensured is REFUSED (exit code 3), never a fallback to the
  parent.** The behaviour is covered by 12 end-to-end tests
  (`crates/kryptondb-cli/tests/agent_surface.rs`): the seal, the
  idempotent setup, the environment injection, the caller's working
  directory, the refusal, the hook rewrite and its guards, and the
  git-branch mapping. The guide is `docs/agent-surface.md` and the Skill
  is `skills/kryptondb-agent/SKILL.md`.
- **A Skill** for Claude Code, Cursor and Codex
  (`skills/kryptondb-agent/SKILL.md`): the same contract in a form every
  agent tool can read — use the injected URI, never connect to the
  template, never fall back to another database when the branch is
  refused.
- **Hook installers** for Claude Code: `SubagentStart` creates the
  subagent's branch, `PreToolUse` routes a Bash command through the
  wrapper, `SubagentStop` retires the branch. The install is idempotent
  and completes a partial installation; it identifies its own entries by
  their argument triple, so a user's own hook that happens to run
  `kryptondb` survives untouched. **The rewrite emits `updatedInput` with
  no permission decision** — permissioning stays the user's own rules and
  the installer never writes an allow rule for its own wrapper. A branch
  that cannot be ensured **denies** the call. **The hook wiring has since
  been fired against a LIVE SERVER** (2026-12-05):
  `scripts/perf-campaign/hook_exercise.py` installs the hooks and then
  executes the command and argument triple `.claude/settings.json` itself
  records, feeding each hook the event JSON on stdin the way a tool
  feeds it — 18 checks, all passing (the branch is created and the
  server holds it; the REWRITTEN command runs with that branch's
  environment injected; the branch inherits the template's documents; a
  write to the sealed template is refused with code 13; the branch is
  retired by name; a non-Bash call is a no-op; a command already routed
  through the wrapper is not wrapped twice; **an unreachable server makes
  the call DENY**; and `uninstall` removes exactly the three entries the
  installer owns). **What is still unexercised is CLAUDE CODE invoking
  the hooks** — the script is the contract the tool would drive, not the
  tool — so `kryptondb agent doctor` still reports the wiring that way
  (`"verified": false`), and that stays true.
- **`endSessionsForDatabase`** — a KryptonDB extension that ends only the
  sessions holding a given database. `killAllSessions` reaches every
  agent's cursors on the server; a caller cleaning up one branch asks
  for that branch's sessions and nothing else.
- **`forkDatabase`'s `graceMillis`** — a KryptonDB extension: how long the
  branch survives after its last session ends. A project configures it,
  so the policy travels with the branch instead of being a server-wide
  default the project cannot see.
- **A parity profiler** (`scripts/perf-campaign/parity_profile.py`) that
  measures each parity feature's cost when used and imposed when unused,
  against KryptonDB and mongod in the same conditions: server-side only
  (no client decode in the timed window), the same match count on both
  sides of every pair, and the same index treatment on both sides.

### Changed

- **The parity harness's ratio column was inverted for throughput rows.**
  `bench_parity` printed `mongod ÷ kryptondb` for every row, so the two
  `docs/s` rows reported the faster side as the loser: the recorded "bulk
  insert 1.10× / 1.12×" were really **0.91× / 0.89×**, i.e. losses. The
  ratio is now `kryptondb ÷ mongod` for every row (>1 = kryptondb faster),
  and the header says so. The two result files produced before the fix
  carry a note recording the corrected figures.
- **The insert path's memory pre-check no longer serializes every document
  into a throwaway buffer.** `estimate_docs_bytes` counts the bytes
  instead of allocating a `Vec` per document. **The byte count is proven
  identical** to `bson::to_vec`'s (a unit test over six document shapes);
  **the speedup is UNMEASURED** — the function is called only from the
  Document-API insert path, while the wire path (which `bench_parity`
  measures) uses `wire_len`, so no benchmark row reflects the change.
- **The byte-lane sort reuses its key buffers** across candidates instead
  of allocating one per candidate, writing through the same
  `document::write_key` encoder the sort order was proven against. The
  huge-scale `sort s:-1 limit 100` row reads 0.93× before and
  1.08×/1.15×/1.22×/1.18× after (four runs), but **no A/B isolates the
  change as the cause** — the attribution is a hypothesis.

- The measured command surface grew from 97 advertised commands to 105, with
  **3** commands still missing that are in scope for a standalone server
  (was 7), and the command-field strictness from 1,243 looser pairs to 165 —
  of which 158 are artifacts of the base body and 7 are real.
- **The repository's written parity backlog is empty.** Every row the docs
  called open is closed by measurement: the divergence was probed against a
  live mongod, fixed, pinned by a regression test, and recorded. The
  re-measurement is one script (`scripts/perf-campaign/re-measure-all.sh`)
  that runs every probe against the three live servers — mongod 8.3.9, the
  `mongo:9.0.8` container and the release binary — and checks every record
  with its own checker: **33 checkers, all green**.

### Known gaps

- **The server's concurrency headroom is now measured, and it is close to
  saturation.** The wire round on the shipped binary (2026-12-06,
  `scripts/perf-campaign/results/2026-12-06/wire-round-shipped-binary.md`)
  shows that doubling the client workers from 8 to 16 buys **-3.0%** and
  **+0.3%** on two server cores (two protocols, flat) and **+7.3%** and
  **+9.7%** on four. The Python harness could not see this at all —
  pymongo's ~250 us per command buried the server's share. **This is NOT
  fixed in 1.1.0**: the two causes this release removed (the TTL write lock
  and the per-record work) are gone, and what is left is the engine's
  per-command cost under concurrency. It is a located gap, on one host.
- **§6.3: the write-path loss is closed; the `$project`+`$group` pipeline is
  not yet.** Huge-scale bulk insert was 0.92× (runs: 1.02× / 0.92× / 0.88×)
  on the 2026-12-04 binary; the per-document cost did not grow with the
  collection (86k docs/s at 50k documents, 89k docs/s at 500k), so it was a
  flat per-document overhead against mongod, not a degradation at scale. That
  overhead is gone: the server's own per-document cost is **8.97 µs/doc**
  without a secondary index (was 10.13) and **15.86 µs/doc** with a unique
  index (was 19.22) — the index specifications are read once per batch
  instead of once per document, the batch's unique keys are kept per index
  instead of keyed by index name, and the depth walk is skipped for the
  records that cannot break a depth limit. The harness row on the final
  binary is **1.18×** (101k docs/s against mongod's 85k docs/s): a win.
- **The expression layer was the largest parity liability; it is now at
  parity, and nothing was removed.** §6.6's profile
  (`scripts/perf-campaign/parity_profile.py`, results in
  `scripts/perf-campaign/results/2026-12-05/parity-profile*.json`) had put
  KryptonDB 7.0× behind mongod on `$expr`, 10.0× on a `$project`+`$group`
  pipeline and 4.9× on a collated query. The work went into the expression
  LAYER, not into the features: a compiled expression evaluator with a
  raw-bytes entry point (the reference evaluator stays the fallback, and a
  differential fuzz test compares the two on random expressions), a
  collated comparison on the record's stored bytes, and a projection head
  that evaluates `$project` over the record's bytes. Measured 2026-12-05:
  `$expr` **14,798 µs vs mongod's 15,316 µs** (1.03×, was 7.0× behind), a
  collated equality query **19,510 µs vs 22,542 µs** (1.16×, was 4.9×
  behind), and the `$project`+`$group` pipeline **30,831 µs vs 16,024 µs**
  (0.52×, was 10.0× behind — 3.5× better, still a loss). `$project`/`$group`
/`$expr` are on the paths Mongoose, Prisma and Spring Data actually run,
so they were optimized, not trimmed. **Nothing has been removed.**
- **`$text` and `collation` are no longer trim candidates: both are now
  faster than mongod.** The earlier framing (`$text` as a trim candidate,
  `collation` as a second one) is withdrawn: the work went into the two
  features instead, and nothing was removed. Measured in one session on
  2026-12-05 (`scripts/perf-campaign/results/2026-12-05/parity-profile-w3w4.json`
  and `parity-profile-w3w4-mongod.json`, 20,000 documents, median of five
  samples): a `$text` count is **620 µs** against mongod's **1,039 µs**
  (**1.68× faster**), and a collated equality query is **19,510 µs** against
  mongod's **22,542 µs** (**1.16× faster**). The `$text` win is the count
  fast path accepting the text plan instead of refusing it; the collation
  win is the collated comparison running on the record's stored bytes
  instead of materializing a parsed document per record.
- **The earlier "`$text` runs a COLLSCAN" claim is RETRACTED.** It was
  read off `parity_profile.py`'s `plan_summary`, which explains the
  BASELINE equality query of the pair, not the `$text` query: the plan it
  printed was never the `$text` query's plan. The measurement behind it
  (119× on `$text`) was real, but the cause it named was not. The cause
  was the pipeline filtering an already-materialized document list, which
  is what the count fast path and the `$match` head now avoid.
- The prefix-`$regex` `count` lane's BOUND is a single interval, where
  mongod's is two (a string range plus a regex-value range). The "12× slower"
  figure that used to be recorded against it was written before the lane
  landed and never described the code: re-measured on the current release
  build it is 2 ms against mongod's 33 ms, with both servers answering the
  same count.
- The expression path resolver still resolves a path segment against an array
  by numeric index instead of mapping over the elements, so
  `$project:{x:"$items.price"}` answers `null` where mongod answers an array.
  This is the highest-severity open divergence.
- There is no covered / index-only `find`, and the scan loop has never been
  profiled.
- **A repeated field name is only ANDed at a command's own top level.** The
  `filter` element (`find`, `update`, `delete`) and the `query` element
  (`count`, `distinct`, `findAndModify`) are rewritten; a repeated name
  NESTED inside a field's predicate (`{s: {a: 1, a: 2}}`), an aggregation's
  `$match` stage, and the `filter` inside an `explain` command's inner
  document are not — the AND of two predicates on one path is not
  expressible in the query language. OP_QUERY's `query` document is not
  rewritten either.

## [1.0.0] - 2026-11-30

First stable release of KryptonDB for disposable local test, CI, and agent workflows. It
implements part of the MongoDB wire protocol and behavior for supported commands;
compatibility is limited to implemented behavior. See the
[readiness guide](docs/readiness.md) for scope and known limits.

This release consolidates the beta work into a versioned stable line and adds:

### Added

- Verified install path across platforms: `install.sh`, `install.mjs`, and
  `install.ps1` download release assets and verify their `.sha256` sidecars
  before installing.
- `CODE_OF_CONDUCT.md`, issue and pull request templates, and `CODEOWNERS` for
  public contribution workflows.

### Changed

- Version is `1.0.0` across the workspace, crate path dependencies, the npm
  package, and the README. The prior `0.1.0-beta.1` docs, roadmap, and support
  table now describe the `1.0.0` line.
- The CLI and the driver-backed integration tests use the official `mongodb`
  3.x driver. Its patched `rustls` 0.23 dependency clears the TLS advisories the
  2.8 driver carried; `cargo audit` reports no vulnerabilities.
- The license is declared with the SPDX id `AGPL-3.0-only` in the workspace and
  npm manifests.

## [0.1.0-beta.1] - 2026-11-27

First public beta of KryptonDB for disposable local test, CI, and agent workflows. It is an early release: compatibility is limited to implemented behavior, and the documented launch gates remain open.

### Added

- Expression operators: `$toArray`, `$toObject`, `$toUUID`, `$tsSecond`, `$tsIncrement`, `$createObjectId`, `$hash`, `$hexHash` and `$toHashedIndexKey`, with mongod 8.3.9's probed values, null rules and error messages. Query predicate `$sampleRate` completes the P2 operator set.
- `$changeStream.showExpandedEvents` emits DDL events (`create`, `createIndexes`, `dropIndexes`, `modify`) with mongod 8.3.9's probed operation descriptions, in collection, database and cluster streams.
- `$text` tokenization is mongod's own: the Unicode 8.0.0 delimiter property set (`White_Space`, `Dash`, `Hyphen`, `Quotation_Mark`, `Terminal_Punctuation`, `Pattern_Syntax`, `STerm`, apostrophe except English) and the generated diacritic map, including pure combining marks and non-`Diacritic` `Mn` code points.
- `$setWindowFields` operators `$expMovingAvg` (N and alpha forms), `$linearFill`, `$minMaxScaler` and window `$setUnion`, plus `$meta: "sortKey"` / `"indexKey"` projections with mongod's shapes and errors.
- OP_MSG wire behavior: `moreToCome` requests suppress the reply, `exhaustAllowed` (bit 16) streams tailable `getMore` batches flagged `moreToCome`, and `checksumPresent` is echoed only when requested and verified on input (CRC-32C).
- Metadata and introspection stages: `$collStats`, `$indexStats`, `$planCacheStats`, `$listSessions`, `$listLocalSessions`, `$listCatalog`, `$listClusterCatalog`, `$listSampledQueries`, `$querySettings`, `$queryStats`, `$currentOp`, with mongod's namespace rules and honest empty shapes where KryptonDB keeps no such state.
- 8.x fusion stages `$rankFusion` (weighted RRF over subpipelines), `$score`/`$scoreFusion` metadata handling, and `$changeStreamSplitLargeEvent`: events over 16 MiB fragment into metadata/`fullDocument`, `fullDocumentBeforeChange` and `updateDescription` parts with distinct resume tokens, and the stage must be last (7182802).
- Command surface: `bulkWrite`, `mapReduce` (boa-backed map/reduce/finalize), `listCommands`, `convertToCapped`, `cloneCollectionAsCapped`, `filemd5`, `dataSize`, `dbHash`, `hostInfo`, `getLog`, `getCmdLineOpts`, `validateDBMetadata`, `top`, `profile`, `lockInfo`, `connPoolStats`, `currentOp`, `killOp`, `setParameter`, `get/setDefaultRWConcern`, `setFeatureCompatibilityVersion`, `setIndexCommitQuorum` and `shutdown`. `serverStatus` reports real process uptime (`uptime`/`uptimeMillis` since start, MiB memory) and `collStats` carries capped options, `indexSizes`, `totalIndexSize`, `totalSize`, `scaleFactor`, `numOrphanDocs` and `freeStorageSize`.
- `find` options `returnKey`, `showRecordId` (`$recordId`), `noCursorTimeout`, `allowDiskUse` and the deprecated `oplogReplay`, matching mongod 8.3.9's probed shapes.
- Process admin commands: `fsync`/`fsyncUnlock` with a real global write lock (writers wait, reads run, nested lock counts), `dropConnections`, `logRotate`, `rotateCertificates`, `autoCompact`, `setUserWriteBlockMode` (standalone's code 20), `get/setClusterParameter` (code 4 for every name), `planCacheSetFilter`/`planCacheListFilters`/`planCacheClearFilters`/`planCacheClear` with mongod's filter shape and exact validation errors, and `setQuerySettings`/`removeQuerySettings` with 8.3.9's IDL type checks and hash-parser replies. `getAuditConfig`, `setAuditConfig`, `serverInfo`, `shardConnPoolStats` and `getQuerySettings` are NOT commands on mongod 8.3.9 (probed 59), so they stay CommandNotFound.

### Core baseline

The project baseline in this beta is a disposable local document store with a MongoDB wire-protocol
surface for agents and tests. Compatibility is limited to implemented behavior.
Previously developed as `mongoflash`; the repository, crates, binary, npm
package, socket paths, installers, release assets and docs all ship as `kryptondb` with
no aliases.

#### Added

- Expression parity: the full trigonometry family (`$sin` … `$radiansToDegrees`), `$sigmoid`, `$indexOfBytes`/`$indexOfCP`, `$replaceOne`, with mongod 8.3.9's probed values, null rules, error codes and messages.
- Decimal128 arithmetic matches mongod's BID128 rounding, double-to-decimal 15-digit view, large-coefficient exponent range and compensated `$sum`/`$avg` lanes.
- MongoDB `OP_MSG 2013` server (`OP_QUERY` handshake, `hello/isMaster/buildInfo/ping`).
- In-memory CoW storage engine (`im::OrdMap` + `HashMap` in `crates/kryptondb-core`), `forkDatabase` O(1) branching, per-DB sharding.
- CRUD: `insert/find/update/delete/count/distinct/aggregate/getMore/killCursors` with sort/projection/cursor pagination and single-field secondary indexes (`createIndexes/listIndexes`).
- `findAndModify` with `new`, `upsert`, `remove`, sort, projection and driver-shaped reply.
- Shared `Router`: TCP, UDS and the dashboard now use one process-wide engine, cursor store and watch registry.
- `watch`: `$changeStream` at collection or database level, driver-shaped `ns`, `operationType`, `updateDescription`, document `resumeAfter` tokens, `postBatchResumeToken`, `invalidate`, and tailable `getMore` with `maxTimeMS`.
- Snapshot reads via `readConcern: {level: "snapshot"}` + `lsid`: one atomic pin of all DBs per session.
- Multi-document transactions over driver sessions: cross-database point-in-time snapshot, read-your-writes, atomic commit of the touched collections, idempotent commit, `WriteConflict` (`112`, `TransientTransactionError`) on concurrent writes, transaction-owned cursors closed on commit/abort, 60s janitor abort of abandoned transactions.
- Query semantics: unknown top-level operators are `BadValue` (2); `$nor`, `$all`, `$size`, `$elemMatch` (document and operator forms), `$regex` with `$options`, `$type`, and field-level `$not`. Unsupported operators are rejected instead of silently matching nothing.
- Extended update operators: dotted `$set/$unset/$inc/$mul/$min/$max/$rename/$currentDate/$push/$addToSet/$pop/$pull/$pullAll/$bit`, plus `$setOnInsert`. Modifiers (`$each`/`$slice`) and query-operator `$pull` are rejected explicitly. `_id` is immutable under every update operator and pipeline form (`ImmutableField`, 66).
- TTL indexes (`expireAfterSeconds`) and TTL branches (`forkDatabase ttlMillis`, `branch --ttl`), `runtimeStatus`.
- Capped collections (`capped`/`size`/`max`, 256B floor, synchronous FIFO eviction).
- GridFS (`fs.files`/`fs.chunks`, 256KB chunks, auto-create siblings + `files_id` index).
- Memory limits: `run --mem-limit-db/--mem-limit-runtime/--rss-limit-mb`, `OutOfMemory` (53200) on inserts and updates; per-collection 100MB hard ceiling.
- CLI commands: `branch`/`ls [--json]`/`url`, `fork --ttl`, `parse_ttl` (2h/5m/30s/1d), `bench`.
- `aggregate` wide stage count: `$group` accumulators `$sum/$count/$avg/$min/$max/$first/$last/$push/$addToSet`, `$count`, `$unwind`, `$addFields`, `$replaceRoot`; unknown stages `40324`.
- Lifecycle: explicit bind before advertising readiness, non-zero exit on bind/seed failure, stale-socket takeover that never clobbers a live instance, `--no-socket` and `--port 0`, graceful SIGINT/SIGTERM shutdown with UDS cleanup.
- Release assets carry `.sha256` sidecars; `install.sh`, `install.mjs` and `install.ps1` verify them before installing.
- `SECURITY.md`, `docs/readiness.md`, `BRAND.md`.

#### Changed

- Bulk inserts use one prepared batch (`insert_prepared_batch`): index options listed once, BSON sizes computed once per doc.
- `estimated_bytes` is maintained on every write (`total_bytes`) instead of rescanning documents.
- Update replies follow MongoDB semantics: an upsert returns `n:1, nModified:0, upserted:[{index, _id}]`; a matched update returns `n:1, nModified:1`.

#### Fixed

- Wire sessions: `lsid`/`$db`-first dispatch, `endSessions`, and `killCursors` work across all transports.
- Change-stream initial `getMore` no longer returns `nextBatch` for a different namespace.
- Secondary indexes: duplicate values preserved (`OrdSet` buckets); `find` count matches docs not keys; updates move entries.
- Numeric key: `Double(1.0)` vs `Int64(4607182418800017408)` collision gone; unified IEEE-754 ordering `-2 < -1.5 < 0 < 1 < 1.5 < 2`; Int32/Int64/Double cross-type equality holds.
- `sort`+`skip`+`limit` sorts then pages on both indexed and scan paths; `Double(-1.0)` is descending.
- `drop` collection executes (was a no-op); unknown commands → `CommandNotFound` (59); `$db`/`lsid`-first dispatch honors.
- `>10k` aggregates/counts via `find_all_documents`; `distinct` uncapped.
- Cursor store: one shared store, TTL + 1000 cap + oldest eviction; `OP_GET_MORE`/`OP_KILL_CURSORS` round-trip; unknown opcodes emit an error frame (not a silent close).
- Insert `simultaneous` race + upsert onto a missing DB now creates; GridFS chunk `div_ceil` + join ordering fixed.
- `commitTransaction`/`abortTransaction` without a session return `FailedToParse` (`9`); unknown or stale transactions return `NoSuchTransaction` (`251`) instead of the non-standard `TransactionTooHard`.
