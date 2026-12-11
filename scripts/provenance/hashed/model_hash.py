#!/usr/bin/env python3
"""A model of the hashed index key, checked against mongod 8.3.9.

The model is written from what mongod answers, one value at a time: the
key is the first eight bytes of an MD5 digest, read little-endian, over
the seed and the value's canonical form.
"""
import datetime
import hashlib
import re
import struct

from bson import Binary, Code, Decimal128, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.int64 import Int64
from bson.son import SON
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["hash_model"]


def mongod_key(value):
    coll.drop()
    coll.insert_one({"_id": 1, "x": value})
    out = list(coll.aggregate([{"$project": {"k": {"$toHashedIndexKey": "$x"}}}]))
    return out[0]["k"]


# The canonical type of a value, as the model understands it.
CANONICAL = {
    "minKey": -1,
    "maxKey": 127,
    "undefined": 0,
    "null": 5,
    "number": 10,
    "string": 15,
    "object": 20,
    "array": 25,
    "binData": 30,
    "objectId": 35,
    "bool": 40,
    "date": 45,
    "timestamp": 47,
    "regex": 50,
    "dbPointer": 55,
    "javascript": 60,
    "javascriptWithScope": 65,
}

SEED = struct.pack("<i", 0)


def kind_of(value):
    if isinstance(value, MinKey):
        return "minKey"
    if isinstance(value, MaxKey):
        return "maxKey"
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, int):
        return "number"
    if isinstance(value, float):
        return "number"
    if isinstance(value, Decimal128):
        return "number"
    if isinstance(value, Code):
        return "javascript"
    if isinstance(value, str):
        return "string"
    if isinstance(value, dict):
        return "object"
    if isinstance(value, list):
        return "array"
    if isinstance(value, Binary):
        return "binData"
    if isinstance(value, ObjectId):
        return "objectId"
    if isinstance(value, datetime.datetime):
        return "date"
    if isinstance(value, Timestamp):
        return "timestamp"
    if isinstance(value, Regex):
        return "regex"
    if isinstance(value, Code):
        return "javascript"
    if value is None:
        return "null"
    raise TypeError(f"unknown kind {type(value)}")


def squash(value):
    """Every number becomes one 64-bit integer."""
    if isinstance(value, bool):
        return 0
    if isinstance(value, int):
        return value
    if isinstance(value, float):
        return squash_double(value)
    if isinstance(value, Decimal128):
        return squash_decimal(value)
    return 0


def squash_double(d):
    if d != d:
        return 0
    if d == 9223372036854775808.0:
        return -(2**63)
    if d >= 9223372036854775808.0:
        return 2**63 - 1
    if d < -(2**63):
        return -(2**63)
    return int(d)


def squash_decimal(d):
    """The decimal rounded to the nearest integer, ties to even."""
    value = d.to_decimal()
    if value.is_nan():
        return 0
    if value.is_infinite():
        return 2**63 - 1 if value > 0 else -(2**63)
    rounded = value.to_integral_value(rounding="ROUND_HALF_EVEN")
    limit = 2**63 - 1
    if rounded >= limit:
        return limit
    if rounded <= -(2**63):
        return -(2**63)
    return int(rounded)


