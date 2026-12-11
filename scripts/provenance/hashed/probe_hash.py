#!/usr/bin/env python3
"""Observe mongod 8.3.9's hashed index key.

$toHashedIndexKey answers the key a hashed index gives a value, so the
key of every value can be read straight off the server.
"""
import struct

from bson import Binary, Code, Decimal128, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.int64 import Int64
from bson.son import SON
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["hash_probe"]


def key(value):
    """mongod's hashed index key for one value."""
    coll.drop()
    coll.insert_one({"_id": 1, "x": value})
    out = list(coll.aggregate([{"$project": {"k": {"$toHashedIndexKey": "$x"}}}]))
    if not out:
        return None
    return out[0]["k"]


def show(label, value):
    k = key(value)
    print(f"{label:46} -> {k!r}  [0x{int(k) & 0xFFFFFFFFFFFFFFFF:016x}]")


print("=== the numbers ===")
show("int32 5", 5)
show("int64 5", Int64(5))
show("double 5.0", 5.0)
show("decimal 5", Decimal128("5"))
show("int32 0", 0)
show("double nan", float("nan"))
show("int32 3", 3)
show("double 3.7", 3.7)
show("double 3.99", 3.99)
show("double -3.7", -3.7)
show("int64 max", Int64(2**63 - 1))
show("double 1e300", 1e300)
show("double inf", float("inf"))
show("int64 min", Int64(-(2**63)))
show("double 2^63", 9223372036854775808.0)
show("double -2^63", -9223372036854775808.0)
show("decimal 5.5", Decimal128("5.5"))
show("decimal 6.5", Decimal128("6.5"))
show("decimal 5.4", Decimal128("5.4"))
show("decimal 1e30", Decimal128("1e30"))
show("decimal -1e30", Decimal128("-1e30"))
show("double 1e-300", 1e-300)
show("double -0.0", -0.0)
show("double 0.0", 0.0)

print()
print("=== the strings ===")
show("string hello", "hello")
show("string empty", "")
show("string unicode", "ünïcode")
show("string with a NUL", "a\x00b")

print()
print("=== the rest ===")
show("null", None)
show("minkey", MinKey())
show("maxkey", MaxKey())
show("bool true", True)
show("bool false", False)
show("date", 1700000000000)
show("objectid", ObjectId("651234567890abcdef123456"))
show("binary generic 000000", Binary(bytes([0, 0, 0])))
show("binary subtype 2", Binary(bytes([1, 2, 3]), 2))
show("timestamp", Timestamp(2, 1))
show("code", Code("return 1"))
show("regex", Regex("abc", "i"))
show("doc {x:1}", SON([("x", 1)]))
show("doc {b:{c:1}}", SON([("b", SON([("c", 1)]))]))
show("doc {b:[1]}", SON([("b", [1])]))
show("array [1]", [1])
show("array [1,2]", [1, 2])
show("array of docs", [SON([("a", 1)]), SON([("a", 2)])])
show("array of arrays", [[1], [2]])
show("empty doc", {})
show("empty array", [])
