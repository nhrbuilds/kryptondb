#!/usr/bin/env python3
"""The edges of the decimal lane: overflow, and the $avg divisor.
"""
from bson import Decimal128
from bson.int64 import Int64
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["sum_probe2"]


def group(vals, acc="$sum"):
    coll.drop()
    if vals:
        coll.insert_many([{"_id": i, "x": v} for i, v in enumerate(vals)])
    out = list(coll.aggregate([{"$group": {"_id": None, "v": {acc: "$x"}}}]))
    return out[0]["v"] if out else None


def show(label, value):
    print(f"{label:44} -> {value!r}  [{type(value).__name__}]")


show("D(1e6144) + D(1e6144)", group([Decimal128("1e6144"), Decimal128("1e6144")]))
show("D(1e6144) + 1", group([Decimal128("1e6144"), 1]))
show("D(1e6144) alone", group([Decimal128("1e6144")]))
show("D(-1e6144) + D(-1e6144)", group([Decimal128("-1e6144"), Decimal128("-1e6144")]))
show("D(1e-6176) + D(1e-6176)", group([Decimal128("1e-6176"), Decimal128("1e-6176")]))
show("D(0.1) + D(0.2) + D(0.3)", group([Decimal128("0.1"), Decimal128("0.2"), Decimal128("0.3")]))
show("D(1e-30) x3", group([Decimal128("1e-30")] * 3))
show("avg of D(1e6144), D(1e6144)", group([Decimal128("1e6144"), Decimal128("1e6144")], "$avg"))
show("avg of D(0.1), 0.2", group([Decimal128("0.1"), 0.2], "$avg"))
show("avg of D(0.1), D(0.2)", group([Decimal128("0.1"), Decimal128("0.2")], "$avg"))
show("avg of 1, 2 (2 values)", group([1, 2], "$avg"))
show("avg of 1,2,3,4,5", group([1, 2, 3, 4, 5], "$avg"))
show("avg of int64 max, 1", group([Int64(2**63 - 1), Int64(1)], "$avg"))

# The exact doubles the decimal lane sees.
show("D(0.1) + 0.1", group([Decimal128("0.1"), 0.1]))
show("D(0.1) + 0.2", group([Decimal128("0.1"), 0.2]))
show("D(0.1) + 0.3", group([Decimal128("0.1"), 0.3]))
show("D(1) + 0.1", group([Decimal128("1"), 0.1]))
