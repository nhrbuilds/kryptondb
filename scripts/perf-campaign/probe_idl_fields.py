#!/usr/bin/env python3
"""Every field mongod refuses, sent to all three servers.

WHAT THIS PROBES. The strictness matrix measured WHICH fields mongod
refuses for each command. This probe sends each of those fields, with the
command in a shape both servers accept, to:

  * mongod 8.3.9 (the compatibility reference),
  * mongod 9.0.8 (the release reference),
  * KryptonDB (the server under test).

and prints one verdict per (command, field):

  verdict=refused   the command was refused with 40415 (IDLUnknownField)
  verdict=accepted  the command was accepted
  verdict=code=N    the command was refused with another code

The field set comes from the same matrix the table is generated from, so the
probe and the code cannot disagree about which fields are in scope.

Usage:
  probe_idl_fields.py [--mongo-port 27099] [--mongo9-port 27100]
                       [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import os
import sys

from bson import Int64
from pymongo import MongoClient

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(REPO, "scripts", "perf-campaign"))

import gen_idl_fields  # noqa: E402

DB = "idl_probe"

# A body that is valid for every command, so that the only thing under test
# is the extra field.
BASE = {
    "aggregate": {"aggregate": "c", "pipeline": [], "cursor": {}},
    "buildInfo": {"buildInfo": 1},
    "collMod": {"collMod": "c"},
    "connectionStatus": {"connectionStatus": 1},
    "count": {"count": "c", "query": {}},
    "create": {"create": "c"},
    "createIndexes": {"createIndexes": "c",
                      "indexes": [{"key": {"a": 1}, "name": "a_1"}]},
    "dbCheck": {"dbCheck": "c"},
    "delete": {"delete": "c", "deletes": [{"q": {}, "limit": 1}]},
    "distinct": {"distinct": "c", "key": "a"},
    "drop": {"drop": "c"},
    "dropIndexes": {"dropIndexes": "c", "index": "a_1"},
    "features": {"features": 1},
    "find": {"find": "c", "filter": {}},
    "findAndModify": {"findAndModify": "c", "query": {},
                      "update": {"$set": {"a": 1}}},
    "getDatabaseVersion": {"getDatabaseVersion": "c"},
    "getMore": {"getMore": Int64(0), "collection": "c"},
    "insert": {"insert": "c", "documents": [{"a": 1}]},
    "killCursors": {"killCursors": "c", "cursors": [Int64(1)]},
    "listCollections": {"listCollections": 1},
    "listDatabases": {"listDatabases": 1},
    "listIndexes": {"listIndexes": "c"},
    "ping": {"ping": 1},
    "update": {"update": "c",
               "updates": [{"q": {}, "u": {"$set": {"a": 1}}}]},
}

# A value of a plausible shape for each field, so that a refusal is about
# the NAME and not about a nonsense value.
VALUES = {
    "filter": {}, "query": {}, "sort": {"a": 1}, "limit": 2, "skip": 1,
    "projection": {"a": 1}, "fields": {"a": 1}, "hint": {"a": 1},
    "comment": "x", "maxTimeMS": 1000, "batchSize": 1, "allowDiskUse": True,
    "allowPartialResults": True, "readConcern": {"level": "local"},
    "readPreference": "primary", "$readPreference": {"mode": "primary"},
    "let": {"x": 1}, "noCursorTimeout": True, "singleBatch": True,
    "returnKey": True, "showRecordId": True, "tailable": True,
    "awaitData": True, "min": {"a": 1}, "max": {"a": 2},
    "collation": {"locale": "en"}, "cursor": {}, "pipeline": [],
    "nameOnly": False, "name": "c", "collection": "c", "cursors": [Int64(1)],
    "index": "a_1", "new": True, "remove": False, "update": {"$set": {"a": 1}},
    "key": "a", "size": 100, "capped": False, "timeseries": {"timeField": "t"},
    "validator": {"$jsonSchema": {"required": ["a"]}},
    "validationLevel": "moderate", "validationAction": "error",
    "viewOn": "c", "clusteredIndex": {"key": {"_id": 1}},
    "expireAfterSeconds": 60, "timeField": "t", "metaField": "m",
    "granularity": "seconds", "bucketSize": 100,
    "indexes": [{"key": {"a": 1}, "name": "a_1"}],
    "commitQuorum": "majority", "maxAwaitTimeMS": 100, "oplogReplay": True,
    "transactionOptions": {"readConcern": {"level": "snapshot"}},
    "afterClusterTime": 1, "shardVersion": [], "zzUnknownField": 1,
    "querySettings": {}, "queryKnobs": {}, "ordered": True,
    "arrayFilters": [{"a.b": {"$gt": 1}}], "upsert": True, "explain": False,
    "bypassDocumentValidation": True, "writeConcern": {"w": 1},
}


def run(port, label, entries):
    client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port,
                         serverSelectionTimeoutMS=5000)
    db = client[DB]
    print("=== SERVER %s" % label)
    refused = 0
    other = 0
    accepted = 0
    for command, _type_name, fields in entries:
        for field in fields:
            body = dict(BASE[command])
            body[field] = VALUES.get(field, 1)
            try:
                db.command(dict(body, **{"$db": DB}))
                verdict = "accepted"
                accepted += 1
            except Exception as exc:
                code = getattr(exc, "code", None)
                if code == 40415:
                    verdict = "refused"
                    refused += 1
                else:
                    verdict = "code=%s" % code
                    other += 1
            print("    %-18s %-24s verdict=%s" % (command, field, verdict))
    print("    TOTAL refused=%d accepted=%d other=%d" % (refused, accepted, other))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--matrix",
                    default=os.path.join(REPO, "scripts/perf-campaign/results/2026-12-06/strictness-matrix.json"))
    args = ap.parse_args()

    entries = gen_idl_fields.build(args.matrix)
    total = sum(len(fields) for _, _, fields in entries)
    print("# every field mongod refuses, sent to all three servers")
    print("# commands=%d fields=%d" % (len(entries), total))
    run(args.mongo_port, "mongod 8.3.9", entries)
    run(args.mongo9_port, "mongod 9.0.8", entries)
    run(args.kryptondb_port, "kryptondb", entries)
    return 0


if __name__ == "__main__":
    sys.exit(main())
