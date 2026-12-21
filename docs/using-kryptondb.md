# Use KryptonDB

This guide shows how to start KryptonDB, prepare a database, and give a test or app its own temporary copy.

KryptonDB is a command-line tool for local development. You need a terminal to run it and a MongoDB-compatible client or driver to use the database. You do not need Rust unless you are building KryptonDB from source.

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc. "MongoDB-compatible" here means that the server speaks the wire protocol MongoDB drivers use and answers a tested subset of MongoDB's commands and behaviour; [what is not included](#what-is-not-included) lists the limits.

## The basic idea

- A **template** is the starting database, with the data your work needs.
- A **branch** is a separate database made from that template. It has its own changes.
- A **time limit** removes a branch after it has been idle for the chosen period. Activity extends the idle timer.

One local server can hold multiple branches. They share unchanged data and keep writes separate.

## Install

Choose one method. The install scripts download the matching release binary and check its checksum.

Linux or macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/nhrbuilds/kryptondb/main/install.sh | bash
```

Windows PowerShell:

```powershell
irm https://raw.githubusercontent.com/nhrbuilds/kryptondb/main/install.ps1 | iex
```

Open a new terminal after installing if it cannot find the `kryptondb` command. You can also [download a release](https://github.com/nhrbuilds/kryptondb/releases/latest) directly.

## Start a server

Run this in a terminal and leave it open while you use the database:

```bash
kryptondb run --port 27017 --no-socket
```

KryptonDB listens on `127.0.0.1:27017`. The `--no-socket` option starts TCP only, which is useful when you run more than one KryptonDB process on the same computer.

If port `27017` is already in use, choose another port:

```bash
kryptondb run --port 27018 --no-socket
```

When you choose a different port, pass the matching server URI to branch, list, and drop commands. For example: `--uri mongodb://127.0.0.1:27018`.

## Where your data lives

In the default mode it does not live anywhere: the server keeps everything in memory, writes nothing to disk, and a restart starts empty. That is the mode for data you can throw away, which is most test data.

**Keep the data instead.** `--data-dir` names a store: a directory the server creates on first start that holds the write-ahead log, its checkpoints and the catalogue. `.kryptondb/data` in your project is the path to use, and the repository ignores it:

```bash
kryptondb run --port 27017 --no-socket --data-dir .kryptondb/data
```

A restart, including one after the process was killed, restores what the server acknowledged:

- databases, collections, documents, indexes, views and time-series collections;
- a dropped database stays dropped and a renamed collection stays renamed;
- pins, seals, memory ceilings and grace deadlines;
- each branch with the time it had left, so a branch whose limit ran out while the server was down goes on the first cleanup pass instead of getting a fresh one.

Sessions, cursors and transactions that had not committed are process state. They do not survive a restart: reconnect, re-run the query, or start the transaction again.

**One crash case has a shape of its own.** If the process dies in the middle of committing a multi-document transaction, recovery can bring that transaction back **partly applied** — some of its documents are there and the rest are not. It is the commit you were not told about that can come back this way; a commit the server acknowledged is intact, and no acknowledged write is lost. Until the 2.0 storage work adds a commit record that binds a transaction's records together, expect that after such a crash you may need to treat the last uncommitted transaction as possibly half-written rather than absent.

**Remove the store.** `kryptondb reset --data-dir` deletes the store it names:

```bash
kryptondb reset --data-dir .kryptondb/data
```

It refuses while a server is running against that store, and names the process; stop the server (Ctrl-C, or `SIGTERM`) and run it again. With no `--data-dir` it says so and removes nothing, because a server in the default mode has no store. The `data` subdirectory of `.kryptondb` holds the store, so the agent surface's `.kryptondb/agent.json` beside it is left alone.

**A store from an older KryptonDB is refused.** The store records the format it was written in. A directory holding a different format, or one written before the format was recorded, makes the server refuse to start with a message naming what it found; move the directory aside or run `kryptondb reset --data-dir` to start over.

**One server per store.** A second server pointed at a store that is already running is refused rather than writing over its files. Name another store with `--data-dir`, or run the second server in the default mode.

**Verify a store offline.** `kryptondb fsck --data-dir` checks every checkpoint, WAL file, and fork-base offset in a store directory without mutating it, exiting `0` when healthy, `1` on corruption, and `2` if the directory cannot be opened. Pass `--json` for machine-readable output:

```bash
kryptondb fsck --data-dir .kryptondb/data --json
```

