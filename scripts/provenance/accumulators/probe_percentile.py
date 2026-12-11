#!/usr/bin/env python3
"""Observe how mongod 8.3.9 computes $percentile and $median.

The rank rule, the result type and the validation refusals.
"""
import json

from bson import Decimal128
from bson.int64 import Int64
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["pct_probe"]


def pct(values, ps, op="$percentile"):
    coll.drop()
    if values:
        coll.insert_many([{"_id": i, "x": v} for i, v in enumerate(values)])
    if op == "$median":
        spec = {"input": "$x", "method": "approximate"}
    else:
        spec = {"input": "$x", "p": ps, "method": "approximate"}
    out = list(coll.aggregate([{"$group": {"_id": None, "v": {op: spec}}}]))
    return out[0]["v"] if out else None


def show(label, value):
    print(f"{label:44} -> {value!r}")


print("=== the rank rule: n values, one p ===")
n_values = [10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0]
for p in [0.0, 0.1, 0.25, 0.3, 0.5, 0.75, 0.9, 1.0]:
    show(f"n=9 p={p}", pct(n_values, [p]))
for p in [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0]:
    show(f"n=2 p={p}", pct([1.0, 2.0], [p]))
for p in [0.0, 0.5, 1.0]:
    show(f"n=1 p={p}", pct([7.0], [p]))
    show(f"n=3 p={p}", pct([1.0, 2.0, 3.0], [p]))
for p in [0.0, 0.2, 0.25, 0.4, 0.5, 0.6, 0.75, 0.8, 1.0]:
    show(f"n=4 p={p}", pct([1.0, 2.0, 3.0, 4.0], [p]))
for p in [0.0, 0.3, 0.34, 0.5, 0.7, 1.0]:
    show(f"n=5 p={p}", pct([1.0, 2.0, 3.0, 4.0, 5.0], [p]))
for p in [0.0, 0.1, 0.5, 0.9, 1.0]:
    show(f"n=10 p={p}", pct(list(range(10)), [p]))
for p in [0.0, 0.5, 1.0]:
    show(f"n=11 p={p}", pct(list(range(11)), [p]))
for p in [0.0, 0.5, 1.0]:
    show(f"n=20 p={p}", pct(list(range(20)), [p]))
for p in [0.0, 0.5, 1.0]:
    show(f"n=100 p={p}", pct(list(range(100)), [p]))

print()
print("=== several p values at once ===")
show("n=9 p=[0.25,0.5]", pct(n_values, [0.25, 0.5]))
show("n=9 p=[0.5,0.25]", pct(n_values, [0.5, 0.25]))
show("n=9 p=[0.5,0.5]", pct(n_values, [0.5, 0.5]))

print()
print("=== the result type ===")
show("int input", pct([1, 2, 3, 4, 5, 6, 7], [0.5]))
show("int64 input", pct([Int64(1), Int64(2), Int64(3)], [0.5]))
show("decimal input", pct([Decimal128("1.5"), Decimal128("2.5")], [0.5]))
show("mixed int and double", pct([1, 2.5, 3], [0.5]))
show("median of ints", pct([1, 2, 3, 4, 5, 6, 7], None, "$median"))

print()
print("=== the inputs that are not numbers ===")
show("only nulls", pct([None, None], [0.5]))
show("nulls and numbers", pct([None, 1.0, None, 2.0], [0.5]))
show("strings and numbers", pct(["x", 1.0, "y", 2.0], [0.5]))
show("a bool", pct([True, 1.0], [0.5]))

print()
print("=== the median ===")
show("median of 9", pct(n_values, None, "$median"))
show("median of 2", pct([1.0, 2.0], None, "$median"))
show("median of 4", pct([1.0, 2.0, 3.0, 4.0], None, "$median"))
show("median of nothing", pct([], None, "$median"))
show("median of nulls", pct([None], None, "$median"))
