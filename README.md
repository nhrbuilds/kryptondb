<div align="center">

<h1><img src="assets/banner.png" alt="mgx — local copy-on-write databases for tests, CI, and coding agents" width="100%" /></h1>

![CI](https://github.com/nhrbuilds/mgx/actions/workflows/ci.yml/badge.svg)
![License AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-blue.svg)
[![Readiness](https://img.shields.io/badge/docs-readiness-blue.svg)](docs/readiness.md)

<strong>A local MongoDB-driver-compatible runtime for branching one seeded database into disposable copies.</strong><br>
Seed once. Give each test, CI job, or coding agent its own database. Drop the branches when they finish.

[Quickstart](#quickstart) ·
[Product fit](#where-mgx-fits) ·
[Benchmarks](#performance-evidence) ·
[Logo asset](assets/logo.png) ·
[Icon asset](assets/icon.png) ·
[Roadmap](docs/roadmap.md) ·
[Readiness](docs/readiness.md)

<p><sub>AGPL-3.0 · v0.1.0-beta.1 · Beta · For disposable local workloads</sub></p>

</div>

## Where mgx fits

Parallel tests and agents often need independent writable copies of the same fixture. mgx runs locally, shares unchanged state between database branches with copy-on-write, and can expire branches by TTL. Branches are database namespaces in one process; they are not security boundaries between hostile users.

```text
fixture database
  ├── test-1 database  ── independent writes
  ├── test-2 database  ── independent writes
  └── agent-1 database ── independent writes
```

Atlas already offers hosted ephemeral MongoDB clusters. mgx's possible value is local fan-out from one seeded fixture, especially when a workflow needs many copies without cloud provisioning or a network dependency. That advantage still needs validation in real CI and agent workflows; mgx is not a general replacement for MongoDB or Atlas.

| mgx may fit | Use MongoDB or Atlas when |
|---|---|
| Local development, tests, and trusted CI jobs with disposable data | You need a managed database, full MongoDB compatibility, or hosted access |
| Many isolated copies of one fixture on a machine you control | You need replication, failover, backups, or point-in-time recovery |
| A workload can recreate its database after a process restart | The data is important or must survive a crash/restart |

## Quickstart

Build with Rust 1.91 or later:

```bash
cargo build --release -p mgx-cli
```

Start mgx in one terminal:

```bash
./target/release/mgx run --port 27017 --no-socket
```

In another terminal, create a fixture and two branches. Each worker connects to its branch database by putting that database name in the URI path:

```bash
mongosh "mongodb://127.0.0.1:27017/app" --eval 'db.users.insertOne({_id:"fixture", name:"seed"})'
export TEST_1_MONGODB_URI="$(./target/release/mgx branch app test-1 --ttl 2h --uri mongodb://127.0.0.1:27017)"
export TEST_2_MONGODB_URI="$(./target/release/mgx branch app test-2 --ttl 2h --uri mongodb://127.0.0.1:27017)"
mongosh "$TEST_1_MONGODB_URI" --eval 'db.users.insertOne({_id:"private-to-test-1", name:"test 1"})'
mongosh "$TEST_2_MONGODB_URI" --eval 'db.users.findOne({_id:"private-to-test-1"})' # null

./target/release/mgx drop test-1 --uri mongodb://127.0.0.1:27017
./target/release/mgx drop test-2 --uri mongodb://127.0.0.1:27017
```

For a two-worker isolation check with cleanup on success or failure, see [`examples/branch-fanout.sh`](examples/branch-fanout.sh). It expects a running server with the template database loaded.

Branch TTL is an idle timeout: database activity extends the deadline. Set it
longer than the longest expected gap between operations. The example uses a
30-minute TTL as a fallback for abandoned branches and drops them immediately
when its cleanup trap runs. A process restart clears all branches in the
supported in-memory mode.

The local branch workflow has been smoke-tested with `mongosh` 2.8.2. The Linux CI job is configured to exercise it with `mongosh` 2.14.2. The CLI lifecycle integration tests use the MongoDB Rust driver 2.8.2; the local performance campaign uses PyMongo 4.18.2. These are tested client versions, not a promise of compatibility across every driver release. mgx implements a subset of MongoDB behavior, so check the limits below against the operations your app uses.

`mgx run --seed <dir>` can load document fixtures from `.bson` and `.json` files. A path such as `fixtures/app/users.bson` loads into database `app`, collection `users`. This loader imports documents only; it does not restore `mongodump` metadata, indexes, validators, or collection options. Create required indexes and options on the template before forking.

The runnable isolation example uses a tiny fixture included in the repository:

```bash
./target/release/mgx run --port 27017 --no-socket --seed examples/fixtures
# In another terminal:
MGX_BIN=./target/release/mgx MGX_TEMPLATE=app bash examples/branch-fanout.sh
```

## Performance evidence

Forks share unchanged state instead of copying every document. In one local density run, a 10,000-document seed was retained across 1,000 branches; the process reported 28 MiB RSS before branch writes and 58 MiB after each branch received divergent writes. This is a host-specific example, not a capacity guarantee. Reproduce with:

```bash
cargo run --release -p mgx-core --example density -- --branches 1000 --docs 10000
```

The saved MongoDB comparison campaign includes single-client latency measurements and broader concurrency experiments. The single-client results do not establish saturation throughput. A later four-worker mixed-workload candidate measured 1.060× MongoDB's median throughput and won 19 of 22 trials; three trials favored MongoDB. Its follow-up 64-row parity run recorded 63 wins and one close `dropDatabase` loss at about 1.05× the MongoDB time. These are encouraging but noise-sensitive results, not a general speed claim, and they still need repeated validation. See [the campaign notes](docs/perf-campaign.md) for conditions and earlier runs. The product hypothesis remains local branch fan-out, not general MongoDB superiority.

A separate three-run local fan-out comparison used 10,000 documents and one marker write per branch. Median full lifecycle times at 1/10/100 branches were 5/39/379 ms for mgx and 41/139/1,537 ms for MongoDB's `$out` plus index-copy workflow. This is a single-host result against a generated fixture; it does not establish production capacity or a general MongoDB performance advantage. See the [method and raw measurements](scripts/perf-campaign/results/2026-11-27/branch-fanout.md).

## Operational boundaries

- The default store is in memory. A restart loses its data. `--data-dir` enables an experimental WAL that is outside the supported launch contract: database drops and TTL lifecycle metadata are not restart-safe, and some storage failures may not reach clients. Do not rely on it for durable data or cleanup. See [readiness](docs/readiness.md).
- mgx implements a subset of MongoDB's wire protocol and behavior. Driver compatibility does not mean full MongoDB compatibility; check the documented limits before relying on a feature.
- The default bind address is `127.0.0.1`. There is no authentication or TLS. Do not expose the listener to untrusted networks; if you set `--bind` to a non-loopback address, use a trusted network boundary.
- Per-database and runtime memory caps are estimates. `--rss-limit-mb` is a Linux-only write guard with a 75% watermark, not a hard cap on total process RSS.
- The process is single-node. It does not provide replication, failover, or point-in-time recovery.

See [readiness](docs/readiness.md) for implemented behavior and current gaps, [the roadmap](docs/roadmap.md) for the product direction, and [positioning research](docs/agent-db-positioning.md) for the Atlas comparison.

## Development

```bash
cargo test --all
cargo run -p mgx-cli --example stress
```

MSRV: Rust 1.91. See [SECURITY.md](SECURITY.md) for security scope and disclosure instructions.

## Trademarks and license

MongoDB is a registered trademark of MongoDB Inc. mgx is an independent project and is not affiliated with, endorsed by, or sponsored by MongoDB Inc. References to MongoDB and its tools describe compatibility targets only.

AGPL-3.0 — see [LICENSE](LICENSE).

---

<div align="center">

**Author: Nowshad Hossain Rahat** · `nowshad@nhrdev.com`

[GitHub](https://github.com/nowshad-hossain-rahat) · [nhrdev.com](https://nhrdev.com) · [X](https://x.com/nhrdev) · [Org](https://github.com/nhrbuilds)

</div>
