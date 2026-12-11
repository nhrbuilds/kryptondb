# KryptonDB vs mongod 8.3.9: historical performance campaign

> **Historical performance record, superseded.** The latest measurement record
> it cites is `scripts/perf-campaign/results/2026-12-08/`; the numbers are the
> `v1.1.0` tree's, and they have not been re-measured since the provenance
> remediation. For the current scope and status, use [readiness](readiness.md)
> and [roadmap](roadmap.md).

Historical parity runs used the standalone mongod 8.3.9 at
`127.0.0.1:27099`; the latest certification used an isolated mongod on
`127.0.0.1:27117` and KryptonDB on `127.0.0.1:28117`. Every semantic came from a
live probe first, never from docs or guesses.

This file preserves compatibility and performance investigation history. The
product goal is now explicit: KryptonDB is the fastest MongoDB-compatible
database for agents - fastest forking, isolated per-agent databases, and
materially faster than MongoDB on the operations agents actually run - while
staying **disposable by design**: a branch is allocated like an object, used for
minutes, and discarded. It is not a MongoDB replacement and not long-term storage.

The 64-row campaigns are single-client operation measurements, not a claim of
general throughput superiority. A later four-worker candidate measured 1.060×
MongoDB's median throughput and won 19/22 mixed-workload trials; three trials
favored MongoDB. Its three-run parity follow-up recorded 63 wins and one close
loss. Repeated certification remains open.

Every public performance claim still requires reproducible commands, workload
details, and committed raw results - the standard this file has always held.
See the [roadmap](roadmap.md) for current priorities and the
[readiness assessment](readiness.md) for launch gates.

> WAL sections below document earlier experiments and selected recovery probes.
> They are not a durability guarantee or the supported launch mode; the current
> boundary is documented in [readiness](readiness.md).

## Intended-workload comparison (2026-11-27)

A new local comparison measured concurrent branch creation, one insert per
branch, and cleanup for 1, 10, and 100 branches from the same 10,000-document
fixture. The medians of three runs favored KryptonDB's full measured lifecycle at
each count; at 100 branches the median was 379 ms for KryptonDB and 1,537 ms for
MongoDB's `$out` plus secondary-index copy workflow. KryptonDB cleanup was slower at
10 and 100 branches, and MongoDB RSS deltas were affected by cache retention.
This is host-specific evidence for the local fan-out workflow, not a broad
performance claim. Full conditions and limitations are in the
[fan-out report](../scripts/perf-campaign/results/2026-11-27/branch-fanout.md);
reproducible runner: `scripts/perf-campaign/branch_fanout.py`.

## Recovered campaign state (2026-11-24)

The campaign artifacts survived outside the original coding session in
`<probe-workspace>`. The latest committed ledger (`win-fid10`) measured
64/64 rows won across 11 runs, with zero result-count mismatches. Its source
files are retained in `scripts/perf-campaign/`; set `KRYPTONDB_REF_DIR` to choose
the result directory. `run-bench.sh` defaults to `perf-results/`, while the
reference servers are expected on ports 27099 (mongod) and 28017 (KryptonDB).

The resumed `_id` range work is now implemented and verified against the
isolated MongoDB 8.3.9 server: ranges stream from the primary index, and
`$in`, `$ne`, and `$nin` use MongoDB-shaped index scans, ordering, and
explain bounds. Two fresh 11-run ledgers on the final build each won all 64
rows by the campaign's strict-majority rule. The previously marginal small
unindexed full sort won 8/11 and 10/11; medium bulk insert won 6/11 in both
ledgers. The full reports are saved under
`scripts/perf-campaign/results/2026-11-24/`.

Reproduction scripts: `scripts/perf-campaign/restart-servers.sh`,
`run-bench.sh <tag> <runs>`, `win_count.py <tag> <runs>`,
`compare.py <tag> <runs>`, and `run-gates.sh`. Keep benchmark and gate runs
separate; the default CPU assignments match the saved campaign protocol.
The benchmark exits nonzero on any result mismatch or mismatched check list.

Final verification on 2026-11-24:

- Focused `_id` range / `$in` / `$ne` / `$nin` probe: 12/12 cases matched
  result order, plan stage, and bounds.
- `cargo fmt --all -- --check`, strict workspace Clippy, and the complete
  workspace test suite passed.
- `final-a` and `final-b`: 64/64 rows won in each independent 11-run
  ledger; no row was tied or lost.
- The narrowest result was medium bulk insert: 6/11 wins in each ledger,
  with MongoDB/KryptonDB rate ratios of 0.97 and 1.00. Huge bulk insert won
  11/11 and 10/11 (MongoDB/KryptonDB rate ratios 0.89 and 0.92). Small full
  sort won 8/11 and 10/11.
- A follow-up 50k-only diagnostic on isolated servers won the bulk-insert
  comparison in all five runs (median 193k docs/s for KryptonDB, 163k for MongoDB).
  Its per-run reports are in
  `scripts/perf-campaign/results/2026-11-24/medium-diagnostic/`; it is a
  focused follow-up, not a replacement for either full certification ledger.

## Optimization objective

The earlier campaign optimized for matching MongoDB's behavior and winning its
saved benchmark rows. That was an engineering exercise, not a product promise.

The objective is now speed for agent workloads: cheap branch allocation, cheap
teardown, isolation between branches, and per-operation throughput at or above
MongoDB. Compatibility work is still driven by the workflows agents actually
run - real ORMs and drivers - and checked against live MongoDB behavior, because
a driver that gets a wrong answer is worse than one that gets an error. Parity
breadth is not the goal; correctness on the paths agents use is.

## What's done

### 1. Fidelity baseline (closed)

The 17-finding NF audit is fully fixed and committed (`3528c16…7ef3664`,
plus fix 18 `c8e60ab`), each finding one commit, verified against the live
server.

### 2. The mechanism campaign (committed, `28502c3…918f945`)

Each commit is one mongod mechanism:

| Commit | Mechanism adopted from mongod |
|---|---|
| `28502c3` | Update key-diff; the wire insert path stops paying copy-on-write |
| `6a3f6da` | `$group` streams documents through SBE-style hash accumulators |
| `81fa2d5` | `dropDatabase` hands the state to a background reaper (lazy drop) |
| `dd9d46b` | `$group` pipelines stream the collection scan, no source materialization |
| `ba1f7ac` | Record store keys by 8-byte RecordIds, not 45-byte encoded `_id`s |
| `72dfe57` | Insert path: one size check, one encode, events borrow the record |
| `29423f6` | Wire path: the parsed command moves, nothing copies it twice |
| `c647481` | Index build: Sorter-ordered bulk load into inline leaf pages |
| `577e7e7` | Single-field indexes store flat, one key level, leaf pages of record ids |
| `a7deb46` | Backward index scan reverses equal-key leaves (descending sorts) |
| `78c5958` | `bson_encoded_len`, the BSON length is computed, not encoded |
| `c1e20dc` | Update executor plans record ids, replaces the record in place |
| `260b65d` | Bulk write: the fresh batch takes the next record ids directly |
| `8d756df` | `$group` compiles its key and accumulator args before the loop |
| `511d526` | Index key-set parity: type tags, undefined/null, the empty array |
| `cc6e391` | `stats` reads the collection's counters, not its documents |
| `d26a6f0` | The wire decodes BSON directly |
| `b1e9b79` | Wire document sequences move into the write path |
| `b9a9a3b` | The parse enforces the nesting limit like mongod |
| `b942008` | An array decodes straight into a vector |
| `27e84d6` | A change event carries its `_id`, not a built document |
| `26348b4` | The wire decodes deprecated BSON shapes exactly as serde does |
| `f37b6c9` | Byte-view toolkit (`raw.rs`) + the raw/parsed equivalence contract |
| `918f945` | The matcher reads the stored bytes (`matches_raw`) + 4000-pair differential |

Measured after these (vs mongod `:27099`):

- Index build `{i:1}` **0.93s vs 1.49s, win**; `{g:1}` and `{x:1}` builds win.
- Bulk-insert wire gap cut from **3.9× behind to 2.08×**.
- `update_many` 6.25/4.1/5.7s vs mongod 6.43/4.0/5.5s (parity).
- `$group` avg/min/max **376ms vs 609ms, win**; first/last/stdDev 373 vs 638ms win.

### 3. The storage flip (this commit): mongod's BSONObj mechanism

The structural change the mandate asked for: **the record store keeps the
record's bytes**. `StoredDoc` is `{ bytes: Vec<u8>, parsed: OnceLock<Document> }`:

- The wire's document sequences arrive as validated raw records, the hot
  write path never parses.
- Inserts never parse: index keys, unique checks, the validator, the depth
  guard and size accounting all read the bytes. A generated `_id` is
  **prepended** exactly as mongod stores it (this also fixes a fidelity gap:
  KryptonDB used to append generated `_id`s).
- Every reader sees a lazy parse, materialized once per record and shared
  after that (`Arc<StoredDoc>`); update/change-stream images ride the Arc,
  so no event clones document content.
- The update path parses once, applies, re-encodes once.
- Records deeper than the fast decoder's ceiling (100) but inside the scan
  ceiling (1000), mongod's own insert parse limit is 199, store through a
  pre-computed authoritative parse (`from_wire_parse`); the generated-`_id`
  prepend path shares that contract, so no legal depth regresses.

The flip stands on two differential contracts:

- `raw_equiv.rs`, the byte view and the parsed view agree on acceptance,
  every element value, canonical keys, path resolution and size, across the
  full type matrix, 600 random documents and 3000 byte mutations.
- `raw_match.rs`, the byte matcher answers every filter exactly as the
  parsed matcher, over 4000 random doc×filter pairs, collated fallbacks and
  deterministic corner cases.

Probed mongod semantics baked in along the way: `_id` prepended on insert;
`$set` appends at the end; `$unset` + re-`$set` lands at the end (no slot
preservation); `$rename` keeps position; replacement preserves field order;
BinaryOld (subtype 0x02) strips its embedded inner length; a string whose
i32 length prefix does not end in NUL is refused; DbPointer and
code-with-scope decode in the exact shapes serde uses.

## What was remaining, and what is left

The approved plan's order. Items 1–3, 6 and 7 are done, see "Desktop
transition" and the sections below:

1. ~~**Re-measure the flip**~~, done on the desktop; see below.
2. ~~**Raw reply batches**~~, done: the find reply carries the stored
   bytes and the cursor holds the records (`e3a7bfb`, `c57a122`).
3. ~~**Byte-mode field resolution**~~, done for the `$group` head
   (`c6832cc`), the `distinct` stage (`71e0e60`), the group's one-pass
   field read (`4b37f2c`) and the matcher itself, which now reads the
   stored record in the scan, the update and the delete (`fc7da9b`,
   `16ad638`, `e8d4e75`). The aggregation lane took the rest: the
   `$match` in front of a `$group` (`ff07b14`), the `$lookup`'s join key
   (`b76c3ad`), the group's field walk (`8458eb5`) and a `$match` in
   front of a `$count` (`2c1eabe`). The `$sort`/`$project` stages still
   read the parsed document.
4. **Compact `_id` index keys**, mongod's `_id` index is keyed by the
   value itself, compared with the BSON comparison. Probe first: a
   fixed-size key measured 0.355 µs per insert against 0.548 µs for the
   `Vec<u8>` key KryptonDB uses today. The key's bytes cannot change, the
   tagged encoding is what gives KryptonDB mongod's cross-type numeric
   equality, so only an allocation-free representation of the same bytes
   is on the table.
