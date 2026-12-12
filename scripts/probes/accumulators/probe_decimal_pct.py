#!/usr/bin/env python3
"""The two divergences the differential found.

1. $avg (and $sum) of a single decimal with many digits.
2. $percentile at p = 1.0 over a decimal with a huge exponent.
"""
import struct

from bson import Decimal128
from bson.int64 import Int64
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["dec_pct"]


def bits(value):
    return struct.pack("<d", value).hex()


def group(values, acc):
    coll.drop()
    coll.insert_many([{"_id": i, "x": v} for i, v in enumerate(values)])
    out = list(coll.aggregate([{"$group": {"_id": None, "v": {acc: "$x"}}}]))
    return out[0]["v"] if out else None


def show(label, value):
    if isinstance(value, Decimal128):
        print(f"{label:52} -> Decimal128({value}) bid={value.bid.hex()}")
    elif isinstance(value, float):
        print(f"{label:52} -> {value!r} bits={bits(value)}")
    else:
        print(f"{label:52} -> {value!r}")


D = Decimal128("123456.7890123456")
show("the decimal", D)
show("sum of one D(123456.7890123456)", group([D], "$sum"))
show("avg of one D(123456.7890123456)", group([D], "$avg"))
show("sum of one D(0.5)", group([Decimal128("0.5")], "$sum"))
show("sum of one D(0.1)", group([Decimal128("0.1")], "$sum"))
show("sum of one D(1)", group([Decimal128("1")], "$sum"))
show("sum of two D(0.1)", group([Decimal128("0.1"), Decimal128("0.2")], "$sum"))
show("sum of D(0.1) and double 0.1", group([Decimal128("0.1"), 0.1], "$sum"))
show("sum of D(1) and double 1", group([Decimal128("1"), 1.0], "$sum"))
show("avg of D(0.1) and D(0.2)", group([Decimal128("0.1"), Decimal128("0.2")], "$avg"))

print()
print("=== the percentile at p = 1.0 over a decimal ===")
BIG = Decimal128("1E+4000")
show("the big decimal", BIG)
for p in [0.0, 0.25, 0.5, 0.75, 0.9, 1.0]:
    out = list(
        coll.aggregate(
            [
                {"$group": {"_id": None, "v": {"$percentile": {"input": "$x", "p": [p], "method": "approximate"}}}},
            ]
        )
    )
    value = out[0]["v"][0]
    show(f"p={p} over one big decimal", value)
print()
SMALL = Decimal128("1E-4000")
for p in [0.0, 0.5, 1.0]:
    out = list(
        coll.aggregate(
            [
                {"$group": {"_id": None, "v": {"$percentile": {"input": "$x", "p": [p], "method": "approximate"}}}},
            ]
        )
    )
    value = out[0]["v"][0]
    show(f"p={p} over one small decimal", value)
