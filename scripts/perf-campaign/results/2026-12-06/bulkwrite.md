# The `bulkWrite` command

*What was measured:* the `bulkWrite` command of mongod 8.3.9, of mongod
9.0.8 and of KryptonDB 1.1.0, on 9 cases.
*How:* `scripts/perf-campaign/probe_bulkwrite.py`, whose raw output is
`bulkwrite-raw.txt` in this directory. `scripts/perf-campaign/check_bulkwrite.py`
re-derives every number and every answer quoted below from that raw file
(23 checks, 0 failed).

## 1. The gap this record closes

The `bulkWrite` command carries **two arrays**: the operations (`ops`) and
the namespace table (`nsInfo`). On the wire they ride a **document
sequence** (an OP_MSG kind-1 section), not the command body's inline
arrays -- pymongo's client-level bulk write API
(`MongoClient.bulk_write`) always sends them that way.

KryptonDB read only the body:

```
    let ops = body.get_array("ops").cloned().unwrap_or_default();
```

so a client-level bulk write was answered

```
    ok: 0.0, errmsg: "Write batch sizes must be between 1 and 100000. Got 0 operations."
    code: 9, codeName: "FailedToParse"
```

while mongod executed the operation. The gap was invisible to the
collection-level bulk write (`collection.bulk_write`), which does not use
the command at all: pymongo sends plain insert/update/delete commands
for it. It was the **client-level** API (`MongoClient.bulk_write`) that
usee the command, and it always used the document sequence.

The fix reads both shapes: the body's inline arrays when they are there,
the document sequences when they are.

## 2. The nine cases

| case | mongod 8.3.9 | mongod 9.0.8 | KryptonDB |
| --- | --- | --- | --- |
| inline insert | executed | executed | executed |
| inline update | executed | executed | executed |
| inline delete | executed | executed | executed |
| inline update into a duplicate `_id` | refused, code 66 | refused, code 66 | refused, code 66 (**different message**, see §4) |
| client-level insert (document sequence) | executed | executed | executed |
| client-level update (document sequence) | executed | executed | executed |
| client-level delete (document sequence) | executed | executed | executed |
| client-level insert and update (document sequence) | executed | executed | executed |
| client-level insert into two namespaces (document sequence) | executed | executed | executed |

KryptonDB matches the MongoDB 9.0 reference on **8 of 9** cases and
differs on none against 8.3.9 alone.

## 3. The wire shape

The two shapes are equivalent, and mongod accepts both:

* the **inline** body (`ops` and `nsInfo` as body arrays) -- what a
  hand-written command sends, and what the driver's *collection*-level
  bulk write does not send at all;
* the **document sequence** (`ops` and `nsInfo` as kind-1 sections) --
  what the driver's *client*-level bulk write sends.

The namespace table is a list of `{ns: "<db>.<coll>"}` documents, and the
operations address the namespaces by their index in that table. A
client-level write into **two** namespaces (the ninth case) is executed
by all three servers: the sequence carries both `ops` and a two-entry
`nsInfo`.

## 4. What this record does not cover

The **immutable-`_id` message** (the fourth case) was a divergence of its
own, on the update path rather than on the bulkWrite command: mongod
answered

```
    mongod:   "Plan executor error during update :: caused by :: Performing an update on the path '_id' would modify the immutable field '_id'"
    kryptondb: "E66: immutable _id"
```

It is measured on the plain update command as well, and it is fixed and
recorded there (`immutable-id.md` in this directory): the refusal is
decided per document, and the fourth case now answers what mongod
answers.

Also not covered: the command's authorization (the command is
admin-only; a non-admin database is mongod's 13 Unauthorized), the
`electionId`/`opTime`/`$clusterTime` fields that a replica set adds to
the reply (KryptonDB is a standalone), and the write concern of the
operations.