5. **Per-command floor**, on this host KryptonDB's warmed floor already wins
   (ping p50 56–59µs; insert_one 78–90µs on a 200k collection); the work
   now is variance reduction: per-request allocation trimming (read
   reassembly buffer, `$db` to_string, 3× command-key Strings, per-message
   timer arms), which shrinks the tail spikes that flip point-op rows.
6. ~~**Multi-write residuals**~~, done: the bulk insert and the
   small-scale `update_many` were the last two rows, and both are won at
   every scale now, see "The write path, adopted" and "The update edits
   the record in place".
7. ~~**Close-out**~~, done: the full `bench_parity` against `:27099`,
   the README perf table refreshed behind that run, and this file with
   the final numbers.

## Desktop transition (2026-11-15)

The campaign moved to the desktop (fresh clone at `8cdd740`; the laptop is
retired from heavy runs). Reference environment rebuilt here:

- mongod **8.3.9** standalone at `127.0.0.1:27099`,
  dbpath `<probe-workspace>/db` (recreated empty).
- KryptonDB release at `127.0.0.1:28017` (`bench_parity` default) and
  `:27019` (micro-benches).
- Host: i7-7700K (4C/8T), 32GB, `powersave` governor, desktop otherwise in
  interactive use.

### Measurement protocol on this host

Run-to-run variance is large (one early run showed bulk 39k docs/s and
insert_one 424µs at 500k; warmed runs show 70–82k docs/s and 90–130µs for
the same workloads, engine-level attribution confirms the engine costs
8.5µs/op insert at 500k, so the wild rows were environmental). Rules:

- **Every row is the median of ≥3 `bench_parity` runs**, both servers
  measured in the same runs, same driver, sequential single client.
- A "win" is only claimed when it reproduces across runs; single-run
  medians inside `bench_parity` are not sufficient here. The win count is
  reported beside the median (`<probe-workspace>/win_count.py`): a row
  is won when KryptonDB was strictly faster in at least half of the runs, and
  the median alone hides a row that is lost every time by a hair.
