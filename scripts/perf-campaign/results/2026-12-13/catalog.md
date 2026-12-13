# The catalog stages — mongod 9.0.9, KryptonDB 1.1.1

**What this measures.** The two catalog stages: `$listCatalog` (a
collection's catalog entry) and `$listClusterCatalog` (the server's
catalog). Both answer with mongod's own shape, and the counts are the
host's, not the software's.

| | |
|---|---|
| Reference (mongod) | `db version v9.0.9` (the `mongo:9.0.9` container), 127.0.0.1:27099 |
| Reference (KryptonDB) | the KryptonDB 1.1.1 release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_catalog.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-13/catalog-raw.txt` |
| Checker | `scripts/perf-campaign/check_catalog.py` (re-derives every number below) |

## The headline numbers

| | count |
|---|---|
| cases measured | **3** |
| the shapes that agree | **3** |
| the shapes that differ | **0** |
| the case whose document COUNT differs (the host's own data, not the shape) | **1** |

## The shapes

| the case | the fields the document carries |
|---|---|
| `$listCatalog` of one collection | `db`, `ident`, **`idxIdent`**, `md`, `name`, `ns`, `type` |
| `$listClusterCatalog` at admin | `db`, `idIndex`, `info`, `ns`, `options`, `sharded`, `type` |

**`idxIdent`** is the map from every index's name to the index's own ident
(`index-<uuid>`). mongod keeps a UUID per index; KryptonDB derives one from
the collection's UUID and the index's name, so it is stable for the life of
the index and unique inside the collection.

**`$listClusterCatalog` lists the CLUSTER** — on a standalone, of the server
itself: mongod answers one document per collection of every database of the
host, and KryptonDB answers one per collection it holds. The COUNT is the
host's data; the SHAPE is the software's, and it is mongod's.

**`options`** is the collection's own options, the way mongod echoes them
(the validator, the validation level and action).

## The refusal

A collectionless `$listCatalog` is mongod's code 73 (*"Collectionless
$listCatalog must be run against the 'admin' database with {aggregate:
1}"*), and KryptonDB refuses it word for word.