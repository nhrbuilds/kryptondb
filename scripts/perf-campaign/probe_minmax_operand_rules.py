#!/usr/bin/env python3
"""Probe MinKey/MaxKey (and `undefined`) as QUERY OPERANDS against a LIVE mongod.

The differential sweep (`diff_random.py`) kept disagreeing with mongod on
filters that mention MinKey or MaxKey, and the disagreements did not fit one
rule:

* `s $all [maxKey] AND s $ne minKey`   → mongod `[5]`, kryptondb all 60 docs
* `s $in [maxKey, null]`                → mongod `[5]`, kryptondb all 60 docs
* `s $lt maxKey AND s $ne minKey`       → mongod `[]`,  kryptondb all 60 docs

KryptonDB's `cmp_coll` treats a MinKey/MaxKey **operand** as a global
extreme, so an operand that names one matches everything. mongod's rule is
narrower, and this probe measures it instead of guessing it:

* is a MinKey/MaxKey operand a LITERAL VALUE (matching only a document whose
  value is literally MinKey/MaxKey), or a GLOBAL EXTREME?
* does that differ between the equality family (`$eq`, `$ne`, `$in`, `$nin`,
  `$all`) and the range family (`$lt`, `$lte`, `$gt`, `$gte`)?
* what does mongod do with an `undefined` OPERAND — answer or refuse?

The corpus carries MinKey, MaxKey, null, an int, a string and a MISSING
field in one collection, and every filter runs on an INDEXED and an
UNINDEXED copy, so a rule that holds only on one lane is caught.

**Comparing answers.** A refusal is not an answer: two servers refusing with
different wording agree. Only measured answers are compared for equality.

Usage:
    python3 probe_minmax_operand_rules.py --mongo 27099 --kryptondb 27199
    python3 probe_minmax_operand_rules.py --mongo 27099 --kryptondb 27199 \
        --output scripts/perf-campaign/results/2026-12-05/minmax-operand-rules.json
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import mongo_raw as mr  # noqa: E402

DB = "probe_minmax"


def _ids(values) -> list:
    out = []
    for v in values:
        out.append(v.v if hasattr(v, "v") else v)
    return sorted(out)


# The corpus: one document per interesting value of the field `a`, plus a
# document with no `a` at all.
CORPUS = [
    (1, mr.doc(mr.e_int32("_id", 1), mr.e_int32("a", 5))),
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_string("a", "str"))),
    (3, mr.doc(mr.e_int32("_id", 3), mr.e_null("a"))),
    (4, mr.doc(mr.e_int32("_id", 4), mr.e_minkey("a"))),
    (5, mr.doc(mr.e_int32("_id", 5), mr.e_maxkey("a"))),
    (6, mr.doc(mr.e_int32("_id", 6))),
]

# Each filter is (label, filter-document-bytes).
def _f(label: str, body: bytes):
    return (label, mr.doc(mr.e_doc("a", body)))


FILTERS = [
    # --- equality family: is an extreme a literal or a global extreme? ---
    _f("eq_minkey", mr.doc(mr.e_minkey("$eq"))),
    _f("eq_maxkey", mr.doc(mr.e_maxkey("$eq"))),
    _f("ne_minkey", mr.doc(mr.e_minkey("$ne"))),
    _f("ne_maxkey", mr.doc(mr.e_maxkey("$ne"))),
    _f("in_minmax", mr.doc(mr.e_array("$in", mr.doc(mr.e_minkey("0"), mr.e_maxkey("1"))))),
    _f("nin_minmax", mr.doc(mr.e_array("$nin", mr.doc(mr.e_minkey("0"), mr.e_maxkey("1"))))),
    _f("in_maxkey_null", mr.doc(mr.e_array("$in", mr.doc(mr.e_maxkey("0"), mr.e_null("1"))))),
    _f("all_minkey", mr.doc(mr.e_array("$all", mr.doc(mr.e_minkey("0"))))),
    _f("all_maxkey", mr.doc(mr.e_array("$all", mr.doc(mr.e_maxkey("0"))))),
    # --- range family ---
    _f("lt_minkey", mr.doc(mr.e_minkey("$lt"))),
    _f("lte_minkey", mr.doc(mr.e_minkey("$lte"))),
    _f("gt_minkey", mr.doc(mr.e_minkey("$gt"))),
    _f("gte_minkey", mr.doc(mr.e_minkey("$gte"))),
    _f("lt_maxkey", mr.doc(mr.e_maxkey("$lt"))),
    _f("lte_maxkey", mr.doc(mr.e_maxkey("$lte"))),
    _f("gt_maxkey", mr.doc(mr.e_maxkey("$gt"))),
    _f("gte_maxkey", mr.doc(mr.e_maxkey("$gte"))),
    # --- null, for reference ---
    _f("eq_null", mr.doc(mr.e_null("$eq"))),
    _f("ne_null", mr.doc(mr.e_null("$ne"))),
    _f("in_null", mr.doc(mr.e_array("$in", mr.doc(mr.e_null("0"))))),
    # --- $not ---
    _f("not_eq_minkey", mr.doc(mr.e_doc("$not", mr.doc(mr.e_minkey("$eq"))))),
    _f("not_eq_maxkey", mr.doc(mr.e_doc("$not", mr.doc(mr.e_maxkey("$eq"))))),
    _f("not_eq_null", mr.doc(mr.e_doc("$not", mr.doc(mr.e_null("$eq"))))),
    _f("not_gte_null", mr.doc(mr.e_doc("$not", mr.doc(mr.e_null("$gte"))))),
    _f("not_lt_null", mr.doc(mr.e_doc("$not", mr.doc(mr.e_null("$lt"))))),
    _f("not_eq_bool_false", mr.doc(mr.e_doc("$not", mr.doc(mr.e_bool("$eq", False))))),
    # --- $exists ---
    _f("exists_true", mr.doc(mr.e_bool("$exists", True))),
    _f("exists_false", mr.doc(mr.e_bool("$exists", False))),
    # --- undefined as an OPERAND: answer or refuse? ---
    _f("eq_undefined", mr.doc(mr.e_undefined("$eq"))),
    _f("ne_undefined", mr.doc(mr.e_undefined("$ne"))),
    _f("lt_undefined", mr.doc(mr.e_undefined("$lt"))),
    _f("gt_undefined", mr.doc(mr.e_undefined("$gt"))),
    _f("in_undefined", mr.doc(mr.e_array("$in", mr.doc(mr.e_undefined("0"))))),
    _f("all_undefined", mr.doc(mr.e_array("$all", mr.doc(mr.e_undefined("0"))))),
    _f("not_eq_undefined", mr.doc(mr.e_doc("$not", mr.doc(mr.e_undefined("$eq"))))),
]


def _run(conn, db: str, coll: str, filt: bytes):
    try:
        ids = _ids(conn.find_ids(db, coll, filt))
        return {"kind": "measured", "ids": ids}
    except Exception as exc:  # noqa: BLE001 - the server refused the query
        return {"kind": "refused", "error": str(exc)}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo", type=int, default=27099)
    ap.add_argument("--kryptondb", type=int, default=27199)
    ap.add_argument("--output")
    args = ap.parse_args()

    coll = "c"
    servers = {}
    for label, port in (("mongod", args.mongo), ("kryptondb", args.kryptondb)):
        conn = mr.Conn(port)
        conn.drop(DB, coll)
        conn.insert(DB, coll, [body for _, body in CORPUS])
        conn.create_index(DB, coll, mr.doc(mr.e_int32("a", 1)), "a_1")
        servers[label] = conn

    results = {"mongo": {}, "kryptondb": {}}
    # The indexed and unindexed lanes are separate collections; `noidx` has
    # no index at all, `idx` has one on `a`.
    lanes = {}
    for label, port in (("mongod", args.mongo), ("kryptondb", args.kryptondb)):
        conn = mr.Conn(port)
        conn.drop(DB, "idx")
        conn.drop(DB, "noidx")
        conn.insert(DB, "idx", [body for _, body in CORPUS])
        conn.insert(DB, "noidx", [body for _, body in CORPUS])
        conn.create_index(DB, "idx", mr.doc(mr.e_int32("a", 1)), "a_1")
        lanes[label] = conn

    for name, filt in FILTERS:
        row = {}
        for label, conn in lanes.items():
            row[label] = {
                "idx": _run(conn, DB, "idx", filt),
                "noidx": _run(conn, DB, "noidx", filt),
            }
        results["mongo"][name] = row["mongod"]
        results["kryptondb"][name] = row["kryptondb"]

    verdict = {"clean": True, "rows": {}, "mismatches": [], "index_lane_divergences": []}
    for name, _ in FILTERS:
        row = {}
        for lane in ("idx", "noidx"):
            mo = results["mongo"][name][lane]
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
            if (
                results["kryptondb"][name]["idx"]["kind"] == "measured"
                and results["kryptondb"][name]["noidx"]["kind"] == "measured"
                and results["kryptondb"][name]["idx"]["ids"] != results["kryptondb"][name]["noidx"]["ids"]
            ):
                verdict["index_lane_divergences"].append(name)
        verdict["rows"][name] = row

    print(json.dumps(verdict, indent=1, default=str))
    print(f"clean: {verdict['clean']} | mismatches: {len(verdict['mismatches'])}")
    for m in verdict["mismatches"]:
        print(f"  MISMATCH {m['filter']} [{m['lane']}]: mongod={m['mongod']} kryptondb={m['kryptondb']}")

    if args.output:
        out = Path(args.output)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps({"results": results, "verdict": verdict}, indent=1, default=str))
        print(f"wrote {out}")
    return 0 if verdict["clean"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
