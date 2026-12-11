#!/usr/bin/env python3
"""Observe how mongod 8.3.9 weights, combines and phrases a text score."""
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
counter = 0


def fresh(weights=None, fields=("t",), extra=None):
    global counter
    counter += 1
    name = f"ts_probe_{counter}"
    db[name].drop()
    idx = {"key": {f: "text" for f in fields}, "name": "tx"}
    if weights:
        idx["weights"] = weights
    if extra:
        idx.update(extra)
    db.command("createIndexes", name, indexes=[idx])
    return name


def scores(name, search, n=1):
    out = list(db[name].find({"$text": {"$search": search}},
                              {"score": {"$meta": "textScore"}}))
    return sorted(round(s["score"], 12) for s in out)


print("=== the weight of a field ===")
for weight in [1, 2, 5, 10]:
    name = fresh(weights={"t": weight})
    db[name].insert_many([{"_id": 1, "t": "alpha"}])
    print(f"weight {weight:3} -> {scores(name, 'alpha')}")

print()
print("=== the weight of a field that is not in the key ===")
name = fresh(weights={"t": 1, "u": 7}, fields=("t",))
db[name].insert_many([{"_id": 1, "t": "alpha", "u": "alpha"}])
print("key t, weights t=1 u=7 ->", scores(name, "alpha"))

print()
print("=== two fields, one term ===")
name = fresh(weights={"t": 5, "u": 2}, fields=("t", "u"))
db[name].insert_many([{"_id": 1, "t": "alpha", "u": "alpha"}])
print("t=5 u=2, both 'alpha' ->", scores(name, "alpha"))

print()
print("=== two fields, one term each ===")
name = fresh(weights={"t": 5, "u": 2}, fields=("t", "u"))
db[name].insert_many([{"_id": 1, "t": "alpha", "u": "beta"}])
print("t=5 u=2, search 'alpha beta' ->", scores(name, "alpha beta"))

print()
print("=== an array valued field ===")
name = fresh()
db[name].insert_many([{"_id": 1, "t": ["alpha", "beta"]}])
print("['alpha','beta'] search 'alpha'   ->", scores(name, "alpha"))
print("['alpha','beta'] search 'alpha beta' ->", scores(name, "alpha beta"))
name = fresh()
db[name].insert_many([{"_id": 1, "t": ["alpha alpha", "beta"]}])
print("['alpha alpha','beta'] search 'alpha' ->", scores(name, "alpha"))

print()
print("=== a phrase ===")
name = fresh()
db[name].insert_many([{"_id": 1, "t": "the quick brown fox"}])
print("'the quick brown fox' search 'quick brown' ->", scores(name, "quick brown"))
print("'the quick brown fox' search 'quick'       ->", scores(name, "quick"))
print("'the quick brown fox' search 'brown'       ->", scores(name, "brown"))
name = fresh()
db[name].insert_many([{"_id": 1, "t": "quick brown"}])
print("'quick brown' search 'quick brown' ->", scores(name, "quick brown"))
print("'quick brown' search 'quick'       ->", scores(name, "quick"))

print()
print("=== a non string field value ===")
name = fresh()
db[name].insert_many([{"_id": 1, "t": 42}, {"_id": 2, "t": True}])
print("numbers and booleans, search 'alpha' ->", scores(name, "alpha"))
