#!/usr/bin/env python3
"""mongod's _id_ range plan: the field set of the IXSCAN, and type bracketing."""
import json
import os

from pymongo import MongoClient

c = MongoClient(os.environ.get("MONGO_BENCH_URI", "mongodb://127.0.0.1:27117"), serverSelectionTimeoutMS=3000)
d = c["gap_idrange2"]
d.t.drop()
# mixed-type _ids: numbers, strings, an ObjectId
d.t.insert_many([
    {"_id": 5}, {"_id": 7}, {"_id": "abc"}, {"_id": "abd"}, {"_id": 3},
])

print("=== type bracketing ===")
for f in [{"_id": {"$gt": 5}}, {"_id": {"$lt": 5}}, {"_id": {"$ne": 5}}, {"_id": {"$gt": "a"}}]:
    ids = [x["_id"] for x in d.t.find(f)]
    print("   ", json.dumps(f, default=str), "->", sorted(map(str, ids)))

print("=== the _id_ IXSCAN field set ===")
ex = d.command({"explain": {"find": "t", "filter": {"_id": {"$gt": 5}}}, "verbosity": "queryPlanner"})
print(json.dumps(ex["queryPlanner"]["winningPlan"], indent=1, sort_keys=True, default=str))

print("=== a plain user index IXSCAN field set ===")
d.u.drop()
d.u.insert_many([{"a": 1, "x": "v"}, {"a": 2, "x": "w"}, {"a": 3, "x": "u"}])
d.u.create_index({"a": 1}, name="a_1")
ex = d.command({"explain": {"find": "u", "filter": {"a": {"$gt": 1}}}, "verbosity": "queryPlanner"})
print(json.dumps(ex["queryPlanner"]["winningPlan"], indent=1, sort_keys=True, default=str))

print("=== a multikey user index IXSCAN field set ===")
d.m.drop()
d.m.insert_many([{"a": [1, 2]}, {"a": [3]}, {"a": [4, 5]}])
d.m.create_index({"a": 1}, name="a_1")
ex = d.command({"explain": {"find": "m", "filter": {"a": 3}}, "verbosity": "queryPlanner"})
print(json.dumps(ex["queryPlanner"]["winningPlan"], indent=1, sort_keys=True, default=str))
c.close()
