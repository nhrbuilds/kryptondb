#!/usr/bin/env python3
"""Probe the `explain` plan SHAPES and stats, and the answers they describe.

`explain` is a documented surface -- a driver, a profiler or an operator
reads the plan to see what the server did. This probe asks three servers the
same questions and prints, for each one, the stage chain, the
`executionStats` counts AND the documents the query returns, so a server
that omits a LIMIT or a PROJECTION stage, or that answers different
documents, shows up as a difference.

The shape is the chain of stage names from the winning plan down to the
scan. `executionTimeMillis` is never compared: it measures the machine.

One divergence is DELIBERATE and named in `DELIBERATE`: a covered
projection on a NUMERIC field. KryptonDB's numeric index key is type-erased
by design (`Int32(5)`, `Int64(5)`, `Double(5.0)` and `Decimal128("5")` share
one key), so a covered answer could not return the stored type, and mongod
returns the stored type (probed). KryptonDB's covered lane declines and its
fetch lane answers, which the plan says honestly.

Usage: probe_explain_shapes.py [--mongo-port 27099] [--mongo9-port 27100]
                                [--kryptondb-port 27199] [--out FILE]
"""
from __future__ import annotations

import argparse
import sys

from pymongo import MongoClient


# The fixture: enough documents and two indexes for the planner to choose.
DOCS = 2000


def seed(client):
    db = client["probe_explain"]
    db.drop_collection("c")
    db.c.insert_many(
        [{"_id": i, "i": i, "s": "v%d" % (i % 100), "pad": "x" * 40} for i in range(DOCS)]
    )
    db.c.create_index([("i", 1)])
    db.c.create_index([("s", 1)])


CASES = [
    ("filter", {"find": "c", "filter": {"i": {"$gte": 10}}}),
    ("filter+limit", {"find": "c", "filter": {"i": {"$gte": 10}}, "limit": 5}),
    ("filter+skip+limit",
     {"find": "c", "filter": {"i": {"$gte": 10}}, "skip": 3, "limit": 5}),
    ("filter+covered projection",
     {"find": "c", "filter": {"i": {"$gte": 10}}, "projection": {"i": 1, "_id": 0}}),
    ("filter+covered projection on a string field",
     {"find": "c", "filter": {"s": {"$gte": "v1"}}, "projection": {"s": 1, "_id": 0}}),
    ("filter+covered projection+limit",
     {"find": "c", "filter": {"s": {"$gte": "v1"}}, "projection": {"s": 1, "_id": 0},
      "limit": 5}),
    ("filter+covered projection+skip+limit",
     {"find": "c", "filter": {"s": {"$gte": "v1"}}, "projection": {"s": 1, "_id": 0},
      "skip": 3, "limit": 5}),
    ("filter+uncovered projection",
     {"find": "c", "filter": {"i": {"$gte": 10}}, "projection": {"pad": 1, "_id": 0}}),
    ("filter+projection+limit",
     {"find": "c", "filter": {"i": {"$gte": 10}}, "projection": {"i": 1, "_id": 0},
      "limit": 5}),
    ("filter+projection+skip+limit",
     {"find": "c", "filter": {"i": {"$gte": 10}}, "projection": {"pad": 1, "_id": 0},
      "skip": 3, "limit": 5}),
    ("no filter+covered projection",
     {"find": "c", "projection": {"i": 1, "_id": 0}}),
    ("sort+limit",
     {"find": "c", "filter": {"i": {"$gte": 10}}, "sort": {"i": -1}, "limit": 5}),
    ("sort+projection+limit",
     {"find": "c", "filter": {"s": {"$gte": "v1"}}, "projection": {"s": 1, "_id": 0},
      "sort": {"s": -1}, "limit": 5}),
]


# The divergences that cannot be closed, each with the reason.
DELIBERATE = {
    "filter+covered projection":
        "a covered projection on a NUMERIC field: KryptonDB's numeric index key is"
        " type-erased by design, so a covered answer could not return the stored"
        " type, and mongod returns it; the covered lane declines and the fetch"
        " lane answers, which the plan says honestly",
    "filter+projection+limit":
        "the same numeric covered projection, under a limit",
}


def chain(stage):
    """The stage names from here down: LIMIT>FETCH>IXSCAN."""
    names = []
    node = stage
    while isinstance(node, dict):
        name = node.get("stage")
        if not name:
            break
        names.append(str(name))
        node = node.get("inputStage")
    return ">".join(names)


def answer(client, command):
    db = client["probe_explain"]
    res = db.command({"explain": dict(command), "verbosity": "executionStats"})
    planner = res.get("queryPlanner", {})
    plan = planner.get("winningPlan", {})
    stats = res.get("executionStats", {})
    # The documents the query returns, in the order the server returns them.
    query = {k: v for k, v in command.items()}
    docs = [dict(d) for d in db.c.find(query.get("filter", {}),
                                      query.get("projection"),
                                      sort=query.get("sort"),
                                      skip=query.get("skip", 0),
                                      limit=query.get("limit", 0))]
    return {
        "chain": chain(plan),
        "nReturned": stats.get("nReturned"),
        "keys": stats.get("totalKeysExamined"),
        "docs": stats.get("totalDocsExamined"),
        "hasExecMs": "executionTimeMillis" in stats,
        "hasSuccess": "executionSuccess" in stats,
        "result": docs,
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    servers = [
        ("mongod 8.3.9", MongoClient("127.0.0.1", args.mongo_port, serverSelectionTimeoutMS=5000)),
        ("mongod 9.0.8", MongoClient("127.0.0.1", args.mongo9_port, serverSelectionTimeoutMS=5000)),
        ("kryptondb 1.1.0", MongoClient("127.0.0.1", args.kryptondb_port, serverSelectionTimeoutMS=5000)),
    ]
    for _label, client in servers:
        seed(client)

    lines = []
    divergent = 0
    deliberate = 0
    for name, command in CASES:
        row = [name]
        answers = []
        for label, client in servers:
            a = answer(client, command)
            answers.append(a)
            row.append("%s chain=%s nReturned=%s keys=%s docs=%s"
                       % (label, a["chain"], a["nReturned"], a["keys"], a["docs"]))
        same = all(a == answers[0] for a in answers)
        if same:
            row.append("AGREE")
        elif name in DELIBERATE:
            deliberate += 1
            row.append("DELIBERATE")
        else:
            divergent += 1
            row.append("DIVERGE")
        lines.append(" | ".join(row))

    out = "\n".join(lines) + "\n"
    print(out, end="")
    if args.out:
        with open(args.out, "w") as fh:
            fh.write(out)
    if divergent:
        print("DIVERGED on %d of %d cases" % (divergent, len(CASES)))
        return 1
    print("no divergence: %d cases, three servers (%d deliberate)"
          % (len(CASES), deliberate))
    return 0


if __name__ == "__main__":
    sys.exit(main())
