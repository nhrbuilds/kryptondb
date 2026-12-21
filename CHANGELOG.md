# Changelog

All notable changes to KryptonDB are documented here. This file starts at
the first public release, 1.0.0.

## [1.2.2] - 2026-12-22

KryptonDB 1.2.2 is a one-fix patch on the 1.2.1 line. There are no new
features, no API change and no change to the store format, so a store written
by 1.2.1 opens unchanged.

### Performance

- **A sort the index already answers is no longer sorted in memory.** When a
  filter pins the leading components of an index to a single value each, the
  components after them are already in the order the sort asks for, so a query
  like `find({g: G}).sort({s: 1}).limit(100)` over an index on `(g, s)` walks
  to the end of the page instead of reading the whole group and sorting it.
  On the reproducer's shape that takes the page from **0.937 ms to 0.275 ms at
  500 matched rows** and from **4.856 ms to 0.457 ms at 5,000 matched rows**,
  and the plan's `totalKeysExamined` and `totalDocsExamined` drop from the
  group's size — **500 and 5,000** — to the size of the page, **100**, at both
  points.
- **Records that tie on an index key come back in the reference's order when
  the index has a descending component.** Our walk used to reverse a key's
  equal records whenever it traversed that component backwards; it now reverses
  them only when the whole scan runs backwards, which is what the reference
  does.
- **Sorts the index cannot answer keep the plan they had.** A sort on a field
  before the pinned run, on a field with no index, or across two fields
  indexed separately still reads and sorts the way it did in 1.2.1.

### Known limits

This release changes no storage code, so one limit of the durable mode is
unchanged and now written down. A **process crash inside a multi-document
transaction's commit can leave that transaction partly applied** when the
store is reopened: measured in **3 of 3** crash cycles, the recovered store
held some of the transaction's documents and not the others. The commit was
never acknowledged, and no acknowledged write was lost in any cycle. The cause
is the store format — each document of a commit is its own log record and
nothing binds them together — and the 2.0 storage work replaces it with a
commit record that makes a transaction's records appear or disappear whole.
The [readiness notes](docs/readiness.md) state it the same way.

## [1.2.1] - 2026-12-21

KryptonDB 1.2.1 is a maintenance release: ten batches of corrections and
compatibility work, with no new features, no API change and no change to the
store format, so a store written by 1.2.0 opens unchanged. Most of it closes
answers that were wrong in a way a passing test never notices: a transaction
that kept going after a statement failed, an aggregation stage name that
returned an empty success, a range over an indexed array that lost rows, a
uniqueness constraint that was silently dropped, and an `_id` sort that sorted
the whole collection. Against the same 2,500-case differential corpus that
graded 1.2.0's defects, matches rise from **1,387 to 1,546** (159 more, and
every movement is a mismatch becoming a match, never the reverse). The
workspace suite grows from **189 suites / 1,513 tests to 199 suites / 1,614
tests**, all passing, and every fix carries a regression test that failed
before it.

### Correctness

- **A transaction aborts when a statement in it fails.** A duplicate key used
  to leave the transaction usable, so later writes and the commit landed; now
  the transaction is over, its writes are not applied, and a retry can open a
  new one.
- **A range query over an indexed array field keeps every row.** The indexed
  answer used to apply same-element semantics to a plain range and lose the
  documents a scan would return; index and scan now agree.
- **A sorted read no longer drops rows through a partial or sparse index.**
  The sort-driven walk ignored the index's own document subset, so an unsorted
  read returned a document and the sorted one did not.
- **`unique` and `sparse` are honoured when given as `1` or another truthy
  value**, not only as a literal boolean. A uniqueness constraint a client
  believed in was being built as a plain index.
- **Writes to a collection that does not exist answer zero affected
  documents**, as the reference does, instead of failing with a not-found
  error. An upsert still creates the namespace.
- **An unknown aggregation stage is refused even under inline `explain`.**
  It used to answer success with an empty plan and no documents — the worst
  kind of wrong answer, because a caller sees a clean reply.
- **`$where` inside an aggregation `$match` is refused**, a negative `limit`
  is refused, and a lookup value that carries `$`-prefixed keys (a DBRef) is
  matched literally instead of being read as query operators.
- **Commands that a multi-document transaction cannot run are refused and
  abort it**: drop, `collMod`, rename, `dropDatabase`, `$out`, `$merge` and
  the administrative commands, while `create` and `createIndexes` stay allowed
  as the reference allows them.
- **A numeric path component in an update names a field, not an array slot.**
  `$set {"a.0": 7}` on a document without `a` used to store `[7]`; it stores
  `{"0": 7}`, which is what a later `$size`, `$elemMatch` or read expects.
