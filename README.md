<div align="center">

<h1><img src="assets/banner.png" alt="KryptonDB: local, disposable document databases for MongoDB workflows" width="100%" /></h1>

![CI](https://github.com/nhrbuilds/kryptondb/actions/workflows/ci.yml/badge.svg)
![Version](https://img.shields.io/github/v/release/nhrbuilds/kryptondb)
![License Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)

**Give every test, CI job, and AI coding agent its own temporary database.**

KryptonDB runs on your computer and accepts MongoDB-compatible clients. Start with one database, create isolated branches when you need them, and remove them when the work is done.

[Install](#install) · [Try it](#try-it) · [How it compares](#how-it-compares-with-mongodb) · [User guide](docs/using-kryptondb.md) · [What to know](#what-to-know-before-you-use-it)

<p><sub>Open source · v1.0.0 · For disposable development data</sub></p>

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
| `find_one` by an indexed field (p50) | 93 µs | 160 µs | 1.59× |
| `find_one` by an indexed field (p95) | 117 µs | 195 µs | 1.57× |
| Range find, sorted, `limit 100` | 641 µs | 702 µs | 1.16× |
| Sorted find on an index, `limit 100` | 521 µs | 638 µs | 1.22× |
| Sorted find on a string field, `limit 100` | 68.6 ms | 99.7 ms | 1.45× |
| Full sort of a string field, no limit | 1.18 s | 1.29 s | 1.09× |
| Projection over a range, `limit 10000` | 14.9 ms | 16.6 ms | 1.01× |
| **Counts and aggregation** | | | |
| `count` over an indexed range | 4.1 ms | 21.9 ms | 5.25× |
| `$match` + `$count` over a scan | 4.3 ms | 21.9 ms | 5.15× |
| `distinct` on a field | 39.9 ms | 125.7 ms | 3.15× |
| `$group` into 100 buckets | 72.4 ms | 120.3 ms | 1.66× |
| `$lookup` + `$count` across two collections | 112.0 ms | 326.9 ms | 2.92× |
| **Writes** | | | |
| `insert_one` (p50) | 82 µs | 97 µs | 1.24× |
| Bulk insert | 247k docs/s | 133k docs/s | 1.50× |
| `update_one` by `_id` (p50) | 72 µs | 99 µs | 1.38× |
| `update_many`, 10% of the documents | 119.8 ms | 331.5 ms | 2.77× |
| `delete_one` by `_id` (p50) | 65 µs | 95 µs | 1.45× |
| `delete_many`, 10% of the documents | 283.1 ms | 385.3 ms | 1.36× |
| **Indexes and databases** | | | |
| Create an index on `{i: 1}` | 318.9 ms | 407.3 ms | 1.23× |
| Create an index on `{g: 1}` | 220.9 ms | 454.3 ms | 1.88× |
| `dropDatabase` | 166 µs | 429 µs | 3.42× |
| Branch a database (`forkDatabase` vs mongod's `$out` copy) | 308 µs | 769.1 ms | 4,682× |

**How this was measured.** 2026-12-12, on the release binary this tree builds, against mongod 9.0.9 on the same 4-core Linux host: each scale measured twice per run — once with KryptonDB running first and once with mongod running first — with every row the median of its two orders inside a run and the table's the median across three runs. A ratio is mongod ÷ KryptonDB (the bulk-insert row is KryptonDB ÷ mongod), so above 1.00 means KryptonDB is faster. The same 22 workloads were measured at 1,000 and 50,000 documents too: **64 rows, 64 at or above 1.00× and 0 below**. The lowest single measurement in the three runs is 0.82×. Full table, method and raw output: [`per-op-matrix.md`](scripts/perf-campaign/results/2026-12-12/per-op-matrix.md).

**The closest row.** Projection over a range reads 1.01× — 14.9 ms against 16.6 ms — with one sample at 0.82×, and a focused re-measurement of the same shape alone with twenty samples reads 1.25×. It is the only shape where the two servers are within a few percent, and it is reported as it stands rather than smoothed.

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

The installer downloads the matching release binary and checks its checksum. You do not need a Rust toolchain. See the [user guide](docs/using-kryptondb.md) for install options and troubleshooting.

## Try it

The example uses `mongosh`. Install it separately if you do not already have it.

In one terminal, start KryptonDB:

```bash
kryptondb run --port 27017 --no-socket
```

Keep that terminal open. In another terminal, add one document to a template database, make a branch, and read the copied document:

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
- The default mode keeps data in memory. Stopping or restarting KryptonDB clears databases and branches.
- The optional `--data-dir` storage mode is experimental. Branch expiry and database removal are not restart-safe in that mode.
- The server listens on your computer by default and has no authentication or TLS. Do not expose it to an untrusted network.
- Seed files load documents. They do not restore indexes, validators, or collection settings.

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
