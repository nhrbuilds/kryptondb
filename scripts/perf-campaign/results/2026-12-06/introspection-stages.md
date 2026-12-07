# The introspection stages — what mongod refuses, and what it answers

**What this measures.** The admin-scope stages (`$currentOp`,
`$planCacheStats`, `$listCatalog`, `$listClusterCatalog`) answer with
mongod's own operational state. KryptonDB answered every argument they were
given with an empty list, so a client could not tell a wrong argument from
an empty server. This record measures what mongod REFUSES, case by case,
and what it ANSWERS.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, 127.0.0.1:27099 |
| Reference (mongod 9) | the `mongo:9.0.8` container, 127.0.0.1:27100 |
| Reference (KryptonDB) | the release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_introspection_stages.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/introspection-stages-raw.txt` |
| Checker | `scripts/perf-campaign/check_introspection_stages.py` (re-derives every number below) |
| Recorded | 2026-12-08 |

## The headline numbers

| | count |
|---|---|
| cases measured | **13** |
| KryptonDB answers exactly what mongod answers | **10** |
| the cases that still differ | **3** |

The two mongods agree with each other on every case.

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
refusals -- the rows the backlog names:

* **O24** — `$currentOp` at admin scope. mongod answers the operations
  that run on the host (4 rows on 8.3.9 and 6 on 9.0.8 at the time of the
  measurement -- the count is the host's, not the software's). KryptonDB
  answers an empty list: it tracks no long-running operations, and an empty
  list is the honest answer rather than a fabricated operation.
* **O25** — `$listClusterCatalog` at admin scope. mongod answers one
  document per collection in the CLUSTER (101 at the time of the
  measurement, across every database of the host); KryptonDB answers none,
  because it is one server and not a cluster.
* **O26** — `$listCatalog` at admin scope. mongod answers one document per
  collection in the cluster (101), each with its `idxIdent` and its
  `md.indexes`; KryptonDB answers the collections it holds, and their
  shape is the open part of the row.
