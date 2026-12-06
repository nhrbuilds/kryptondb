#!/usr/bin/env python3
"""Measure the bulkWrite COMMAND.

The bulkWrite command carries its two arrays -- the operations and the
namespace table -- as **document sequences** on the wire: pymongo's
client-level bulk write API (MongoClient.bulk_write) always sends them
that way, and the driver's own collection-level bulk write does not use
the command at all (it sends plain insert/update/delete commands). A
server that reads only the body's inline arrays therefore answers "Write
batch sizes must be between 1 and 100000. Got 0 operations." while mongod
executes the operation.

Three servers are measured side by side:
  * mongod 8.3.9 on --mongo-port (the project's reference server),
  * mongod 9.0.8 on --mongo9-port (the MongoDB 9.0 reference),
  * kryptondb on --kryptondb-port.

Usage:
  probe_bulkwrite.py --mongo-port 27099 --mongo9-port 27100 \
      --kryptondb-port 27199 --out results/2026-12-06/bulkwrite-raw.txt
"""
from __future__ import annotations

import argparse
import sys

from pymongo import DeleteOne, InsertOne, MongoClient, UpdateOne
from pymongo.errors import OperationFailure

DB = "bulkwrite_probe"
COLL = "c"


def shape(reply):
    """A bulkWrite answer, field by field, in mongod's own shape."""
    out = []
    for field in (
        "nErrors",
        "nInserted",
        "nMatched",
        "nModified",
        "nUpserted",
        "nDeleted",
    ):
        out.append("%s=%s" % (field, reply.get(field)))
    cursor = reply.get("cursor") or {}
    batch = cursor.get("firstBatch") or []
    for doc in batch:
        out.append(
            "op{idx=%s ok=%s n=%s upserted=%s errmsg=%s}"
            % (
                doc.get("idx"),
                doc.get("ok"),
                doc.get("n"),
                doc.get("upserted"),
                doc.get("errmsg"),
            )
        )
    return " ".join(out)


def prepare(db):
    """The collection, created fresh, with one document in it."""
    try:
        db.drop_collection(COLL)
    except Exception:
        pass
    db.create_collection(COLL)
    db[COLL].insert_one({"_id": 1, "k": 1})
    try:
        db.drop_collection("other")
    except Exception:
        pass
    db.create_collection("other")
    return COLL


def cases():
    """The cases: the label and the command (or the client-level write)."""
    return [
        (
            "inline insert",
            lambda ns: {
                "bulkWrite": 1,
                "ops": [{"insert": 0, "document": {"_id": 2, "k": 2}}],
                "nsInfo": [{"ns": "%s.%s" % (DB, COLL)}],
            },
        ),
        (
            "inline update",
            lambda ns: {
                "bulkWrite": 1,
                "ops": [
                    {
                        "update": 0,
                        "filter": {"_id": 1},
                        "updateMods": {"$set": {"k": 9}},
                    }
                ],
                "nsInfo": [{"ns": "%s.%s" % (DB, COLL)}],
            },
        ),
        (
            "inline delete",
            lambda ns: {
                "bulkWrite": 1,
                "ops": [{"delete": 0, "filter": {"_id": 1}}],
                "nsInfo": [{"ns": "%s.%s" % (DB, COLL)}],
            },
        ),
        (
            "inline update into a duplicate _id",
            lambda ns: {
                "bulkWrite": 1,
                "ops": [
                    {
                        "update": 0,
                        "filter": {"_id": 1},
                        "updateMods": {"$set": {"_id": 2}},
                    }
                ],
                "nsInfo": [{"ns": "%s.%s" % (DB, COLL)}],
            },
        ),
        (
            "client-level insert (document sequence)",
            lambda ns: ("client", [InsertOne({"_id": 3, "k": 3}, namespace=ns)]),
        ),
        (
            "client-level update (document sequence)",
            lambda ns: (
                "client",
                [UpdateOne({"_id": 1}, {"$set": {"k": 8}}, namespace=ns)],
            ),
        ),
        (
            "client-level delete (document sequence)",
            lambda ns: ("client", [DeleteOne({"_id": 1}, namespace=ns)]),
        ),
        (
            "client-level insert and update (document sequence)",
            lambda ns: (
                "client",
                [
                    InsertOne({"_id": 4, "k": 4}, namespace=ns),
                    UpdateOne({"_id": 2}, {"$set": {"k": 7}}, namespace=ns),
                ],
            ),
        ),
        (
            "client-level insert into two namespaces (document sequence)",
            lambda ns: (
                "client",
                [
                    InsertOne({"_id": 5, "k": 5}, namespace=ns),
                    InsertOne({"_id": 5, "k": 5}, namespace="%s.other" % DB),
                ],
            ),
        ),
    ]


def run_command(client, command):
    """The command's answer."""
    try:
        reply = client.admin.command(command)
        return shape(reply)
    except OperationFailure as exc:
        details = exc.details if isinstance(exc.details, dict) else {}
        return "err %s %s" % (exc.code, details.get("errmsg", str(exc.details)))
    except Exception as exc:  # the driver's own validation
        return "err client %s" % str(exc).splitlines()[0]


def run_client(client, models):
    """The client-level bulk write's answer: its own counts."""
    try:
        result = client.bulk_write(models)
        return (
            "client inserted=%s matched=%s modified=%s deleted=%s upserted=%s"
            % (
                result.inserted_count,
                result.matched_count,
                result.modified_count,
                result.deleted_count,
                result.upserted_count,
            )
        )
    except Exception as exc:
        return "err client %s" % str(exc).splitlines()[0][:200]


def run(client):
    """Every case, on a collection of its own."""
    out = []
    for label, build in cases():
        db = client[DB]
        prepare(db)
        ns = "%s.%s" % (DB, COLL)
        command = build(ns)
        if isinstance(command, tuple) and command[0] == "client":
            answer = run_client(client, command[1])
        else:
            answer = run_command(client, command)
        out.append((label, answer))
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--mongo-port", type=int, default=27099)
    parser.add_argument("--mongo9-port", type=int, default=27100)
    parser.add_argument("--kryptondb-port", type=int, default=27199)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    clients = {
        "mongo8": MongoClient(
            "mongodb://127.0.0.1:%d/" % args.mongo_port, directConnection=True
        ),
        "mongo9": MongoClient(
            "mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo9_port
        ),
        "kryptondb": MongoClient(
            "mongodb://127.0.0.1:%d/" % args.kryptondb_port, directConnection=True
        ),
    }

    results = {}
    lines = []
    for name, client in clients.items():
        version = client.server_info()["version"]
        lines.append("# %s version %s" % (name, version))
        results[name] = run(client)
        for label, value in results[name]:
            lines.append("%s | %s" % (label, value))

    labels = [label for label, _ in results["mongo8"]]
    lines.append("")
    lines.append("# case | mongo8 | mongo9 | kryptondb")
    agree9 = 0
    agree8 = 0
    differ = 0
    for i, label in enumerate(labels):
        m8 = results["mongo8"][i][1]
        m9 = results["mongo9"][i][1]
        kdb = results["kryptondb"][i][1]
        if kdb == m9:
            agree9 += 1
        elif kdb == m8:
            agree8 += 1
        else:
            differ += 1
        lines.append("%s | %s | %s | %s" % (label, m8, m9, kdb))
    lines.append("")
    lines.append(
        "# kryptondb matches 9.0: %d, matches 8.3.9: %d, differs: %d"
        % (agree9, agree8, differ),
    )

    with open(args.out, "w", encoding="utf-8") as handle:
        handle.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
