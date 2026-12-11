#!/usr/bin/env python3
"""Fifth round: the remaining order questions.
"""
import json
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["match_order5"]
coll.drop()
coll.insert_one({"a": 1})


def f(filter_doc):
    plan = db.command(
        "explain",
        {"find": coll.name, "filter": filter_doc},
        verbosity="executionStats",
    )
    winning = plan.get("queryPlanner", {}).get("winningPlan", {})
    if winning.get("stage"):
        return winning.get("filter")
    inner = winning.get("inputStage", {})
    return inner.get("filter")


def show(title, filter_doc):
    print("### " + title)
    try:
        print(json.dumps(f(filter_doc), indent=1))
    except Exception as exc:  # noqa: BLE001
        print("ERROR:", exc)
    print()


# An $or node beside the earliest field leaves: is OR before $elemMatch / $size?
show(
    "or beside elemMatch and size",
    {
        "$or": [{"x": 1}, {"y": 2}],
        "p_obj": {"$elemMatch": {"x": 1}},
        "p_val": {"$elemMatch": {"$gt": 1}},
        "p_size": {"$size": 1},
    },
)

# A surviving $nor beside the late field leaves and the expressions.
show(
    "surviving nor beside late leaves",
    {
        "$nor": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}],
        "p_type": {"$type": "int"},
        "p_not": {"$not": {"$gt": 1}},
        "$where": "true",
        "$expr": {"$eq": ["$z", 1]},
    },
)

# The same $nor but the optimizer may expand it; try the $or sibling form.
show(
    "or beside surviving nor beside late leaves",
    {
        "$or": [{"x": 1}, {"y": 2}],
        "$nor": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}],
        "p_type": {"$type": "int"},
        "$where": "true",
    },
)

# An operator this module keeps verbatim: where does it sort?
show(
    "jsonSchema beside field leaves",
    {
        "p_eq": {"$eq": 1},
        "p_type": {"$type": "int"},
        "z": {"$jsonSchema": {"bsonType": "int"}},
    },
)

show(
    "geoWithin beside field leaves",
    {
        "p_eq": {"$eq": 1},
        "p_type": {"$type": "int"},
        "z": {"$geoWithin": {"$geometry": {"type": "Point", "coordinates": [0, 0]}}},
    },
)

show(
    "text beside field leaves",
    {"p_eq": {"$eq": 1}, "$text": {"$search": "x"}},
)