- **A dotted predicate through an array answers per element**, so `null`,
  `$exists` and `$ne` through a path that crosses an array return the
  documents the reference returns, with and without an index on that path.
- **A capped collection created with `max: 0` keeps its documents.** Zero
  used to mean "keep none", so every insert was discarded.
- **An empty replacement (`u: {}`) replaces**, and a replacement sent with
  `multi: true` is refused instead of being applied to every match.
- **A write concern one node cannot satisfy (`w: 2`) is refused before
  anything is written**, instead of acknowledging a write as if a second copy
  existed.
- **A collated `_id` is unique.** Two documents whose `_id`s differ only in
  case or accent are refused on a collection with a collation, on every insert
  lane and on upsert; an `_id` equality that the update, delete and
  findAndModify paths used to miss silently is now found.
- **An explicit `{locale: "simple"}` overrides the collection's collation**
  rather than being treated as "no collation given".

### Compatibility

- **Index options now behave as they do against the reference.** Two indexes
  on the same key may differ in `unique`, `sparse`, `partialFilterExpression`
  or `collation` and coexist; `hidden` is stored, echoed by `listIndexes`, and
  it really hides the index — the planner stops using it and a hint that names
  it is refused; `collMod` can hide an index, run the two-step unique
  conversion with `prepareUnique`, and run its one supported dry run; a build
  inside a transaction is allowed only on a collection that transaction
  created.
- **Transaction and session answers follow the reference's numbering**: an
  aborted transaction's later statements and commits answer 251 with the
  transient label a driver retries on, a number the server never saw and one
  below the session's record are told apart, a committed number answers its
  own code, a number that is still active answers the in-progress code, and a
  malformed session envelope is refused before the command runs. A retryable
  write replays and names the statements it replayed.
- **TTL values carry the reference's 32-bit integer**, so a TTL that was given
  as a 64-bit integer or a double reads back the way the reference reports
  it; an out-of-range, negative or non-numeric TTL is refused instead of
  stored, and a string TTL is no longer silently turned into an index with no
  expiry. A time-series collection's own TTL is echoed beside its options,
  where the reference puts it.
- **Admin commands a client library drives are answered**: `usersInfo` and
  `rolesInfo` return empty lists on a server with no authentication,
  `setParameter logLevel` takes effect and `getParameter` reports it,
  `featureCompatibilityVersion` answers the reference's code, `createIndex` is
  refused as the non-command it is, `createIndexes` requires its array, and
  `collMod`'s field set is closed: a field it does not know is refused with
  the unknown-field code before anything is applied.
- **`listIndexes` and `listCollections` echo a normalised collation**,
  including the inherited one on `_id_`, so a tool that compares the echo sees
  the same document it sent.

### Performance

- **A find sorted on `_id` walks the primary key** instead of sorting the
  whole collection. At 200,000 documents `find({}).sort({_id: 1}).limit(5)`
  falls from **35.7 ms to 0.20 ms**, against the reference's **0.24 ms** on
  the same machine. The walk folds `skip` and `limit` into the scan, stops at
  the limit, takes its bounds from an `_id` filter, and yields to the blocking
  sort when the filter is selective enough that sorting is cheaper — the same
  break-even rule a secondary index already used. A collection with a
  collation gets the same walk in collator order.

### Reliability

- **`dropDatabase` is crash-atomic.** The drop writes a durable record of what
  it is about to do before it removes anything, so a process killed in the
  middle of a drop now recovers with the database either fully present or
  fully absent, never half-emptied with its collections and index metadata
  left behind.
- **A drop no longer fails when a checkpoint lands at the same moment.** The
  drop takes the database out of the catalog first, retries the removal a few
  times, and if a residual directory is still there it is left to a sweep
  instead of failing a drop the caller was told succeeded. Two drops of one
  database in flight also no longer collide on a shared temporary file, a
  defect the isolation run found in this change before it shipped.
- **Recovery removes directories that cannot be a database** — an empty one,
  or one holding only a branch deadline — so a fork that was not acknowledged
  no longer leaves an empty branch behind, and the server no longer writes a
  deadline into a directory a drop has already removed.

### Known limits

This is a smaller delta from the reference, not full compatibility, and this
release does not claim a percentage. Two things are worth stating plainly.
First, the error wording is deliberately ours: numeric codes, code names and
the labels drivers read match the reference, but the sentences do not, and
this project does not copy the reference's prose (or its typos), so a case
whose only remaining difference is a sentence stays a difference. Second,
these gaps are measured, recorded and left open rather than fixed: an index
list is answered in alphabetical order rather than creation order; a collated
secondary index is not chosen for a plain query, though the answer is correct;
the explain envelope does not carry the reference's cluster-time and command
fields; `distinct` through a view does not deduplicate; uniqueness of a
document-valued `_id` under a collation is not enforced; explain renders
bounds from our own collation keys; and a regular-expression or undefined
`_id` is accepted where the reference refuses it. The campaign that measured
all of this, and everything still open beyond it, is recorded in
[`docs/readiness.md`](docs/readiness.md).

