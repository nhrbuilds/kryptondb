#!/usr/bin/env python3
"""Measure the PATH RULE: a write whose path cannot be used.

mongod refuses a write whose path runs into a value that is not a
document with code 28 (PathNotViable) and a message of its own. The
writers and the readers say different things, and $rename says a third.
KryptonDB accepted the write.

This probe measures the path rule against three servers side by side:
  * mongod 8.3.9 on --mongo-port (the reference server),
  * mongod 9.0.8 on --mongo9-port (the MongoDB 9.0 reference),
  * kryptondb on --kryptondb-port.

Usage:
  probe_path_rule.py --mongo-port 27099 --mongo9-port 27100 \\
      --kryptondb-port 27199 --out results/2026-12-06/path-rule-raw.json
"""
from __future__ import annotations

import argparse
import json

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "path_rule_probe"
COLL = "c"


def build_cases():
    """The measured matrix: every modifier against a path that cannot
    be used."""
    out = []
    # the modifiers that WRITE a value: "Cannot create field ..."
    for op in ("$set", "$inc", "$mul", "$min", "$max", "$push", "$addToSet",
               "$bit", "$currentDate"):
        arg = {"$bit": {"and": 1}, "$currentDate": True}.get(op, 1)
        out.append({"name": "path_%s_into_a_scalar" % op[1:].lower(),
                    "kind": "update", "seed": [{"_id": 1, "a": 5}],
                    "q": {"_id": 1}, "u": {op: {"a.b": arg}}})
    # the modifiers that READ a path: "Cannot use the part ..."
    for op in ("$pull", "$pullAll", "$pop"):
        arg = {"$pull": 1, "$pullAll": [1], "$pop": 1}[op]
        out.append({"name": "path_%s_into_a_scalar" % op[1:].lower(),
                    "kind": "update", "seed": [{"_id": 1, "a": 5}],
                    "q": {"_id": 1}, "u": {op: {"a.b": arg}}})
    # the modifiers mongod ACCEPTS
    out.append({"name": "path_unset_into_a_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$unset": {"a.b": ""}}})
    out.append({"name": "path_setoninsert_into_a_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$setOnInsert": {"a.b": 1}}})
    # $rename: the source is READ, the target is WRITTEN
    out.append({"name": "path_rename_source_into_a_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$rename": {"a.b": "c"}}})
    out.append({"name": "path_rename_target_into_a_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": 1, "b": 5}], "q": {"_id": 1},
                "u": {"$rename": {"a": "b.c"}}})
    # the carriers: the command that refuses names the plan executor
    out.append({"name": "path_fam_set_into_a_scalar", "kind": "fam",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$set": {"a.b": 1}}})
    out.append({"name": "path_bulkwrite_set_into_a_scalar",
                "kind": "bulkwrite",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$set": {"a.b": 1}}})
    # the shapes of the path
    out.append({"name": "path_set_nested_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": {"b": 5}}], "q": {"_id": 1},
                "u": {"$set": {"a.b.c": 1}}})
    out.append({"name": "path_set_deep_over_a_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$set": {"a.b.c": 1}}})
    out.append({"name": "path_set_array_with_a_named_part", "kind": "update",
                "seed": [{"_id": 1, "a": [{"b": 1}]}], "q": {"_id": 1},
                "u": {"$set": {"a.b": 1}}})
    out.append({"name": "path_set_array_with_a_numeric_part", "kind": "update",
                "seed": [{"_id": 1, "a": [5]}], "q": {"_id": 1},
                "u": {"$set": {"a.0.b": 1}}})
    out.append({"name": "path_set_array_of_documents", "kind": "update",
                "seed": [{"_id": 1, "a": [{"b": 1}]}], "q": {"_id": 1},
                "u": {"$set": {"a.0.c": 1}}})
    out.append({"name": "path_set_a_numeric_part_of_a_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$set": {"a.0": 9}}})
    out.append({"name": "path_set_an_array_index", "kind": "update",
                "seed": [{"_id": 1, "a": [5]}], "q": {"_id": 1},
                "u": {"$set": {"a.0": 9}}})
    out.append({"name": "path_set_a_missing_deep_path", "kind": "update",
                "seed": [{"_id": 1, "a": {}}], "q": {"_id": 1},
                "u": {"$set": {"a.b.c": 1}}})
    return out


def run_case(client, case):
    """One case, measured on one server: the code and the message."""
    db = client[DB]
    try:
        db.drop_collection(COLL)
    except Exception:  # noqa: BLE001
        pass
    for doc in case.get("seed", []):
        db[COLL].insert_one(dict(doc))
    kind = case["kind"]
    try:
        if kind == "bulkwrite":
            # bulkWrite may only be run against the admin database, with
            # the target namespace named in nsInfo; the op names the
            # namespace by its INDEX in nsInfo.
            reply = client["admin"].command({
                "bulkWrite": 1,
                "ops": [{"update": 0, "filter": dict(case["q"]),
                         "updateMods": dict(case["u"])}],
                "nsInfo": [{"ns": DB + "." + COLL}]})
            batch = ((reply.get("cursor") or {}).get("firstBatch")) or []
            entry = dict(batch[0]) if batch else {}
            return {"kind": "bulkwrite", "code": entry.get("code"),
                    "errmsg": entry.get("errmsg")}
        if kind == "fam":
            reply = db.command({"findAndModify": COLL, "query": case["q"],
                                "update": case["u"]})
        else:
            reply = db.command({"update": COLL,
                                "updates": [{"q": case["q"], "u": case["u"]}]})
    except OperationFailure as exc:
        details = getattr(exc, "details", None) or {}
        return {"kind": "cmderr", "code": details.get("code"),
                "codeName": details.get("codeName"),
                "errmsg": details.get("errmsg")}
    errors = reply.get("writeErrors") or []
    if errors:
        first = errors[0]
        return {"kind": "writeerr", "code": first.get("code"),
                "errmsg": first.get("errmsg")}
    return {"kind": "ok", "code": None, "errmsg": None}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    servers = [
        ("mongo8.3.9", MongoClient("mongodb://127.0.0.1:%d/?directConnection=true"
                                    % args.mongo_port,
                                    serverSelectionTimeoutMS=8000,
                                    socketTimeoutMS=45000)),
        ("mongo9.0.8", MongoClient("mongodb://127.0.0.1:%d/?directConnection=true"
                                    % args.mongo9_port,
                                    serverSelectionTimeoutMS=8000,
                                    socketTimeoutMS=45000)),
        ("kryptondb", MongoClient("mongodb://127.0.0.1:%d/?directConnection=true"
                                  % args.kryptondb_port,
                                  serverSelectionTimeoutMS=8000,
                                  socketTimeoutMS=45000)),
    ]

    cases = build_cases()
    rows = []
    for case in cases:
        for tag, client in servers:
            result = run_case(client, case)
            rows.append({"case": case["name"], "server": tag,
                         "kind": result["kind"], "code": result["code"],
                         "errmsg": result["errmsg"]})

    payload = {"cases": [c["name"] for c in cases], "rows": rows}
    with open(args.out, "w") as handle:
        json.dump(payload, handle, indent=1, sort_keys=True)
    print("cases=%d rows=%d" % (len(cases), len(rows)))
    for _tag, client in servers:
        try:
            client.drop_database(DB)
        except Exception:  # noqa: BLE001
            pass
        client.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())