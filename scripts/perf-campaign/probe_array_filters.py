#!/usr/bin/env python3
"""Where `arrayFilters` lives: in the update statement, or in the command.

WHAT THIS PROBES. The `update` command and the `findAndModify` command both
accept array filters, but they take them in DIFFERENT places:

  * `update` takes them in each update STATEMENT (updates[].arrayFilters),
    because the command may carry many statements, each with its own;
  * `findAndModify` takes them in the COMMAND (arrayFilters beside `query`
    and `update`), because it updates a single document.

A top-level `arrayFilters` on `update` is not a field of the update
command's IDL: mongod refuses it with code 40415 (IDLUnknownField).

Each case prints one VERDICT, so a checker can compare the servers without
parsing prose:

  verdict=updated       the array update happened
  verdict=not-updated   the command answered ok but changed nothing
  verdict=code=N        the command was refused with that code

Every answer here is a MEASUREMENT of the live servers.

Usage:
  probe_array_filters.py [--mongo-port 27099] [--mongo9-port 27100]
                         [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import sys

from pymongo import MongoClient

DB = "array_filters_probe"

# (name, command, the value the matched element must end up with)
CASES = [
    ("statement",
     {"update": "c", "updates": [
         {"q": {"_id": 1},
          "u": {"$set": {"instock.$[e].qty": 99}},
          "arrayFilters": [{"e.qty": {"$gt": 1}}]}]},
     99),
    ("command",
     {"update": "c", "updates": [
         {"q": {"_id": 1}, "u": {"$set": {"instock.$[e].qty": 98}}}],
      "arrayFilters": [{"e.qty": {"$gt": 1}}]},
     98),
    ("none",
     {"update": "c", "updates": [
         {"q": {"_id": 1}, "u": {"$set": {"plain": 1}}}]},
     None),
    ("findAndModify",
     {"findAndModify": "c", "query": {"_id": 1},
      "update": {"$set": {"instock.$[e].qty": 97}},
      "arrayFilters": [{"e.qty": {"$gt": 1}}]},
     97),
]


def run(port, label):
    client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port,
                         serverSelectionTimeoutMS=5000)
    db = client[DB]
    print("=== SERVER %s" % label)
    for name, cmd, target in CASES:
        # KryptonDB refuses a delete against a database that does not
        # exist yet (mongod does not); the insert below creates it.
        try:
            db.c.delete_many({})
        except Exception:
            pass
        db.c.insert_one({"_id": 1, "instock": [{"qty": 5}, {"qty": 60}]})
        try:
            db.command(dict(cmd, **{"$db": DB}))
            after = db.c.find_one({"_id": 1})
            if target is None:
                verdict = "updated" if after.get("plain") == 1 else "not-updated"
            else:
                qtys = [e.get("qty") for e in after.get("instock", [])]
                verdict = "updated" if qtys and all(q == target for q in qtys) \
                    else "not-updated"
            print("    %-16s verdict=%s" % (name, verdict))
        except Exception as exc:  # the servers answer with an error document
            print("    %-16s verdict=code=%s" % (name, getattr(exc, "code", None)))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    args = ap.parse_args()

    print("# where arrayFilters lives, measured on the live servers")
    print("# cases: %s" % ", ".join(name for name, _, _ in CASES))
    run(args.mongo_port, "mongod 8.3.9")
    run(args.mongo9_port, "mongod 9.0.8")
    run(args.kryptondb_port, "kryptondb")
    return 0


if __name__ == "__main__":
    sys.exit(main())