## [1.2.0] - 2026-12-16

KryptonDB 1.2.0 delivers O(write-set) multi-document transaction commits,
multi-client concurrency and non-blocking online index builds, accelerated
`$lookup` joins and raw-BSON indexed projections, a standalone OP_MSG CLI
binary with zero shipped `mongodb` crate dependencies (-17.2% smaller
release binary), offline store verification via `kryptondb fsck`, hardened
`KDBCKPT3` checkpoint pagination and crash recovery, streaming Canonical
Extended JSON seeding, and broad wire-protocol and aggregation parity verified
against a live **mongod 9.0.9** (694/694 differential cases clean in both
in-memory and durable modes; 1,513 workspace tests across 189 suites).

### Engine performance & concurrency

- **O(write-set) multi-document transaction commits.** Transaction commits now
  apply only the keys touched by the transaction rather than diffing full
  collections. Across 1,000 / 10,000 / 100,000 documents, single-document
  transaction commit latency stays flat at **0.253 / 0.222 / 0.405 ms** versus
  mongod 9.0.9's **0.388 / 0.397 / 0.966 ms** (**1.53× / 1.79× / 2.39× faster**,
  3-run medians).
- **Concurrency & hot-path lock elimination.** Replaced global active-operation
  lock churn with per-connection atomic slots, reused per-connection wire frame
  buffers, switched session activity and retryable-write caches to O(1)
  per-session locks, and guarded optional lifecycle checks behind atomic flags.
  3-run medians: 4-thread mixed concurrency **1.02×** (6,121 vs 5,994 ops/s, up
  from 0.65× in 1.1.1); 4-process mixed concurrency **1.16×** (25,366 vs
  21,822 ops/s).
- **Online CoW index builds & off-lock checkpoints.** `createIndexes` now
  builds index levels off the write lock and catches up concurrent mutations via
  `OrdMap::diff`, while durable checkpoint snapshots run off the write lock
  and skip unchanged databases.
- **`$lookup` join acceleration & raw-BSON projections.** Added hash/index
  join execution for both `localField`/`foreignField` and pipeline
  `$lookup` (**3.41× faster** on 10k×10k pipeline `$lookup`, **3.85×** with
  `$count`, **1.18×** on `localField`/`foreignField`, 3-run medians) and a
  zero-parse byte-slice projection fast lane (`huge | project {g,s}` at
  **1.64×**, all **64/64** per-operation matrix rows at or above 1.1×, median
  **1.63×**).
- **`$or` multi-branch index union, `hint` enforcement, and memory accounting.**
  Planned multi-branch `$or` index unions and `hint` across `find`,
  `count`, `distinct`, `aggregate`, and `explain`; tracked O(1) index
  and text-postings bytes under `--mem-limit-db`; stabilized 500k-doc marginal
  RSS at **334 B/doc** (down from 530 B/doc in 1.1.1) with 30-branch CoW
  fan-out **1.39× faster**.
- **Stack-scoped compile-once `$where`.** Compiles `$where` JavaScript once
  per query into a stack-owned Boa context that tears down cleanly when the
  query finishes while preserving the loop-iteration deadline.

### Standalone CLI, durability & packaging

- **Standalone OP_MSG CLI (zero shipped `mongodb` crate deps).** Replaced the
  `mongodb` driver dependency in `kryptondb-cli` with a clean-room
  `kryptondb-protocol` OP_MSG client supporting `hello` handshake
  negotiation, `requestID`/`responseTo` correlation, TCP (IPv4/IPv6), and
  percent-encoded Unix domain sockets. Removed `mongodb`, `rustls`,
  `ring`, `hickory-resolver`, and `webpki-roots` from the shipped binary
  (**-17.2% smaller**, 91 fewer bundled third-party packages).
- **`kryptondb fsck --data-dir [--json]` and `KDBCKPT3` checkpoints.** Added
  offline store verification covering WAL framing, checkpoint integrity, and
  fork-base offsets, alongside paginated `KDBCKPT3` index-level checkpoints
  that handle arbitrarily tall index levels without exceeding frame caps.
- **Streaming Canonical Extended JSON `--seed`.** Streams large JSON and BSON
  fixtures (>100k docs) in batches without building a full in-memory value tree,
  seeds 32-bit JSON integers as BSON `Int32`, and preserves all binary
  subtypes.
