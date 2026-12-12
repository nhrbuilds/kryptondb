#!/usr/bin/env python3
"""The remaining edges of mongod's text score: the index options and the
weighted fields that are not part of the index key."""
import argparse

from pymongo import MongoClient
from pymongo.errors import OperationFailure

ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, default=27017)
args = ap.parse_args()

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.port)
db = client[DB]
counter = 0


def fresh(idx):
    """A collection with `idx` as its only index, or None if it is refused."""
    global counter
    counter += 1
    name = f"ts_edge_{counter}"
    db[name].drop()
    try:
        db.command("createIndexes", name, indexes=[idx])
    except OperationFailure as exc:
        db[name].drop()
        print("  the server refuses the index: code %d, %s"
              % (exc.code or 0, exc.details.get("errmsg") if exc.details else exc))
        return None
    return name


def insert(name, docs):
    if name is not None:
        db[name].insert_many(docs)


def score(name, search):
    if name is None:
        return "not measured"
    out = list(db[name].find({"$text": {"$search": search}},
                              {"score": {"$meta": "textScore"}}))
    return sorted(round(s["score"], 12) for s in out)


print("=== a case sensitive index ===")
name = fresh({"key": {"t": "text"}, "name": "tx", "collation": {"locale": "en", "strength": 2}})
insert(name, [{"_id": 1, "t": "Alpha"}])
print("doc 'Alpha', search 'Alpha' ->", score(name, "Alpha"))
print("doc 'Alpha', search 'alpha' ->", score(name, "alpha"))
name = fresh({"key": {"t": "text"}, "name": "tx", "collation": {"locale": "en", "strength": 2}})
insert(name, [{"_id": 1, "t": "alpha"}])
print("doc 'alpha', search 'alpha' ->", score(name, "alpha"))
print("doc 'alpha', search 'Alpha' ->", score(name, "Alpha"))

print()
print("=== a diacritic sensitive index ===")
name = fresh({"key": {"t": "text"}, "name": "tx", "collation": {"locale": "en", "strength": 2, "caseLevel": True}})
insert(name, [{"_id": 1, "t": "cafe\u0301"}])
print("doc 'cafe+acute', search 'cafe\u0301' ->", score(name, "cafe\u0301"))
name = fresh({"key": {"t": "text"}, "name": "tx", "collation": {"locale": "en", "strength": 2, "caseLevel": True}})
insert(name, [{"_id": 1, "t": "cafe"}])
print("doc 'cafe', search 'cafe' ->", score(name, "cafe"))

print()
print("=== a weighted field that is not in the key ===")
name = fresh({"key": {"t": "text"}, "name": "tx", "weights": {"u": 5}})
insert(name, [{"_id": 1, "t": "beta", "u": "alpha"}])
print("key t, weights u=5, doc {t:'beta',u:'alpha'}")
print("  search 'alpha' ->", score(name, "alpha"))
print("  search 'beta'  ->", score(name, "beta"))
name = fresh({"key": {"t": "text"}, "name": "tx", "weights": {"u": 5}})
insert(name, [{"_id": 1, "t": "alpha", "u": "alpha"}])
print("key t, weights u=5, doc {t:'alpha',u:'alpha'}")
print("  search 'alpha' ->", score(name, "alpha"))

print()
print("=== a field of the key without a weight ===")
name = fresh({"key": {"t": "text", "u": "text"}, "name": "tx"})
insert(name, [{"_id": 1, "t": "alpha", "u": "alpha"}])
print("key {t,u}, no weights, search 'alpha' ->", score(name, "alpha"))
