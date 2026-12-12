# The introspection stages — what mongod refuses, and what it answers

**What this measures.** The admin-scope stages (`$currentOp`,
`$planCacheStats`, `$listCatalog`, `$listClusterCatalog`) answer with
mongod's own operational state. KryptonDB answered every argument they were
given with an empty list, so a client could not tell a wrong argument from
an empty server. This record measures what mongod REFUSES, case by case,
and what it ANSWERS.

| | |
|---|---|
| Reference (mongod) | `db version v9.0.9` (the `mongo:9.0.9` container), 127.0.0.1:27099 |
| Reference (KryptonDB) | the KryptonDB 1.0.0 release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_introspection_stages.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-12/introspection-stages-raw.txt` |
| Checker | `scripts/perf-campaign/check_introspection_stages.py` (re-derives every number below) |
| Recorded | 2026-12-12 |

## The headline numbers

| | count |
|---|---|
| cases measured | **13** |
| KryptonDB answers exactly what mongod answers | **10** |
| the cases that still differ | **3** |

KryptonDB answers every refusal word for word. The three cases that differ
are the stages' ANSWERS, and every one of them counts the host's own state.

## The refusals, in mongod's own words

| the stage | the refusal | the code |
|---|---|---|
| `$currentOp` with a field mongod does not know | `BSON field '$currentOp.bogusOption' is an unknown field.` | `40415` (`IDLUnknownField`) |
| `$currentOp` outside the `admin` database | `$currentOp must be run against the 'admin' database with {aggregate: 1}` | `73` (`InvalidNamespace`) |
| `$planCacheStats` at admin scope | `{aggregate: 1} is not valid for '$planCacheStats'; a collection is required.` | `73` (`InvalidNamespace`) |
| `$planCacheStats` with a field mongod does not know | `$planCacheStats parameters object may contain only 'allHosts' field. Found: bogus` | `9` (`FailedToParse`) |
| `$planCacheStats` with `allHosts` | `$planCacheStats stage supports allHosts parameter only for sharded clusters` | `4503200` |
| `$planCacheStats` on a collection that does not exist | `Executor error during aggregate command on namespace: <ns> :: caused by :: collection '<ns>' does not exist` | `50933` |
| `$listCatalog` with a specification | `The $listCatalog stage specification must be an empty object` | `6200600` |
| `$listClusterCatalog` with a field | `BSON field '$listClusterCatalog.bogus' is an unknown field.` | `40415` (`IDLUnknownField`) |

The ORDER of the checks is mongod's, and it differs between the stages:
`$currentOp` resolves its NAMESPACE before it reads the stage's fields
(an unknown option outside `admin` is the namespace error), while
`$planCacheStats`, `$listCatalog` and `$listClusterCatalog` read their
fields first (a bad field is refused even at the wrong namespace).

## What is still open

The three cases that still differ are the stages' **answers**, not their
refusals. Each of the three counts the HOST's
own state, so no two servers answer the same number:

* **O24** — `$currentOp` at admin scope. mongod answers the operations that
  run on the host; KryptonDB answers the operations it tracks on its own
  connections. The rows are live connection state, so the count belongs to
  the host rather than to the software: at the time of the measurement
  mongod answered 4 rows and KryptonDB 3.
* **O25** — `$listClusterCatalog` at admin scope. mongod answers one
  document per collection in the CLUSTER -- on a standalone, every
  collection of every database of the host; KryptonDB answers one per
  collection it holds, because it is one server and not a cluster.
* **O26** — `$listCatalog` at admin scope. mongod answers one document per
  collection of the host, each with its `idxIdent` and its `md.indexes`;
  KryptonDB answers the collections it holds, and their shape is the open
  part of the row.