- **Structured stderr logging & operator DX.** Diagnostic logs now write
  strictly to `stderr` with `--log-format text|json`, `--max-cursors`
  returns code `10600` (`CursorLimitExceeded`) instead of evicting live
  cursors, `runtimeStatus` is advertised in `listCommands`, and
  `kryptondb agent setup` handles linked git worktrees cleanly.
- **Container & package-manager templates.** Added root `Dockerfile` and
  `.dockerignore` (verified container healthcheck + wire round trip) plus
  Homebrew formula and Scoop manifest templates under `packaging/`.

### Correctness, wire safety & parity fixes

- Enforced single-document targeting for `updateOne`/`multi: false`,
  type-gated TTL expiration (only expired `Date` values are swept),
  commit-time unique-index conflict detection (`112 WriteConflict`),
  type-bracketed covered `$lt`/`$lte` projections and `_id` ranges with
  `{_id: null}`/`MinKey`, collation-aware unique indexes, and per-statement
  write collations.
- Hardened wire framing and codec bounds: `>48 MB` reply refusal
  (`10334 BSONObjectTooLarge`), strict `$db` requirement (`40414`),
  `delete` `limit` outside `{0, 1}` command-level refusal (`9`),
  retryable `update` with `multi: true` refusal (`72 InvalidOptions`),
  atomic stage-then-swap `$out`, and codec fuzz/boundary tests.
- Closed aggregation, sort, and command parity gaps: `$setWindowFields`
  whole-partition default window, `$bucket` custom `output` and
  out-of-boundaries code `7158303`, missing-vs-null natural-order sort ties,
  `renameCollection` `to` validation (`40414`) before admin-db gate
  (`13`), `dropDatabase` `{ ok: 1.0 }` reply, expression projections in
  `find`, dotted `$unwind`/`$set`/`$project`, and `>1,000`-element
  `$in` lists.
- Updated documentation (`README.md`, `docs/using-kryptondb.md`,
  `docs/perf-campaign.md`, `docs/readiness.md`, `docs/roadmap.md`,
  `docs/agent-surface.md`, `docs/dependency-and-data-inventory.md`,
  `NOTICE`) and completed a clean-room IP/license/trademark audit.

## [1.1.1] - 2026-12-13

KryptonDB 1.1.1 makes the durable mode a supported one: `--data-dir <path>`
keeps the data, restores it after a restart — including after a process killed
mid-write — and `kryptondb reset --data-dir` removes it. The default stays
what the product is for: a server started with no flags keeps everything in
memory, writes nothing to disk, and lets a restart clear it. The write-ahead
log is no longer experimental — drops, renames, branch deadlines and the
database's lifecycle state survive a restart, and a storage error fails the
command instead of vanishing into a log line. It also fixes the one query
shape the end-to-end measurement showed losing badly, speeds up the index
build and the seed path, adds that measurement as a permanent, checked record
that now also measures the opt-in mode's cold start, and makes the release
path check itself: the release notes are the CHANGELOG section for the tag,
and a real driver completes a write-and-read round trip against the unpacked
archive on every platform where the binary can execute. The compatibility
result stands: the 694-case differential harness against a live mongod 9.0.9
reports no divergence in both modes. A restored store also comes back faster
than it did: its checkpoint carries the built index levels, so a restart
installs them instead of rebuilding them from the documents.

### The durable mode, supported

- **The default is still in memory.** `kryptondb run` with no store flag
  writes nothing to disk, and a restart clears every database and branch. The
  data is disposable by design, which is what the product is for.
- **The store is opt-in.** `--data-dir <path>` keeps the data in a directory
  the server creates and restores it on the next start. `.kryptondb/data` is
  the suggested path: a subdirectory of `.kryptondb` so that the agent
  surface's `agent.json` beside it survives a reset, and the repository
  ignores the directory.
- **What a restart keeps.** Databases, collections, documents, indexes, views
  and time-series collections; dropped databases stay dropped and renames stay
  applied; pins, seals, memory ceilings and grace deadlines; and each branch's
  absolute expiry, so a branch whose limit ran out while the server was down is
  reaped instead of renewed. Sessions, cursors and uncommitted transactions are
  process state and do not survive, which a test states.
- **`kryptondb reset --data-dir <path>`** removes that store, refuses while a
  server holds it and names the process and how to stop it, and leaves
  `.kryptondb/agent.json` alone. With no path it says the server is in memory
  and removes nothing. A server holds its store with an exclusive lock, so a
  second server pointed at the same store is refused instead of writing over
  the first one's files.
