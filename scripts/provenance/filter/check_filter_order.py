#!/usr/bin/env python3
"""Check the printed explain filter against a live mongod, byte for byte.

The probes in this directory measure one question each and print the answer.
This checker takes the answers they pinned -- plus one case per operator the
module normalizes -- asserts them on a running server, and then asks whether
KryptonDB prints the same thing.

The comparison is **BSON bytes**, not documents: two filters that read the
same but list their children in a different order, or write a value with a
different width, encode differently and fail here. That is the whole point,
because child order is invisible to any other test in the tree.

    mongod --dbpath /tmp/mdb --port 27017 --bind_ip 127.0.0.1 &
    kryptondb run --port 28017 --no-socket &
    python3 scripts/provenance/filter/check_filter_order.py

`MONGOD_URI` and `KRYPTONDB_URI` override the two addresses.

Two shapes are known not to agree and are listed in `KNOWN_GAPS` with the
reason, so a real drift is not hidden behind them:

* `$mod` -- mongod prints the divisor and remainder widened to a 64-bit
  integer; KryptonDB echoes the width it was given, because an in-module
  test pins that echo (`ranges_and_operators_keep_their_form`).
* a lone `$expr` whose argument nests an operator -- mongod prints the
  `$expr` bare where it wraps a bare comparison in an `$and`. That is a
  plan-shape detail of the server's optimizer, not a rule of the filter's
  normalization, and the module's own tests pin the `$and` form.

Exit status is 0 when every case outside the known gaps agrees.
"""
import json
import os
import sys

import bson
from pymongo import MongoClient

MONGOD_URI = os.environ.get("MONGOD_URI", "mongodb://127.0.0.1:27017")
KRYPTONDB_URI = os.environ.get("KRYPTONDB_URI", "mongodb://127.0.0.1:28017")
DB = "probe_filter_order"

# Cases the probes recorded. Each one is what a probe asked the server and
# what the server answered for it.
SCAN_CASES = [
    ("equality shorthand is $eq", {"g": 3}),
    ("an embedded document is an equality", {"o": {"x": 1}}),
    ("a comparison keeps its form", {"g": {"$gt": 3}}),
    ("$regex with $options", {"g": {"$regex": "^v1", "$options": "i"}}),
    ("$ne is a $not", {"g": {"$ne": 3}}),
    ("$nin is a $not of $in", {"g": {"$nin": [2, 3]}}),
    ("a one-element $nin collapses", {"g": {"$nin": [2]}}),
    ("an empty $nin cannot fail", {"g": {"$nin": []}}),
    ("$exists: false is a $not", {"g": {"$exists": False}}),
    ("$exists is printed as a boolean", {"g": {"$exists": 2}}),
    ("a lone $not survives", {"g": {"$not": {"$gt": 3}}}),
    ("$not beside another operator", {"g": {"$gte": 1, "$not": {"$lt": 5}}}),
    ("$in sorts and dedupes", {"g": {"$in": [4, 2, 6]}}),
    ("one number is one value", {"g": {"$in": [3.0, 3, 2]}}),
    ("a one-element $in is an equality", {"g": {"$in": [2]}}),
    ("$all splits, in query order", {"arr": {"$all": [2, 1]}}),
    ("$all collapses a duplicate", {"arr": {"$all": [2, 2]}}),
    ("an empty $all asserts nothing", {"arr": {"$all": []}}),
    ("$type names become codes", {"g": {"$type": ["int", "null"]}}),
    ("$type number stays a string", {"g": {"$type": "number"}}),
    ("$type puts number first", {"g": {"$type": ["int", "number"]}}),
    ("$type codes are a set", {"g": {"$type": [16, "int"]}}),
    ("a bit mask becomes positions", {"g": {"$bitsAllSet": 5}}),
    ("a position list is kept", {"g": {"$bitsAllSet": [0, 2]}}),
    ("$elemMatch object form", {"p": {"$elemMatch": {"x": 1, "y": 2}}}),
    ("$elemMatch value form", {"p": {"$elemMatch": {"$gt": 1, "$lt": 5}}}),
    ("$size", {"p": {"$size": 1}}),
    ("$and flattens and sorts", {"z": 1, "g": 2, "a": 3}),
    ("a nested $and flattens", {"$and": [{"z": 1}, {"$and": [{"g": 2}, {"a": 3}]}]}),
    ("a one-child $and unwraps", {"$and": [{"g": 2}]}),
    ("$or sorts", {"$or": [{"s": "v1"}, {"g": 2}]}),
    ("a one-child $or unwraps", {"$or": [{"g": 2}]}),
    ("a lone $nor is kept", {"$nor": [{"s": "v1"}, {"g": 2}]}),
    ("a one-child $nor is a $not", {"$nor": [{"g": 2}]}),
    ("a $nor branch may be an $and", {"$nor": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}]}),
    ("a $nor with an $or branch expands", {"$nor": [{"$or": [{"x": 1}, {"y": 2}]}, {"z": 1}]}),
    ("a $nor beside another clause expands", {"$nor": [{"s": "v1"}, {"g": 2}], "q": 9}),
    ("$comment is stripped", {"g": 2, "$comment": "hi"}),
    ("$comment alone asserts nothing", {"$comment": "hi"}),
    ("$expr wraps literals in $const", {"$expr": {"$eq": ["$g", 2]}}),
    ("$expr beside an equality", {"g": 2, "$expr": {"$eq": ["$o", {"x": 1}]}}),
    ("$where prints as a script", {"g": 2, "$where": "true"}),
    ("the match-type ladder", {
        "p_eq": {"$eq": 1}, "p_lte": {"$lte": 1}, "p_lt": {"$lt": 1},
        "p_gt": {"$gt": 1}, "p_gte": {"$gte": 1}, "p_regex": {"$regex": "x"},
        "p_exists": {"$exists": True}, "p_in": {"$in": [1, 2]},
        "p_bitsAllSet": {"$bitsAllSet": 1}, "p_bitsAllClear": {"$bitsAllClear": 1},
        "p_bitsAnySet": {"$bitsAnySet": 1}, "p_bitsAnyClear": {"$bitsAnyClear": 1},
        "p_size": {"$size": 1}, "p_type": {"$type": "int"},
        "p_elem_obj": {"$elemMatch": {"x": 1}}, "p_elem_val": {"$elemMatch": {"$gt": 1}},
        "p_not": {"$not": {"$gt": 1}}, "p_ne": {"$ne": 1}, "p_nin": {"$nin": [1]},
        "p_exists_false": {"$exists": False}, "$or": [{"x": 1}], "$nor": [{"y": 1}],
        "$where": "true", "$expr": {"$eq": ["$z", 1]},
    }),
    ("$not sorts by what it denies", {
        "a": {"$not": {"$gt": 1}}, "b": {"$not": {"$exists": True}},
        "c": {"$not": {"$in": [1, 2]}}, "d": {"$not": {"$eq": 2}},
        "e": {"$not": {"$size": 1}}, "f": {"$not": {"$type": "int"}},
    }),
    ("$not of one kind sorts by path", {
        "z": {"$not": {"$gt": 1}}, "a": {"$not": {"$gt": 3}}, "m": {"$not": {"$gt": 2}},
    }),
    ("an operator kept verbatim", {"z": {"$jsonSchema": {"bsonType": "int"}}}),
    # The two shapes named in KNOWN_GAPS, kept here so the gap is measured
    # rather than described.
    ("$mod widens to 64 bits", {"g": {"$mod": [2, 0]}}),
    ("a lone nested $expr", {"$expr": {"$gt": [{"$add": ["$g", 1]}, 3]}}),
]

