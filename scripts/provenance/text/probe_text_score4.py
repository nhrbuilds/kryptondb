#!/usr/bin/env python3
"""The remaining edges of mongod's text score: the index options and the
weighted fields that are not part of the index key."""
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
counter = 0


def fresh(idx):
    global counter
    counter += 1
    name = f"ts_edge_{counter}"
    db[name].drop()
    db.command("createIndexes", name, indexes=[idx])
    return name


def score(name, search):
    out = list(db[name].find({"$text": {"$search": search}},
                              {"score": {"$meta": "textScore"}}))
    return sorted(round(s["score"], 12) for s in out)


print("=== a case sensitive index ===")
name = fresh({"key": {"t": "text"}, "name": "tx", "collation": {"locale": "en", "strength": 2}})
db[name].insert_many([{"_id": 1, "t": "Alpha"}])
print("doc 'Alpha', search 'Alpha' ->", score(name, "Alpha"))
print("doc 'Alpha', search 'alpha' ->", score(name, "alpha"))
name = fresh({"key": {"t": "text"}, "name": "tx", "collation": {"locale": "en", "strength": 2}})
db[name].insert_many([{"_id": 1, "t": "alpha"}])
print("doc 'alpha', search 'alpha' ->", score(name, "alpha"))
print("doc 'alpha', search 'Alpha' ->", score(name, "Alpha"))

print()
print("=== a diacritic sensitive index ===")
name = fresh({"key": {"t": "text"}, "name": "tx", "collation": {"locale": "en", "strength": 2, "caseLevel": True}})
db[name].insert_many([{"_id": 1, "t": "cafe\u0301"}])
print("doc 'cafe+acute', search 'cafe\u0301' ->", score(name, "cafe\u0301"))
name = fresh({"key": {"t": "text"}, "name": "tx", "collation": {"locale": "en", "strength": 2, "caseLevel": True}})
db[name].insert_many([{"_id": 1, "t": "cafe"}])
print("doc 'cafe', search 'cafe' ->", score(name, "cafe"))

print()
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
print("=== a field of the key without a weight ===")
name = fresh({"key": {"t": "text", "u": "text"}, "name": "tx"})
db[name].insert_many([{"_id": 1, "t": "alpha", "u": "alpha"}])
print("key {t,u}, no weights, search 'alpha' ->", score(name, "alpha"))
