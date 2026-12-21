<div align="center">

<h1><img src="assets/banner.png" alt="KryptonDB: local, disposable document databases for MongoDB workflows" width="100%" /></h1>

![CI](https://github.com/nhrbuilds/kryptondb/actions/workflows/ci.yml/badge.svg)
![Version](https://img.shields.io/github/v/release/nhrbuilds/kryptondb)
![License Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)

**Give every test, CI job, and AI coding agent its own temporary database.**

KryptonDB runs on your computer and accepts MongoDB-compatible clients. Start with one database, create isolated branches when you need them, and remove them when the work is done.

[Install](#install) · [Try it](#try-it) · [How it compares](#how-it-compares-with-mongodb) · [User guide](docs/using-kryptondb.md) · [What to know](#what-to-know-before-you-use-it)

<p><sub>Open source · v1.2.2 · For disposable development data</sub></p>

</div>

## What KryptonDB does

KryptonDB is a local document database for temporary work. Use it when several tests, CI jobs, or coding agents need separate MongoDB-compatible databases without sharing their changes.

The template is your starting database. A branch is a separate temporary database made from it. Start KryptonDB once, then create a branch for each test, CI job, or AI coding agent. Each branch keeps its own changes and expires after its idle time limit.

```text
template database
  ├── test branch
  ├── CI branch
  └── agent branch
```

You use KryptonDB from a terminal. You do not need Rust to install it. The quickstart uses `mongosh`; your app can connect with its existing MongoDB driver. There is no desktop application.

## How it compares with MongoDB

KryptonDB implements a subset of MongoDB's surface. For the operations it does implement, this is how the two compare on the same machine, on a 500,000-document collection: KryptonDB against mongod 9.0.9.

| Operation | KryptonDB | mongod 9.0.9 | KryptonDB vs mongod |
|---|---:|---:|---:|
| **Reads** | | | |
| `find_one` by an indexed field (p50) | 116 µs | 186 µs | 1.61× |
| `find_one` by an indexed field (p95) | 229 µs | 379 µs | 1.66× |
| Range find, sorted, `limit 100` | 885 µs | 953 µs | 1.08× |
| Sorted find on an index, `limit 100` | 710 µs | 841 µs | 1.18× |
| Sorted find on a string field, `limit 100` | 71.4 ms | 88.1 ms | 1.23× |
| Full sort of a string field, no limit | 1.18 s | 1.32 s | 1.11× |
| Projection over a range, `limit 10000` | 17.9 ms | 24.6 ms | 1.37× |
| **Counts and aggregation** | | | |
| `count` over an indexed range | 4.3 ms | 22.1 ms | 5.17× |
| `$match` + `$count` over a scan | 607 µs | 22.1 ms | 36.35× |
| `distinct` on a field | 43.4 ms | 123.4 ms | 2.84× |
| `$group` into 100 buckets | 76.4 ms | 114.7 ms | 1.50× |
| `$lookup` + `$count` across two collections | 121.3 ms | 317.9 ms | 2.62× |
| **Writes** | | | |
| `insert_one` (p50) | 146 µs | 174 µs | 1.19× |
| Bulk insert | 229k docs/s | 154k docs/s | 1.48× |
| `update_one` by `_id` (p50) | 127 µs | 172 µs | 1.35× |
| `update_many`, 10% of the documents | 119.2 ms | 330.5 ms | 2.77× |
| `delete_one` by `_id` (p50) | 116 µs | 167 µs | 1.44× |
| `delete_many`, 10% of the documents | 348.8 ms | 392.7 ms | 1.13× |
| **Indexes and databases** | | | |
| Create an index on `{i: 1}` | 139.0 ms | 409.9 ms | 2.95× |
| Create an index on `{g: 1}` | 236.0 ms | 412.3 ms | 1.75× |
| `dropDatabase` | 202 µs | 413 µs | 2.05× |
| Branch a database (`forkDatabase` vs mongod's `$out` copy) | 300 µs | 864.1 ms | 2883.41× |

**How this was measured.** 2026-12-13, on the release binary this tree builds, started with no store flag — the in-memory default — against mongod 9.0.9 on the same 4-core Linux host: each scale measured twice per run — once with KryptonDB running first and once with mongod running first — with every row the median of its two orders inside a run and the table's the median across three runs. Each row's two absolute values are the run whose ratio is the median, so the pair and the ratio beside it are one measurement. A ratio is mongod ÷ KryptonDB (the bulk-insert row is KryptonDB ÷ mongod), so above 1.00 means KryptonDB is faster. The same 22 workloads were measured at 1,000 and 50,000 documents too: **64 rows, all 64 at or above 1.00×**, with a median of the row medians of 1.64×, 35 rows at or above 1.50× and 28 at or above 2.00×. The closest row is a sort that stops after 100 rows at 1.06×, and no single measurement behind the medians is below parity. Full table, method and raw output: [`per-op-matrix.md`](scripts/perf-campaign/results/2026-12-13/per-op-matrix.md).

**The drop.** A drop is a catalog operation: the database leaves the catalog, the watchers are told, and the state goes to a retire queue that frees it in batches off the command path, so the drop's cost does not follow the size of the database it drops — 202 µs for 500,000 documents against mongod's 413 µs.

**Read the caveats.** One host and one mongod version — a different machine or mongod release can move these numbers. `forkDatabase` is a KryptonDB extension with no mongod equivalent, so its row compares against mongod's closest operation, an `$out` copy of the collection into a new database. KryptonDB is not a replacement for MongoDB: see [what is not included](docs/using-kryptondb.md#what-is-not-included).

## Install

Install the latest release for your computer:

Linux or macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/nhrbuilds/kryptondb/main/install.sh | bash
```

Windows PowerShell:

```powershell
irm https://raw.githubusercontent.com/nhrbuilds/kryptondb/main/install.ps1 | iex
```

The installer downloads the matching standalone release binary (built with KryptonDB's own OP_MSG wire client and no shipped `mongodb` crate dependency) and checks its checksum. You do not need a Rust toolchain. A `Dockerfile` is also included at the repository root if you prefer running KryptonDB in a container. See the [user guide](docs/using-kryptondb.md) for install options and troubleshooting.

## Try it

The example uses `mongosh`. Install it separately if you do not already have it.

In one terminal, start KryptonDB:

```bash
kryptondb run --port 27017 --no-socket
```

Keep that terminal open. By default the server runs in memory and writes nothing to disk (pass `--data-dir .kryptondb/data` to keep templates and branches across restarts, `kryptondb fsck --data-dir .kryptondb/data` to verify a store offline, and `kryptondb reset --data-dir .kryptondb/data` to remove it). In another terminal, add one document to a template database, make a branch, and read the copied document:

```bash
mongosh "mongodb://127.0.0.1:27017/app" --eval \
  'db.items.insertOne({_id: "welcome", message: "Hello from the template"})'

BRANCH_URI="$(kryptondb branch app test-1 --ttl 30m)"
mongosh "$BRANCH_URI" --eval 'db.items.findOne()'
```

The branch command prints a MongoDB connection URI. Give that URI to `mongosh` or to your app's MongoDB driver. When you are finished, remove the branch:

```bash
kryptondb drop test-1
```

KryptonDB also removes an idle branch when its time limit expires. See the [user guide](docs/using-kryptondb.md) for loading your own data, using branches in tests and CI, and working in PowerShell.

### For coding agents

Each agent can get its own disposable database, with no manual steps:

```bash
cd your-project
kryptondb agent setup          # prepare the project (idempotent, self-proving)
kryptondb agent exec -- npm test   # run a command inside the agent's own branch
```

`setup` gives the project a sealed template (seed the template **before**
you run it — a sealed template refuses writes), wires the agent-tool hooks,
and maps each git branch to its own database. `exec` runs the command with
`MONGODB_URI` (and `DATABASE_URL`) pointing at the agent's branch; if that
branch cannot be created, the command is refused rather than run against
another database. See the [agent surface guide](docs/agent-surface.md).

## What to know before you use it

- KryptonDB is for temporary development and test data. It is not a replacement for MongoDB or Atlas.
- It works with MongoDB drivers for supported commands, but it does not implement every MongoDB feature. Check the [current limits](docs/using-kryptondb.md#what-is-not-included) and test your application before adopting it.
- The default mode keeps everything in memory: nothing is written to disk, and a restart clears databases and branches. `--data-dir .kryptondb/data` (or any other path) keeps a store and restores it after a restart, and `kryptondb reset --data-dir` removes it. Sessions, cursors and uncommitted transactions do not survive a restart in either mode.
- A store is a local directory, not a backup: it has no replication and no point-in-time recovery, and deleting it deletes the data.
- The server listens on your computer by default and has no authentication or TLS. Do not expose it to an untrusted network.
- Seed files load documents. They do not restore indexes, validators, or collection settings.

## What's next

`1.2.2` is the current release: one planner fix on the 1.2.1 line — a sort
whose order an index already provides is answered by that index's walk instead
of a blocking sort — with no new features, no API change and no store-format
change. Its [changelog](CHANGELOG.md) says what changed and what stays open. The next
minor release, 1.3.0, is planned in the [roadmap](docs/roadmap.md). It
targets:

- Release verification on every advertised platform: green durable-restart and packaged-archive driver checks on macOS and Windows, musl static Linux builds, and automated Homebrew and Scoop publishing that fills the packaging templates.
- Deeper driver coverage: the multi-driver verification matrix extended across Python, Node.js, Go, and Java, and streaming aggregation execution for very large groups and sorts.
- The parity edges the compatibility campaign measured and `1.2.2` does not close, owned by 1.3.0: a `kryptondb ls` fallback for foreign servers, `$merge` duplicate-key errors, `$out` onto time-series targets, byte-budgeted `singleBatch` replies, and the smaller open items `1.2.2` records rather than fixes.
- A workflow benchmark repeated on a real team's test suite, plus optional Prometheus/OTLP metrics export.

## Documentation

Start with the [user guide](docs/using-kryptondb.md) for installation, seed files, database branches, app and CI use, and common problems. The [documentation index](docs/README.md) separates user help from contributor and maintainer material. For security reports, see [`SECURITY.md`](SECURITY.md).

## For contributors

If you want to change KryptonDB, start with [`CONTRIBUTING.md`](CONTRIBUTING.md). The [architecture](ARCHITECTURE.md), [roadmap](docs/roadmap.md), [readiness notes](docs/readiness.md), and [performance reports](docs/perf-campaign.md) are project references.

## License and name

KryptonDB is licensed under the Apache License, Version 2.0. See [`LICENSE`](LICENSE).

Third-party work is credited in [`NOTICE`](NOTICE): the `2dsphere` geometry in `crates/kryptondb-core/src/geo.rs` follows the published algorithms of Google's S2 library (Apache-2.0), and the text module's probe uses the stop-word candidate lists (Apache-2.0) and the Unicode Character Database property list (Unicode-3.0). The dependency inventory is in [`docs/dependency-and-data-inventory.md`](docs/dependency-and-data-inventory.md).

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc.

<div align="center">

**Author: Nowshad Hossain Rahat** · `nowshad@nhrdev.com`

[GitHub](https://github.com/nowshad-hossain-rahat) · [nhrdev.com](https://nhrdev.com) · [X](https://x.com/nhrdev) · [Org](https://github.com/nhrbuilds)

</div>
