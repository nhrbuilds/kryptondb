#!/usr/bin/env python3
"""Compare mongod and kryptondb on _id range predicates: the result order and the plan."""
import json
import os

from pymongo import MongoClient

MONGO = os.environ.get("MONGO_BENCH_URI", "mongodb://127.0.0.1:27117")
KRYPTONDB = os.environ.get("KRYPTONDB_BENCH_URI", "mongodb://127.0.0.1:28117")

DOCS = [
    {"_id": 9}, {"_id": 3}, {"_id": 7}, {"_id": 1}, {"_id": 5},
    {"_id": 2}, {"_id": 8}, {"_id": 4}, {"_id": 6}, {"_id": 0},
    {"_id": "abc"}, {"_id": "abd"},
]

CASES = [
    {"_id": {"$gt": 5}},
    {"_id": {"$gte": 5}},
    {"_id": {"$lt": 5}},
    {"_id": {"$lte": 5}},
    {"_id": {"$gt": 3, "$lt": 8}},
    {"_id": {"$gt": 3, "$lte": 8}},
    {"_id": {"$ne": 5}},
    {"_id": {"$nin": [5]}},
    {"_id": {"$in": [2, 5, 8]}},
    {"_id": {"$in": [8, 2, 5]}},
    {"_id": {"$gt": "a"}},
    {"_id": {"$gt": 5}, "a": 1},
]


def prepare(uri, dbname):
    c = MongoClient(uri, serverSelectionTimeoutMS=3000)
    d = c[dbname]
    d.t.drop()
    d.t.insert_many(DOCS)
    c.close()


def run(uri, dbname):
    c = MongoClient(uri, serverSelectionTimeoutMS=3000)
    d = c[dbname]
    out = []
    for f in CASES:
        try:
            ids = [str(x["_id"]) for x in d.t.find(f)]
            ex = d.command({"explain": {"find": "t", "filter": f}, "verbosity": "queryPlanner"})
            wp = (ex.get("queryPlanner") or {}).get("winningPlan") or {}
            stage = wp.get("stage")
            inner = wp.get("inputStage") or {}
            if stage == "FETCH":
                stage = f"FETCH/{inner.get('stage')}"
            bounds = inner.get("indexBounds") if stage.endswith("IXSCAN") else None
            res = f"{ids} {stage} {json.dumps(bounds, default=str)}"
        except Exception as e:  # noqa: BLE001
            det = getattr(e, "details", None) or {}
            res = f"ERR {getattr(e, 'code', None)} {det.get('errmsg')}"
        out.append(res)
    c.close()
    return out


def main():
    prepare(MONGO, "cmp_idrange")
    prepare(KRYPTONDB, "cmp_idrange")
    m = run(MONGO, "cmp_idrange")
    g = run(KRYPTONDB, "cmp_idrange")
    bad = 0
    for f, a, b in zip(CASES, m, g):
        mark = "  " if a == b else "!!"
        if a != b:
            bad += 1
        print(f"{mark} {json.dumps(f, default=str):34}\n     mongod: {a}\n     kryptondb   : {b}")
    print(f"-- {bad} differences")


if __name__ == "__main__":
    main()
