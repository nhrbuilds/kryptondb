#!/usr/bin/env python3
"""Probe the introspection stages on mongod and on KryptonDB.

The introspection stages ($currentOp, $planCacheStats, $listCatalog,
$listClusterCatalog) are the admin-scope stages mongod answers with its own
operational state. This probe measures what each server refuses and what
each one answers, so the refusals can be implemented exactly and the
answers can be named as open rows.

Usage:
  probe_introspection_stages.py [--mongo-port 27099] [--mongo9-port 27100]
                                 [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse

from pymongo import MongoClient

# (title, command body, the database it runs against)
CASES = [
    ("$currentOp with an unknown option",
     {"aggregate": 1, "pipeline": [{"$currentOp": {"bogusOption": True}}]}, "admin"),
    ("$currentOp with the fields mongod knows",
     {"aggregate": 1, "pipeline": [{"$currentOp": {"allUsers": True}}]}, "admin"),
    ("$currentOp on a collection",
     {"aggregate": "c", "pipeline": [{"$currentOp": {}}]}, "admin"),
    ("$currentOp outside the admin database",
     {"aggregate": 1, "pipeline": [{"$currentOp": {}}]}, "other"),
    ("$planCacheStats at admin scope",
     {"aggregate": 1, "pipeline": [{"$planCacheStats": {}}]}, "admin"),
    ("$planCacheStats with an unknown field",
     {"aggregate": 1, "pipeline": [{"$planCacheStats": {"bogus": True}}]}, "admin"),
    ("$planCacheStats with allHosts",
     {"aggregate": 1, "pipeline": [{"$planCacheStats": {"allHosts": True}}]}, "admin"),
    ("$planCacheStats on a collection that does not exist",
     {"aggregate": "nosuchcoll", "pipeline": [{"$planCacheStats": {}}]}, "admin"),
    ("$listCatalog with a specification",
     {"aggregate": 1, "pipeline": [{"$listCatalog": {"bogus": True}}]}, "admin"),
    ("$listCatalog at admin scope",
     {"aggregate": 1, "pipeline": [{"$listCatalog": {}}]}, "admin"),
    ("$listClusterCatalog with a field",
     {"aggregate": 1, "pipeline": [{"$listClusterCatalog": {"bogus": True}}]}, "admin"),
    ("$listClusterCatalog on a collection",
     {"aggregate": "c", "pipeline": [{"$listClusterCatalog": {}}]}, "admin"),
    ("$listClusterCatalog at admin scope",
     {"aggregate": 1, "pipeline": [{"$listClusterCatalog": {}}]}, "admin"),
]


def run_case(client, dbname, body):
    try:
        reply = client[dbname].command(dict(body, cursor={}), maxTimeMS=5000)
    except Exception as exc:
        details = getattr(exc, "details", None) or {}
        return (
            int(getattr(exc, "code", 0) or 0),
            str(details.get("codeName", "")),
            str(details.get("errmsg", exc)),
        )
    docs = reply.get("cursor", {}).get("firstBatch", [])
    return (0, "", "ok docs=%d" % len(docs))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    args = ap.parse_args()

    servers = [("mongo8", args.mongo_port), ("mongo9", args.mongo9_port), ("kdb", args.kryptondb_port)]
    answers = {}
    for label, port in servers:
        client = MongoClient(
            "mongodb://127.0.0.1:%d" % port,
            directConnection=True,
            serverSelectionTimeoutMS=8000,
        )
        for title, body, dbname in CASES:
            answers[(label, title)] = run_case(client, dbname, body)
        client.close()

    agree = 0
    differ = 0
    for title, _body, _dbname in CASES:
        print("=== CASE %s" % title)
        shapes = {}
        for label, _port in servers:
            code, name, msg = answers[(label, title)]
            print("    %-7s: code=%s codeName=%s errmsg=%s" % (label, code, name, msg))
            shapes[label] = (code, name, msg)
        mongo = {shapes["mongo8"], shapes["mongo9"]}
        if len(mongo) == 1 and shapes["kdb"] == shapes["mongo8"]:
            agree += 1
            print("    verdict: agree")
        else:
            differ += 1
            print("    verdict: differs")
    print("=== SUMMARY")
    print("    cases: %d" % len(CASES))
    print("    agree: %d" % agree)
    print("    differ: %d" % differ)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())