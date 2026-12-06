#!/usr/bin/env python3
"""Measure the NO-OP UPDATE accounting of the write paths.

mongod counts a write that leaves the document exactly as it was as no
modification: the reply carries n (the documents the statement matched) and
nModified (the documents it actually changed), and a write that changed
nothing reports nModified 0. The comparison ignores the order of the fields
and keeps the types: an int 1 and a double 1.0 are different values, so a
write that changes the type of a field IS a change.

Three servers are measured side by side:
  * mongod 8.3.9 on --mongo-port (the reference server),
  * mongod 9.0.8 on --mongo9-port (the MongoDB 9.0 reference),
  * kryptondb on --kryptondb-port.

Usage:
  probe_noop_update.py --mongo-port 27099 --mongo9-port 27100 \\
      --kryptondb-port 27199 --out results/2026-12-06/noop-update-raw.json
"""
from __future__ import annotations

import argparse
import json

from bson import Int64
from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "noop_probe"
COLL = "c"


# The cases: (name, seed documents, filter, update, extra options).
CASES = [
    ("noop_set_field", [{"_id": 1, "x": 1}], {"x": 1}, {"$set": {"x": 1}}, {}),
    ("noop_set_nested", [{"_id": 1, "n": {"a": 1}}], {"n.a": 1}, {"$set": {"n.a": 1}}, {}),
    ("noop_unset_absent", [{"_id": 1, "x": 1}], {}, {"$unset": {"zz": ""}}, {}),
    ("noop_addtoset_existing", [{"_id": 1, "arr": [1]}], {}, {"$addToSet": {"arr": 1}}, {}),
    ("push_existing", [{"_id": 1, "arr": [1]}], {}, {"$push": {"arr": 1}}, {}),
    ("noop_rename_absent", [{"_id": 1, "x": 1}], {}, {"$rename": {"zz": "yy"}}, {}),
    ("noop_inc_zero", [{"_id": 1, "x": 1}], {}, {"$inc": {"x": 0}}, {}),
    ("set_type_change", [{"_id": 1, "x": 1.0}], {}, {"$set": {"x": 1}}, {}),
    ("mixed_multi", [{"_id": 1, "x": 1}, {"_id": 2, "x": 2}], {"x": 2}, {"$set": {"x": 3}}, {"multi": True}),
    ("pipeline_same", [{"_id": 1, "x": 1}], {}, [{"$set": {"x": 1}}], {}),
    ("pipeline_reorder", [{"_id": 1, "x": 1}], {}, [{"$project": {"x": 1, "_id": 1}}], {}),
    ("pipeline_addfields_same", [{"_id": 1, "x": 1}], {}, [{"$addFields": {"x": 1}}], {}),
    ("replacement_same", [{"_id": 1, "x": 1}], {"_id": 1}, {"_id": 1, "x": 1}, {}),
    ("replacement_reordered", [{"_id": 1, "a": 1, "b": 2}], {"_id": 1}, {"_id": 1, "b": 2, "a": 1}, {}),
    ("upsert_plain", [], {"_id": 5}, {"$set": {"v": 2}}, {"upsert": True}),
]


def canon(value):
    """A BSON value rendered with its type, so int 1, long 1 and 1.0 differ."""
    if isinstance(value, dict):
        return "{" + ", ".join("%s: %s" % (k, canon(v)) for k, v in value.items()) + "}"
    if isinstance(value, bool):
        return "bool(%s)" % value
    if isinstance(value, Int64):
        return "long(%s)" % int(value)
    if isinstance(value, int):
        return "int(%s)" % value
    if isinstance(value, float):
        return "double(%s)" % value
    if isinstance(value, str):
        return "str(%s)" % value
    if value is None:
        return "null"
    if isinstance(value, list):
        return "[" + ", ".join(canon(v) for v in value) + "]"
    return repr(value)


def run_case(client, case):
    """One case, measured on one server."""
    name, seed, query, update, extra = case
    db = client[DB]
    try:
        db.drop_collection(COLL)
    except Exception:
        pass
    for doc in seed:
        db[COLL].insert_one(dict(doc))
    entry = {"q": query, "u": update}
    entry.update(extra)
    try:
        reply = db.command({"update": COLL, "updates": [entry]})
    except OperationFailure as exc:
        details = getattr(exc, "details", None) or {}
        return {"kind": "cmderr", "code": details.get("code"),
                "codeName": details.get("codeName"), "errmsg": details.get("errmsg")}
    errors = reply.get("writeErrors") or []
    upserted = reply.get("upserted")
    upserted_id = upserted[0].get("_id") if upserted else None
    stored = [canon(doc) for doc in db[COLL].find({})]
    return {"kind": "ok", "n": reply.get("n"), "nModified": reply.get("nModified"),
            "upsertedId": canon(upserted_id) if upserted_id is not None else None,
            "errors": [{"code": e.get("code"), "errmsg": e.get("errmsg")} for e in errors],
            "stored": stored}


def summary(result):
    """One case, as the line the checker compares."""
    if result["kind"] == "cmderr":
        return "cmderr code=%s codeName=%s errmsg=%s" % (result["code"], result["codeName"], result["errmsg"])
    if result["errors"]:
        return "writeerr n=%s nModified=%s errs=%s" % (result["n"], result["nModified"], result["errors"])
    return "ok n=%s nModified=%s upsertedId=%s stored=%s" % (result["n"], result["nModified"], result["upsertedId"], result["stored"])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--mongo-port", type=int, default=27099)
    parser.add_argument("--mongo9-port", type=int, default=27100)
    parser.add_argument("--kryptondb-port", type=int, default=27199)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    servers = [("mongo8.3.9", args.mongo_port), ("mongo9.0.8", args.mongo9_port), ("kryptondb", args.kryptondb_port)]
    rows = []
    for label, port in servers:
        client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port, serverSelectionTimeoutMS=8000)
        try:
            for case in CASES:
                result = run_case(client, case)
                rows.append({"case": case[0], "server": label, "result": result, "line": summary(result)})
        finally:
            client.close()
    with open(args.out, "w") as handle:
        json.dump({"cases": [c[0] for c in CASES], "rows": rows}, handle, indent=1, sort_keys=True)
    by = {}
    for row in rows:
        by.setdefault(row["case"], {})[row["server"]] = row["line"]
    diffs = 0
    for case in CASES:
        name = case[0]
        m8 = by[name]["mongo8.3.9"]
        m9 = by[name]["mongo9.0.8"]
        kdb = by[name]["kryptondb"]
        flag = "" if m8 == m9 else "  <<<8v9"
        print("%-26s M: %s%s" % (name, m8[:150], flag))
        if m9 != kdb:
            diffs += 1
            print("%-26s K: %s" % ("", kdb[:150]))
    print("cases=%d diffs=%d" % (len(CASES), diffs))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())