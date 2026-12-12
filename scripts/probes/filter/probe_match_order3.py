#!/usr/bin/env python3
"""Third round: where $nor and $and survive, and where they sort.
"""
import json
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["match_order3"]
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


show("nor alone", collscan_filter({"$nor": [{"s": "v1"}, {"g": 2}]}))

show(
    "nor beside field leaves",
    collscan_filter(
        {
            "$nor": [{"s": "v1"}, {"g": 2}],
            "p_eq": {"$eq": 1},
            "p_gt": {"$gt": 1},
            "p_ne": {"$ne": 1},
            "$where": "true",
        }
    ),
)

show(
    "nor with a comparison branch",
    collscan_filter({"$nor": [{"s": {"$gt": 1}}, {"g": 2}]}),
)

show(
    "nor beside or",
    collscan_filter({"$nor": [{"s": "v1"}, {"g": 2}], "$or": [{"x": 1}, {"y": 2}]}),
)

show(
    "and branch inside nor",
    collscan_filter({"$nor": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}]}),
)

show(
    "and branch inside or",
    collscan_filter({"$or": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}]}),
)

show(
    "nor inside or",
    collscan_filter({"$or": [{"$nor": [{"s": "v1"}, {"g": 2}]}, {"z": 1}]}),
)