**Durability, and what it costs.** Writing down every change is what makes the mode cheaper than a database but dearer than memory. The store's level is `buffered`: each write goes into a log buffer that is flushed to the operating system within 100 ms, the same window mongod's journal uses, and nothing on the write path calls fsync. A crash can therefore lose the last moment of acknowledged writes — the data outlives the process, not a power cut. `--durability fsync` waits for the disk on every write, which costs a disk barrier per write and survives a crash with nothing lost.

## Create a template

You can add starter data through a MongoDB-compatible client. This example uses `mongosh`, which is installed separately:

```bash
mongosh "mongodb://127.0.0.1:27017/app" --eval \
  'db.items.insertOne({_id: "welcome", message: "Hello from the template"})'
```

This creates the `app` database and adds one document to its `items` collection. Your application can also create and fill the template using its existing MongoDB driver.

### Load your data

Use `--seed` to load BSON or Extended JSON documents when the server starts. Put each collection file under a directory named after its database:

```text
fixtures/
└── app/
    ├── items.json
    └── users.bson
```

The paths above load the documents into `app.items` and `app.users`:

```bash
kryptondb run --port 27017 --no-socket --seed ./fixtures
```

Each `.json` file can contain one Extended JSON document per line, a JSON array, or a pretty-printed document, and is streamed in batches so fixtures over 100,000 documents load without building a full in-memory JSON value tree. Plain JSON integers that fit in 32 bits seed as BSON `Int32`, Canonical Extended JSON types (including all binary subtypes) are preserved verbatim, and `.bson` files stream multiple BSON documents in batches. Seed files load documents only. They do not load indexes, validators, or collection settings. Add any required indexes or settings to the template before creating branches.

## Create and use a branch

Create a branch from the template. The command prints a connection URI for the new database:

```bash
BRANCH_URI="$(kryptondb branch app test-1 --ttl 30m)"
```

Connect with `mongosh`:

```bash
mongosh "$BRANCH_URI" --eval 'db.items.findOne()'
```

Give the same URI to your application or test. For example, if your app reads `MONGODB_URI`:

```bash
MONGODB_URI="$BRANCH_URI" npm test
```

This example is for a Node.js project. Replace `npm test` with your test command and use the connection variable your app already reads. Use a different branch name for every test worker that runs at the same time. Each branch starts with the template's data. Writes in one branch do not appear in another branch or in the template.

The default branch time limit is two hours. You can set seconds, minutes, or hours, such as `--ttl 90s`, `--ttl 30m`, or `--ttl 2h`. Normal database activity extends the idle timer.

## Use it in tests and CI

Create a unique branch for each job, pass its URI to the test command, and remove it when the job ends. This Bash example also tries to clean up after a failed test:

```bash
set -euo pipefail

branch="ci-${CI_JOB_ID:-local}"
uri="$(kryptondb branch app "$branch" --ttl 1h)"
cleanup() {
  kryptondb drop "$branch" >/dev/null 2>&1 || true
}
trap cleanup EXIT

MONGODB_URI="$uri" npm test
```

Replace `npm test` with your project's test command.

The time limit is a backup cleanup path if the job stops before its cleanup command runs.

## List, reconnect, and remove branches

List the databases currently on the server:

```bash
kryptondb ls
```

Print a connection URI for a database:

```bash
kryptondb url test-1
```

Remove a branch when you no longer need it:

```bash
kryptondb drop test-1
```

These commands use `mongodb://127.0.0.1:27017` by default (and also accept percent-encoded Unix domain socket URIs such as `mongodb://%2Ftmp%2Fkryptondb.sock`). Add `--uri mongodb://127.0.0.1:27018` if you started the server on another port. The shipped `kryptondb` CLI speaks OP_MSG directly through KryptonDB's own `kryptondb-protocol` client with no shipped `mongodb` driver crate dependency.

### Logging and cursor limits

* **Structured logs on stderr:** diagnostic logs always go to `stderr` so command output on `stdout` (such as branch URIs and `--json` replies) stays clean for scripts and pipes. Pass `--log-format json` (default: `text`) for one-JSON-object-per-line logs.
* **Open cursor ceiling:** pass `--max-cursors <n>` to `kryptondb run` to bound live cursors on the server. Opening another cursor while the ceiling is full fails loudly with code `10600` (`CursorLimitExceeded`) rather than evicting an active client's cursor.

## Windows PowerShell

The same workflow works in PowerShell:

```powershell
$branchUri = kryptondb branch app test-1 --ttl 30m
mongosh $branchUri --eval 'db.items.findOne()'
kryptondb drop test-1
```

Your app can use `$branchUri` as its MongoDB connection string. The installer provides a Windows executable; you do not need to build it from source.

## Memory limits

All three limits are off by default. Set them only if you want the server to refuse work instead of
letting the kernel kill it.

| Flag | Bounds | Enforced against |
|---|---|---|
| `--mem-limit-db <bytes>` | one database | what that database **added beyond its fork base** |
| `--mem-limit-runtime <bytes>` | the whole process | real process RSS |
| `--rss-limit-mb <mb>` | the whole process | real process RSS, at a 75% watermark |

**A branch is charged only for what it wrote.** A branch forked from a large template starts at zero,
not at the template's size, so a branch is writable even when its ceiling is far below the template.
A database you created from scratch has no fork base, so its ceiling bounds its full size, as before.

**`--mem-limit-runtime` and `--rss-limit-mb` read real memory, not a sum of document sizes.** A
thousand branches of one template share the template's data, so any sum of per-branch sizes would
report a thousand times what the process holds. Both read process RSS, which is Linux-only: on other
platforms the reading is 0 and the limit is not enforced. Set `--rss-limit-mb` if you need a hard
guard on Linux.

A write past a limit is refused with MongoDB's `OutOfMemory` error (code 53200) and nothing is
written. Limits apply to inserts, updates, and transaction commits.

**Known gap:** overwriting a document a branch inherited, with one of the same or smaller size,
allocates a new record without growing the branch's counted size. The per-database figure is
therefore a lower bound on what a branch added — it can never make a limit fire for work that did
not happen, but it can miss some. The RSS limits remain the real guard.

`runtimeStatus` reports three different sizes, and they answer different questions:

| Field | Meaning |
|---|---|
| `estimatedBytes` (per database), `runtimeBytes` | **Logical.** Sums every branch's inherited data in full, so it over-reports by roughly the branch count. Unchanged for compatibility. |
| `ownBytes` (per database), `runtimeOwnBytes` | What was written through each database, counting a shared template once. This is what `--mem-limit-db` is enforced against. |
| `residentBytes` | Document bytes with copy-on-write sharing counted once. Closest to what the process holds, but it counts documents only — not allocator, index, or tree overhead. |

`residentBytes` walks every document, so it is slow on a large runtime. It is a reporting figure and
is never used on a write path.

## Changes in 1.2.2

1.2.2 is a one-fix patch on 1.2.1: no new features, no API change and no change to the store format, so an existing store opens unchanged.

- **A sort the index already provides no longer sorts in memory.** When your filter pins the leading fields of an index to a single value each, the fields after them are already in the order you asked for, so `find({g: G}).sort({s: 1}).limit(100)` over an index on `(g, s)` stops at the page instead of reading the whole group. On the reproducer's shape the page goes from 0.937 ms to 0.275 ms at 500 matched rows and from 4.856 ms to 0.457 ms at 5,000, and the documents and index keys examined drop from the group's size to the page's.
- **Ties on an index key come back in the reference's order when the index has a descending component**, which is what a client that pages by a descending field expects.
- **A crash during a multi-document transaction's commit** can still leave that transaction partly applied on reopen; the [readiness notes](readiness.md) describe the case and the fact that it is the 2.0 storage work that removes it, not this patch.

## Changes in 1.2.1

1.2.1 is a corrections release: no new features, no API change and no change to the store format, so a store written by 1.2.0 opens unchanged. Most of it is invisible from a client — an indexed range that lost rows, a sorted read through a partial index, a transaction that kept going after a failure — but five changes are ones you can hit:

- **Unknown `collMod` fields are refused.** `collMod` accepts a fixed set of fields; a field it does not know is refused with the unknown-field code (40415) before anything is applied, where it used to answer success and change nothing. A misspelled option in a schema-migration script is now an error instead of a silent no-op.
- **`createIndex` is not a command.** A client that sends `createIndex` with a single index document gets the reference's refusal; send `createIndexes`, and send it with its `indexes` array — a `createIndexes` without one is refused too.
- **A TTL value must be a number.** A string `expireAfterSeconds` used to create a plain index with no expiry; it is now refused, as is a negative or out-of-range value. The stored and echoed value is a 32-bit integer, which is what the reference reports, so a TTL given as a 64-bit integer or a double reads back in the narrower type.
- **A malformed session envelope is refused before the command runs.** Sending `autocommit` without a transaction number, a transaction number without a session, or `startTransaction` without `autocommit` now answers an error instead of being accepted or ignored. Transaction numbers are answered the way the reference answers them: a transaction this session aborted answers the no-such-transaction code with the transient label a driver retries on, a number below the session's record answers the too-old code, a committed number answers the committed code, and a number that is still active answers the in-progress code.
- **A collated `_id` is unique.** On a collection created with a collation, two documents whose `_id`s differ only in case or accent are refused as duplicates, and an `_id` equality that the update, delete and findAndModify paths used to miss is now found. This has a memory cost that applies only to those collections: a collection whose collation is not simple and whose `_id`s are strings keeps a derived collated key map at **129 bytes per document**. A collection with the default (simple) collation, or one keyed by ObjectIds, pays nothing.