- **A versioned store.** The store carries a marker naming its format. A
  directory written by an earlier format, or one that predates the marker, is
  refused at startup with a message that names what it found and how to start
  over, rather than being read and guessed at.
- **The durability level is `buffered`.** A write's log buffer reaches the
  operating system within 100 ms, mongod's own journal window, and nothing on
  the write path calls fsync, so a crash can lose the last moment of
  acknowledged writes: the data outlives the process, not a power cut.
  `fsync` remains the per-write barrier.
- **Seeding.** `--seed` loads into a store that holds nothing and is skipped
  when a restart has already restored the store, so seeding a template and
  restarting does not ask for the same documents twice.
- **A restart reads its indexes back instead of rebuilding them.** The
  checkpoint carries each single-field index's built level beside the
  documents — the keys in order, their record ids, and the facts the build
  derived from the documents (the numeric-type mask, and whether the level is
  whole) — so a restored store installs the level rather than walking every
  document once per index to produce the same keys again. The checkpoint is
  also read as one buffer with the documents borrowed out of it, not decoded
  into a copy per document. On the campaign's 50,000-document fixture with
  eight indexes, a restored template now answers its first read in 135 ms
  where the rebuild cost 180 ms, and against a mongod dbpath holding the same
  fixture that is 5.84× instead of 4.27×. A database whose log holds writes
  after its checkpoint keeps the rebuild, because its level is a state behind
  the documents; a clean checkpoint empties the log, so the fast path is the
  normal one.
- **The store's format is version 2.** The checkpoint gained the index
  levels, so a directory written by an earlier format is refused at startup
  with the message that names what it found and how to start over. A
  checkpoint that does not frame exactly — a cut-short file — is refused
  rather than restored as far as it goes, and a checkpoint without levels
  still reads, with its indexes rebuilt.

### The planner fix

- **The shape.** A find that filters on one indexed field, sorts on another
  and takes a limit — `{user_id: X}` with `sort({"created_at": -1})` and
  `limit 5` — planned the sort index's walk and fetched every document it met
  until the page filled: about 5,000 documents read, parsed and matched to
  return five. On the workflow fixture it cost 5.50 ms against mongod's
  0.268 ms, twenty times slower, and it is 20 of that mix's 70 operations.
- **What it does now.** A sorted read weighs the two plans and takes the
  filter's index when the filter is selective enough, sorting the matches in
  memory — mongod's blocking-sort plan. The walk reads about
  `(skip + limit) × total ÷ matches` index entries and fetches each one; the
  filter's plan reads exactly the matches and sorts them, so the two cost the
  same at `matches² = (skip + limit) × total`, and one bounded, fetch-free
  index walk decides which side of it the filter is on. The walk keeps the
  plan when there is no limit, no filter, no filter index, when the sort index
  is the filter's own index (the range-plus-sort shape), or when the sort
  index is collated. The same decision serves the parsed find, the
  byte-oriented find, and a `$match` + `$sort` + `$limit` aggregation, and
  `explain` reports it, so the reported plan and the executed plan cannot
  drift.
- **The result.** On the record's own fixture the shape went from 7.23 ms to
  0.168 ms, against mongod's 0.272 ms — from about 26 times slower than mongod
  to 1.6 times faster. In the committed per-shape pass of the workflow record
  it reads 0.204 ms against mongod's 0.269 ms (1.38×), and every one of the
  mix's seven shapes sits between 1.04× and 1.55×. Pages, ordering by the sort
  key and error behaviour are unchanged, and the unsorted and range-plus-sort
  reads keep the plan they had.
- **The regression test.**
  `crates/kryptondb-core/tests/planner_choice.rs` pins the plan through the
  planner's own API: a selective filter plans its own index with a sort above
  it and returns the same five documents in the same order, while a filter
  every document matches, and a range on the sort field itself, keep the walk.

### The index build and the seed

- **The built index level.** Creating an index over 500,000 distinct keys
  inserted one B-tree entry per distinct key. The built level is now written
  out from the sorted run, which is the same index with the per-key insert
  removed. The first write after a build pays a one-off conversion of that
  level.
- **The seed reader.** Loading the JSON fixture walked every document four
  times: a value tree, BSON, a size estimate and the stored record. The seed
  loader now reads the Extended JSON token stream straight into BSON, and the
  insert path measures each record's length once and uses it for both the
  memory ceiling and the stored batch. The value-tree path stays as the
  fallback, and a seeded collection is byte-identical to its output.

### The drop path