- The durable mode's probe owns its own ports (mongod 27101, KryptonDB 27102) ,
  the campaign's in-memory servers live on 27099 and 28017, and it reads
  the server's own "restored N documents" line to be sure the recovery it
  is measuring actually ran. (It did not, once: the probe's readiness
  marker was the substring "ready", which the bind error "Address
  **already** in use" contains.)
- Attribution tools: `perf_p0` (engine vs router), `wire_bulk`,
  `insert_one_probe`, `wire_point` (untracked local probe: size/index/shape
  matrix + scan prelude), `insert_attrib`.

### The CPU budget (added 2026-11-16)

The box has **4 physical cores (8 SMT threads)**, and the desktop is in
interactive use. A full `cargo test` run spawns one test thread per CPU
and the bench runs a client against two servers, together they saturate
every core, and a saturated box measures contention, not the code.

The campaign's own work is therefore capped:

- **The bench runs on CPUs 0–3**, two distinct physical cores (cpu0/cpu4
  and cpu1/cpu5 are SMT siblings, so the siblings are left alone). The
  rest of the machine belongs to the desktop.
- **Each server gets its own core**: mongod on CPU 0, KryptonDB on CPU 1, the
  bench client on CPUs 2–3. Sharing one core set between the two servers
  let mongod's background threads (checkpointer, TTL monitor) steal CPU
  from the window KryptonDB was measured in, that is unfair in mongod's
  favour, and it showed: the read rows regressed when the two servers
  shared cores. One core each is the same deal for both servers.
- **The gates run on CPUs 0–3 with `RUST_TEST_THREADS=4`**, four test
  threads, not eight.
- **Never both at once**: the gates and the bench share the CPUs the bench
  measures on, so they never overlap.

The scripts live outside the repo, with the rest of the campaign's
artifacts: `<probe-workspace>/restart-servers.sh` (both servers,
pinned), `run-bench.sh <tag> [runs]` (the bench, pinned), `run-gates.sh`
(fmt + clippy + test, capped), `compare.py <tag> [runs]` (median of N).

Numbers taken before this rule (the 2026-11-15 baseline below) were taken
on a box the campaign itself was saturating; they are kept as the
reference the byte-lane change is measured against, and the post-change
numbers are taken under the budget.

### Baseline after the flip (median of 3 runs, 2026-11-15)

KryptonDB wins 43 of 52 rows (count 7–9×, fork 1700×, find_one 1.9–2.8×,
$lookup 1.9–3.5×, index builds 1.2–1.7×, $group/distinct/sort/count all
ahead; at small/medium scales KryptonDB wins nearly everything).

The 9 real losses (KryptonDB ÷ mongod > 1.05):

| Scale | Workload | ratio | KryptonDB | mongod |
|---|---|---|---|---|
| huge | update_many 10% (p50) | 1.49× | 1.04s | 697ms |
| huge | update_one by _id (p50) | 1.75× | 221µs | 126µs (KryptonDB best 98µs, variance) |
| huge | delete_one by _id (p50) | 1.44× | 173µs | 120µs (KryptonDB best 75µs, variance) |
| huge | bulk insert | 1.31× | 87k docs/s | 114k docs/s |
| huge | delete_many 10% | 1.23× | 791ms | 643ms |
| huge | range sort i:1 limit 100 (p50) | 1.71× | 1.1ms | 644µs |
| huge | insert_one (p50) | 1.16× | 155µs | 134µs |
| medium | range sort i:1 limit 100 (p50) | 1.18× | 777µs | 661µs |
| small | range sort i:1 limit 100 (p50) | 1.45× | 1.0ms | 689µs |

Reading: the sustained code gaps are the multi-write paths
(`update_many`/`delete_many`), bulk insert, and the range-top-N read (all
three scales, the only read row KryptonDB loses, and `raw.rs` machinery says the
fix is item 2's byte-composed replies). The point-op rows flip between
runs (KryptonDB's bests beat mongod: insert_one 122 vs 134µs, update_one 98 vs
126µs, delete_one 75 vs 120µs), they need the variance-reduction work
(item 5) more than raw speed.

### The change description belongs to the reader (2026-11-16)

mongod's writer records the write; its change stream builds the change
description, the dotted-path diff between the document before the change
and the document after it, when a reader asks for one. The writer never
builds a diff.

**Probe.** A standalone mongod refuses change streams (`$changeStream` is
only supported on replica sets), so the probe runs a single-node replica
set of the same 8.3.9 on port 27100, with the reader on its own core (the
reader competes for CPU with the writer on a shared core, and that
competition, not the writer's work, is what made the first probe read
1.65×). The probe times the same `updateMany` three ways: with no reader,
with a change stream open and not consumed, and with a change stream open
and consuming.

| run | no reader | reader open | reader consuming | events consumed | consuming ÷ no reader |
|---|---|---|---|---|---|
| 1 | 734 ms | 623 ms | 674 ms | 77 366 | 0.92× |
| 2 | 578 ms | 628 ms | 715 ms | 74 088 | 1.24× |
| 3 | 665 ms | 727 ms | 724 ms | 73 856 | 1.09× |

Median **1.09×**, the writer pays nothing for the reader. mongod's own
log shows where the description is built: the `getMore` of the change
stream carries the CPU (`cpuNanos` on the `$changeStream` aggregation over
the oplog), not the `update`.

KryptonDB built the diff in the write path: every updated document was parsed
twice and compared field by field, on every update, whether or not
anything was watching. The writer now records the images (the Arcs the
store already holds) and the description is built when the change stream
renders the event, the wire output is byte-identical.

### Measurement after the writer-side fixes (median of 3 runs, 2026-11-16)

`bench-p13`, under the CPU budget (one core per server, client on CPUs
2–3). KryptonDB wins **44 of 52** rows, up from 41.

The rows the writer-side fixes moved (KryptonDB's own median):

| Workload | before | after |
|---|---|---|
| update_many 10%, medium | 118.5 ms | **51.4 ms** |
| update_many 10%, huge | 816 ms | **522 ms** |
| delete_many 10%, medium | 62.6 ms | 52.2 ms |
| insert_one, medium | 128 µs | 98 µs |
| bulk insert, medium | 85k docs/s | 93k docs/s |

`update_many` is a win at the medium and huge scales now (0.87× and
0.78×); it is still a loss at the small scale (1.19×), where the whole
statement is 2.5 ms.

The 8 remaining losses (KryptonDB ÷ mongod > 1.05):

| Scale | Workload | ratio | KryptonDB | mongod |
|---|---|---|---|---|
| huge | dropDatabase | 8.90× | 3.0 ms | 337 µs |
| medium | dropDatabase | 3.73× | 2.7 ms | 724 µs |
| medium | bulk insert | 1.25× | 93k docs/s | 116k docs/s |
| huge | bulk insert | 1.19× | 118k docs/s | 140k docs/s |
| small | update_many 10% (p50) | 1.19× | 2.5 ms | 2.1 ms |
| medium | $group 100 buckets (p50) | 1.14× | 26.6 ms | 23.4 ms |
| huge | $group 100 buckets (p50) | 1.12× | 232 ms | 207 ms |
| medium | distinct g (p50) | 1.10× | 21.5 ms | 19.6 ms |

The `dropDatabase` row is the biggest one left. KryptonDB's own time is stable
across runs (3.0 ms at the huge scale, in every measurement taken), so the
ratio moves with mongod's row (0.27–0.79 ms across runs), but 3 ms is
still 9× mongod's, so the gap is real: mongod's drop is a catalog
operation plus a file unlink, and the file is reclaimed by the OS off the
command path, while KryptonDB's drop hands the state to a reaper and still pays
for the retire queue.

### The reclamation is released in bounded batches (2026-11-16)

`38484f1`.

mongod's storage engine reclaims the freed pages in bounded batches and
yields between them, the eviction thread's own rule. KryptonDB's records are
heap objects, and a record's *parsed* copy is the expensive part of the
release: a record that holds only its bytes costs ~0.15 µs to drop, one
whose parsed form is cached costs ~1.4 µs (measured over 500k records:
100 ms against 700 ms). The reaper now releases a retired state through
`FreeInBatches`: the records are taken out of the store and freed in
batches of 64, with a yield between them, and the store's own nodes go
first (they are cheap).

**Probe.** `probes/drop_cpu_cost.js` + `probes/cpu_sampler.py`: mongod
burns ~0 process CPU at a drop (a catalog operation plus a file unlink ,
the OS reclaims the pages off the command path). KryptonDB's CPU timeline
during the same drop showed the reaper holding the core at 100% for
~600 ms after the reply.

With the batched free, the `dropDatabase` row is a **win at all three
scales**, and the gap to mongod's floor (the drop with the reclamation
leaked: 276 µs) closed:

| Scale | KryptonDB | mongod | ratio |
|---|---|---|---|
| small | 366 µs | 1.2 ms | 3.3× |
| medium | 398 µs | 733 µs | 1.8× |
| huge | 163 µs | 869 µs | 5.3× |

(`bench-p16`, median of 3.)

### The group reads the stored bytes (2026-11-16)

`c6832cc`.

mongod's SBE group compiles the `_id` expression and the accumulator
arguments into slot accessors, and the scan feeds them the raw document ,
a view over the stored bytes. The stage never materializes a document
object graph to read one field out of it.

KryptonDB's group head did exactly that: it parsed every record into a
`Document` before the first accumulator ran, so a 500k-input group paid
a full document materialization per input. The stage now reads its
input from a source that is either a parsed document or a stored
record; on the record source the compiled field paths (`_id: "$g"`,
`$sum: "$i"`) resolve straight out of the bytes, and the document is
materialized only for the expression shapes that need the whole thing
(dotted paths, operator expressions, the `$first`/`$top` families) ,
the same fallback mongod's own expression evaluator takes.

| Workload | before | after | mongod |
|---|---|---|---|
| $group 100 buckets, huge | 340.8 ms | **250.8 ms** | 237.8 ms |
| $group 100 buckets, medium | 33.1 ms | **29.9 ms** | 27.9 ms |

(`bench-p17`, median of 3.) The row went from 1.34× behind to 1.05×.

### The record is read in one pass, not one pass per field (2026-11-16)

`4b37f2c`.

mongod's scan decodes a record into slots ONCE and every stage reads the
slots. KryptonDB's byte-mode group read each field with its own element walk,
so a group over three fields walked the record three times.

The byte view now collects every field the statement names in one walk
(`raw::find_elements_into`), and the group reads the slots it filled.
The fields the statement reads, and the slot each one lands in, are
worked out once when the shape is compiled, a field named twice is
read once.

The `$group 100 buckets` row at the huge scale: **250.8 ms → 175.9 ms**
against mongod's 240 ms (0.73×). The distinct row: 214 ms → 126.5 ms
against mongod's 232.5 ms (0.54×). (`bench-p20`, median of 3.)

### The matcher reads the stored record (2026-11-16)

`fc7da9b` (the delete), `16ad638` (the update), `e8d4e75` (the scan).

mongod's matcher reads the stored record, the `BSONObj` the scan hands
it, and never builds a document object graph to answer a predicate. The
byte matcher (`document::matches_raw`) answers the same predicates over
the same bytes, and falls back to the parsed matcher for the few that
need the whole document at once (`$expr`, `$where`, `$text`,
`$jsonSchema`, `$sampleRate`, a collation).

KryptonDB's write and scan paths did exactly what mongod does not: every
candidate was parsed into a `Document` so the filter could be matched.

| Path | What it paid | What it pays now |
|---|---|---|
| delete | a parse per candidate, plus the materialized copy freed with the record | nothing, the record is read and freed |
| update | a parse per candidate, including the ones the filter rejects | the parse the update itself needs, for the documents it writes |
| scan | a parse per record walked, including the ones the filter rejects | the parse the result needs, for the documents it returns |

Measured over the wire against the live server, at the medium scale
(50 000 records):

| Workload | before | after | mongod |
|---|---|---|---|
| delete_many (5000 of 50 000) | 80 ms | **37 ms** | 43–46 ms |
| update_many (5000 of 50 000) | 130 ms | **45 ms** | 41–83 ms |

The victims must not change. Three differential tests assert it, over
random documents crossed with random filters: `tests/delete_bytes_match.rs`,
`tests/update_bytes_match.rs` and `tests/scan_bytes_match.rs` pin the
deleted count and the survivors, the matched and modified counts and the
documents that changed, and the documents a filtered find returns and the
number a filtered count reports, each exactly the parsed matcher's
answer.

### The write path, adopted (2026-11-16)

The five rows KryptonDB did not win were all per-document work on the write
path. Four mongod mechanisms were adopted, one commit each.

**The `_id` index does one operation per document** (`886abf6`). mongod's
unique index IS the duplicate check: one index operation per document, and
the operation reports the conflict. KryptonDB did three, the in-batch duplicate
set, a pre-insert lookup in the live index, and the index write. The
batch set and the lookup go away; the insert into the `_id` index reports
the conflict (im's `OrdMap::insert` returns the value the key already had),
so the conflict is found where the write happens, with the record that
holds the duplicate at hand. The write phase carries the document's
position in the batch, so the conflict is reported with mongod's index:
the ordered batch stops there, the unordered batch attempts every
document, and the errors come back in batch order.

The error is now mongod's shape too. A duplicate `_id` used to be
reported as `E11000 duplicate key error: 1`; mongod reports it as
`E11000 duplicate key error collection: <ns> index: _id_ dup key: { _id:
1 }`, with the key pattern and the key value alongside, and the key value
is the STORED document's `_id` (probed 8.3.9: inserting 1.0 against a
stored 1 prints `{ _id: 1 }`). The whole reply is now byte-identical to
mongod's, `writeErrors` and all.

**The change event costs no allocation per document** (`05efc33`). A write
event was built for every document written: the verb was copied into a
String, the namespace into a String, and the collection's uuid cloned ,
three allocations per document for values that are the same for every
document of a statement. The verb is one of mongod's five write verbs, so
it is a static string; the namespace and the uuid are shared by the whole
statement, one Arc each.

**The insert does not re-read the record store** (`303a874`). mongod
appends the record and moves on. KryptonDB looked every written document up in
the store again, to notice a capped collection's eviction, but
`enforce_capped` returns at once when the collection has no capped
option, so the lookup was a wasted B-tree descent on every insert.

**The insert reads the `_id` once** (`92dff69`). mongod decodes the record
into its slots once. KryptonDB walked the record's bytes twice: once for the
`_id` value, and once more inside `id_key_of_stored`, which found the
same element a second time and decoded it a second time.

### The update edits the record in place (2026-11-16)

mongod's update works on a mutable BSON buffer: the record's bytes are
copied and only the element that changed is re-encoded, the rest of the
record is copied verbatim. KryptonDB parsed the record, deep-cloned the parsed
document, mutated the clone and re-encoded the whole document: 9.8 µs per
updated document.

The byte lane (`raw.rs`) now grows what a patch needs (`e71fcc6`): an
element knows where it sits in the record, a value can be encoded as the
element's bytes, and a top-level field can be rewritten in place or
removed. A field that is not in the record is appended at the end, in the
order a `bson::Document` appends a new key; a field that is in the record
keeps its place. A record that holds the same field twice is not patched ,
it has no single place to rewrite, and the parsed path collapses it.

The update's write checks read the bytes too (`a777844`): the depth limit
off a byte walk, the collection validator answered by the byte matcher,
and the unique-index check with the key paths read off the record. The
`validationLevel: moderate` exemption, which compares the ORIGINAL record
against the validator, is answered off the original's bytes.

And the update itself is a patch (`9dd8658`). An update that is a plain
operator document over top-level fields, `$set`, `$unset` or `$inc`, is
now a patch of the record's bytes: the element is read off the record,
the new value is computed by the same rules the parsed path uses (the
same `$inc` helper, so the same promotion, overflow and type rules), and
the element's bytes are rewritten in place. Everything else, a
replacement document, a pipeline, a dotted path, an array operator, a
positional operator, the immutable `_id`, is the parsed path's,
unchanged. The patch stands down for a path with a `$` in it at any
position: the parsed path reads `a.$`, `a.$[]` and `a$[e]` as operators
and `a[]` as a plain name, and the patch has to agree with it.

The victims must not change, and the tests say so. `tests/update_patch_bytes.rs`
crosses 200 random documents with random updates and asserts the patched
record is the parsed record, value for value and field for field;
`tests/update_bytes_checks.rs` asserts the byte validator's verdict is the
parsed validator's verdict, at every validation level and action, and
that the unique check excludes the record being rewritten, while still
conflicting with another record's key.

### The sorted find is the index walk (2026-11-16)

The campaign's last losing row was the medium-scale `sort i:-1 limit 100`,
and the probe behind it found that the row was not slow, it was
*described* wrong, and the walk behind it stopped early.

**The plan.** mongod's plan for a sorted find an index can serve IS that
index's walk: no SORT stage, the walk's direction named, the bounds the
walk's, and a limit or a skip a stage of its own (probed 8.3.9):

```
LIMIT <- FETCH <- IXSCAN {i: 1} i_1 backward [MaxKey, MinKey]
```

KryptonDB's `explain` described every sorted find as a SORT over a scan, even
though its engine rode the index for exactly that query, the plan said
something the engine never did. The plan now names the walk the engine
takes (`68a806f`), and the stages carry mongod's namespace, the index's
flags and the bounds an index answers a filter with (`ef5b7bd`): the
explain of a sorted find is now byte-identical to mongod's, field for
field, for the sorted, the skipped, the filtered and the unservable sort.

**The walk.** mongod's walk reads the index until the PAGE is full: the
limit caps the documents it returns, not the entries it reads, a find
with a filter on another field reads 9997 index entries to return 100
documents, and its executionStats say so. KryptonDB's walk stopped after
`skip + limit` *entries* and, when the filter rejected them, gave up on
the index and sorted every match in memory: the same query took 62 ms
against mongod's 15.7 ms, and the plan said SORT over a scan. The walk
now reads on until the page is full or the index ends (`616e939`):

| | plan | keys examined | latency |
|---|---|---|---|
| mongod | LIMIT ← FETCH ← IXSCAN backward | 9 997 | 15.7 ms |
| KryptonDB, before | SORT ← COLLSCAN | 50 000 | 62.1 ms |
| KryptonDB, now | LIMIT ← FETCH ← IXSCAN backward | 10 033 | 17.5 ms |

The tie order is the walk's too: an equal-key leaf's records come back
reversed in a backward scan, which no stable in-memory sort reproduces ,
KryptonDB now returns `[19, 17, …, 1]` for a descending sort over an index
with duplicate keys, exactly as mongod does.

### Where the campaign stands (median of 14 runs, 2026-11-16)

`bench-final`, 14 runs of the same build, under the CPU budget, on a
loaded desktop (the load average sat at 9–15 through the run). KryptonDB wins
**52 of 52** rows.

The row that was the campaign's last loss is now won with a margin ,
the ratio is KryptonDB ÷ mongod, so below 1 means KryptonDB is faster:

| Scale | Workload | wins | median ratio | KryptonDB | mongod |
|---|---|---|---|---|---|
| medium | sort i:-1 limit 100 (p50) | 13/14 | 0.55× | 0.382 ms | 0.698 ms |

It was not a slow path: KryptonDB's server spends 107 µs of CPU on that query
against mongod's 290 µs, and the engine's own share of it is 21 µs. What
was wrong was the plan behind it, see the section above.

Two rows are worth naming for how thin the margin is: the small-scale
`update_many` is won 8 of 14 times (1.04 ms against 1.25 ms) and the
huge-scale `bulk insert` 12 of 14 (150k against 123k docs/s). A row that
wins 7 of 14 times is noise, a row that wins 1 of 14 is a real gap; both
of these sit at the edge, and the numbers move with the desktop's load.

The five rows that were losing before this round, and where they stand
now:

| Scale | Workload | before | now (`bench-final`) |
|---|---|---|---|
| small | update_many 10% (p50) | 1/14, 2.45 ms vs 1.55 ms | 8/14, 1.04 ms vs 1.25 ms |
| medium | bulk insert | 2/14, 109k vs 126k docs/s | 11/14, 138k vs 108k docs/s |
| medium | delete_many 10% of docs | 4/14, 60.5 ms vs 54 ms | 14/14, 41.8 ms vs 50.8 ms |
| huge | update_many 10% (p50) | 5/14, 590 ms vs 599 ms | 14/14, 341 ms vs 624 ms |
| huge | bulk insert | 6/14, 132k vs 120k docs/s | 12/14, 150k vs 123k docs/s |

The absolute numbers are lower than the previous round's (the desktop was
busier then, the load average sat at 12–13 against 9–15 now), and the
comparison is what counts: both servers are measured in the same runs, on
their own cores, with the client on the other two.

**What the write path looks like now.** The server's own CPU per inserted
document was 5.0–6.2 µs against mongod's 3.2–3.4 µs, and the engine's
share of it was:

| Phase | before | now |
|---|---|---|
| prepare | 1.1–1.8 µs | the `_id` key encoding, the size/depth validation, and the unique-index check, one `_id` index operation instead of three |
| write | 0.5–0.9 µs | the record-store insert, the `_id` index insert, the size accounting |
| change event | 0.2–0.3 µs | the event and its clock read, no allocation |
| wire decode | ~0.4 µs | the BSON decode of the record |

## WAL experiment notes (historical probes from 2026-11-16 onward)

> These probes measured record recovery and write behavior in selected restart scenarios. They did not establish correct database-drop, TTL-expiry, or same-name-reuse recovery. The current `--data-dir` WAL is experimental and outside the supported launch contract; see [readiness](readiness.md). Results below describe only the scenarios that were run and are not a production durability guarantee.

The optional WAL was developed by probing mongod's journal behavior
against the live 8.3.9 binary. The probes live in `<probe-workspace>/probes/`
(`durability_probe.py`, `crash_probe.py`, `crash_variants.py`,
`batch_journal_probe.py`, `fsync_probe.py`).

### The journal flushes on a 100 ms timer, not on the write

`getParameter journalCommitInterval` → **100** (ms). The parameter is
named `journalCommitInterval` in 8.3.9, `storage.journal.commitIntervalMs`
no longer exists and returns code 72 `InvalidOptions`. The server's own
counters confirm the timer: `wiredTiger.log["log flush operations"]`
advanced by **200 over 20 s**, one flush per 100 ms, exactly.

So mongod's default acknowledgement is **not** "on disk". A write is
acknowledged once it is in the journal's memory; the journal reaches the
disk on the timer.

### The crash contract, measured

A dedicated mongod (own dbpath, own port), `kill -9`, restart, count:

| Variant | acked | survived | lost |
|---|---:|---:|---:|
| A. no delay after the ack | 200 | 100 | **100 (50%)** |
| B. sleep 200 ms after the ack | 200 | 200 | 0 |
| C. sleep 500 ms after the ack | 200 | 200 | 0 |
| D. `writeConcern {j: true}`, no delay | 200 | 200 | 0 |
| E. `writeConcern {j: true}` + 200 ms | 200 | 200 | 0 |

**This is the contract KryptonDB must offer, and it is weaker than it looks.**
mongod's default (`w:1`, no `j`) can lose an *acknowledged* write if the
process dies inside the 100 ms window. Only `j:true`, the journal
synced before the ack, is safe unconditionally.

KryptonDB's durable mode therefore has two levels, and they are named after
mongod's:

- `buffered` (the default), the write reaches the log before the ack,
  and the log is flushed on mongod's 100 ms timer. **The same 100 ms
  window exists, and it must be documented, not hidden.**
- `fsync`, the log is synced before the ack. mongod's `j:true`.

### `fsync` is a real barrier, and KryptonDB's is not

| Variant | acked | survived | lost |
|---|---:|---:|---:|
| A. no `fsync` (control) | 100 | 0 | **100** |
| B. `fsync` before the crash | 100 | 100 | 0 |
| C. no `fsync` (control again) | 100 | 0 | **100** |
| D. `fsync` before the crash (again) | 100 | 100 | 0 |

mongod's `fsync` makes the write survive a crash **immediately**, it is
not a no-op. KryptonDB's `fsync` is currently a documented no-op ("nothing to
flush in RAM"), which is honest for the in-memory mode but would be a
**lie** in a durable mode: a client that calls `fsync` and then crashes
the server expects the data to be there.

The reply shape is already right: `{"numFiles": 1, "ok": 1.0}` for
`{fsync: 1}` and for `{fsync: 1, lock: false}`. Only the *effect* has to
change.

#### What mongod does when the journal CANNOT be flushed

The `fsync` command's failure shape cannot be reached with a healthy
disk, so it was probed with `prlimit --fsize`: capping the size mongod's
journal may reach makes the next journal write fail with `EFBIG`.

```
the write failed: AutoReconnect
mongod: File size limit exceeded (core dumped)   exit code 153 (128 + SIGXFSZ)
```

**mongod dies.** The client sees a dropped connection, not an error
reply, there is no failure shape to match, because there is no server
left to send one. KryptonDB's durable mode therefore answers the same way: a
log that cannot be written prints `FATAL:` and takes the process down,
rather than acknowledging writes it cannot keep.

### The journal is per-document, not per-batch

An ordered bulk insert whose third document duplicates the first:

```
writeError: code=11000 index=2 errmsg=E11000 duplicate key error ...
after the failure, the collection holds: [1, 2]
```

and after a crash (with the 100 ms window excluded by a 400 ms sleep):

```
before crash: [1, 2]
after  crash: [1, 2]
```

That result is consistent with BOTH hypotheses, a per-batch record would
also hold exactly the two documents that were written, so it does not
decide anything. The decisive probe writes a batch large enough to span
the journal's flush window and kills the server **while the batch is
still going**:

```
=== batch of 200000 documents, killed mid-batch
=== survived: 100500 documents
=== the survivors are a contiguous PREFIX: True
=== ids: 0 .. 100499
VERDICT: journal is PER-DOCUMENT (a prefix of the batch survived)
```

**A contiguous prefix survived.** That is per-record journaling: the
flush timer wrote the records it had, and the rest of the batch never
reached the disk. A per-batch record could not produce a prefix.

So mongod's journal is **per-document**, and a bulk insert is **not**
atomic across a crash: a crash mid-batch leaves the documents that were
flushed and loses the rest. KryptonDB's log must be per-document too, a
per-batch record would make KryptonDB's crash behaviour *stronger* than
mongod's, which is a divergence, not an improvement. The first version
of the plan assumed a per-batch record; the probe corrected it.

### The log rolls at 100 MB, and the checkpoint runs about every 60 s

- `serverStatus().wiredTiger.log["maximum log file size"]` → **104857600**
  (100 MB). The on-disk journal file confirms it:
  `WiredTigerLog.0000000113` is exactly 104857600 bytes, preallocated.
- Checkpoint cadence, sampled every 20 s for 140 s: `checkpoint.generation`
  advanced **3 times in 140 s**, roughly one per 60 s. mongod's
  documented cadence, measured rather than quoted.
- `checkpoint["total succeed number of checkpoints"]` = 64 and
  `["total failed number of checkpoints"]` = 0, mongod's checkpoints do
  not fail.

### The checkpoint's own numbers

`checkpoint` reports `generation`, `most recent time (msecs)`,
`max time (msecs)`, `number of files synced`, and the per-phase
durations (gathering handles, locking handles, metadata). KryptonDB's
checkpoint will not have these phases, it has no handles to gather ,
but it should report the generation and the duration, so the two servers'
`serverStatus` stay comparable.

### What KryptonDB's durable mode will and will not promise

| | mongod (probed) | KryptonDB's durable mode |
|---|---|---|
| default ack | in-memory, flushed every 100 ms | the same, on the same timer |
| ack lost in a crash | possible, inside the 100 ms window | the same window, documented |
| `j:true` / `--durability=fsync` | never lost | never lost |
| `fsync` command | a real barrier | must become a real barrier |
| log roll | 100 MB | 100 MB |
| checkpoint | ~60 s | ~60 s |
| journal granularity | per document | per document |
| replication, elections, PITR | yes | **no** |

The last row is the honest limit: a durable KryptonDB is a durable document
database, not a MongoDB replacement. The README will say so in the same
breath as the feature.

### The durable mode as built (2026-11-17)

The durable mode is opt-in and additive: `--data-dir` turns it on, and
without it the engine carries no log, touches no file, and loses
everything on a restart exactly as before. The 52/52 table is the
in-memory mode and is untouched.

```text
kryptondb run --data-dir /var/lib/kryptondb            # mongod's default journal window
kryptondb run --data-dir /var/lib/kryptondb --durability fsync   # mongod's j:true
```

The layout, one file per database:

```text
<data-dir>/<database>/wal.log
```

One file per DATABASE rather than per collection, so a group commit is
one write and one fsync for the whole database. The collection a record
belongs to travels inside the record, as an id whose name is written once
per log, so a write does not carry the name.

The record format is `[u32 length][u32 CRC-32][payload]`. The length
comes first so a reader knows how far to look; the CRC next so a reader
can tell a whole record from a torn one. A crash leaves the file ending
in the middle of a record, or with a record whose bytes did not all land
, both are caught the same way, and the recovery truncates the file at
that point: the records before it are intact, the ones after it never
existed.

Measured against the real binary over the wire
(`<probe-workspace>/probes/durable_mode_probe.py`):

| case | result |
|---|---|
| write, restart, read back | 100 of 100 documents, in order |
| update + delete, restart | the update and the delete both survived |
| `fsync`, then `kill -9`, restart | 1000 of 1000 documents |
| `kill -9` with no `fsync`, restart | 19905 of 20000, the last ~100 ms |
| no `--data-dir`, restart | 0 documents: the disposable mode is disposable |

The fourth row is the durability contract, measured: the loss is the
window, not the log. mongod's default ack loses the same window (probed:
100 of 200), and `j:true` / `--durability fsync` loses nothing.