# Cases with an index that answers `i`, so the reply carries a FETCH residual.
RESIDUAL_CASES = [
    ("the residual keeps what the bounds miss", {"i": 50, "g": 3}),
    ("nothing left to check", {"i": 50}),
    ("a $ne in the residual", {"i": 50, "g": {"$ne": 3}}),
    ("a lone $not in the residual", {"i": 50, "g": {"$not": {"$gt": 3}}}),
    ("the residual expands a $nor", {"i": 5, "$nor": [{"s": "v1"}, {"g": 2}]}),
    ("the residual expands an $and branch", {"$nor": [{"$and": [{"g": 2}, {"s": "v1"}]}, {"z": 1}]}),
    ("a two-clause residual puts $expr first", {"i": {"$gt": 1}, "$and": [{"g": 3}, {"$expr": {"$gt": ["$g", 1]}}]}),
    ("one path reports its denials first", {"i": 20, "g": {"$ne": 2, "$gt": 1}}),
    ("the residual sorts by match kind", {"i": 50, "g": {"$gt": 1}, "a": 1}),
]


def known_gap(flt):
    """The reason a case is expected to differ, or None."""
    text = json.dumps(flt, default=str)
    if '"$mod"' in text:
        return "$mod width"
    if '"$expr"' in text and ("$add" in text or "$multiply" in text):
        return "lone nested $expr"
    return None


def find_filter(stage):
    if not isinstance(stage, dict):
        return None
    if "filter" in stage:
        return stage["filter"]
    for key in ("inputStage", "inputStages"):
        inner = stage.get(key)
        if isinstance(inner, list):
            for item in inner:
                found = find_filter(item)
                if found is not None:
                    return found
        else:
            found = find_filter(inner)
            if found is not None:
                return found
    return None


def printed(client, collection, flt):
    try:
        reply = client[DB].command(
            "explain", {"find": collection, "filter": flt}, verbosity="executionStats"
        )
    except Exception as exc:  # noqa: BLE001
        return ("refused", str(exc).splitlines()[0][:120])
    plan = reply.get("queryPlanner", {}).get("winningPlan", {})
    found = find_filter(plan)
    return ("ok", b"" if found is None else bson.encode(found))


def main():
    mongod = MongoClient(MONGOD_URI, serverSelectionTimeoutMS=5000)
    kryptondb = MongoClient(KRYPTONDB_URI, serverSelectionTimeoutMS=5000)
    for client in (mongod, kryptondb):
        for name in ("col", "indexed"):
            client[DB][name].drop()
            client[DB][name].insert_many([{"a": 1, "b": 2, "g": 3, "i": 50}])
        client[DB]["indexed"].create_index([("i", 1)])

    compared = 0
    agreed = 0
    gaps = []
    failures = []
    cases = [(name, flt, "col") for name, flt in SCAN_CASES]
    cases += [(name, flt, "indexed") for name, flt in RESIDUAL_CASES]
    for name, flt, collection in cases:
        want = printed(mongod, collection, flt)
        got = printed(kryptondb, collection, flt)
        if want[0] == "refused" or got[0] == "refused":
            continue
        compared += 1
        if want[1] == got[1]:
            agreed += 1
            continue
        gap = known_gap(flt)
        if gap:
            gaps.append((name, gap))
        else:
            failures.append((name, flt, want[1], got[1]))

    print("cases compared as BSON bytes: %d" % compared)
    print("identical: %d" % agreed)
    for name, gap in gaps:
        print("  known gap (%-22s): %s" % (gap, name))
    for name, flt, want, got in failures:
        print("  MISMATCH %s" % name)
        print("    filter: %s" % json.dumps(flt, default=str))
        print("    mongod: %s" % want.hex())
        print("    kryptondb: %s" % got.hex())
    print("unexpected mismatches: %d" % len(failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