- **A drop costs the same whatever it drops.** A dropped database, and every
  collection state a write replaces, is handed to a reaper thread that frees it
  in bounded batches, so no command pays for a whole forest under a lock. That
  hand-off was a bounded queue with a non-blocking send: a burst that filled
  the queue took the state straight back and freed it on the command path, the
  one case the queue exists to prevent. The queue is unbounded now — a
  retirement always queues, the reaper frees it when it reaches it, and the
  free lands on the caller only when the reaper is gone, which is shutdown. A
  500,000-document drop reads 202 µs against mongod's 413 µs (**2.05×**),
  384 µs against 1.1 ms at 50,000 (**2.83×**) and 209 µs against 877 µs at
  1,000 (**4.21×**), and the cost does not follow the size of what is dropped.
- **A saturated reaper is a test.** 4,096 retirements behind a reaper that is
  busy: every one defers, none is freed inline, and all of them are reclaimed
  once the reaper catches up.

### Restart safety

- **Drops and renames are recorded.** `dropDatabase` and `drop` write a
  durable record before the database leaves memory, and a rename is replayed
  onto the collection it moved, replacing the target when the rename asked to.
- **Lifecycle state is stored with the database.** Pins, seals, memory ceilings
  and grace deadlines are written to `<database>/state` before they take
  effect, so a restart cannot undo a command the client was told had
  succeeded.
- **Storage errors reach the client.** A log that cannot record a write fails
  the command with `LogIo` (wire code 96) instead of acknowledging a write a
  restart would lose, and a failed flush no longer kills the process.
- **Checkpoints on shutdown and a directory fsync** after every write that
  needs one, plus views and `convertToCapped` recorded like any other write.
- **A forced-restart job on ubuntu, macOS and Windows**: restart tests,
  storage-error tests, a real binary killed mid-write, and a pymongo round trip
  that kills and restarts the server.

### The workflow measurement

- **A harness that starts both servers itself.**
  `scripts/perf-campaign/workflow_bench.py` measures three things on one host:
  cold startup, from starting the server process to the first document read
  answered on a fresh copy of the fixture; warm startup, where the server
  already holds the template and a worker only copies it; and one fixed
  70-operation pymongo suite, the same code for both servers and parameterised
  only by URI, run as 1, 10 and 50 worker processes with per-worker setup and
  teardown inside the wall time. Both orders inside each run, three runs, a
  fresh server per measurement, and a declared load ceiling checked at run
  start and recorded per row.
- **An app-shaped fixture.** 50,000 documents across users, orders and
  sessions, eight secondary indexes (a unique `email`, a unique `token`,
  `user_id`, `status`, `plan`, `expires_at` and two descending `created_at`),
  ObjectId ids, dates, arrays and nested documents.
- **A committed record**,
  `scripts/perf-campaign/results/2026-12-13/workflow-bench.md`, carrying the
  method, the tables, the phase breakdown of a cold start, the caveats, the raw
  JSON lines, the derived medians and the campaign's own output.
- **A checker that re-derives every number.**
  `scripts/perf-campaign/check_workflow_record.py` recomputes each figure in
  the record from the raw files and fails on any disagreement, including on a
  raw file that is missing a run, an order, a row at the declared scale or a
  sample.

### The release path

- **Release notes are the CHANGELOG section for the tag.** A new step in the
  release workflow extracts `## [<version>]` for the pushed tag with
  `scripts/release/changelog-section.py` and passes it to the release action as
  `body_path`, so the published notes are the wording in this file rather than
  an empty page or text synthesised from commits. A prerelease tag falls back
  to its base version's section; a tag with no section fails the job and lists
  the sections present. The file is read with universal newlines and written
  with LF, so all six build jobs produce the same bytes.
- **A real driver against the packaged archive.** After the archive is
  unpacked, `scripts/release/check_driver_roundtrip.py` installs pymongo in a
  private environment, starts the unpacked binary, reads the real TCP URI from
  the server's own log, and completes a round trip: `hello`, `insert_one`, a
  `find_one` comparison, `update_one`, a second client that re-reads the write,
  and `count_documents`. A packaged archive now has to answer a driver with a
  write and a read back before it is published.
- **The cross-built archive says why it is skipped.** The linux aarch64 archive
  is built on an x86_64 runner and cannot execute there; that job prints an
  explicit notice instead of running the check, so the gap is stated rather
  than silent.

### Measured numbers

Medians of three runs, both orders inside each run; a ratio is mongod's time
divided by KryptonDB's, so above 1.00× means KryptonDB is faster.