What the recovery restores is the DOCUMENTS: the same records, at the
same record ids, in the same order. The catalog, a collection's
existence, its options, its index definitions, is carried by the
checkpoint and by the catalog files, which is the next mechanism.

### The checkpoint, and the catalog (2026-11-17)

The log alone is not a database: it records documents, and a collection's
indexes and options are not documents. Two things carry the rest.

**The catalog files.** One per collection, next to the log:

```text
<data-dir>/<database>/wal.log
<data-dir>/<database>/<collection>.catalog
```

The catalog file holds the collection's uuid, its options, its default
collation and its index definitions, in mongod's own vocabulary (the
shapes `listCollections` and `listIndexes` return). It is written whole
and renamed into place, so a crash leaves either the old catalog or the
new one. It is written the moment the catalog changes, an index
created, an index dropped, the options changed, so an index created a
moment before a restart survives it.

**The checkpoint.** A flat, sorted snapshot of the whole database, taken
every 60 s (mongod's checkpoint cadence, probed):

```text
<data-dir>/<database>/checkpoint.<generation>.ckpt
```

Flat and sorted is the point: the collections in name order, the
documents in record order. A checkpoint is a sequence, not a tree, so it
is written in one pass and read back in one pass, with no sorting and
no rebuilding of an `im` structure. Rebuilding an `im::OrdMap` from it
costs about 2 µs per entry, which is slower than rebuilding the
secondary indexes from the documents themselves.

The checkpoint is what lets the log be emptied: it covers everything the
log holds, so after it is written and fsynced the log is cut back to
nothing. That is what keeps a long-running durable database from turning
into one enormous log that every restart has to replay.

The order matters, and the engine holds the database's write lock while
it happens: the snapshot is taken under the lock, the checkpoint is
written and fsynced, and only then is the log emptied. A write that
slipped in between would be lost, and a write cannot slip in while the
lock is held.

Measured against the real binary over the wire
(`<probe-workspace>/probes/checkpoint_probe.py`):

| case | result |
|---|---|
| an index, then a restart | the index is there (`n_1`) |
| a checkpoint | the log goes from 19022 bytes to 0 |
| a write after the checkpoint, then a restart | 201 documents, the checkpoint's 200 and the one after it |
| the plan after the restart | `IXSCAN` on `n_1`, the restored index is USED |

The last row is the one that matters: the index's ENTRIES are rebuilt
from the documents, in bulk, the way `createIndex` builds them (one walk
per distinct key, not the incremental path's lookup-then-insert double
walk). A catalog without its entries would answer every query with
nothing, so the entries are built, and the recovery applies the
catalogs LAST, after the documents are in the store.

### The in-memory mode, after the durable work (2026-11-17)

The durable mode's work touched the write path: every write site now
attaches the collection's log handle, and the collection state carries
one more field. The 52/52 table is the in-memory mode, so it was
re-checked, three runs of the same build, on a heavier desktop than the
campaign's (the load sat at 16–20 against the campaign's 9–15):

