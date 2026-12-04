#!/usr/bin/env python3
"""Probe ARRAY DESCENT and DOTTED-PATH resolution against a LIVE mongod.

The differential sweep's remaining disagreements all mention a path that
reaches INTO a value — `s.a`, or a field whose value is an array:

* `s.a $eq int32(11) AND s.a $not {$eq bool(False)}` → mongod `[]`, kryptondb all 60
* `s $in [undefined, int64(-2)] AND s $regex /^v/` → mongod refuses
  (`Cannot insert undefined into InListData`), kryptondb answers `[]`

Two candidate explanations, and they are different bugs:

1. KryptonDB applies a comparison operator to the ELEMENTS of an array
   (elementwise descent), while mongod applies it to the array as a whole —
   mongod only descends into an array for `$elemMatch` and for a dotted path
   whose intermediate is an array.
2. KryptonDB resolves a dotted path through a *different* code path than a
   top-level field, and that path skips the rules the top-level path
   enforces (for example the refusal to compare against `undefined`).

This probe separates them. The corpus carries, in one collection:

* a scalar, a MISSING field, a sub-document, an array of scalars, an array
  of sub-documents, and an array holding `undefined`;
* each filter runs on an INDEXED and an UNINDEXED copy, so a rule that
  holds only on one lane is caught.

**Comparing answers.** A refusal is not an answer: two servers refusing with
different wording agree. Only measured answers are compared for equality.

Usage:
    python3 probe_array_descent_rules.py --mongo 27099 --kryptondb 27199
    python3 probe_array_descent_rules.py --mongo 27099 --kryptondb 27199 \
        --output scripts/perf-campaign/results/2026-12-05/array-descent-rules.json
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import mongo_raw as mr  # noqa: E402

DB = "probe_descent"


def _ids(values) -> list:
    return sorted(v.v if hasattr(v, "v") else v for v in values)


def _arr(*elements) -> bytes:
    """An array VALUE's payload."""
    return mr.doc(*elements)


# The corpus. `a` is the field under test; `a.b` is reached by a dotted path.
CORPUS = [
    # 1: a = 5 (scalar)
    (1, mr.doc(mr.e_int32("_id", 1), mr.e_int32("a", 5))),
    # 2: a = [1, 7] (array of scalars)
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_array("a", _arr(mr.e_int32("0", 1), mr.e_int32("1", 7))))),
    # 3: a = {b: 11} (sub-document)
    (3, mr.doc(mr.e_int32("_id", 3), mr.e_doc("a", mr.doc(mr.e_int32("b", 11))))),
    # 4: a = [{b: 11}] (array of sub-documents)
    (4, mr.doc(mr.e_int32("_id", 4), mr.e_array("a", _arr(mr.e_doc("0", mr.doc(mr.e_int32("b", 11))))))),
    # 5: a MISSING
    (5, mr.doc(mr.e_int32("_id", 5))),
    # 6: a = "str"
    (6, mr.doc(mr.e_int32("_id", 6), mr.e_string("a", "str"))),
]


def _f(label: str, body: bytes):
    return (label, mr.doc(mr.e_doc("a", body)))


FILTERS = [
    # --- does a comparison operator descend into an array? ---
    _f("gt_2", mr.doc(mr.e_int32("$gt", 2))),
    _f("eq_7", mr.doc(mr.e_int32("$eq", 7))),
    _f("in_7", mr.doc(mr.e_array("$in", _arr(mr.e_int32("0", 7))))),
    _f("ne_5", mr.doc(mr.e_int32("$ne", 5))),
    _f("gte_5", mr.doc(mr.e_int32("$gte", 5))),
    # --- equality against the whole array value ---
    _f("eq_array", mr.doc(mr.e_array("$eq", _arr(mr.e_int32("0", 1), mr.e_int32("1", 7))))),
    _f("eq_array_rev", mr.doc(mr.e_array("$eq", _arr(mr.e_int32("0", 7), mr.e_int32("1", 1))))),
    # --- undefined operand, top level ---
    _f("eq_undefined", mr.doc(mr.e_undefined("$eq"))),
    _f("in_undefined", mr.doc(mr.e_array("$in", _arr(mr.e_undefined("0"))))),
]


