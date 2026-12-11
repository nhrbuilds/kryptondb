"""Probe mongod 8.3.9 for the type names its WRITE refusals use.

The same refusal wording is produced by the write path ("geo element must
be an array or object, got X") and by the parse path ("... instead got type
X"); this probe records the write path names.

Usage: python3 scripts/provenance/geo/probe_write_types.py
"""
import json

from pymongo import MongoClient
from pymongo.errors import BulkWriteError, OperationFailure

client = MongoClient("mongodb://127.0.0.1:27017")
db = client["geoprobe"]

VALUES = {
    "string": "a",
    "bool": True,
    "null": None,
    "array": [1, 2],
    "object": {"a": 1},
    "date": {"$date": 0},
    "binary": {"$binary": {"base64": "AAAA", "subType": "00"}},
    "objectId": {"$oid": "000000000000000000000001"},
    "decimal": {"$numberDecimal": "1.5"},
    "regex": {"$regularExpression": {"pattern": "a", "options": ""}},
    "javascript": {"$code": "x"},
    "timestamp": {"$timestamp": {"t": 0, "i": 0}},
    "minKey": {"$minKey": 1},
    "maxKey": {"$maxKey": 1},
    "undefined": {"$undefined": True},
    "int": 7,
    "long": {"$numberLong": "7"},
    "double": 7.5,
}

report = []
for name, value in VALUES.items():
    db.drop_collection("w")
    db.w.create_index([("loc", "2dsphere")])
    try:
        db.w.insert_one({"_id": 1, "loc": value})
        report.append({"type": name, "result": "accepted"})
    except BulkWriteError as exc:
        err = exc.details["writeErrors"][0]
        report.append({"type": name, "code": err.get("code"), "errmsg": err.get("errmsg")})
    except OperationFailure as exc:
        report.append({"type": name, "code": exc.code, "errmsg": exc.details.get("errmsg")})

print(json.dumps(report, indent=1))