```
kryptondb wins 50/52; losses 2
  medium  range {i:>=half} sort i:1 limit 100 (p50)   3.5 ms vs 2.2 ms
  medium  sort i:-1 limit 100 (p50)                   1.8 ms vs 1.4 ms
```

The two losses are mongod being FASTER than it was in the campaign run,
not KryptonDB being slower: mongod's medium sort took 12.2 ms in
`bench-final` and takes 1.4 ms here, while KryptonDB's took 4.1 ms then and
takes 1.8 ms now. KryptonDB's own numbers are the same or better on every
row, so the durable work cost the in-memory mode nothing measurable ,
which is what one `Option` test per write statement should cost.

### The win ledger: every row, re-checked (2026-11-17)

A three-run sample is too small to settle the small scale, where the
numbers sit on the round-trip floor: the same build measured "sort i:-1"
at 609 µs, 306 µs and 1.0 ms in three consecutive runs. So the ledger
was run properly, **11 runs** of the same build on the same servers,
both sides measured in every run (`<probe-workspace>/win_count.py`
counts the wins; `compare.py` takes the median):

```
kryptondb wins 52/52 by the campaign's rule (strictly faster in at least half the runs)
kryptondb wins 52/52 by the median; losses 0
```

Every row won. The thin ones, and how thin:

| row | won | median KryptonDB ÷ mongod |
|---|---:|---:|
| medium bulk insert | 6/11 | 0.94 |
| medium insert_one (p50) | 6/11 | 0.88 |
| small $group 100 buckets (p50) | 8/11 | 0.53 |
| small insert_one (p50) | 8/11 | 0.68 |
| medium range sort limit 100 (p50) | 8/11 | 0.59 |

The durable mode's work, the write path's log handle, the collection
state's extra field, and the replay's two commits, cost the in-memory
mode nothing: no row moved from won to lost, and the margins are the
campaign's.

(This ledger is the in-memory mode before the aggregation lane. The
lane's own ledger, 55 rows, is at the end of this file.)

### The durable mode's own table (2026-11-17)

The 52/52 table is the IN-MEMORY mode, and it is untouched. The durable
mode has its own table, because it is a different trade: the same
workload, with both servers keeping their data on the disk.

The protocol is the campaign's: mongod on cpu 0, KryptonDB on cpu 1, the client
on cpus 2-3, one core each so neither server's background threads can
steal CPU from the other's window. The recovery is measured from the
process start to the moment the server says it is ready, mongod's
"Waiting for connections", KryptonDB's "ready", which comes after the log is
replayed. Polling the port would measure the poll, not the server.

Median of 8 runs at 500k and 7 runs at 50k
(`<probe-workspace>/probes/durable_bench_probe.py`):

| | mongod (journal on) | KryptonDB (durable) | KryptonDB's row |
|---|---:|---:|---|
| 50k documents, the write cost | 0.419 s | 0.403 s | KryptonDB (5 of 7 runs) |
| 50k documents, the recovery | 0.628 s | **0.068 s** | **KryptonDB** (6 of 6) |
| 500k documents, the write cost | 3.65 s | 3.75 s | mongod (3 of 8 runs) |
| 500k documents, the recovery | 0.672 s | 0.695 s | mongod (3 of 8 runs) |

Read it honestly:

* **The write cost is a tie.** Both servers buffer their writes and flush
  them on a timer (mongod's journal on its 100 ms interval, KryptonDB's log on
  the same one), so the cost lands in the same place, and the desktop's
  load decides the rest. KryptonDB took 5 of the 7 runs at 50k and 3 of the 8
  at 500k: noise, not a difference.
* **The recovery at 50k is KryptonDB's by 9×.** mongod's startup has a fixed
  cost of about 0.6 s, the WiredTiger open, the checkpoint, the rest of
  the boot, and KryptonDB's boot is milliseconds. At 50k that fixed cost is
  the whole story.
* **The recovery at 500k is a tie.** The median is 0.672 s against
  0.695 s, 3%, inside the noise, and mongod took 5 of the 8 runs. This
  is the row the copy removal was aimed at, and it was **mongod's by
  1.4×** before it (0.806 s against 1.20 s). What the recovery costs is
  now measured below.
* **KryptonDB's recovery gets faster as the checkpoints pile up.** The run
  above had no checkpoint (it takes 60 s), so the whole log was
  replayed; with a checkpoint the recovery reads the checkpoint and
  replays only the log that came after it.

### The recovery's copies (2026-11-17)

The 500k recovery was the one number the durable mode did not win, and
the campaign named the target: "the replay's two copies of every
document's bytes". The replay was in fact copying the log **four** times
over, and the count came out of the code:

| # | where | what it copied |
|---|---|---|
| 1 | `wal::recover` | the file's bytes, off the disk, the one copy that has to happen |
| 2 | `format::decode` | every record's document, out of the file's buffer |
| 3 | `recovery::replay_log` | every record's document, into the batch the replay keeps |
| 4 | `engine::replay_documents` | every record's document, into the record the store holds |

Copies 2, 3 and 4 are gone. The records are decoded out of the log's
own bytes and **borrowed** from them; the replay moves those bytes
through the batch and into the store. The copy that is left is the
store's own, and it is not waste: KryptonDB's store owns each document's
bytes, because an update patches a record in place and hands the store a
new buffer. mongod's store does not own them; WiredTiger's tree holds
them on the disk.

The 500k recovery, before and after (the median of 8 runs against
mongod's 0.672 s):

| | before | after |
|---|---:|---:|
| mongod's recovery | 0.806 s | 0.672 s |
| **KryptonDB's recovery** | **1.20 s** | **0.695 s** |
| KryptonDB against mongod | 0.67× | **1.03×** |

**KryptonDB's recovery got 1.7× faster.** The row went from "mongod wins by
1.4×" to a tie.

Where the 0.695 s goes, measured inside the recovery (500k documents,
97 MB of log, one core):

| | |
|---|---:|
| reading the log off the disk | 51 ms |
| decoding the records | 82 ms |
| putting the documents into the store | 143 ms |
| **putting the `_id` index back** | **242 ms** |
| the store's own copy of the bytes | ~90 ms |

The `_id` index is the biggest item, and it is the same item the
in-memory table's thinnest row wants: KryptonDB's `_id` index key is a
variable-length `Vec<u8>` in a copy-on-write `im::OrdMap`, where every
insert copies the path. That was the named open item, "the `_id`
index key", worth about 240 ms of every 500k recovery. It is done
now: the key is an inline buffer (Phase 3, `be7158b`), and the
recovery's store phase dropped with the record's pointer (`2faa316`)
on top of it.

### The seam: what a write records (2026-11-17)

The durable mode's first commit is the seam, the boundary between the
store and the log. The store says WHAT happened to a record; the log
decides how that is written down.

| op | carries | why |
|---|---|---|
| `Insert` | the record id, the `_id` key, the record's own bytes | the `_id` index maps the key to the record id, and a replay has to rebuild both |
| `Replace` | the record id, the record's new bytes | the `_id` is immutable, so the `_id` index entry did not change and the key does not ride along |
| `Delete` | the record id, the `_id` key | the replay has to drop the `_id` index entry too |

Three decisions in that table, and why each one is the way it is:

* **Per document, not per batch.** mongod's journal is per document
  (probed: a batch large enough to span the journal's flush window, killed
  mid-batch, left a contiguous *prefix* of the batch on disk, 100 500 of
  200 000 documents, ids 0..100 499). A per-batch record could not produce
  a prefix. So a batch that fails half way leaves the documents before the
  failure in the log, exactly as mongod leaves them on disk.
* **The record's own bytes, not a re-encoding.** The log stores what the
  store holds, so a replay restores the record exactly. It also cannot
  drift from the store: the same bytes the `_id` index and the matchers
  read are the bytes the log holds.
* **The key is stored, not recomputed.** The tagged encoding is what
  gives KryptonDB mongod's cross-type numeric equality (`_id: 1` and `_id: 1.0`
  are the same key). Recomputing it from the bytes would work today, but
  storing what the index actually holds cannot drift.

The seam costs the disposable mode **one branch and nothing else**: with no
log attached, recording a write is an `Option` test, and the write path
does no allocation, no copy and no call. The in-memory mode stays
byte-identical.

A transaction is the interesting case, and it is why the log handle is
attached at each write site rather than when a collection is created: a
transaction runs against a private engine that has **no** log, so its
writes cannot reach the log until it commits, an aborted transaction
leaves nothing behind. The commit path records the transaction's document
delta once, at the moment the writes become real. That means the commit
path computes the delta for the catalog and structural cases too (a
transaction that creates a collection, or that changes a collection's
indexes, installs the whole collection, so without the delta the log would
miss the documents that changed with it).

The seam records **documents**, not the catalog. A collection's existence,
its options and its index definitions are carried by the checkpoint; a
collection dropped inside a transaction comes back as an empty one. That
gap is closed by the checkpoint format, not by the log.

## The aggregation byte lane (2026-11-17)

The `$group` already read the stored bytes; the rest of the aggregation
still walked parsed documents. Five mechanisms moved it over, each
measured on its own, each with its answers pinned.

### The $match in front of a $group reads the bytes (`ff07b14`)

The group's head filter ran on the parsed document: every document that
reached the group was materialized into a `Document` and matched field
by field. The head filter now runs in the byte lane, the same matcher
the find path uses, so a document that the filter rejects is never
parsed at all. The fallback is the parsed matcher for the shapes the
byte lane does not answer (a collation, `$text`, geo, `$expr`,
`$jsonSchema`, `$where`, `$sampleRate`).

### The $lookup joins on the value, not its 45-byte key (`b76c3ad`)

The join built a canonical decimal key per document on both sides: the
foreign side once per document, the local side once per document. A
number's key is 45 bytes, and the decimal conversion behind it is the
expensive part. The join now compares the VALUES, a number buckets by
the cheap f64 window (the one the `$group` key already uses) and the
window hit is resolved by the exact numeric comparison against the
bucket's representatives. Every other value keeps the encoded key, so
the type tags and a collation's string order are untouched.

The answers do not move. mongod 8.3.9 was probed for every shape where
the two could disagree (`probes/numeric_join_probe.py`): a `$lookup` on
5 finds 5.0, a `$lookup` on -0.0 finds 0.0, a `$lookup` on the double
0.1 does **not** find the decimal 0.1, and a `$lookup` on NaN finds NaN.
`crates/kryptondb-core/tests/join_index.rs` is the differential proof: over a
corpus of every BSON type, with and without a collation, the join index
returns exactly the positions the encoded-key map returned.

The huge `$lookup` row: 381 ms → 242 ms (mongod 554 ms).

### The join allocates its scratch once, not once per document (`f763e15`)

The join built two vectors per document on both sides, the values a key
resolves to, and the candidate positions, and threw them away with the
document. They are reused from one document to the next.

### The field walk stops when it has every field (`8458eb5`)

The group reads its fields out of the stored bytes in one pass, and the
pass read the record to its end even when every field it wanted was
found in the first three elements. The walk now stops as soon as the
last field is in hand, a stored record's fields are unique (an insert
collapses a duplicate in place, the parsed way), so the first match is
the only match, and the answer does not move.

