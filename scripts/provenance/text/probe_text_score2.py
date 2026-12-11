#!/usr/bin/env python3
"""Observe how mongod 8.3.9 scores a text index.

Every number printed here is a score mongod reported through
$meta: "textScore". Nothing is taken from mongod's sources.

Each case gets its own collection: a text query returns the matches in the
order of the text index, not in insertion order, so the cases of one
collection would otherwise contaminate each other.
"""
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
counter = 0


def fresh(weights=None, fields=("t",)):
    """A new collection with a text index over fields."""
    global counter
    counter += 1
    name = f"ts_probe_{counter}"
    db[name].drop()
    idx = {"key": {f: "text" for f in fields}, "name": "tx"}
    if weights:
        idx["weights"] = weights
    db.command("createIndexes", name, indexes=[idx])
    return name


def score_of(name, docs, search):
    coll = db[name]
    if docs:
        coll.insert_many(docs)
    out = list(coll.find({"$text": {"$search": search}},
                          {"score": {"$meta": "textScore"}}))
    if not out:
        return None
    return out[0]["score"]


def one(value, search="alpha", **kw):
    """The score of a single document with one field value."""
    name = fresh(**kw)
    return score_of(name, [{"t": value}], search)


print("=== one field, one term: the base score ===")
for value in ["alpha", "alpha alpha", "alpha alpha alpha", "alpha alpha alpha alpha"]:
    print(f"{value!r:30} -> {one(value)}")

print()
print("=== the coefficient: the number of tokens of the value ===")
for value in ["alpha beta", "alpha beta gamma", "alpha beta gamma delta",
              "alpha beta gamma delta epsilon"]:
    print(f"{value!r:40} -> {one(value)}")

print()
print("=== the coefficient: the count of the term ===")
for value in ["alpha alpha beta", "alpha alpha alpha beta",
              "alpha alpha alpha alpha beta"]:
    print(f"{value!r:40} -> {one(value)}")

print()
print("=== the boost of the whole value ===")
for value in ["alpha", "Alpha", "ALPHA", "alph", "alpha ", "alpha beta",
              "dogs", "jumping", "cafe", "cafe\u0301", "alpha alpha"]:
    print(f"{value!r:20} search alpha -> {one(value)}")
for value in ["dogs", "dog", "Dog", "dogg"]:
    print(f"{value!r:20} search dog   -> {one(value, 'dog')}")

print()
print("=== stop words and the token count ===")
for value in ["the quick brown fox", "the quick brown fox jumps over the lazy dog",
              "quick brown fox"]:
    print(f"{value!r:45} -> {one(value, 'fox')}")

print()
print("=== several terms in one value ===")
name = fresh()
db[name].insert_many([{"_id": 1, "t": "alpha beta"}])
for q in ["alpha", "beta", "alpha beta", "beta alpha"]:
    s = list(db[name].find({"$text": {"$search": q}}, {"score": {"$meta": "textScore"}}))
    print(f"search {q!r:20} -> {s[0]['score'] if s else None}")