## What is not included

- KryptonDB implements a subset of MongoDB commands and behavior. It does not promise full MongoDB compatibility. Check the [readiness notes](readiness.md) and test the features your app uses. The [strictness matrix table](../scripts/perf-campaign/results/2026-12-13/strictness-matrix.json) records, command by command, which request fields each server refuses, and the next bullet names the cases the differential harness does not match.
- The **differential harness names what it still does not match.** It compares KryptonDB with a live mongod 9.0.9 case by case and fails on any semantic difference: 1 case is a known gap — a point on the interior of a LineString, which mongod reports as intersecting and KryptonDB matches only at a vertex — and 7 deliberate differences are listed, each with its reason. A deliberate difference is excused only on a run where the two servers actually differ, so the committed run excused 6 of the 7. The per-section counts and the raw answers are in [`differential-raw.txt`](../scripts/perf-campaign/results/2026-12-13/differential-raw.txt).
- The server is **stricter than MongoDB in some places and looser in others**. The measured strictness matrix — command by command, which request fields mongod refuses and KryptonDB accepts, and which KryptonDB refuses and mongod accepts — is in the [machine-readable per-command field table](../scripts/perf-campaign/results/2026-12-13/strictness-matrix.json), which records both servers' answer, code and message for every field it probes.
- A **text index's `weights`** follow mongod: every numeric weight becomes an integer (mongod's conversion rules), a weight outside the exclusive interval (0, 100000) is refused, and `listIndexes` reports the weight map mongod reports. The measured contract is in the [text index weights record](../scripts/perf-campaign/results/2026-12-13/text-weights.md), re-checked by `scripts/perf-campaign/check_text_weights.py`.
- An index may carry mongod's `bucketSize` option. It is accepted on any index, must be a number, and is stored with the index and echoed back by `listIndexes` as a double. Like mongod, it is index metadata: it does not change the bucketing of a time-series collection.
- A **`$near`/`$nearSphere` query** follows mongod: the results come back ordered by distance (a requested sort wins over it), the distance unit follows the operand — a legacy coordinate pair measures in coordinate units for `$near` and in radians for `$nearSphere`, a GeoJSON point in meters — a `2dsphere` index serves a legacy pair for `$nearSphere`, and a GeoJSON operand takes no sibling bound. The measured contract is in the [$near record](../scripts/perf-campaign/results/2026-12-13/geo-near.md), re-checked by `scripts/perf-campaign/check_geo_near.py`.
- A **`$natural` sort and the near family are exclusive**: a `find` (or a `findAndModify`) that sorts by `$natural` and filters with `$near`/`$nearSphere` is refused, like mongod refuses it (code 2). The measured contract is in the [$near open-items record](../scripts/perf-campaign/results/2026-12-13/geo-near-open.md), re-checked by `scripts/perf-campaign/check_geo_near_open.py`.
- An **unknown key beside a `$near`/`$nearSphere` clause** is refused with mongod's own location error (code 34413, *"invalid argument in geo near query: …"*), not with the generic unknown-operator refusal. The measured contract is in the [$near open-items record](../scripts/perf-campaign/results/2026-12-13/geo-near-open.md), re-checked by `scripts/perf-campaign/check_geo_near_open.py`.
- The **near family inside an aggregation** is refused the way mongod refuses it: a `$match` that carries `$near`, `$nearSphere` or `$geoNear` needs a sort an aggregation cannot do, so the query is refused (code 5626500) instead of answered. The measured contract is in the [$near open-items record](../scripts/perf-campaign/results/2026-12-13/geo-near-open.md), re-checked by `scripts/perf-campaign/check_geo_near_open.py`.
- The **`$near`/`$nearSphere` operand** follows mongod's own shape rules: a scalar operand is refused (*"near must be first in: { $near: 5 }"*), a legacy pair carries two or three numbers and anything else is refused with every element named, and a `$geometry` that is not a point is refused instead of answered. The measured contract is in the [$near open-items record](../scripts/perf-campaign/results/2026-12-13/geo-near-open.md), re-checked by `scripts/perf-campaign/check_geo_near_open.py`.
- The **`$geoNear` stage** follows mongod: the operand and the index go together (a legacy coordinate pair rides a `2d` index — or a `2dsphere` one with `spherical: true` — and a GeoJSON point rides a `2dsphere` index; any other pairing is refused with mongod's code 291), and the distance unit follows the operand (a legacy pair in radians on a sphere and in coordinate units on a plane, a GeoJSON point in metres). Inside a group of exactly equal distances the documents come back in mongod's index cell order, which is the one documented difference from KryptonDB's insertion order. The stage's own option shape follows mongod too: a missing `near`, a `near` that is not a point, a non-string `key`, `distanceField` or `includeLocs`, a non-numeric distance, a `query` that is not a document, a `collation`, an unknown argument, a collection that does not exist and a collection without a geo index are all refused with mongod's own code and message. The measured contract is in the same record. The measured contract is in the [$geoNear stage record](../scripts/perf-campaign/results/2026-12-13/geo-near-stage.md), re-checked by `scripts/perf-campaign/check_geo_near_stage.py`.
- The **`querySettings` field** follows MongoDB 9.0: `find`, `distinct` and `aggregate` accept the document, a `maxTimeMS` that is not a number is refused with code 14, and a query knob that may not be set through QuerySettings is refused with code 12194501. The reference does not apply a command-level `maxTimeMS` to the query it rides — that setting belongs to the query *shape* — so KryptonDB honours the field exactly as far as mongod does.
- A **write to a collection with a geospatial index** follows MongoDB 9.0: a document whose geo field the index cannot key is refused, per document, in `writeErrors` — a `2dsphere` index with code 510 (`GeoKeyExtractionFailed`) and the `errInfo` that names the failing path, the reason and the failing element, a `2d` index with its own codes (16804, 13026, 13027, 13068). A time-series collection has its own paths: a measurement field is the `data` path (code 511) and the meta field the `meta` path (code 510), its `2dsphere` index stores points only, and a legacy coordinate pair, a null and a missing field are accepted, exactly as mongod accepts them. The measured contract is in the [geo write record](../scripts/perf-campaign/results/2026-12-13/geo-write.md), re-checked by `scripts/perf-campaign/check_geo_write.py`.
- A **time-series measurement carries its own  _id **: mongod gives every measurement an id (it generates one when the client sends none) and returns it with the measurement, and the measurement reads back with its values -- the time field first, the meta field second, the rest in the bucket's column order. The field ORDER of the unpacked measurement is mongod's own hashed column order, which is not part of the contract a client can rely on, so it is not compared; KryptonDB returns the measurement as a record of its own, with its  _id  first.
- The **commands mongod has and KryptonDB did not** are answered now, with mongod's own code and words: `features` (the same document, with the same random `oidMachine` seed for the life of the process), `dbCheck` (mongod's own `ok`, after the same walk the `validate` command makes), `getDatabaseVersion` (a standalone refuses it, as mongod refuses it), and the query-settings commands `setQuerySettings`, `removeQuerySettings` and `configureQueryAnalyzer` (the shape hash parsed the way mongod parses it -- the length first, then the hex-ness -- and the commands refusing a standalone the way mongod refuses them).
- The **MongoDB 9.0-only surfaces** are measured side by side against a live MongoDB 9.0 server: the query-settings family, the `$queryStats` output, `validationLevel: "constraint"`, the geo write errors, the time-series `cursor.ns` and `renameCollection`, the transaction and memory ceilings and the BSON validation. The `validationLevel: "constraint"` level behaves the way mongod's does: the level is accepted, stored and enforced, the validator is frozen while it is `constraint`, and the upgrade to it is mongod's two-step protocol, and KryptonDB speaks it too: the `prepareConstraintValidationLevel` flag prepares the collection, the validator is frozen while it is set, and the upgrade then reaches the level. A **time-series collection is renamed** like any other, and its measurements follow it (they live in `system.buckets.<coll>`). The **`$queryStats`** stage follows mongod 9.0's rules: it takes no options, and an unknown field is refused with the code 40415 and the field's own path -- before the namespace rule. The **analyzer behind it** is implemented too: KryptonDB keeps the query shapes it served and the counters it computed for them, and the stage answers them in mongod's shape -- the top-level fields, the four metric groups and the query shape with its value placeholders. The analyzer samples, like mongod: one query in a hundred is kept. The whole shape is measured in the [query-stats record](../scripts/perf-campaign/results/2026-12-13/query-stats.md).
- The **geo operator documents** are closed the way mongod closes them: a standalone `$minDistance`/`$maxDistance` is refused, a `$geoWithin`/`$geoIntersects` shape takes no sibling, a misspelled option inside `$near`/`$nearSphere` is refused instead of ignored, and a number inside a message is rendered the JSON way. The measured contract is in the [geo strictness record](../scripts/perf-campaign/results/2026-12-13/geo-strictness.md), re-checked by `scripts/perf-campaign/check_geo_strictness.py`.
- **A command refuses the fields mongod refuses.** mongod closes the field set of most commands: a field its IDL request type does not know is refused with code 40415 (*IDLUnknownField*) and the message *"BSON field '<IDLTypeName>.<field>' is an unknown field."* -- and the refusal comes **first**, before the namespace is resolved and before `maxTimeMS`, `apiStrict` and the read concern are validated. The closed set is measured per command in the [strictness matrix table](../scripts/perf-campaign/results/2026-12-13/strictness-matrix.json), and the table the server refuses on is generated from that measurement, so the code and the measurement cannot drift apart.
- **The array filters of an `update` are read from each update statement** (`updates[].arrayFilters`), the way mongod reads them -- the command may carry many statements and each has its own. The array filters at the COMMAND level are not mongod's field and are refused like any other unknown field.
- **A field path that reaches an array traverses it.** `"$items.price"` over `[{price: 10}, {price: 20}, {qty: 3}]` is `[10, 20]`, the values that resolve; a path that reaches an array and resolves nothing is an **empty array**, not a missing field. A path segment never indexes into an array.
- **The `$trim` family refuses a `chars` set over 4096 bytes** (code 12066800), the way mongod refuses it, instead of trimming with a wrong value. The limit is on bytes, not characters.
- **A `$lookup` `let` expression that ERRORS fails the command** with mongod's executor message and the error's own code -- it is not swallowed and bound as `null`. A `let` that is a field path resolving to nothing is still bound to *missing*.
- **`validationAction: "errorAndLog"` (MongoDB 8.1+) is accepted**, at create and at collMod. On the wire it behaves exactly like `"error"`: a document that fails the validator is refused with code 121.
- **The time-series name rules are enforced**: a `timeField` or `metaField` that starts with a dollar sign, and an index named `_id_`, are refused with code 2.
- **`listCommands` tells the truth**: every command the router dispatches (including `runtimeStatus`) is advertised, and every advertised command is dispatched. The advertisement and the dispatch surface agree in both directions.
- **`listCollections` echoes the options the collection was given**: the validator, the validation level and action it was given (an unset level is not a `strict` level), the capped shape, and the `idIndex` mongod names in every entry.
- The default mode keeps everything in memory, and a restart removes every database and branch. `--data-dir` keeps the data in a local store and restores it instead.
- A store is a single local directory. It has no replication, no backup and no point-in-time recovery: if you delete it or the disk fails, the data is gone.
- The server has no authentication or TLS. It listens on loopback by default. Do not bind it to an untrusted network.
- KryptonDB is for disposable development data. Do not use it as your production database.
- KryptonDB has no desktop interface. You manage it from the terminal and connect through a MongoDB-compatible client or driver.

## Troubleshooting

**The `kryptondb` command is not found.** Open a new terminal after installing. If it still fails, follow the installer's message about adding its install directory to your `PATH`.

**The client cannot connect.** Make sure the server is still running. Check the port in the server command and use the same port in the MongoDB URI and any `--uri` option.

**Branch creation says the template database is missing.** Start the server with the right `--seed` directory, or connect to the server and add data to the template database first.

**The branch has disappeared.** Its idle time limit may have expired. Create a new branch from the template. Data written only to an expired branch cannot be recovered.

**A MongoDB command fails.** KryptonDB supports a subset of MongoDB behavior. Check the [readiness notes](readiness.md) and report a reproducible example if the behavior should be supported.

## More help

See the [documentation index](README.md) for user help, project status, and contributor pages. Use `kryptondb --help` or `kryptondb <command> --help` to see the options available in your installed version.