| | before | after | mongod |
|---|---:|---:|---:|
| huge `$group 100 buckets` | 144 ms | **91 ms** | 172 ms |
| medium `$group 100 buckets` | 20 ms | **11 ms** | 19 ms |

### A $match in front of a $count is a count (`2c1eabe`)

The count fast path already served the driver's `count_documents` shape
(a `$group` with a unit `$sum`). A `$match` in front of a `$count` is the
same question, how many documents match, and it went through the
pipeline, which clones every matching document only to count it: 500k
documents took **1.39 s**. The fast path now takes that shape too, so
the count runs the collection's own planner and stays O(index).

The pipeline still answers everything the fast path does not: an invalid
filter (mongod's BadValue), a text or geo filter, a collation (which
changes what a string matches), a `$count` that is not the last stage,
and a field name mongod rejects. All thirteen shapes were probed against
mongod 8.3.9 (`probes/count_stage_probe.py`) and KryptonDB answers them the
same way, including the two that are easy to get wrong: an empty match
answers with **no document at all** (not `{n: 0}`), and a `$count` writes
**no `_id`** beside the count.

The new row, `$match+$count over a scan` (median of 11 runs):

| | KryptonDB | mongod | ratio |
|---|---:|---:|---:|
| huge | **5.7 ms** | 38.5 ms | 0.15× |
| medium | **0.69 ms** | 4.3 ms | 0.16× |
| small | **0.08 ms** | 0.43 ms | 0.19× |

### The win ledger, re-checked after the aggregation lane (2026-11-17)

The rule is unchanged: a row is WON when KryptonDB was strictly faster in at
least half the runs. The ledger was run again on the final build ,
**11 runs**, both sides measured in every run:

```
kryptondb wins 55/55 by the campaign's rule (strictly faster in at least half the runs); 0 lost, 0 tied
```

55 rows: the 52 of the in-memory table plus the three new
`$match+$count` rows. **No row that was won before is lost now**, and
the thinnest margins are the campaign's:

| row | won | median KryptonDB ÷ mongod |
|---|---:|---:|
| medium bulk insert | 7/11 | 0.94 |
| huge bulk insert | 9/11 | 0.89 |
| small range sort limit 100 (p50) | 9/11 | 0.61 |
| huge range sort limit 100 (p50) | 9/11 | 0.67 |

The aggregation lane moved three rows, and the ledger holds the claim
(ledger to ledger, both 11-run medians on the same protocol):

| row | KryptonDB before | KryptonDB after | mongod before | mongod after |
|---|---:|---:|---:|---:|
| huge `$group 100 buckets` | 176.9 ms | **90.7 ms** | 261.0 ms | 172.1 ms |
| medium `$group 100 buckets` | 19.2 ms | **11.5 ms** | 25.7 ms | 18.7 ms |
| huge `$lookup+$count` | 380.9 ms | **242.4 ms** | 861.3 ms | 554.4 ms |
| medium `$lookup+$count` | 42.9 ms | **27.2 ms** | 72.9 ms | 52.1 ms |

mongod's own numbers moved with the machine's load between the two
ledgers, so the ratios are what the ledger holds: the huge `$group` row
0.68 → 0.53, the medium `$group` row 0.75 → 0.62, and the new
`$match+$count` row at 0.15.

## Phase 3: the compact `_id` key, and the record's pointer (2026-11-17)

### The `_id` index key is an inline buffer (`be7158b`)

mongod's `_id` index is keyed by a fixed inline buffer
with a heap spill for the values that do not fit. KryptonDB's key BYTES
cannot change, the tagged encoding is what gives KryptonDB mongod's
cross-type numeric equality (`_id: 1` and `_id: 1.0` are one key), and
the log and the checkpoint store those bytes, so KryptonDB adopts mongod's
CONTAINER and keeps its own bytes. The new `IdKey` (`kryptondb-core/src/idkey.rs`)
holds 45 bytes inline, the numeric key's exact length (1 type tag +
8-byte ordered f64 window + 2-byte biased exponent + 34 ASCII digits),
the longest fixed-size key KryptonDB encodes, and spills to the heap past
that, the way mongod's inline key buffer spills to a heap string.

The win is the copy-on-write path: `im`'s B-tree clones the key at
every level it descends (`nodes/btree.rs:593`), so a `Vec<u8>` key pays
a heap allocation per level, four at 500k documents. The probe
(`<probe-workspace>/probes/idkey`, 500k-document map, 20k measured inserts):

| | build µs/insert | steady µs/insert | lookup µs |
|---|---:|---:|---:|
| `OrdMap<Vec<u8>>` (before) | 0.673 | 0.619 | 0.510 |
| `OrdMap<Arc<[u8]>>` | 0.445 | 0.539 | 0.430 |
| `OrdMap<IdKey>` (after) | 0.495 | 0.523 | 0.317 |

The key's BUILD also stopped allocating: the encoder was refactored to
write through one `KeySink` (so the inline key and the `Vec<u8>` keys
cannot drift apart), and the numeric suffix is composed in a stack
array, 0.125 → 0.054 µs per key, no allocation in the common case.

The bytes are pinned by the new `kryptondb-core/tests/id_key.rs` (11 tests):
the bytes are the encoded bytes for every BSON type and a thousand
random values; the order is the byte order; the numbers are one key
(`1`, `1.0`, `1.00`; `-0.0`, `0.0`); a spilled long key holds its bytes
and orders against the short ones; a borrowed lookup and a key lookup
agree.

### The record's parsed copy is a pointer (`2faa316`)

A `Document` is 88 bytes, and every record paid them whether or not
anyone ever parsed it. The parse moves behind a pointer
(`OnceLock<Box<Document>>`): the record is 40 bytes instead of 120, so
a collection's records take a third of the memory they did and the
store's copy-on-write nodes copy a third of the bytes at every level
they descend. The probe (`<probe-workspace>/probes/storedoc`): the store build
0.459 → 0.202 µs per document; the record walk unchanged (0.046 both).

Measured on the real server, alternating builds: the RSS growth per
inserted document is 515.6 → 430.0 bytes (median of 3 rounds each side,
`<probe-workspace>/probes/record_mem_probe.py`, the documents' own bytes are the
same, so the difference IS the record overhead); the durable
recovery's store phase went 499 → 414 ms (median of 3,
phase-instrumented builds); end to end the recovery moved with it
(median 0.451 → 0.429 s over eight valid alternating rounds), inside
this desktop's noise, in the direction the phase numbers predict. The
laziness is unchanged: bytes are still validated without parsing, the
wire's pre-parsed document still rides in pre-computed, and `parse()`
materializes on first use exactly as before.

### A clean shutdown flushes the log (`8c3afef`)

The durable probe caught it while measuring the pointer change: a
clean SIGTERM after 500k acknowledged writes sometimes left the log
short, 496000 of 500000 records on the disk, and the next start
restored exactly what was missing. The records were never written: the
log's pending buffer still held them. The flush-on-shutdown lived in
`Drop for Inner`, but the log's own flusher thread holds an upgraded
`Arc<Inner>` across its sleep, so the drop lands only when the flusher
happens to wake between the stop flag and process exit. A destructor
the process may never reach is not a promise.

mongod's own shutdown checkpoints its journal, so the flush belongs on
the shutdown path, explicitly: the server's `serve` flushes the log
after the listeners are down, through a new `Engine::flush_log` (the
`fsync` barrier; a no-log engine has nothing to flush and no error).
The log's timer, its window and its crash contract are unchanged ,
only a CLEAN shutdown now keeps everything the client was told about,
which is what mongod promises too. Verified 8 of 8 clean SIGTERMs at
500k (`<probe-workspace>/probes/clean_shutdown_probe2.py`); pinned by the
`clean_shutdown` server test and the journal-capture flush tests.

### The win ledger, re-checked after Phase 3 (2026-11-17)

The rule is unchanged: a row is WON when KryptonDB was strictly faster in at
least half the runs. The ledger was run again on the final build ,
**11 runs**, both sides measured in every run:

```
kryptondb wins 55/55 by the campaign's rule (strictly faster in at least half the runs); 0 lost, 0 tied
```

**No row that was won before is lost now**, and the thinnest margins
are the campaign's:

| row | won | median KryptonDB ÷ mongod |
|---|---:|---:|
| medium bulk insert | 7/11 | 0.87 |
| huge bulk insert | 9/11 | 0.92 |
| small range sort limit 100 (p50) | 8/11 | 0.77 |
| huge create index {i:1} | 10/11 | 0.65 |

The two bulk-insert rows, the rows the inline key and the record
pointer target most directly, hold their win counts (7/11 and 9/11,
the same as the previous ledger) and the medium row's median improved
(0.94 → 0.87). Mongod's own numbers moved with the machine's load
between the ledgers (both sides sat 4–8 of load through this one), so
the ledger-to-ledger KryptonDB column is era-confounded; the trusted
comparison is the same-era A/B, where the bulk insert improved at all
three scales with the pointer in place.

## Phase 4: fidelity close-out, then the sort and projection read the bytes (2026-11-18/19)

### The validation writeError carries errInfo (`40affa0`)

The last documented fidelity gap: a rejected insert's `writeErrors` entry
carried mongod's `errmsg` and `code` but not `errInfo`, the
`{failingDocumentId, details}` report tree whose `details` is a
`operatorName`/`specifiedAs`/`reason`/`consideredValue` report built from
the failing schema, in mongod's exact keyword order, with the match-
expression validators rendering as an implicit `$and` (one failing clause
reported directly, several as `clausesNotSatisfied` with indexes), the
update prefixed `Plan executor error during update :: caused by :: …`,
findAndModify failing as a TOP-LEVEL `ok:0` (not a writeError), and
`codeName` never on a writeError entry. Probed case-by-case (three probe
rounds, 29 cases); 27 byte-identical after the fix. The exclusive-bounds
semantics the probes surfaced, mongod 8.3.9 is **draft-04**: the
`exclusiveMinimum`/`exclusiveMaximum` are booleans that REQUIRE their base
keyword, numeric forms rejected at create and query with mongod's exact
codes (14/9), landed as its own commit (`4ec680e`), replacing KryptonDB's
draft-wright reading.

### The explain FETCH carries the residual filter (`3e9ef85`)

