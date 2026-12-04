<div align="center">

<h1><img src="assets/banner.png" alt="KryptonDB: local, disposable document databases for MongoDB workflows" width="100%" /></h1>

![CI](https://github.com/nhrbuilds/kryptondb/actions/workflows/ci.yml/badge.svg)
![Version](https://img.shields.io/github/v/release/nhrbuilds/kryptondb)
![License AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg)

**Give every test, CI job, and AI coding agent its own temporary database.**

KryptonDB runs on your computer and accepts MongoDB-compatible clients. Start with one database, create isolated branches when you need them, and remove them when the work is done.

[Install](#install) · [Try it](#try-it) · [User guide](docs/using-kryptondb.md) · [What to know](#what-to-know-before-you-use-it)

<p><sub>Open source · v1.1.0 · For disposable development data</sub></p>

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

KryptonDB is licensed under AGPL-3.0-only. See [`LICENSE`](LICENSE).

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc.

<div align="center">

**Author: Nowshad Hossain Rahat** · `nowshad@nhrdev.com`

[GitHub](https://github.com/nowshad-hossain-rahat) · [nhrdev.com](https://nhrdev.com) · [X](https://x.com/nhrdev) · [Org](https://github.com/nhrbuilds)

</div>
