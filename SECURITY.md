# Security policy

KryptonDB is a disposable document store for agents and tests. Its default mode
runs entirely in memory and writes nothing to disk. The opt-in mode keeps its data
in a local store — the directory named with `--data-dir`, `.kryptondb/data` in a
project — and restores it after a restart. A store is not a system of record: it
has no replication, no backup and no point-in-time recovery, its durability level
is `buffered` (a 100 ms flush window, no fsync on the write path), sessions,
cursors and uncommitted transactions do not survive a restart, and no test cuts
power. KryptonDB speaks the MongoDB wire protocol and has no authentication or
TLS. Bind to loopback or put KryptonDB behind an appropriately secured network
boundary.

## Supported versions

| Version | Supported |
| --- | --- |
| 1.0.x (latest patch of the 1.0 line) | Yes |

Only the latest patch of the current stable line receives fixes. There is no
long-term-support branch.

## Reporting a vulnerability

Email **nowshad@nhrdev.com** with the subject prefix `kryptondb security`. Include:

- the KryptonDB version (`kryptondb --version`) and platform,
- a minimal reproduction (command line, driver/`mongosh` script, or BSON frame),
- the impact you believe it has.

Please do not open a public issue before a fix is available. Best-effort
acknowledgement is within 3 business days; a fix or mitigation plan follows as
soon as the report is reproduced. Reporters are credited in the release notes
unless they ask otherwise.

## In scope

- Wire-protocol parsing and framing (`OP_MSG`, `OP_QUERY`, legacy GET_MORE /
  KILL_CURSORS): malformed lengths, unknown opcodes, frame floods.
- Memory-safety and panic paths reachable from the network. Panics unwind, but
  malformed requests must not trigger unexpected panics or corrupt shared state.
- Resource-limit bypasses: `--max-connections`, `--mem-limit-db`,
  `--mem-limit-runtime`, `--rss-limit-mb`, per-collection ceilings, message and
  document size caps.
- Filesystem handling: Unix-socket permissions and symlink/stale-socket
  takeover, seed-directory traversal.
- Release supply chain: checksum sidecars, installers, and CI workflows.

## Out of scope

- Missing authentication or TLS. Both are documented limitations; run KryptonDB on
  loopback or behind a proxy.
- Data loss after a restart in the default in-memory mode is expected, as is the
  loss of sessions, cursors and uncommitted transactions in any mode.
  Report unexpected corruption, crashes, or storage failures that affect a
  running instance.
- Denial of service that requires exceeding documented, configurable limits
  (for example, seeding a 100 GB directory on purpose).
- Findings in third-party dependencies with no reachable impact on KryptonDB. Report
  those upstream; we still welcome a heads-up.

## Safe harbor

We will not pursue legal action against researchers who test against their own
KryptonDB instance, avoid accessing other people's data, and report findings privately
within the scope above.