def feed(h, value, include_name, name):
    kind = kind_of(value)
    h.update(struct.pack("<i", CANONICAL[kind]))
    if include_name:
        h.update(name.encode("utf-8"))
        h.update(b"\x00")
    if kind == "number":
        h.update(struct.pack("<q", squash(value)))
    elif kind == "string":
        raw = value.encode("utf-8")
        h.update(struct.pack("<i", len(raw) + 1))
        h.update(raw)
        h.update(b"\x00")
    elif kind == "object":
        for key, item in value.items():
            feed(h, item, True, key)
        h.update(struct.pack("<i", 0))
    elif kind == "array":
        for index, item in enumerate(value):
            feed(h, item, True, str(index))
        h.update(struct.pack("<i", 0))
    elif kind == "bool":
        h.update(bytes([1 if value else 0]))
    elif kind == "date":
        millis = int(value.timestamp() * 1000)
        h.update(struct.pack("<q", millis))
    elif kind == "objectId":
        h.update(value.binary)
    elif kind == "timestamp":
        h.update(struct.pack("<Q", (value.time << 32) | value.inc))
    elif kind == "binData":
        payload = bytes(value)
        if value.subtype == 2:
            # The old binary format: the payload carries its own length.
            h.update(struct.pack("<i", 4 + len(payload)))
            h.update(bytes([value.subtype]))
            h.update(struct.pack("<i", len(payload)))
            h.update(payload)
        else:
            h.update(struct.pack("<i", len(payload)))
            h.update(bytes([value.subtype]))
            h.update(payload)
    elif kind == "regex":
        h.update(value.pattern.encode("utf-8"))
        h.update(b"\x00")
        # pymongo keeps the BSON option letters as Python's re flags.
        letters = "".join(
            sorted(
                letter
                for letter, flag in (
                    ("i", re.IGNORECASE),
                    ("m", re.MULTILINE),
                    ("s", re.DOTALL),
                    ("x", re.VERBOSE),
                    ("u", re.UNICODE),
                )
                if int(value.flags) & flag
            )
        )
        h.update(letters.encode("utf-8"))
        h.update(b"\x00")
    elif kind == "javascript":
        raw = str(value).encode("utf-8")
        h.update(struct.pack("<i", len(raw) + 1))
        h.update(raw)
        h.update(b"\x00")
    elif kind == "minKey" or kind == "maxKey" or kind == "null":
        pass


def hash_value(value):
    h = hashlib.md5()
    h.update(SEED)
    feed(h, value, False, "")
    return struct.unpack("<q", h.digest()[:8])[0]


CASES = [
    ("int32 5", 5),
    ("int64 5", Int64(5)),
    ("double 5.0", 5.0),
    ("decimal 5", Decimal128("5")),
    ("int32 0", 0),
    ("double nan", float("nan")),
    ("int32 3", 3),
    ("double 3.7", 3.7),
    ("double 3.99", 3.99),
    ("double -3.7", -3.7),
    ("int64 max", Int64(2**63 - 1)),
    ("double 1e300", 1e300),
    ("double inf", float("inf")),
    ("int64 min", Int64(-(2**63))),
    ("double 2^63", 9223372036854775808.0),
    ("decimal 5.5", Decimal128("5.5")),
    ("decimal 6.5", Decimal128("6.5")),
    ("decimal 5.4", Decimal128("5.4")),
    ("decimal 1e30", Decimal128("1e30")),
    ("decimal -1e30", Decimal128("-1e30")),
    ("double 1e-300", 1e-300),
    ("double -0.0", -0.0),
    ("string hello", "hello"),
    ("string empty", ""),
    ("string unicode", "ünïcode"),
    ("string with a NUL", "a\x00b"),
    ("null", None),
    ("minkey", MinKey()),
    ("maxkey", MaxKey()),
    ("bool true", True),
    ("bool false", False),
    ("date", datetime.datetime(2023, 11, 14, 22, 13, 20, tzinfo=datetime.timezone.utc)),
    ("objectid", ObjectId("651234567890abcdef123456")),
    ("binary generic 000000", Binary(bytes([0, 0, 0]))),
    ("binary subtype 2", Binary(bytes([1, 2, 3]), 2)),
    ("timestamp", Timestamp(1, 2)),
    ("code", Code("return 1")),
    ("regex", Regex("abc", "i")),
    ("doc {x:1}", SON([("x", 1)])),
    ("doc {b:{c:1}}", SON([("b", SON([("c", 1)]))])),
    ("doc {b:[1]}", SON([("b", [1])])),
    ("array [1]", [1]),
    ("array [1,2]", [1, 2]),
    ("array of docs", [SON([("a", 1)]), SON([("a", 2)])]),
    ("array of arrays", [[1], [2]]),
    ("empty doc", {}),
    ("empty array", []),
]

if __name__ == "__main__":
    bad = 0
    for label, value in CASES:
        theirs = mongod_key(value)
        mine = hash_value(value)
        flag = "ok " if mine == theirs else "DIFF"
        if mine != theirs:
            bad += 1
        print(f"{flag} {label:34} mongod={theirs!r:24} model={mine!r}")
    print(f"{bad} differences out of {len(CASES)}")
