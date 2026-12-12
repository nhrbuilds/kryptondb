#!/usr/bin/env python3
"""Is the boost comparison ASCII only or a full Unicode case fold?"""
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
counter = 0


def one(value, search):
    global counter
    counter += 1
    name = f"ts_case_{counter}"
    db[name].drop()
    db.command("createIndexes", name,
               indexes=[{"key": {"t": "text"}, "name": "tx"}])
    db[name].insert_many([{"_id": 1, "t": value}])
    out = list(db[name].find({"$text": {"$search": search}},
                              {"score": {"$meta": "textScore"}}))
    return round(out[0]["score"], 12) if out else None


# O-slash has no diacritic to strip, so the term keeps it and only the
# case differs between the raw value and the term.
for value, search in [
    ("\u00d8re", "\u00f8re"),
    ("\u00f8re", "\u00f8re"),
    ("\u00d8RE", "\u00f8re"),
    ("stra\u00dfe", "stra\u00dfe"),
    ("\u0178", "\u00ff"),
    ("\u0130stanbul", "istanbul"),
]:
    print(f"{value!r:16} search {search!r:12} -> {one(value, search)}")
