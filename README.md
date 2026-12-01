<div align="center">

<h1><img src="assets/banner.png" alt="KryptonDB: local, disposable, copy-on-write document database branches for MongoDB driver workflows" width="100%" /></h1>

![CI](https://github.com/nhrbuilds/kryptondb/actions/workflows/ci.yml/badge.svg)
![Version](https://img.shields.io/github/v/release/nhrbuilds/kryptondb)
![License AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg)
[![Readiness](https://img.shields.io/badge/docs-readiness-blue.svg)](docs/readiness.md)

**A local document database for testing MongoDB apps.**
Seed once, create isolated databases for tests and coding agents, then remove them when they finish.

[Install](#install) · [Quickstart](#quickstart) · [Architecture](ARCHITECTURE.md) · [Roadmap](docs/roadmap.md) · [Contributing](CONTRIBUTING.md) · [Readiness](docs/readiness.md)

<p><sub>AGPL-3.0-only · v1.0.0 · For disposable local workloads</sub></p>

</div>

## What KryptonDB does

KryptonDB runs a local document database that accepts supported MongoDB drivers. Tests, CI jobs, and coding agents can create separate writable database branches from one seeded database. Branches share unchanged data through copy-on-write and can expire after a period of inactivity.

```text
seed database
  ├── test database
  ├── CI job database
  └── agent database
```

KryptonDB is for disposable development data. It implements part of the MongoDB wire protocol and behavior. Check the [readiness guide](docs/readiness.md) for current limits. Use MongoDB or Atlas when you need broad MongoDB compatibility or a managed database.

## Install

Install the latest release binary. Each script downloads the platform archive from GitHub Releases and verifies its published checksum before installing.

Linux and macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/nhrbuilds/kryptondb/main/install.sh | bash
```

Any platform with Node 18 or newer (Windows included):

```bash
node install.mjs
```

Windows PowerShell:

```powershell
irm https://raw.githubusercontent.com/nhrbuilds/kryptondb/main/install.ps1 | iex
```

The npm package `@kryptondb/cli` runs the same installer as a `postinstall` step. To build from source instead, you need Rust 1.91 or newer.

## Quickstart

Build with Rust 1.91 or newer:

```bash
cargo build --release -p kryptondb-cli
```

Or, once installed, use the `kryptondb` binary directly. Start KryptonDB with a small seeded fixture:

```bash
./target/release/kryptondb run --port 27017 --no-socket --seed examples/fixtures
```

In another terminal, create a branch and connect to it with `mongosh`:

```bash
URI="$(./target/release/kryptondb branch app test-1 --ttl 30m --uri mongodb://127.0.0.1:27017)"
mongosh "$URI" --eval 'db.items.findOne()'
```

Create one branch for each worker. Each branch has its own writes. Remove it when the worker finishes:

```bash
./target/release/kryptondb drop test-1 --uri mongodb://127.0.0.1:27017
```

For a complete two-worker example with cleanup after success or failure, see [`examples/branch-fanout.sh`](examples/branch-fanout.sh). It expects a running server with the template database loaded.

Branch TTL is an idle timeout. Database activity extends the deadline, so set it longer than the longest expected pause between operations. A restart clears all in-memory databases.

The `--seed` option reads BSON and JSON documents from a directory tree. For example, `fixtures/app/users.bson` loads into the `app` database and `users` collection. It imports documents only. It does not restore indexes, validators, or collection settings. Add those to the template before creating branches.

The branch workflow has been tested with `mongosh` 2.8.2. CI is configured to exercise it with `mongosh` 2.14.2. The integration tests drive the server with the MongoDB Rust driver 3.x. These versions describe tested clients. They do not guarantee compatibility with every driver release.

## Performance evidence

Copy-on-write branches share unchanged data. One local density run loaded 10,000 documents and created 1,000 branches. Process RSS was 28 MiB before the run inserted a batch of 10 documents into each branch and 58 MiB afterward. These figures describe one workload on one machine.

Reproduce the example with:

```bash
cargo run --release -p kryptondb-core --example density -- --branches 1000 --docs 10000
```

A separate comparison against MongoDB measured branch creation, one insert per branch, and cleanup. Across three runs at each of 1, 10, and 100 branches, KryptonDB had a lower median total time. MongoDB had a lower median cleanup time at 10 and 100 branches. The comparison used a generated fixture on one machine. See the [method and results](scripts/perf-campaign/results/2026-11-27/branch-fanout.md).

## Operating limits

- The default database is in memory. Data is lost when KryptonDB stops.
- `--data-dir` enables an experimental write-ahead log. Dropped databases and branch expiry are not restart-safe in this mode. Do not use it for data that must be kept.
- KryptonDB supports a subset of MongoDB behavior. Driver compatibility does not mean full MongoDB compatibility.
- KryptonDB has no authentication or TLS. It listens on loopback by default. Use a trusted network if you change the bind address.
- Memory limits are estimates. The Linux RSS limit is a write guard, not a hard limit on total process memory.
- KryptonDB is a single process. It does not provide replication, failover, backups, or point-in-time recovery.

See the [readiness guide](docs/readiness.md) for details and known gaps.

## Roadmap

- **1.0.0** is the first stable release for disposable local workloads on supported platforms.
- **1.0.x** carries fixes for confirmed failures in the supported branch workflow without changing behavior.
- **1.1.x** will follow the needs reported by developers using KryptonDB in tests, CI, and agent workflows.

The [roadmap](docs/roadmap.md) lists maintainer work, contributor tasks, and completion checks for each milestone.

## Contributing

Small bug fixes, tests, examples, and documentation updates are welcome. For a larger change, open an issue first so maintainers and contributors can agree on the problem and approach.

Read [`CONTRIBUTING.md`](CONTRIBUTING.md) for setup, project layout, checks, and pull request guidance. Read [`ARCHITECTURE.md`](ARCHITECTURE.md) before changing crate boundaries or request flow. This project follows the [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).

## Security

KryptonDB is designed for local disposable data and has no authentication or TLS. Keep it on loopback or a trusted network. See [`SECURITY.md`](SECURITY.md) for reporting a security issue.

## License

AGPL-3.0-only. See [`LICENSE`](LICENSE).

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc.

<div align="center">

**Author: Nowshad Hossain Rahat** · `nowshad@nhrdev.com`

[GitHub](https://github.com/nowshad-hossain-rahat) · [nhrdev.com](https://nhrdev.com) · [X](https://x.com/nhrdev) · [Org](https://github.com/nhrbuilds)

</div>
