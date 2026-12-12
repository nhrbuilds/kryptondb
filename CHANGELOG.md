# Changelog

All notable changes to KryptonDB are documented here. This file starts at
the first public release, 1.0.0.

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
