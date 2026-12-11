#!/usr/bin/env python3
"""Observe how mongod 8.3.9 computes $sum (and $avg).

The cases mirror the ones the acceptance test pins, plus the edges the
implementation has to decide: the type ladder, the compensated summation,
the decimal join and the non-numeric input.
"""
from bson import Decimal128
from bson.int64 import Int64
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["sum_probe"]


def group(vals, acc="$sum"):
    coll.drop()
    if vals:
        coll.insert_many([{"_id": i, "x": v} for i, v in enumerate(vals)])
    pipeline = [{"$group": {"_id": None, "v": {acc: "$x"}}}]
    out = list(coll.aggregate(pipeline))
    if not out:
        return None
    return out[0]["v"]


def show(label, value):
    if isinstance(value, Decimal128):
        rendered = "Decimal128(" + str(value) + ")"
    elif isinstance(value, Int64):
        rendered = "Int64(" + str(value) + ")"
    elif isinstance(value, float):
        rendered = repr(value)
    else:
        rendered = repr(value)
    print(f"{label:48} -> {rendered}  [{type(value).__name__}]")


print("=== the type ladder ===")
show("empty group", group([]))
show("null, null", group([None, None]))
show("int32 1", group([1]))
show("int32 2147483647 + 1", group([2147483647, 1]))
show("int32 2147483647 + 1 - 1", group([2147483647, 1, -1]))
show("int64 max + 1", group([Int64(2**63 - 1), Int64(1)]))
show("int64 max + 1 - 1", group([Int64(2**63 - 1), Int64(1), Int64(-1)]))
show("int64 max", group([Int64(2**63 - 1)]))
show("int64 min", group([Int64(-(2**63))]))
show("int64 min - 1", group([Int64(-(2**63)), Int64(-1)]))
show("double 1.5", group([1.5]))
show("int then double", group([1, 2.5]))
show("decimal only", group([Decimal128("0.5")]))
show("decimal + int", group([Decimal128("0.5"), 1]))

print()
print("=== the compensated summation ===")
show("ten times 0.1", group([0.1] * 10))
show("1e16 + 1 + 1 - 1e16", group([1e16, 1.0, 1.0, -1e16]))
show("1e100 + 1 - 1e100", group([1e100, 1.0, -1e100]))
show("1e100 + 1 - 1e100 + 1", group([1e100, 1.0, -1e100, 1.0]))
show("1e-300 x 3", group([1e-300, 1e-300, 1e-300]))
show("0.1 x 3 then -0.3", group([0.1, 0.1, 0.1, -0.3]))

print()
print("=== the decimal join ===")
show("1 + 0.5 + 2 + D(0.5)", group([1, 0.5, Int64(2), Decimal128("0.5")]))
show("D(0.1) + D(0.2)", group([Decimal128("0.1"), Decimal128("0.2")]))
show("D(0.1) + 0.1 (double)", group([Decimal128("0.1"), 0.1]))
show("D(1e30) + 1e30", group([Decimal128("1e30"), 1e30]))
show("D(1e30) + 1e30 + 1", group([Decimal128("1e30"), 1e30, 1]))

print()
print("=== the odd inputs ===")
show("nan", group([float("nan")]))
show("nan and 1", group([float("nan"), 1]))
show("infinity", group([float("inf")]))
show("-infinity and infinity", group([float("-inf"), float("inf")]))
show("infinity and 1", group([float("inf"), 1]))
show("a string", group(["x"]))
show("a string and 1", group(["x", 1]))
show("a bool", group([True]))
show("a null and 1", group([None, 1]))
show("a decimal nan", group([Decimal128("NaN")]))
show("a decimal infinity", group([Decimal128("Infinity")]))
show("four times int32 max", group([2**31 - 1] * 4))

print()
print("=== $avg ===")
show("avg of 1,2,3", group([1, 2, 3], "$avg"))
show("avg of 1,2.5", group([1, 2.5], "$avg"))
show("avg of D(0.5), D(1.5)", group([Decimal128("0.5"), Decimal128("1.5")], "$avg"))
show("avg of D(1), 2", group([Decimal128("1"), 2], "$avg"))
show("avg of 1, 3 (odd count)", group([1, 3], "$avg"))
show("avg of 1, 2, 4", group([1, 2, 4], "$avg"))
show("avg of nothing", group([], "$avg"))
show("avg of ten 0.1", group([0.1] * 10, "$avg"))