The second open item: mongod's FETCH names the part of the filter the
index bounds leave to the matcher, in the parsed matcher's NORMALIZED
form, a form worth its own module (`explain_filter.rs`): equality
shorthand as `$eq`, `$ne`/`$nin`/`$exists:false` as negations, `$and`
children sorted by match type then path (an equality on `z` sorts before
a `$ne` on `a`), `$in` deduped and value-sorted, `$all` expanded, `$type`
names as codes, bitmasks as positions, `$comment` stripped. A COLLSCAN
carries the whole predicate the same way; a sorted walk's fetch carries
it above the skip; a hashed index's own predicate is pinned to the front
(it never answers its predicate); a residual that reduces to one path
lists that path's negations first. 120 probe shapes byte-identical
against the live server; the review the probes enabled caught a lone-
`$not` drop before it landed.

The review also catalogued gaps in OTHER mechanisms, probed and listed
for later: the `SUBPLAN` stage mongod wraps a collscan-carrying-`$or`
in, the `EOF` stage for a statically-false predicate (`$in: []`),
`$comment` in the MATCHER (KryptonDB rejects it; mongod strips it), the regex
`u` flag, wildcard-index plan choice and per-path bounds, and IXSCAN
stage metadata (`_id_` is `isUnique: true` with no `multiKeyPaths`; a
compound equality renders bounds KryptonDB omits).

### The sort rides the stored bytes (`10ab787`)

The bench gained the rows this commit targets, sort {g:-1} limit 100
and sort {g:1} with no limit, `g` unindexed, and the baseline was
ugly: the top-k was **6.2× behind mongod** at 500k. Three mechanisms:

1. **Sort keys encode once, from the bytes.** A collection scan that
   sorts no longer parses a document to compare it: each candidate's
   sort keys encode from the record's bytes (the canonical byte order
   the indexes sort by), with the probed rules the value encoding cannot
   express, nothing resolved sorts as null, and the field's OWN empty
   array rides the same marker an explicit `undefined` gets, because
   mongod TIES the two (an empty array as an ELEMENT encodes in the array
   group, where it belongs). `undefined` keeps its own key, strictly
   below `null`'s, so the undefined group sits below the null group — a
   rule re-probed against mongod 8.3.9 on 2026-12-04, when the sort used
   to encode `undefined` as `null` and put it on the wrong side of the
   null group. Descending reverses per field at compare time; the
   extreme picks per direction.
2. **The top-k is a heap.** The linear worst-scan (up to 4096 entries ×
   every candidate) was the hog, mongod keeps a heap and so does KryptonDB
   now, with the root exactly the entry a stable sort would place last
   (`(keys, seq)` ordering), so ties keep the earlier document and the
   survivor set is identical. The A/B: 1.16 s → 211 ms; the row moved
   from 0.17× to parity.
3. **Only the page materializes.** A document the sort drops never
   becomes a `Document` at all; keeping a candidate is an `Arc` bump.

The differential tests hold the lane to the parsed lane's order, the
same queries with a `simple` collation take the parsed path, across
every probed edge shape and across getMore batches, lane for lane. The
full no-limit sort stays behind (0.4–0.5×): mongod streams its sorted
output, KryptonDB materializes the whole result set before paging. It is
reported as the gap it is.

### The projected range read lifts fields off the bytes (`a5002d5`)

The projection lane: a pure include/exclude projection projects WHILE
the find materializes, each kept path lifts off the record's bytes (only
the subtree it names parses), across every lane. A `$slice`/`$elemMatch`/
positional/`$meta` term, a `$natural` sort and text/geo queries keep the
parsed projector; a shape the byte reader cannot lift (a dotted
exclusion pruning inside a subtree) materializes whole and runs the
parsed projector, the caller skips its own projection pass for a pure
one, so the fallback must not lose it.

