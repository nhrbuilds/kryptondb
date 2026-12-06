#!/usr/bin/env python3
"""Measure the DUPLICATE KEY error of the write paths.

mongod names the plan executor in front of the duplicate key error of the
write paths that run through an executor: the update path ("Plan executor
error during update :: caused by :: E11000 ...") and findAndModify ("Plan
executor error during findAndModify :: caused by :: ..."). The insert
path has no such prefix. Three servers are measured side by side:
  * mongod 8.3.9 on --mongo-port (the project's reference server),
  * mongod 9.0.8 on --mongo9-port (the MongoDB 9.0 reference),
  * kryptondb on --kryptondb-port.

Usage:
  probe_dupkey_update.py --mongo-port 27099 --mongo9-port 27100 \\
      --kryptondb-port 27199 --out results/2026-12-06/dupkey-update-raw.txt
"""
from __future__ import annotations

import argparse
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

# The collection's two documents: _id 1 holds the key 1, _id 2 the key 2.
DOCS = [{"_id": 1, "k": 1}, {"_id": 2, "k": 2}]
DB = "dupkey_probe"


def shape(reply):
    """A writeError entry, field by field."""
    errors = reply.get("writeErrors") or []
    if not errors:
        # The bulkWrite command reports its failures as the op entries of
        # the reply's cursor, not as writeErrors.
        cursor = reply.get("cursor") or {}
        batch = cursor.get("firstBatch") or []
        for entry in batch:
            if entry.get("ok") == 0.0:
                return "code=%s errmsg=%s keyPattern=%s keyValue=%s" % (
                    entry.get("code"),
                    entry.get("errmsg"),
                    "yes" if "keyPattern" in entry else "no",
                    "yes" if "keyValue" in entry else "no",
                )
        return "no writeError"
    first = errors[0]
    return "code=%s errmsg=%s keyPattern=%s keyValue=%s" % (
        first.get("code"),
        first.get("errmsg"),
        "yes" if "keyPattern" in first else "no",
        "yes" if "keyValue" in first else "no",
    )


def prepare(db, name):
    """The collection with its unique index, created fresh."""
    try:
        db.drop_collection(name)
    except Exception:
        pass
    db.create_collection(name)
    db.command(
        {
            "createIndexes": name,
            "indexes": [{"key": {"k": 1}, "name": "k_1", "unique": True}],
        }
    )
    db[name].insert_many([dict(d) for d in DOCS])
    return name


def run_command(client, dbname, command, admin=False):
    """One command, as its answer text."""
    db = client[dbname]
    try:
        reply = (client.admin if admin else db).command(command)
        if "writeErrors" in reply:
            return shape(reply)
        if "cursor" in reply:
            docs = reply["cursor"].get("firstBatch", [])
            for doc in docs:
                if doc.get("ok") == 0.0 and "errmsg" in doc:
                    return "err %s" % doc.get("errmsg")
            return "ok"
        return "ok"
    except OperationFailure as exc:
        details = exc.details if isinstance(exc.details, dict) else {}
        if "writeErrors" in details:
            return shape(details)
        return "err %s %s" % (
            exc.code,
            details.get("errmsg", str(exc.details)),
        )


def cases():
    """The cases: the label, the command, and whether it runs on admin."""
    return [
        (
            "insert a duplicate key",
            lambda name: {
                "insert": name,
                "documents": [{"_id": 3, "k": 1}],
            },
            False,
        ),
        (
            "upsert into a duplicate key",
            lambda name: {
                "update": name,
                "updates": [
                    {"q": {"_id": 3}, "u": {"$set": {"k": 1}}, "upsert": True}
                ],
            },
            False,
        ),
        (
            "update a document into a duplicate key",
            lambda name: {
                "update": name,
                "updates": [{"q": {"_id": 1}, "u": {"$set": {"k": 2}}}],
            },
            False,
        ),
        (
            "findAndModify upsert into a duplicate key",
            lambda name: {
                "findAndModify": name,
                "query": {"_id": 3},
                "update": {"$set": {"k": 1}},
                "upsert": True,
            },
            False,
        ),
        (
            "findAndModify a document into a duplicate key",
            lambda name: {
                "findAndModify": name,
                "query": {"_id": 1},
                "update": {"$set": {"k": 2}},
            },
            False,
        ),
        (
            "bulkWrite an update into a duplicate key",
            lambda name: {
                "bulkWrite": 1,
                "ops": [
                    {
                        "update": 0,
                        "filter": {"_id": 1},
                        "updateMods": {"$set": {"k": 2}},
                    }
                ],
                "nsInfo": [{"ns": "%s.%s" % (DB, name)}],
            },
            True,
        ),
        (
            "bulkWrite an insert into a duplicate key",
            lambda name: {
                "bulkWrite": 1,
                "ops": [
                    {
                        "insert": 0,
                        "document": {"_id": 3, "k": 1},
                    }
                ],
                "nsInfo": [{"ns": "%s.%s" % (DB, name)}],
            },
            True,
        ),
    ]


def run(client, dbname):
    """Every case, on a collection of its own."""
    out = []
    for index, (label, command, admin) in enumerate(cases()):
        name = "dup_%d" % index
        prepare(client[dbname], name)
        out.append((label, run_command(client, dbname, command(name), admin)))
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
        results[name] = run(client, DB)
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