| row | KryptonDB | mongod 9.0.9 | median | range |
| --- | ---: | ---: | ---: | ---: |
| cold start to first read, empty host | 606 ms | 2260 ms | **3.77×** | 3.73–3.89× |
| warm: copy, then first read | 0.479 ms | 344 ms | **681×** | 658–983× |
| suite, 1 worker | 157 ms | 514 ms | **3.21×** | 3.21–4.20× |
| suite, 10 workers | 385 ms | 1567 ms | **4.14×** | 4.04–4.26× |
| suite, 50 workers | 1566 ms | 7124 ms | **4.55×** | 4.45–4.81× |
| setup share of a worker's own run | about 1% | 69–86% | | |

The opt-in store is measured on two cold rows of its own; a ratio there is the
baseline's time divided by the durable mode's:

| row | KryptonDB | baseline | median | range |
| --- | ---: | ---: | ---: | ---: |
| cold start, `--data-dir`, empty store | 669 ms | 606 ms, the default mode | **0.91×** | 0.80–0.94× |
| cold start, `--data-dir`, the fixture already in the store | 135 ms | 789 ms, mongod dbpath holding it | **5.84×** | 5.43–6.45× |

Every one of the mix's seven query shapes reads between 1.04× and 1.55×,
timed one call at a time with the two servers interleaved. The per-operation
matrix reads **all 64 of its rows at or above 1.00×**, with a median of the
row medians of 1.64×, 35 rows at or above 1.50× and 28 at or above 2.00×, and
no single measurement behind the medians below parity. The closest row is small
`sort s:-1 limit 100 (p50)` at 1.06×, the descending sort that stops after 100 rows reads 1.44× at
the 50,000-document scale, and `dropDatabase` reads 2.05× at
500,000 documents because the drop hands the state to a retire queue that
frees it off the command path instead of on it. Every row's sample count comes
from the row's own measured cost instead of its scale. Both records are in
`scripts/perf-campaign/results/2026-12-13/`.

**What the numbers do not say.** They are one host, four cores, one mongod
version, and a generated fixture, so they are not a claim about general
throughput or about a real team's suite. Fifty workers oversubscribe the host,
and 14 of the 78 workflow rows started above the declared load ceiling because
of the preceding burst, which the record states row by row. The campaigns run
the default mode — nothing on disk — and the opt-in store is measured only on
the two cold rows above, at the `buffered` level: a crash can lose the last
moment of acknowledged writes, and no row cuts power. Nothing here covers
failing tests, partial suites or cleanup after a killed worker.

### Known limits

KryptonDB is for disposable local development data: it implements a subset of
MongoDB's surface, has no authentication and no TLS, and is not a system of
record — its store is one local directory, with no replication, no backup and
no point-in-time recovery, and deleting it deletes the data. Sessions, cursors
and uncommitted transactions do not survive a restart, and no test cuts power.
Branch creation is a copy-on-write fork of one template database; it is not
replication or failover.

## [1.0.0] - 2026-12-12

KryptonDB 1.0.0 is a local, MongoDB-wire-compatible document database built
around copy-on-write branches. It runs as a single process on a developer's
machine, accepts MongoDB drivers over the wire protocol, and turns one
seeded template database into as many isolated, self-expiring branches as a
test suite, a CI job or a set of coding agents need.

### The database

- **A standalone server that speaks the MongoDB wire protocol.** OP_MSG and
  OP_QUERY, the handshake, `hello`/`isMaster`, sessions, compression
  (snappy, zlib, zstd, noop) and the reply envelopes a driver expects.
  `find`, `getMore`, `killCursors`, `insert`, `update`, `delete`,
  `findAndModify`, `count`, `distinct`, `aggregate`, `explain`, the
  collection and index commands, `collMod`, `renameCollection`, `validate`,
  `dbCheck`, `features`, `getDatabaseVersion`, transactions, change
  streams, views and time-series collections.
- **A query engine that answers a tested subset of MongoDB's behaviour.**
  Query and update operators, `$expr`, aggregation stages and
  accumulators, window functions, `$lookup`/`$graphLookup`/`$unionWith`,
  faceted and bucketed aggregation, sort, skip and limit with index and
  covered-index lanes, and `explain` plans in mongod's shape.
- **`$lookup` that does not join when the answer cannot depend on it.** A
  `$lookup` immediately followed by `$count` answers one document per input
  document, so the count is taken over the input: the stage is still
  validated and the foreign collection still read, so every error the join
  would raise still surfaces. The row reads 2.92× mongod at 500k orders,
  3.62× at 50k and 4.88× at 1k.
- **`$text` search.** Per-language stop-word lists, diacritic folding,
  stemming, phrase and negation search, weights, and the text score.
- **Geospatial queries.** `2d` and `2dsphere` indexes, legacy coordinate
  pairs and GeoJSON, `$near`/`$nearSphere`, `$geoWithin`, `$geoIntersects`,
  `$geoNear`, and the write-time key checks mongod applies.
