# Architecture

This guide maps the code to the work it does. The project is a Cargo workspace with a command line program and four library crates.

## Request flow

A MongoDB driver sends a wire message over TCP or a local socket. The connection layer decodes it, the router selects a command handler, and the core engine reads or updates database state. The server encodes the reply and sends it back.

```text
MongoDB driver
    ↓
kryptondb-protocol: frame, decode, and encode
    ↓
kryptondb-server: listener and connection
    ↓
kryptondb-server: router and command handler
    ↓
kryptondb-core: database, collection, index, and query state
    ↓
kryptondb-protocol: encode reply
```

A CLI branch command follows a shorter path. It parses arguments, connects with the MongoDB Rust driver, sends `forkDatabase`, and prints a URI for the new database.

## Workspace crates

| Crate | Responsibility | Useful entry points |
|---|---|---|
| `kryptondb-cli` | Parse commands, load seed files, configure the engine, and start KryptonDB. | `src/main.rs`, `src/cli.rs`, `src/commands/`, `src/seed.rs`, `src/uri.rs` |
| `kryptondb-server` | Bind listeners, process wire connections, route commands, manage cursors and sessions, and run cleanup tasks. | `src/server.rs`, `src/connection.rs`, `src/router.rs`, `src/commands/` |
| `kryptondb-protocol` | Read and write MongoDB wire messages, headers, handshakes, and compression. | `src/op_msg.rs`, `src/op_query.rs`, `src/compression.rs` |
| `kryptondb-core` | Own databases, collections, documents, indexes, queries, transactions, snapshots, and in-memory forks. | `src/engine/`, `src/database.rs`, `src/collection/`, `src/expression.rs` |
| `kryptondb-storage` | Write and recover the store's log and checkpoints, and stamp the store's format. | `src/wal.rs`, `src/log.rs`, `src/checkpoint.rs`, `src/recovery.rs`, `src/version.rs` |

The dependency direction keeps wire handling and CLI setup above the engine. The core crate does not depend on the server or CLI. Storage uses the core storage interface.

## Server request path

- `connection` owns TCP and local socket listeners, frame limits, timeouts, and connection shutdown.
- `router` handles command selection, request metadata, sessions, retry records, and transaction context.
- `commands` contains handlers grouped by MongoDB command area. Shared cursor and reply helpers live in `common`.
- `aggregation` evaluates pipeline stages. `views` resolves view definitions, and `change_stream` builds change stream replies.
- `server` owns startup options, listener binding, graceful shutdown, and periodic TTL cleanup.

The server crate exposes `Server`, `ServerOptions`, `StartupError`, and convenience functions from its crate root. Keep that public API stable when moving implementation files.

## State and storage

`Engine` owns the database catalog and coordinates collection access. `DatabaseState` groups the state for one database. `CollectionState` owns document records, indexes, and query planning. A fork creates a new database view that shares unchanged state with its source and copies data when writes diverge.

The primary key is not an index definition. Records live in the collection's document map plus an ordered `_id` index, and a find sorted on `_id` walks that index forwards or backwards instead of sorting the collection; the walk is admitted and weighed in `collection::planning`, executed in `collection::queries`, and it stands down for a filter that orders its own results or a store whose keys are not simple. A collection with a non-simple collation also keeps a derived, lazily built collated `_id` map (`collection::id_collated`) that enforces collated uniqueness and supplies the collated walk; it is rebuilt from the live documents when the catalog is applied, so the log, the checkpoints and the transaction write set keep their shape.

The default mode keeps the state in the heap: a restart starts empty. The opt-in store (`--data-dir`) is the other half: the storage crate records every acknowledged change to a log, writes checkpoints, and restores both on the next start. Sessions, cursors and uncommitted transactions stay process state in both modes. See [readiness](docs/readiness.md) before changing storage guarantees.

## Tests and examples

- Unit tests live beside private implementation details.
- `crates/kryptondb-core/tests/` checks engine, document, query, and storage behavior.
- `crates/kryptondb-server/tests/` checks driver commands, wire behavior, compatibility, and server lifecycle.
- `crates/kryptondb-storage/tests/` checks recovery.
- `crates/kryptondb-cli/tests/` checks the real binary lifecycle.
- `examples/branch-fanout.sh` shows isolated worker branches and cleanup.
- `scripts/perf-campaign/` contains comparison workloads and recorded results.

Run `cargo test --workspace --locked` for the workspace suite. See [contributing](CONTRIBUTING.md) for the checks used before review.
