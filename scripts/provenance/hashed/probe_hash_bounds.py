#!/usr/bin/env python3
"""The hashed INDEX key, read off mongod's explain bounds.

$toHashedIndexKey is one way to see the key; the index bounds are
another. This checks that the two agree, for the values where they were
seen to differ.
"""
import datetime
import struct

from bson import Binary, Code, Decimal128, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.raw_bson import RawBSONDocument
from bson.int64 import Int64
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["hash_bounds"]


def bounds(value):
    """The hashed index bounds mongod reports for one value."""
    coll.drop()
    coll.create_index([("x", "hashed")])
    coll.insert_one({"_id": 1, "x": value})
    plan = db.command(
        "explain",
        {"find": coll.name, "filter": {"x": value}},
        verbosity="queryPlanner",
        document_class=RawBSONDocument,
    )
    winning = plan.get("queryPlanner", {}).get("winningPlan", {})
    stage = winning
    while True:
        if "bounds" in stage:
            return stage["bounds"]
        inner = stage.get("inputStage") or stage.get("queryPlan")
        if not inner:
            return None
        stage = inner


def key(value):
    coll.drop()
    coll.insert_one({"_id": 1, "x": value})
    out = list(coll.aggregate([{"$project": {"k": {"$toHashedIndexKey": "$x"}}}]))
    return out[0]["k"]


def show(label, value):
    b = bounds(value)
    print(f"{label:40} bounds={b}  toHashedIndexKey={key(value)}")


show("Timestamp(1, 2)", Timestamp(1, 2))
show("Timestamp(2, 1)", Timestamp(2, 1))
show("Timestamp(0, 0)", Timestamp(0, 0))
show("Binary subtype 2", Binary(bytes([1, 2, 3]), 2))
show("Binary subtype 4", Binary(bytes([9]), 4))
show("Binary generic", Binary(bytes([0, 0, 0])))
show("int 5", 5)
show("string hello", "hello")
show(
    "date",
    datetime.datetime(2023, 11, 14, 22, 13, 20, tzinfo=datetime.timezone.utc),
)
