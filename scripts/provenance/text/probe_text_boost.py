#!/usr/bin/env python3
"""The comparison behind the boost of the whole field value."""
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
counter = 0


def one(value, search="alpha"):
    global counter
    counter += 1
    name = f"ts_boost_{counter}"
    db[name].drop()
    db.command("createIndexes", name,
               indexes=[{"key": {"t": "text"}, "name": "tx"}])
    db[name].insert_many([{"_id": 1, "t": value}])
    out = list(db[name].find({"$text": {"$search": search}},
                              {"score": {"$meta": "textScore"}}))
    return round(out[0]["score"], 12) if out else None


print("=== the boost of the whole value ===")
cases = [
    ("alpha", "alpha"),
    ("Alpha", "alpha"),
    ("ALPHA", "alpha"),
    ("alpha ", "alpha"),
    (" alpha", "alpha"),
    ("ALPHA", "ALPHA"),
    ("dogs", "dog"),
    ("Dog", "dog"),
    ("dog", "dog"),
]
for value, search in cases:
    print(f"{value!r:12} search {search!r:8} -> {one(value, search)}")

print()
print("=== non ascii ===")
cases = [
    ("caf\u00e9", "cafe"),      # the term is 'cafe' (the diacritic is stripped)
    ("cafe", "cafe"),
    ("caf\u00e9", "caf\u00e9"),  # the search term is stripped too
    ("\u00c9cole", "cole"),
    ("\u00c9COLE", "cole"),
    ("\u00dcber", "uber"),
    ("stra\u00dfe", "strasse"),
]
for value, search in cases:
    print(f"{value!r:14} search {search!r:12} -> {one(value, search)}")