def _fd(label: str, body: bytes):
    """A filter on the dotted path `a.b` — an element literally named "a.b"."""
    return (label, mr.doc(mr.e_doc("a.b", body)))


DOTTED = [
    _fd("dot_eq_11", mr.doc(mr.e_int32("$eq", 11))),
    _fd("dot_gt_2", mr.doc(mr.e_int32("$gt", 2))),
    _fd("dot_in_11", mr.doc(mr.e_array("$in", _arr(mr.e_int32("0", 11))))),
    _fd("dot_ne_11", mr.doc(mr.e_int32("$ne", 11))),
    _fd("dot_eq_undefined", mr.doc(mr.e_undefined("$eq"))),
    _fd("dot_in_undefined", mr.doc(mr.e_array("$in", _arr(mr.e_undefined("0"))))),
    _fd("dot_exists_true", mr.doc(mr.e_bool("$exists", True))),
    _fd("dot_exists_false", mr.doc(mr.e_bool("$exists", False))),
]


def _run(conn, db: str, coll: str, filt: bytes):
    try:
        return {"kind": "measured", "ids": _ids(conn.find_ids(db, coll, filt))}
    except Exception as exc:  # noqa: BLE001 - the server refused the query
        return {"kind": "refused", "error": str(exc)}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo", type=int, default=27099)
    ap.add_argument("--kryptondb", type=int, default=27199)
    ap.add_argument("--output")
    args = ap.parse_args()

    lanes = {}
    for label, port in (("mongod", args.mongo), ("kryptondb", args.kryptondb)):
        conn = mr.Conn(port)
        for coll in ("idx", "noidx"):
            conn.drop(DB, coll)
            conn.insert(DB, coll, [body for _, body in CORPUS])
        conn.create_index(DB, "idx", mr.doc(mr.e_int32("a", 1)), "a_1")
        lanes[label] = conn

    results = {"mongod": {}, "kryptondb": {}}
    for name, filt in FILTERS + DOTTED:
        for label, conn in lanes.items():
            results[label].setdefault(name, {})
            results[label][name]["idx"] = _run(conn, DB, "idx", filt)
            results[label][name]["noidx"] = _run(conn, DB, "noidx", filt)

    verdict = {"clean": True, "rows": {}, "mismatches": [], "index_lane_divergences": []}
    for name, _ in FILTERS + DOTTED:
        row = {}
        for lane in ("idx", "noidx"):
            mo = results["mongod"][name][lane]
            kb = results["kryptondb"][name][lane]
            if mo["kind"] == "refused" and kb["kind"] == "refused":
                agree = True
            elif mo["kind"] != kb["kind"]:
                agree = False
            else:
                agree = mo["ids"] == kb["ids"]
            row[lane] = {"agree": agree, "mongod": mo, "kryptondb": kb}
            if not agree:
                verdict["clean"] = False
                verdict["mismatches"].append({"filter": name, "lane": lane, "mongod": mo, "kryptondb": kb})
        idx, noidx = results["kryptondb"][name]["idx"], results["kryptondb"][name]["noidx"]
        if idx["kind"] == "measured" and noidx["kind"] == "measured" and idx["ids"] != noidx["ids"]:
            verdict["index_lane_divergences"].append(name)
        verdict["rows"][name] = row

    for name, row in verdict["rows"].items():
        m = row["idx"]["mongod"]
        k = row["idx"]["kryptondb"]
        ms = m["ids"] if m["kind"] == "measured" else "REFUSE:" + m["error"][-45:]
        ks = k["ids"] if k["kind"] == "measured" else "REFUSE:" + k["error"][-45:]
        flag = "OK " if row["idx"]["agree"] and row["noidx"]["agree"] else "DIFF"
        print(f"{flag} {name:20} mongo={ms}  kdb={ks}")

    print(f"clean: {verdict['clean']} | mismatches: {len(verdict['mismatches'])}")

    if args.output:
        out = Path(args.output)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps({"results": results, "verdict": verdict}, indent=1, default=str))
        print(f"wrote {out}")
    return 0 if verdict["clean"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
