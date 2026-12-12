#!/usr/bin/env python3
"""Fourth round: the AND vs OR and NOR vs OR comparisons, and why two of
the earlier probes returned no filter at all.
"""
import json
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["match_order4"]
coll.drop()
coll.insert_one({"a": 1})


def winning_plan(filter_doc):
    plan = db.command(
        "explain",
        {"find": coll.name, "filter": filter_doc},
        verbosity="executionStats",
    )
    return plan.get("queryPlanner", {}).get("winningPlan", {})


def show(title, filter_doc):
    print("### " + title)
    print("filter:", json.dumps(winning_plan(filter_doc).get("filter")))
    print("plan:", json.dumps(winning_plan(filter_doc)))
    print()


show("and branch inside or", {"$or": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}]})
show("nor inside or", {"$or": [{"$nor": [{"s": "v1"}, {"g": 2}]}, {"z": 1}]})

# OR branch beside OR branch, and an AND branch beside an OR branch.
show(
    "or branch beside or branch",
    {"$or": [{"$or": [{"g": 2}, {"s": "v1"}]}, {"z": 1}]},
)

# The $nor that survives (it has an $and branch) beside an $or.
show(
    "surviving nor beside or",
    {"$nor": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}], "$or": [{"x": 1}, {"y": 2}]},
)

# The surviving $nor beside a field leaf.
show(
    "surviving nor beside field leaf",
    {"$nor": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}], "p_eq": {"$eq": 1}},
)

# An $elemMatch whose inner predicate has several clauses: the inner is an
# $and, so this is another place an AND node can appear.
show(
    "elemMatch with an and inner",
    {"p": {"$elemMatch": {"$and": [{"$gt": 1}, {"$lt": 5}]}}},
)
