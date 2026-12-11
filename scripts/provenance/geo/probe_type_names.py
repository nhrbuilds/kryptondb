"""Probe mongod 8.3.9 for the BSON type NAMES its refusals use.

This probe sends REAL BSON scalars (not extended JSON documents) so that
each type reaches the parser as itself.  The name is read out of the
refusal "Point must only contain numeric elements, instead got type X".

Usage: python3 scripts/provenance/geo/probe_type_names.py
"""
import datetime
import decimal
import json

from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from pymongo import MongoClient
from pymongo.errors import OperationFailure

client = MongoClient("mongodb://127.0.0.1:27017")
db = client["geoprobe"]

VALUES = {
    "string": "a",
    "bool": True,
    "null": None,
    "array": [1, 2],
    "object": {"a": 1},
    "date": datetime.datetime(2020, 1, 1),
    "binary": Binary(b"\x00\x00"),
    "objectId": ObjectId("000000000000000000000001"),
    "decimal": Decimal128("1.5"),
    "regex": Regex("a", ""),
    "javascript": Code("x"),
    "timestamp": Timestamp(0, 0),
    "minKey": MinKey(),
    "maxKey": MaxKey(),
    "int32": 7,
    "int64": Int64(7),
    "double": 7.5,
}

report = []
for name, value in VALUES.items():
    db.drop_collection("t")
    db.t.create_index([("loc", "2d")])
    db.t.insert_one({"_id": 0, "loc": [0.0, 0.0]})
    try:
        list(db.t.find({"loc": {"$geoWithin": {"$geometry": {"type": "Point", "coordinates": [value, 0]}}}}))
        report.append({"type": name, "result": "accepted"})
    except OperationFailure as exc:
        report.append({"type": name, "errmsg": exc.details.get("errmsg")})

print(json.dumps(report, indent=1))
