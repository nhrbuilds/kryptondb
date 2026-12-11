#!/usr/bin/env python3
"""Observe how mongod 8.3.9 orders the children of a normalized filter.

Every field operator rides its own path, so the only thing that can decide
the order of the $and children is the match type each child parses into.
$or/$nor/$where/$expr are top level operators and live beside them.
"""
import json
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["match_order"]
coll.drop()
coll.insert_one({"a": 1})


def collscan_filter(filter_doc):
    plan = db.command(
        "explain",
        {"find": coll.name, "filter": filter_doc},
        verbosity="executionStats",
    )
    winning = plan.get("queryPlanner", {}).get("winningPlan", {})
    if winning.get("stage"):
        return winning.get("filter")
    stages = plan.get("executionStats", {}).get("executionStages", {})
    return stages.get("filter")


def label(child):
    """A short name for a normalized child."""
    if "$and" in child:
        return "AND"
    if "$or" in child:
        return "OR"
    if "$nor" in child:
        return "NOR"
    if "$expr" in child:
        return "EXPRESSION"
    if "$where" in child:
        return "WHERE"
    path, ops = next(iter(child.items()))
    if "$not" in ops:
        return "NOT"
    op = next(iter(ops))
    return {
        "$eq": "EQ",
        "$lte": "LTE",
        "$lt": "LT",
        "$gt": "GT",
        "$gte": "GTE",
        "$regex": "REGEX",
        "$mod": "MOD",
        "$exists": "EXISTS",
        "$in": "MATCH_IN",
        "$bitsAllSet": "BITS_ALL_SET",
        "$bitsAllClear": "BITS_ALL_CLEAR",
        "$bitsAnySet": "BITS_ANY_SET",
        "$bitsAnyClear": "BITS_ANY_CLEAR",
        "$size": "SIZE",
        "$type": "TYPE_OPERATOR",
        "$elemMatch": "ELEM_MATCH",
    }.get(op, op)


BIG = {
    "p_eq": {"$eq": 1},
    "p_lte": {"$lte": 1},
    "p_lt": {"$lt": 1},
    "p_gt": {"$gt": 1},
    "p_gte": {"$gte": 1},
    "p_regex": {"$regex": "x"},
    "p_mod": {"$mod": [2, 0]},
    "p_exists": {"$exists": True},
    "p_in": {"$in": [1, 2]},
    "p_bitsAllSet": {"$bitsAllSet": 1},
    "p_bitsAllClear": {"$bitsAllClear": 1},
    "p_bitsAnySet": {"$bitsAnySet": 1},
    "p_bitsAnyClear": {"$bitsAnyClear": 1},
    "p_size": {"$size": 1},
    "p_type": {"$type": "int"},
    "p_elem_obj": {"$elemMatch": {"x": 1}},
    "p_elem_val": {"$elemMatch": {"$gt": 1}},
    "p_not": {"$not": {"$gt": 1}},
    "p_ne": {"$ne": 1},
    "p_nin": {"$nin": [1]},
    "p_exists_false": {"$exists": False},
    "$or": [{"x": 1}],
    "$nor": [{"y": 1}],
    "$where": "true",
    "$expr": {"$eq": ["$z", 1]},
}

print("=== big mixed filter ===")
print(json.dumps(collscan_filter(BIG), indent=1))
print()
print("=== order ===")
f = collscan_filter(BIG)
children = f["$and"] if "$and" in f else [f]
for i, child in enumerate(children):
    print(i, label(child), json.dumps(child))
