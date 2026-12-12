#!/usr/bin/env python3
"""Which decimal view does mongod use for a double?

The 15-digit view (the value the double stands for, to 15 significant
digits) or the exact 34-digit view (the double's exact binary value)?
"""
from bson import Decimal128
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["dec_view"]


def expr(expression):
    coll.drop()
    coll.insert_one({"_id": 1, "x": 0.1, "y": 1.5, "z": 1e308})
    out = list(coll.aggregate([{"$project": {"v": expression}}]))
    return out[0]["v"]


def show(label, expression):
    value = expr(expression)
    if isinstance(value, Decimal128):
        print(f"{label:44} -> Decimal128({value})  bid={value.bid.hex()}")
    else:
        print(f"{label:44} -> {value!r}")


show("$toDecimal(0.1)", {"$toDecimal": "$x"})
show("$toDecimal(1.5)", {"$toDecimal": "$y"})
show("$toDecimal(1e308)", {"$toDecimal": "$z"})
show("$toDecimal(0.1 literal)", {"$toDecimal": 0.1})
show("$toDecimal(1e-300)", {"$toDecimal": 1e-300})
show("$toDecimal(5e-324)", {"$toDecimal": 5e-324})
show("$add [D(0), 0.1]", {"$add": [Decimal128("0"), "$x"]})
show("$add [0.1, D(0)]", {"$add": ["$x", Decimal128("0")]})
show("$add [D(1), 0.1]", {"$add": [Decimal128("1"), "$x"]})
show("$add [0.1, D(1)]", {"$add": ["$x", Decimal128("1")]})
show("$add [0.1, 0.2]", {"$add": ["$x", 0.2]})
show("$mul [0.1, D(3)]", {"$multiply": ["$x", Decimal128("3")]})
show("$div [D(1), 0.1]", {"$divide": [Decimal128("1"), "$x"]})
