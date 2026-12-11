#!/usr/bin/env python3
"""The refusals: what mongod 8.3.9 says for a bad $percentile / $median."""
from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["pct_probe2"]
coll.drop()
coll.insert_one({"_id": 1, "x": 1.0})


def try_spec(op, spec):
    try:
        out = list(coll.aggregate([{"$group": {"_id": None, "v": {op: spec}}}]))
        print(f"{op} {spec!r:70} -> OK {out[0]['v']!r}")
    except OperationFailure as exc:
        print(f"{op} {spec!r:70} -> {exc.code} {exc.details.get('errmsg')}")


print("=== $percentile ===")
try_spec("$percentile", {"p": [0.5], "input": "$x"})
try_spec("$percentile", {"p": [0.5], "method": "approximate"})
try_spec("$percentile", {"input": "$x", "method": "approximate"})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": []})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": 0.5})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": [0.5, "x"]})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": [50.0]})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": [-0.5]})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": [1.5]})
try_spec("$percentile", {"input": "$x", "method": "exact", "p": [0.5]})
try_spec("$percentile", {"input": "$x", "method": 5, "p": [0.5]})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": [None]})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": [True]})
try_spec("$percentile", "not an object")
try_spec("$percentile", 5)
try_spec("$percentile", [0.5])
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": [0.5], "extra": 1})
try_spec("$percentile", {"input": "$x", "method": "approximate", "p": [0.5], "unknown": 1})

print()
print("=== $median ===")
try_spec("$median", {"input": "$x"})
try_spec("$median", {"method": "approximate"})
try_spec("$median", {"input": "$x", "method": "exact"})
try_spec("$median", {"input": "$x", "method": "approximate", "p": [0.5]})
try_spec("$median", "not an object")
try_spec("$median", 5)
try_spec("$median", [0.5])
try_spec("$median", {"input": "$x", "method": 5})
