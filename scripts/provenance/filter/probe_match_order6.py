#!/usr/bin/env python3
"""Sixth round: AND against OR, and where a verbatim operator sorts.
"""
import json
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["match_order6"]
coll.drop()
coll.insert_one({"a": 1, "t": "hello world"})


def f(filter_doc):
    plan = db.command(
        "explain",
        {"find": coll.name, "filter": filter_doc},
        verbosity="executionStats",
    )
    winning = plan.get("queryPlanner", {}).get("winningPlan", {})
    if winning.get("stage"):
        return winning.get("filter")
    return winning.get("inputStage", {}).get("filter")


def show(title, filter_doc):
    print("### " + title)
    try:
        print(json.dumps(f(filter_doc), indent=1))
    except Exception as exc:  # noqa: BLE001
        print("ERROR:", exc)
    print()


# A $nor whose branches are an $and and an $or: the $nor's branches are
# sorted, so this compares the AND node with the OR node.
show(
    "nor with an and branch and an or branch",
    {
        "$nor": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"$or": [{"x": 1}, {"y": 2}]}],
        "$or": [{"p": 1}, {"q": 2}],
    },
)

show(
    "nor with an or branch and an and branch (reversed input order)",
    {
        "$nor": [{"$or": [{"x": 1}, {"y": 2}]}, {"$and": [{"g": 2}, {"s": "v1"}]}],
        "$or": [{"p": 1}, {"q": 2}],
    },
)

# A text index, so $text is accepted and can be seen beside field leaves.
coll.create_index([("t", "text")])
show(
    "text beside field leaves",
    {"p_eq": {"$eq": 1}, "p_type": {"$type": "int"}, "$text": {"$search": "hello"}},
)
show(
    "text beside where and expr",
    {"$text": {"$search": "hello"}, "$where": "true", "$expr": {"$eq": ["$a", 1]}},
)
