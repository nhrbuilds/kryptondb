# The duplicate-key error of every write path

*What was measured:* the duplicate-key error of the write paths of mongod
8.3.9, of mongod 9.0.8 and of KryptonDB 1.1.0, on 7 cases.
*How:* `scripts/perf-campaign/probe_dupkey_update.py`, whose raw output is
`dupkey-update-raw.txt` in this directory.
`scripts/perf-campaign/check_dupkey_update.py` re-derives every number and
every answer quoted below from that raw file.

## 1. The gap this record closes

mongod names the **plan executor** in front of the duplicate-key error of
every path that runs through one:

```
    "Plan executor error during update :: caused by :: E11000 duplicate key error collection: ..."
```

The **insert** path has no such prefix -- its error is bare:

```
    "E11000 duplicate key error collection: ..."
```

KryptonDB carried no prefix on any of them, so the update, the upsert and
findAndModify answered a message mongod never sends.

The prefix is now applied per path, by the layer that knows the path:

| path | executor |
| --- | --- |
| the `insert` command | none (bare) |
| the `update` command (the update and the upsert) | `update` |
| the `bulkWrite` update op | `update` |
| the `bulkWrite` insert op | none (bare) |
| `findAndModify` (the update and the upsert) | `findAndModify` |

## 2. The shape of the answer

The paths differ in more than the message:

* the **update** command answers `ok:1.0` with the refusal in
  `writeErrors[]` (`index`, `code`, `errmsg`, `keyPattern`, `keyValue`),
  and mongod's writeErrors **never** carry a `codeName`;
* the **findAndModify** refusal is a **command** error (`ok:0.0`) with a
  `codeName` (`DuplicateKey`), and it carries `keyPattern` and `keyValue`
  at the top level;
* the **bulkWrite** op entry carries `code`, `errmsg`, `keyPattern` and
  `keyValue`, no `codeName`, and a failed **update** op reports
  `nModified: 0` (a failed insert op reports no `nModified` at all).

The `keyPattern` (the index's key pattern) and the `keyValue` (the
offending key's values) ride along on every one of them.

## 3. The seven cases

| case | mongod 8.3.9 | mongod 9.0.8 | KryptonDB |
| --- | --- | --- | --- |
| insert a duplicate key | bare | bare | bare |
| upsert into a duplicate key | `update` | `update` | `update` |
| update a document into a duplicate key | `update` | `update` | `update` |
| findAndModify upsert into a duplicate key | `findAndModify` | `findAndModify` | `findAndModify` |
| findAndModify a document into a duplicate key | `findAndModify` | `findAndModify` | `findAndModify` |
| bulkWrite an update into a duplicate key | `update` | `update` | `update` |
| bulkWrite an insert into a duplicate key | bare | bare | bare |

The exact messages are in the raw file and are pinned by the checker; the
table above names the executor each path answers with.

## 4. What this record does not cover

* The **index build** failure (a `createIndexes` over data that already
  violates the unique index) is a different shape again: mongod answers
  `Index build failed: <uuid>: Collection <ns> ( <uuid> ) :: caused by ::
  E11000 ...` -- the two UUIDs are per-server, so the message cannot be
  compared literally. KryptonDB answers the bare E11000 there.
* The **duplicate `_id`** of an insert keeps the `_id_` index and the
  stored `_id` as the key value; it is not a case of this measurement.
* The **multi-statement update**: mongod applies the statements before the
  failing one and stops at the failure (measured: the first document's
  change lands, the second statement does not run).
