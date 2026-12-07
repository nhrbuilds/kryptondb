# The `$currentOp` stage — mongod 8.3.9, mongod 9.0.8, KryptonDB 1.1.0

**What this measures.** `$currentOp` answers with the operations that are
in flight and with the connections that are idle, one document per
connection, in mongod's own shape.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, 127.0.0.1:27099 |
| Reference (mongod 9) | the `mongo:9.0.8` container, 127.0.0.1:27100 |
| Reference (KryptonDB) | the release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_current_op.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/current-op-raw.txt` |
| Checker | `scripts/perf-campaign/check_current_op.py` (re-derives every field below) |

## The headline numbers

| | count |
|---|---|
| cases measured | **3** (one per server) |
| the documents each server answers | **1 or more** |

The COUNT is the host's data — the connections that happen to be open — so
the probe compares the **fields** the document carries.

## The fields

A document for a connection that runs a command carries mongod's own set:
`active`, `client`, `clientMetadata`, `command`, `connectionId`,
`currentOpTime`, `currentQueue`, `desc`, `flowControlStats`, `host`,
`isFromPriorityPortConnection`, `isFromUserConnection`, `lockStats`,
`locks`, `microsecs_running`, `ns`, `numInterruptChecks`, `numYields`,
`op`, `opid`, `priorityLowered`, `queues`, `redacted`, `secs_running`,
`threaded`, `type`, `waitingForFlowControl`, `waitingForLock`,
`wasMarkedNonDeprioritizable`.

A document for an **idle** connection carries the smaller set mongod uses:
`op` is `"none"`, the namespace is empty, the command is an empty document
and the running-only fields (`client`, `connectionId`, `microsecs_running`,
`secs_running`, `numInterruptChecks`, `priorityLowered`, `threaded`,
`wasMarkedNonDeprioritizable`) are gone.

**The fields the references carry only for a command that runs in a
session** — `lsid` and `queryFramework` — are the command's own session and
the query engine it used; KryptonDB echoes the session the client sent and
names the engine it ran ("classic"), so its field set is exactly the
references'.

## What the measurement says

KryptonDB used to answer an empty list: it tracked no operations at all, so
a client could not tell an idle server from a busy one. The server now
registers every connection and the command it runs, and `$currentOp` answers
with both — the running command with the command's own document, the time
it started and how long it has been running, and the idle connections with
mongod's idle shape.