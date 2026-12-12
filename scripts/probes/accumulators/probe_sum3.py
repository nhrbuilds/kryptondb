#!/usr/bin/env python3
"""The boundary between an int64 total and a double total."""
from bson.int64 import Int64
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["sum_probe3"]


def group(vals):
    coll.drop()
    coll.insert_many([{"_id": i, "x": v} for i, v in enumerate(vals)])
    out = list(coll.aggregate([{"$group": {"_id": None, "v": {"$sum": "$x"}}}]))
    return out[0]["v"] if out else None


def show(label, vals):
    value = group(vals)
    print(f"{label:46} -> {value!r}  [{type(value).__name__}]")


M = 2**63 - 1
P = 2**62
show("2^62 + 2^62 (exactly 2^63)", [Int64(P), Int64(P)])
show("2^62 + 2^62 - 1", [Int64(P), Int64(P), Int64(-1)])
show("2^62 + 2^62 - 1 + 1", [Int64(P), Int64(P), Int64(-1), Int64(1)])
show("max + 1", [Int64(M), Int64(1)])
show("max + 1 - 1", [Int64(M), Int64(1), Int64(-1)])
show("max + 2 - 2", [Int64(M), Int64(2), Int64(-2)])
show("max alone", [Int64(M)])
show("max + max (2^64 - 2)", [Int64(M), Int64(M)])
show("-2^63 alone", [Int64(-(2**63))])
show("-2^63 - 1", [Int64(-(2**63)), Int64(-1)])
show("-2^63 + 1", [Int64(-(2**63)), Int64(1)])
show("-2^62 - 2^62 (exactly -2^63)", [Int64(-P), Int64(-P)])
show("-2^62 - 2^62 - 1", [Int64(-P), Int64(-P), Int64(-1)])
show("2^53 + 2^53", [Int64(2**53), Int64(2**53)])
show("2^53 + 2^53 + 1", [Int64(2**53), Int64(2**53), Int64(1)])
show("2^53 + 2^53 - 1", [Int64(2**53), Int64(2**53), Int64(-1)])
show("2^53 + 2^53 + 1 - 1", [Int64(2**53), Int64(2**53), Int64(1), Int64(-1)])
show("many small ints (2^31 x 4)", [2**31 - 1] * 4)
show("2^31 x 4 - 4", [2**31 - 1] * 4 + [-1] * 4)
show("2^40 x 1000", [2**40] * 1000)
show("2^40 x 1000 - 1 x 1000", [2**40] * 1000 + [-1] * 1000)
