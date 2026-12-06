#!/usr/bin/env python3
"""Measure the update operators' ERROR MESSAGES.

mongod names the type it found, names the path it refused, and says which
command refused it ("Plan executor error during update :: caused by ::").
KryptonDB named a number "number" and anything else "value", left the
document out of the $push refusal, used $push's own words for $addToSet,
and left the plan executor out of both.

This probe measures the update modifiers' type errors against three
servers side by side:
  * mongod 8.3.9 on --mongo-port (the reference server),
  * mongod 9.0.8 on --mongo9-port (the MongoDB 9.0 reference),
  * kryptondb on --kryptondb-port.

Usage:
  probe_operator_errors.py --mongo-port 27099 --mongo9-port 27100 \\
      --kryptondb-port 27199 --out results/2026-12-06/operator-errors-raw.json
"""
from __future__ import annotations

import argparse
import datetime
import json

from bson import (Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex,
                  Timestamp)
from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "operator_errors_probe"
COLL = "c"

# Every BSON type a field can hold, and the way mongod names it in a
# write error. The names are measured, not assumed.
VALUES = [
    ("int", 1),
    ("long", Int64(1)),
    ("double", 1.5),
    ("decimal", Decimal128("1.5")),
    ("string", "x"),
    ("bool", True),
    ("null", None),
    ("object", {"a": 1}),
    ("array", [1, 2]),
    ("date", datetime.datetime(2020, 1, 1)),
    ("objectId", ObjectId()),
    ("binData", b"ab"),
    ("regex", Regex("a", "i")),
    ("timestamp", Timestamp(1, 1)),
    ("minKey", MinKey()),
    ("maxKey", MaxKey()),
    ("symbol", b"sym"),
    ("javascript", Code("function(){}")),
]


def build_cases():
    """The measured matrix: the type errors of the update modifiers."""
    out = []
    for tname, value in VALUES:
        out.append({"name": "push_type_%s" % tname, "kind": "update",
                    "seed": [{"_id": 1, "f": value}], "q": {"_id": 1},
                    "u": {"$push": {"f": 1}}})
        out.append({"name": "addtoset_type_%s" % tname, "kind": "update",
                    "seed": [{"_id": 1, "f": value}], "q": {"_id": 1},
                    "u": {"$addToSet": {"f": 1}}})
        out.append({"name": "inc_type_%s" % tname, "kind": "update",
                    "seed": [{"_id": 1, "f": value}], "q": {"_id": 1},
                    "u": {"$inc": {"f": 1}}})
    # the path the message names: $push names the whole path, $addToSet
    # names the last segment
    out.append({"name": "push_nested_path", "kind": "update",
                "seed": [{"_id": 1, "a": {"b": 5}}], "q": {"_id": 1},
                "u": {"$push": {"a.b": 1}}})
    out.append({"name": "addtoset_nested_path", "kind": "update",
                "seed": [{"_id": 1, "a": {"b": 5}}], "q": {"_id": 1},
                "u": {"$addToSet": {"a.b": 1}}})
    # the _id itself
    out.append({"name": "push_id", "kind": "update",
                "seed": [{"_id": 1}], "q": {"_id": 1},
                "u": {"$push": {"_id": 1}}})
    out.append({"name": "addtoset_id", "kind": "update",
                "seed": [{"_id": 1}], "q": {"_id": 1},
                "u": {"$addToSet": {"_id": 1}}})
    out.append({"name": "push_doc_id", "kind": "update",
                "seed": [{"_id": {"a": 1}}], "q": {"_id": {"a": 1}},
                "u": {"$push": {"_id": 1}}})
    # the carriers: the command that refuses names itself
    out.append({"name": "fam_push_type", "kind": "fam",
                "seed": [{"_id": 1, "f": 5}], "q": {"_id": 1},
                "u": {"$push": {"f": 1}}})
    out.append({"name": "bulkwrite_push_type", "kind": "bulkwrite",
                "seed": [{"_id": 1, "f": 5}], "q": {"_id": 1},
                "u": {"$push": {"f": 1}}})
    # The refusals of the update modifiers that the operator-error
    # mechanism does not touch: the argument-level errors and the
    # writes KryptonDB accepts that mongod refuses. They are measured
    # here so that they cannot be lost.
    out.append({"name": "push_each_not_an_array", "kind": "update",
                "seed": [{"_id": 1, "f": [1]}], "q": {"_id": 1},
                "u": {"$push": {"f": {"$each": 5}}}})
    out.append({"name": "addtoset_each_not_an_array", "kind": "update",
                "seed": [{"_id": 1, "f": [1]}], "q": {"_id": 1},
                "u": {"$addToSet": {"f": {"$each": 5}}}})
    out.append({"name": "pullall_argument_not_an_array", "kind": "update",
                "seed": [{"_id": 1, "f": [1]}], "q": {"_id": 1},
                "u": {"$pullAll": {"f": 5}}})
    out.append({"name": "pop_not_one_or_minus_one", "kind": "update",
                "seed": [{"_id": 1, "f": [1]}], "q": {"_id": 1},
                "u": {"$pop": {"f": 2}}})
    out.append({"name": "pop_value_not_a_number", "kind": "update",
                "seed": [{"_id": 1, "f": [1]}], "q": {"_id": 1},
                "u": {"$pop": {"f": "x"}}})
    out.append({"name": "bit_value_not_a_document", "kind": "update",
                "seed": [{"_id": 1, "f": 1}], "q": {"_id": 1},
                "u": {"$bit": {"f": 1}}})
    out.append({"name": "bit_argument_not_an_integer", "kind": "update",
                "seed": [{"_id": 1, "f": 1}], "q": {"_id": 1},
                "u": {"$bit": {"f": {"and": "x"}}}})
    out.append({"name": "currentdate_value_not_a_boolean", "kind": "update",
                "seed": [{"_id": 1, "f": 1}], "q": {"_id": 1},
                "u": {"$currentDate": {"f": 5}}})
    out.append({"name": "rename_target_not_a_string", "kind": "update",
                "seed": [{"_id": 1, "f": 1}], "q": {"_id": 1},
                "u": {"$rename": {"f": 5}}})
    out.append({"name": "unknown_modifier", "kind": "update",
                "seed": [{"_id": 1, "f": 1}], "q": {"_id": 1},
                "u": {"$bogus": {"a": 1}}})
    # the writes mongod refuses and KryptonDB accepts
    out.append({"name": "set_into_a_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$set": {"a.b": 1}}})
    out.append({"name": "inc_into_a_scalar", "kind": "update",
                "seed": [{"_id": 1, "a": 5}], "q": {"_id": 1},
                "u": {"$inc": {"a.b": 1}}})
    out.append({"name": "pull_with_an_unknown_condition", "kind": "update",
                "seed": [{"_id": 1, "f": [1, 2]}], "q": {"_id": 1},
                "u": {"$pull": {"f": {"$bogus": 2}}}})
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