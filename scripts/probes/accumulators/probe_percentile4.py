#!/usr/bin/env python3
"""The BSON type names mongod prints in a wrong-type refusal."""
from bson import Decimal128
from bson.int64 import Int64
from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["pct_probe4"]
coll.drop()
coll.insert_one({"_id": 1, "x": 1.0})

for value in [
    5,
    Int64(5),
    5.5,
    Decimal128("5.5"),
    True,
    None,
    "approximate",
    [1, 2],
    {"a": 1},
]:
    spec = {"input": "$x", "method": value, "p": [0.5]}
    try:
        list(coll.aggregate([{"$group": {"_id": None, "v": {"$percentile": spec}}}]))
        print(f"{value!r:20} -> OK")
    except OperationFailure as exc:
        print(f"{value!r:20} -> {exc.code} {exc.details.get('errmsg')}")