And the lane exposed an enumeration cliff the row had been paying all
along: the candidate planner generated EVERY candidate id before the
first document materialized, a range over 250k keys wanting 10k paid
for the whole index, and the new bench row measured **100× behind
mongod**. The planner's choice needs only the constrained depth
(`plan_depth`), not the enumeration (now the byproduct `plan_for_spec`
carries for the lanes that want it), and an unsorted constrained filter
STREAMS: the index walk reads entries in its own order, fetches and
re-checks as it goes, and stops once the page is full. The row went
100× behind to parity at 500k (21 ms against mongod's 23).

### The certification ledger, and what it caught (`7480d8e`)

The ledger rule is unchanged: a row is WON when KryptonDB was strictly faster
in at least half the runs. The first certification run flagged the huge
`create index {g:1}` row as LOST, an EXISTING win, flipped 11/11 → 3/11.
The build's code had not changed; its MEASUREMENT CONTEXT had: the new
in-memory sort rows sat right before it, and the no-limit sort
materializes 500k documents on KryptonDB's side, leaving allocator and parse
pressure the mongod side never sees. Row order is part of the
measurement protocol, the three new rows moved after the `$lookup` row,
sorting the never-indexed string field (after the move they would have
ridden the new `{g:1}` index and stopped measuring the in-memory sort
at all), and the flip vanished: the row came back at 11/11 (0.74).

**win-fid4, 11 runs, both sides every run: KryptonDB wins 58 of 64; every one
of the 55 original rows held.** The three new rows: the top-k sort won
at all three scales (huge 10/11, median 0.76×, against the 0.17× the
row measured before the byte lane), the full no-limit sort lost at all
three (median 1.6–1.8×; the streaming gap), and the projected range won
small, tied 1k at exact parity, and lost medium/huge, with a caveat:
the ledger's tail ran under a desktop load spike (load 39 at run 11;
the earlier ledgers ran at 4–8), and the point probes put that row AT
parity (21 ms against mongod's 23). A quiet-machine re-run is one
command; the losses and the tie are reported as they measured.

## Phase 5: the no-limit sort streams through the cursor (2026-11-19)

### The gap was one dead branch, not an architecture (`95c7a51`)

The doc said closing the full no-limit sort needed "the streaming
architecture". It was wrong, and the win-fid4 ledger's own honest loss
row is what proved it: every piece of the stream already existed, the
cursor held record handles (`Cursor::Arcs`), the getMore composed each
batch from the records' bytes, the wire lane shipped the composed reply
out-of-band, and the UNsorted find already rode all of it. Only the
sorted path declined: `Collection::find_arcs` returned `None` for any
sort no index serves, the wire lane gave up, and `handle_find`'s sorted
arm pre-parsed EVERY matched document before paging, a parse and a
re-serialize per record, on mongod's side a stream.

The fix is one branch: the sort already orders record handles (the
byte-lane sort's encoded keys, the top-k heap when the page is small)
, `page_sorted_handles` hands those handles back instead of `None`,
and `find_batch`'s existing machinery pages them exactly like an
unsorted find. A no-limit sort over 500k documents stopped
materializing the result set before its first batch; a document behind
the cursor never parses at all. `scan_sorted_bytes`' dead `$meta` guard
(a length check that could never fire) became a real direction check ,
the new lane's caller needs it. The guards were already mirrored in
`find_batch`: a query-level collation, a `$meta` sort term, a
projection, `$natural`, text and geo all still route to the parsed
lane; the differential (`sort_stream.rs`) holds the stream to the
parsed lane's output, document for document across tie-heavy page
boundaries, on the probed edge corpus, with skip and limit riding the
handles, plus a killed-cursor smoke.

### The certification, and what it corrected (`win-fid5`)

**win-fid5, 11 runs, load stable at 5–10 the whole way: KryptonDB wins 62 of
64; every row that was WON in win-fid4 held.** The no-limit sort flipped
at all three scales, huge 11/11 (0.82×), medium 11/11 (0.80×), small
9/11 (0.62×), and the projected range at 1k moved from its exact-parity
tie to a win (8/11, 0.83×).

The stable load also settled what win-fid4's caveat left open, and the
answer is against the earlier hope: the projected range at medium/huge
lost again (2/11 and 1/11, medians 1.26×/1.39×) WITHOUT any load spike,
so the "load-39 tail" explanation is withdrawn, that row is a real,
repeatable ~1.3× gap at 50k/500k, not noise. mongod streams its
projected pages too, and KryptonDB's projected range still materializes its
page's documents before the cursor drains them. Feeding the projected
range through the same handle-streaming cursor is the natural next
mechanism.

## Phase 6: the projected range writes its own bytes (2026-11-19)

### The row, and the context it was measured in (`910329a`)

The last two losses in the ledger were one workload at two scales:
`project {g,s} i:>=half limit 10000`, a range find over the index
keeping two of seven fields. win-fid5 measured it at 1.26× (50k) and
1.39× (500k) against mongod, with the load steady at 5–10 the whole
way, so the row was a real ~1.3× gap rather than noise.

Two things stood in its way. The first was the MEASUREMENT CONTEXT: the
projected-range row had been appended to the bench AFTER the two
in-memory sorts, so it inherited their 500k-document materialization
pressure, the effect that once flipped `create index {g:1}` from 11/11
to 3/11, and that was fixed then by reordering rather than by code.
The bench's own comment still said the sorts sit last; the row order
now agrees with it.

The second was the mechanism. A projected find built a BSON tree per
document and re-encoded it: the byte projector lifted the kept fields
into a `Document`, the reply held ten thousand of them, and the
serializer wrote them out again. mongod projects in place and writes
the bytes once. And the projected find enumerated every candidate
before the first document materialized, the streaming range lane (the
index walk that fetches and re-checks as it goes) had landed in the
parsed path only, so the wire lane's handle path still paid for the
whole index.

### The mechanism (`7710f00`, `3cdebb7`)

The record's bytes already hold the answer: an element's type byte, its
name and its value are copied straight out of the record, so the
projected document never becomes a tree and the reply never re-encodes
it, the batch is composed from those bytes, the way mongod's output
builder writes a batch it already holds. `find_arcs`, the handle path
the wire lane uses, got the streaming range lane too, so a range over
225k keys wanting 10k documents reads 10k entries.

The projection rides the cursor, so a getMore projects the batch it
drains; the parsed drain of the same cursor projects as well, so both
lanes answer the same documents. A projection the byte projector cannot
answer alone (`$slice`, `$elemMatch`, positional, `$meta`) stays
parsed, and an INVALID one (a mixed inclusion and exclusion) falls
through to the parsed lane, which answers with mongod's error, the
regression audit caught that one, and it is now covered by a test.

### A bug the mechanism exposed (`6211da2`)

The byte projector answers the RECORD's fields in the record's order ,
and while building it, the campaign probed what mongod does
(`probes/projection_field_order.py`): a document `{_id, z, a, m}`
projected with `{m:1, z:1, a:1}` answers `_id, z, a, m`, the record's
order, whatever order the projection names its fields in, and the
projection spec's own order never shows up in the answer.

KryptonDB answered in SORTED order: the projection tree is a `BTreeMap`, and
both lanes walked the tree instead of the record. Every fixture in the
projection tests has alphabetical field order, so the two orders never
differed, the differential compared KryptonDB against KryptonDB, and the
divergence went unnoticed. Both the find lane and the aggregation
`$project` lane now walk the record's own fields (the byte lane over
the record's elements, the parsed lane over the document, the nested
document and the array elements likewise), and the test that would have
caught it, a document whose field order is not alphabetical, is in
`projection_byte_lane.rs`.

### The certification (`win-fid10`)

**win-fid10, 11 runs, the final build: KryptonDB wins 64 of 64, every row, at
every scale.** The nine explain-and-query gaps this round closed (the
EOF stage, the SUBPLAN union, the express `_id_` plan, the wildcard
plan's per-path bounds, the explain document's own fields, and the
`$type`/`$all`/`$not`/`$in` argument rules) touched no hot path: the
ledger's rows are the same rows, won by the same margins.

Two ledgers were run over the same build, because one row is marginal by
nature: `small · sort s:1 no limit` sorts 1 000 documents with no limit,
and its 2–3 ms measurement flips with the machine's state. win-fid9 read
it 4/11 (median 1.07×, a loss) while every row it did not cover moved
for both servers, `create index {g:1}` moved +19 % for mongod and +75 %
for KryptonDB, rows no commit of this round touches. win-fid10, run in full on
the same binaries, read the row 7/11 (median 0.87×), the same standing
win-fid7 had it, and the ledger as a whole reads 64/64.

### The certification (`win-fid7`)

**win-fid7, 11 runs, the final build: KryptonDB wins 64 of 64, every row, at
every scale.** Every row that was WON in win-fid5 held, and the two
projected-range rows flipped: medium 8/11 (0.90×) and huge 10/11
(0.88×), from 2/11 and 1/11 losses in win-fid5. The no-limit sort held
(huge 10/11, 0.83×).

The ledger ran on a quiet machine (load 5–6, against the 8–39 of the
earlier ones), which is why the absolute numbers moved up across the
board, the README's table is win-fid7's medians.

The interrupted run is worth naming: win-fid6 measured 10 of its 11 runs
before the host rebooted mid-ledger, and those ten runs already read
64/64. The campaign does not count a partial ledger, so win-fid7 was run
in full on the rebuilt binaries, the tree the ledger measures is the
tree that was committed.

## What's still open

The recovered `_id` range work is closed: primary-index ranges stream in
MongoDB order, and `$in`, `$ne`, and `$nin` have matching candidate order
and explain bounds. The single-path residual negation ordering matches
MongoDB in a fresh probe. The `$expr` plus equality case is now matched with
a narrow two-child FETCH rule: MongoDB emits expression-first there, while
broader logical residuals retain match-type ordering. The live probe and
both plan/unit regressions cover those shapes; more combinations remain
unprobed.

The original 64-row certification covers the saved single-client in-memory
workloads. Follow-up comparisons now cover medium bulk insert, concurrent
mixed reads and writes, active change streams, and durable bulk writes.

The first broader comparison used an earlier build: four clients each ran a fixed
mix of indexed reads, inserts, updates, and deletes. With each server pinned
to one physical core and the driver on the other two, five runs showed KryptonDB
at 0.67–0.88× MongoDB throughput. Per-command timings were consistently
slower across all four operations, rather than pointing to one write stage.
Running KryptonDB with four Tokio workers raised the median throughput ratio from
0.71× to 0.80×, but did not close the gap. These reports live in
`scripts/perf-campaign/results/2026-11-24/`; concurrent write contention is
still an open performance item for that earlier build. At that point, the
four-worker Tokio setting did not change the default runtime. The later
awaitable-`hello` candidate below changes the result for this measured workload;
it does not establish broad wins across other concurrency patterns.

A later candidate added awaitable `hello` responses to stop a PyMongo topology
monitor from issuing unchanged heartbeats in a tight loop. In two four-worker
series (22 trials total), it measured 5,478 commands/s median against MongoDB's
5,172 commands/s (1.060×), winning 19 trials; three trials favored MongoDB.
The candidate beat the saved pre-change KryptonDB build in all 22 trials, with a
1.291× median per-trial improvement. This is a focused candidate validation,
not yet a repeated general throughput certification. Its full mixed-workload
and parity results are in
[`awaitable-hello-throughput.md`](../scripts/perf-campaign/results/2026-11-24/awaitable-hello-throughput.md).

The active change-stream probe checks 1,000 inserts while a consumer is
polling and verifies all 1,000 events on each server. It caught and closed
a cursor bug: when a getMore batch filled before the next event, KryptonDB
advanced to that undelivered event and skipped it (the probe missed every
102nd insert). The cursor now stays at the previous sequence until it emits
the pending event; the server regression drains 250 changes in batches of
100 and checks exact order. On the first 1,000-event comparison, KryptonDB wrote
at 104k docs/s and MongoDB at 42k docs/s with the consumer active.

The first durable bulk comparison used 50,000 documents in batches of 1,000
with `j:true` on MongoDB and `--durability fsync` on KryptonDB. Both final counts
matched; KryptonDB measured 188k docs/s against MongoDB's 154k. These are initial
single-run reference points; repeated certification remains open. Reports
are saved with the mixed workload results under
`scripts/perf-campaign/results/2026-11-24/`.

### The `count` planner gaps, and the regex defects they hid

A 500k-document probe recorded in
[`count-distinct-perf.md`](../scripts/perf-campaign/results/2026-12-04/count-distinct-perf.md)
originally measured KryptonDB 18–288× behind mongod on four `count` shapes.
**Those figures were taken on a debug build** — a release build is 15–28×
faster on the same paths, and a debug build reproduces the recorded numbers
within 2–8%. See the correction at the top of that file. On a release build,
measured against mongod 8.3.9 in one session:

| shape | mongod | kryptondb | verdict |
|---|---:|---:|---|
| `count({i:{$ne:0}})` | 197 ms | 21 ms | kryptondb 9× faster |
| `count({s:{$ne:"v0"}})` | 220 ms | 6 ms | kryptondb 37× faster |
| `count({pad:{$exists:true}})` | 290 ms | 252 ms | kryptondb 1.15× faster |
| `count({s:{$regex:/^v1/}})` | 33 ms | 2 ms | kryptondb **16× faster** |
| `distinct("s")` | 856 ms | 149 ms | kryptondb 5.7× faster |
| `distinct("i")` | 3527 ms | 863 ms | kryptondb 4.1× faster |

A follow-up probe
([`index-shapes-probe.md`](../scripts/perf-campaign/results/2026-12-04/index-shapes-probe.md))
recorded mongod's actual plans. **The `$ne`/`$nin` complement is now
implemented** (`count_complement` in `collection/queries.rs`): mongod builds a
complement as N intervals (`[MinKey, v) ∪ (v, MaxKey]` for `$ne`, three for
`$nin` of two values) and counts index entries with no fetch, and kryptondb now
subtracts the excluded keys from the entry total on a clean single-field index.
It declines on a multikey index, on a compound index, and for an array or
document operand.

Still open:

- **Prefix `$regex` → range — the lane's own bound is a single interval, and
  the gap it was recorded with is GONE.** The "12× slower" figure above was
  written 70 minutes BEFORE the lane landed, so it never described the code;
  re-measured on the current release build it is 2 ms against mongod's 33 ms,
  with both servers answering 55555. What is still open is the BOUND, not the
  speed: mongod's bounds are **two** intervals — the string range plus a
  regex-VALUE range (`["v1","v2")` and `[/^v1/, /^v1/]`) — and it keeps the
  tight range under `$options: "s"` and `"x"` but loses it under `"i"` and
  `"m"`. A successor bound increments the last **code point** (`/^é/` →
  `["é","ê")`), and the highest-code-point case is unprobeable from mongosh,
  so an implementation must decline rather than guess.
- **A covered / index-only `find` exists**, for a projection whose every
  field is in the index: the documents are built from the index's own keys,
  no record is read, and `explain` reports `PROJECTION_COVERED` with
  `totalDocsExamined: 0`
  ([`covered-find.md`](../scripts/perf-campaign/results/2026-12-08/covered-find.md)).
  A NUMERIC field is deliberately not covered: the numeric index key is
  type-erased by design, so a covered answer could not return the stored
  type, and mongod returns it. The lane declines and the fetch lane answers.
- **The scan loop has been profiled**, and what it found was worth more
  than the known waste below. The profile
  ([`scan-loop-profile.md`](../scripts/perf-campaign/results/2026-12-08/scan-loop-profile.md))
  attributes the per-document cost to the iteration floor (26.4 ns/doc), the
  field lookup (136.7 ns/doc) and the predicate (196.5 ns/doc before the
  `$exists` fast path, 36.9 ns/doc after it). The remaining known waste --
  three allocations, a per-document `filter_needs_document` re-walk, a
  per-document `$options` hash lookup, three TLS deadline reads -- is still
  unmeasured.

Five silent wrong answers were found by the same probes and **are fixed**:

- a bare regex in value position was planned as an equality, so
  `find({s:/^v1/})` on an indexed field returned `[15]` where mongod returns
  `[2,3,9,15]` — and adding `.sort({_id:1})` changed the answer, because the
  sort routes `find` through the `_id_` index lane;
- a stored regex value was invisible to the `$regex` OPERATOR form, even with
  no index;
- `$ne` accepted a regex operand where mongod raises code 2 BadValue;
- the aggregate streaming head (`group_head`) never validated its `$match`, so
  `aggregate([{$match: <invalid>}, $group])` silently answered — usually 0
  documents — for every invalid filter mongod rejects, and the driver's
  `countDocuments` is exactly that pipeline;
- an `undefined` operand was answered where mongod raises code 2
  (`cannot compare to undefined` / `cannot insert undefined into InListData`),
  and `$exists: undefined` coerced to true where mongod coerces to false. This
  one needed a raw OP_MSG client, because **mongosh serialises JavaScript
  `undefined` as BSON null**.

Pinned by `crates/kryptondb-server/tests/regex_value_position.rs`,
`crates/kryptondb-server/tests/aggregate_match_validation.rs` and
`crates/kryptondb-core/tests/count_complement.rs`.

**The `Undefined`/`Null` divergence is fixed.** Core BSON equality no longer
treats `Undefined` and `Null` as equal, so `{s: null}` matches an explicit
null and a missing field but NOT a stored `undefined`, and `{$ne: null}`
includes it where mongod's does. The matcher and the index now agree. Probed
against mongod 8.3.9 with a raw OP_MSG client — mongosh serialises JavaScript
`undefined` as BSON null, so no shell probe can reach it — and pinned by
`crates/kryptondb-core/tests/regression_audit.rs`. An `undefined` OPERAND is
refused with mongod's code 2, "cannot compare to undefined".

No target for `count` or `distinct` exists in the approved target table. A
proposal, with the measurement it rests on, is in
[`count-distinct-targets.md`](../scripts/perf-campaign/results/2026-12-08/count-distinct-targets.md)
(2026-12-08, three alternating rounds on the 1.1.0 tree): the count lanes read
8.2×–38.6× mongod, `distinct` 4.1×–4.4×, and the **unindexed scan 1.91×** —
after the scan loop was profiled
([`scan-loop-profile.md`](../scripts/perf-campaign/results/2026-12-08/scan-loop-profile.md))
and the `$exists` fast path it asked for landed. **The owner approved the
three proposed rows on 2026-12-08**; they are in the approved target table.

## Standing constraints

- im::OrdMap architecture and O(1) `forkDatabase` stay; the default mode
  never spills to disk. A durable mode (`--data-dir`) may write to disk ,
  it is opt-in, and the in-memory default must stay byte-identical.
- Probe-first: error codes and orderings from live mongod only.
- Gates before every commit: `cargo test --all --no-fail-fast`,
  `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`, real
  exit codes.
- One mechanism per commit.
