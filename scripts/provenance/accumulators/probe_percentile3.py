#!/usr/bin/env python3
"""How mongod renders a value inside its refusal, and what it accepts."""
from bson import Decimal128
from bson.int64 import Int64
from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["pct_probe3"]
coll.drop()
coll.insert_one({"_id": 1, "x": 1.0})


def try_spec(spec):
    try:
        out = list(coll.aggregate([{"$group": {"_id": None, "v": {"$percentile": spec}}}]))
        print(f"{spec!r:66} -> OK {out[0]['v']!r}")
    except OperationFailure as exc:
        print(f"{spec!r:66} -> {exc.code} {exc.details.get('errmsg')}")


base = {"input": "$x", "method": "approximate"}
try_spec({**base, "p": [{"$gt": 1}]})
try_spec({**base, "p": [Decimal128("0.5")]})
try_spec({**base, "p": [Int64(1)]})
try_spec({**base, "p": [Decimal128("1.5")]})
try_spec({**base, "p": [0.5, 0.25]})
try_spec({**base, "p": [1e-7]})
try_spec({**base, "p": [1e30]})
try_spec({**base, "p": [Decimal128("0.5"), 0.25]})
try_spec({"input": 5, "method": "approximate", "p": [0.5]})
try_spec({"input": "$x", "method": "approximate", "p": [0.5], "extra": {"a": 1}})
