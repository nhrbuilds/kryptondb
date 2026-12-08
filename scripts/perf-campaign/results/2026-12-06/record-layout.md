# The record layout

What mongod keeps a stored document in: the field order of the record it
stores, and the no-op accounting of a replacement. Measured against
mongod 8.3.9 (`127.0.0.1:27099`), mongod 9.0.8 (`127.0.0.1:27100`, the
MongoDB 9.0 reference in Docker) and kryptondb (`127.0.0.1:27199`).

21 cases, 63 rows (one per case per server), the script
`scripts/perf-campaign/probe_record_layout.py`, the raw output
`record-layout-raw.json`, the checker `scripts/perf-campaign/check_record_layout.py`.

## The rule

**A stored record carries its `_id` FIRST.** The other fields keep the
order the write carried them in.

It is a STORAGE rule, not a reply rule: the exclusion projection and
`$objectToArray` of `$$ROOT` both expose the stored field order, so the
order belongs to the record the collection holds, not to the way the
reply happens to be built.

| write | stored order (mongod) |
| --- | --- |
| `{z, _id, a}` inserted | `_id, z, a` |
| `{z, a, _id}` inserted | `_id, z, a` |
| `{z, a}` inserted (an `_id` is generated) | `_id, z, a` |
| `{a, _id, b}` replacing | `_id, a, b` |
| `{b, a}` replacing (no `_id`: the stored one is kept) | `_id, b, a` |
| `{b, _id, a}` replacing | `_id, b, a` |
| a findAndModify replacement | `_id, b, a` (the reply carries it too) |

Every case except the two named below matches mongod 9.0.8 exactly, and
the stored order of the findAndModify reply matches as well.

## The no-op accounting of a replacement

mongod counts a write that changed nothing as no modification. A
replacement that leaves the record exactly as it was counts as no
modification; a replacement that moves a field counts as one, EVERY
time it runs.

| replacement | nModified (first, second) |
| --- | --- |
| the record as it is | 0, 0 |
| the fields reordered | 1, 0 |
| the `_id` in the middle | 1, 1 |
| the `_id` last | 1, 1 |
| no `_id` at all | 1, 1 |
| one field, no `_id` | 1, 1 |
| two fields, no `_id` | 1, 1 |

The comparison is made against the record AS IT WAS WRITTEN, before the
canonical order is applied, so a replacement that carries its `_id`
anywhere but the front is a change on every write, exactly as mongod
counts it.

## The rows this record does not close

Both are NAMED, not skipped.

**`replace_empty` — mongod accepts an empty replacement document; kryptondb
refuses it.** mongod answers `n = 1, nModified = 0` for a replacement that
carries no fields at all; kryptondb refuses the write with the code 2 and
the words `update document must not be empty`. That refusal is a
DIFFERENT mechanism from the record layout (it is the update's own
refusal of an empty document, not the order of the fields), and it has its
own row in the record of the update's refusals.

**`upsert_operator_two_fields` — mongod is not deterministic here, upstream.**
The filter carries two equality fields (`b`, then `a`), and the upsert base
document mongod builds from it comes out in EITHER order, run to run. Twenty
identical upserts against a fresh collection, on each server
(`record-layout-upsert-order-raw.txt`):

| server | `_id, a, b, q` | `_id, b, a, q` |
|---|---:|---:|
| mongod 8.3.9 | 10 | 10 |
| mongod 9.0.8 | 11 | 9 |
| kryptondb 1.1.0 | 0 | **20** |

So there is no single mongod answer to match: the two references agree only
in being a coin flip. An earlier version of this record said the two
references DISAGREE — 8.3.9 sorting and 9.0.8 keeping the filter's order —
and that was an artifact of sampling a coin flip once per server. kryptondb
answers the filter's own order (`_id, b, a, q`) deterministically, which is
one of mongod's two answers, and the row is recorded as upstream
non-determinism rather than as a divergence.

## How the rule is implemented

The move is BYTE-WISE: the `_id` element is lifted to the front of the
record's own encoding, so the record's encoding survives untouched and
nothing is decoded and re-encoded. The cached parse moves with the
bytes, so the two views of a record (the bytes and the parse) are always
the same document in the same order.

It is applied where the record enters the collection, so every write
path is covered by construction: the wire insert, the insert from a
parsed body, the replacement, the upsert, `$merge`/`$out`, the
transaction merge and the re-index.
