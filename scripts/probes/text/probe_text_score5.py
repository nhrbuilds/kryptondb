#!/usr/bin/env python3
"""A weighted field that is not part of the text index key."""
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
counter = 0


def fresh(idx):
    global counter
    counter += 1
    name = f"ts_w_{counter}"
    db[name].drop()
    db.command("createIndexes", name, indexes=[idx])
    return name


def score(name, search):
    out = list(db[name].find({"$text": {"$search": search}},
                              {"score": {"$meta": "textScore"}}))
    return sorted(round(s["score"], 12) for s in out)


print("=== a weighted field that is not in the key ===")
name = fresh({"key": {"t": "text"}, "name": "tx", "weights": {"u": 5}})
db[name].insert_many([{"_id": 1, "t": "beta", "u": "alpha"}])
print("key t, weights u=5, doc {t:'beta',u:'alpha'}")
print("  search 'alpha' ->", score(name, "alpha"))
print("  search 'beta'  ->", score(name, "beta"))

name = fresh({"key": {"t": "text"}, "name": "tx", "weights": {"u": 5}})
db[name].insert_many([{"_id": 1, "t": "alpha", "u": "alpha"}])
print("key t, weights u=5, doc {t:'alpha',u:'alpha'}")
print("  search 'alpha' ->", score(name, "alpha"))

print()
print("=== the index itself ===")
for spec in db["ts_w_2"].list_indexes():
    print(" ", spec)

print()
print("=== a key field without a weight ===")
name = fresh({"key": {"t": "text", "u": "text"}, "name": "tx"})
db[name].insert_many([{"_id": 1, "t": "alpha", "u": "alpha"}])
print("key {t,u}, no weights, search 'alpha' ->", score(name, "alpha"))