- **Exact numeric behaviour.** Decimal128 arithmetic in native BID128 form
  across the expression and aggregation paths, integer overflow that widens
  the way mongod widens it, `$sum` in a compensated double-double lane
  beside an exact decimal lane, and `$percentile`/`$median`.
- **The date and time-zone grammar** mongod accepts in `$toDate` and
  `$dateFromString`, including the time-zone abbreviation table.
- **A hashed index** whose key matches mongod's, and the canonical-type
  table it is keyed on.
- **Memory accounting per branch.** A branch is charged for what it wrote,
  not for the template it inherited, and `--mem-limit-db`,
  `--mem-limit-runtime` and `--rss-limit-mb` refuse a write past their
  bound with mongod's `OutOfMemory` code instead of letting the kernel kill
  the process.

### Branches

- **`forkDatabase`, a copy-on-write branch in constant time.** A branch
  shares the template's unchanged state and copies only what it writes, so
  a branch of a large template costs a pointer, not a copy. It is a
  KryptonDB extension, and the CLI's `kryptondb branch` command wraps it.
- **An idle time limit on every branch**, extended by database activity,
  with a janitor that reaps expired branches while the server runs.
- **Sealed templates.** `setup` seals the template so an agent or a test
  cannot corrupt the base every future branch inherits; a write to a sealed
  template is refused with code 13.
- **Session tracking per database**, so a branch's sessions can be ended
  without touching anyone else's cursors (`endSessionsForDatabase`), and a
  branch left behind by a killed process is reclaimed by its TTL.
- **`kryptondb ls`, `url` and `drop`** for listing, reconnecting to, and
  removing branches.

### The agent surface

- **`kryptondb agent setup | exec | doctor | retire | git-branch | git-sync`
  and the hook entry points.** A branch name is derived from
  `(project, host, session, agent)`, so an agent's shell gets its own
  database with no manual step and a retried command lands on the same
  data.
- **The environment is the only channel**: `MONGODB_URI`, `DATABASE_URL`,
  `KRYPTONDB_BRANCH` and the identity variables are injected into the
  command, and inherited values are removed. App configuration is never
  rewritten.
- **Fail closed.** A branch that cannot be ensured refuses the command with
  exit code 3 instead of falling back to the parent database.
- **A committed project config** (`.kryptondb/agent.json`) that carries
  names and durations only; a config with credentials is refused, not
  sanitised.
- **Hook installers** for Claude Code (`.claude/settings.json`) and git
  (`post-checkout`, `post-merge`, `post-rewrite`), idempotent, completing a
  partial installation, and never overwriting a hand-written hook.
- **A Skill** (`skills/kryptondb-agent/SKILL.md`) that carries the same
  contract to tools that do not take hooks.

### Seeding, CLI and packaging

- **`--seed`** loads BSON or Extended JSON documents from a directory tree
  named after each database, before the server takes its first client. Seed
  files load documents only: no indexes, validators or collection options.
- **A single CLI** that parses commands, configures the engine, starts the
  server, and speaks to a running one as a client.
- **Installers for Linux, macOS and Windows** (`install.sh`, `install.ps1`,
  `install.mjs`) that download the matching release binary, verify its
  checksum, and place `LICENSE`, `NOTICE` and `THIRD-PARTY-LICENSES/`
  beside it. The archives carry the upstream licence and notice file of
  every package the binary links, generated from `Cargo.lock` at release
  time.
- **An experimental write-ahead log** behind `--data-dir`. Off by default,
  and outside the supported disposable workflow: branch expiry and database
  removal are not restart-safe in that mode.
- **A differential harness and a measurement campaign** under
  `scripts/perf-campaign/`: the harness compares 694 cases against a live
  mongod 9.0.9 and fails on any semantic difference, and the campaign records
  the per-operation matrix — 64 rows at three scales, every one of them at or
  above 1.00×, with a median of the row medians of 1.54×.
- **`hello` advertises `maxWireVersion` 29**, the value mongod 9.0.9
  advertises, so the wire version and the reported server version agree.

### Licence

- **Apache-2.0.** The workspace declares the licence in `Cargo.toml`, ships
  the text as `LICENSE`, and credits the third-party material it uses in
  `NOTICE`.

### Known limits

KryptonDB is for disposable local development data, not production. It
implements a subset of MongoDB's surface — the control plane (replica sets,
sharding, authentication, Atlas Search, encryption) is out of scope — it
has no authentication or TLS, the default mode holds data in memory, and
the write-ahead log is experimental. The user guide's
[what is not included](docs/using-kryptondb.md#what-is-not-included)
list names each limit and points at the measurement behind it.
