#!/usr/bin/env python3
"""Second round: the logical match types ($or, $nor, $and) and the operator
order inside a $not / $elemMatch inner predicate.
"""
import json
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["match_order2"]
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


def show(title, f):
    print("### " + title)
    print(json.dumps(f, indent=1))
    print()


# A two-branch $or survives the optimizer, so the OR match type is a child.
show(
    "or + nor + field leaves",
    collscan_filter(
        {
            "$or": [{"x": 1}, {"y": 2}],
            "$nor": [{"z": 3}, {"w": 4}],
            "p_eq": {"$eq": 1},
            "p_gt": {"$gt": 1},
            "$where": "true",
            "$expr": {"$eq": ["$z", 1]},
        }
    ),
)

# An $and nested inside an $or: the AND match type is a child of the OR.
show(
    "and inside or",
    collscan_filter({"$or": [{"$and": [{"x": 1}]}, {"y": 2}]}),
)

# An $or nested inside an $and, and a $nor nested inside an $or.
show(
    "or inside and, nor inside or",
    collscan_filter(
        {"$and": [{"$or": [{"x": 1}, {"y": 2}]}, {"z": 3}], "$nor": [{"w": 4}, {"v": 5}]}
    ),
)

# The operator document inside a $not: is it sorted by match type?
show(
    "not inner operator order",
    collscan_filter({"p": {"$not": {"$gt": 1, "$lt": 5}}}),
)

# The operator document inside an $elemMatch.
show(
    "elemMatch inner operator order",
    collscan_filter({"p": {"$elemMatch": {"$gt": 1, "$lt": 5}}}),
)

# Two $elemMatch shapes side by side, to separate the object form from the
# value form.
show(
    "elemMatch object vs value form",
    collscan_filter(
        {
            "p_obj": {"$elemMatch": {"x": 1}},
            "p_val": {"$elemMatch": {"$gt": 1}},
            "p_size": {"$size": 1},
        }
    ),
)
