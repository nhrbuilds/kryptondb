#!/usr/bin/env python3
"""Observe how mongod 8.3.9 scores a text index.

Every number printed here is a score mongod reported through
$meta: "textScore". Nothing is taken from mongod's sources.
"""
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]


def setup(name, weights=None, fields=("t",)):
    db[name].drop()
    idx = {"key": {f: "text" for f in fields}, "name": "tx"}
    if weights:
        idx["weights"] = weights
    db.command("createIndexes", name, indexes=[idx])


def score_of(name, docs, search, projection_extra=None):
    coll = db[name]
    if docs:
        coll.insert_many(docs)
    proj = {"score": {"$meta": "textScore"}}
    if projection_extra:
        proj.update(projection_extra)
    out = list(coll.find({"$text": {"$search": search}}, proj))
    if not out:
        return None
    return out[0]["score"]


print("=== one field, one term: the base score ===")
setup("ts1")
for value in ["alpha", "alpha alpha", "alpha alpha alpha", "alpha alpha alpha alpha"]:
    print(f"{value!r:30} -> {score_of('ts1', [{'t': value}], 'alpha')}")

print()
print("=== the coefficient: the number of tokens of the value ===")
for value in ["alpha beta", "alpha beta gamma", "alpha beta gamma delta",
              "alpha beta gamma delta epsilon"]:
    print(f"{value!r:40} -> {score_of('ts1', [{'t': value}], 'alpha')}")

print()
print("=== the coefficient: the count of the term ===")
for value in ["alpha alpha beta", "alpha alpha alpha beta",
              "alpha alpha alpha alpha beta"]:
    print(f"{value!r:40} -> {score_of('ts1', [{'t': value}], 'alpha')}")

print()
print("=== the boost of the whole value ===")
for value in ["alpha", "Alpha", "ALPHA", "alph", "alpha ", "alpha beta",
              "dogs", "jumping", "cafe", "cafe\u0301"]:
    print(f"{value!r:20} -> {score_of('ts1', [{'t': value}], 'alpha')}")
for value in ["dogs", "dog"]:
    print(f"search dog, value {value!r:20} -> {score_of('ts1', [{'t': value}], 'dog')}")

print()
print("=== stop words and the token count ===")
for value in ["the quick brown fox", "the quick brown fox jumps over the lazy dog"]:
    print(f"{value!r:45} -> {score_of('ts1', [{'t': value}], 'fox')}")

print()
print("=== does the score depend on the collection? ===")
setup("ts2")
print("alone                          ->", score_of("ts2", [{"t": "alpha"}], "alpha"))
db["ts2"].insert_many([{"t": "beta"}, {"t": "gamma"}, {"t": "delta"}])
print("after 3 more docs              ->",
      score_of("ts2", [], "alpha"))
db["ts2"].insert_many([{"t": "alpha"} for _ in range(50)])
print("after 50 more copies of alpha  ->",
      score_of("ts2", [], "alpha"))

print()
print("=== does the score depend on the query? ===")
setup("ts3")
db["ts3"].insert_many([{"t": "alpha"}])
for q in ["alpha", "alpha alpha", "alpha alpha alpha", "alpha beta", "alph"]:
    print(f"search {q!r:20} -> {score_of('ts3', [], q)}")

print()
print("=== several terms in one value ===")
setup("ts4")
db["ts4"].insert_many([{"t": "alpha beta"}])
for q in ["alpha", "beta", "alpha beta", "beta alpha"]:
    print(f"search {q!r:20} -> {score_of('ts4', [], q)}")
