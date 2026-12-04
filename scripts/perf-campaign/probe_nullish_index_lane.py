#!/usr/bin/env python3
"""Probe the nullish index lane and mongod's sort order for undefined/null/missing.

Two questions, both asked against a LIVE mongod 8.3.9 and the same server:

1. **Does the index lane over-fetch on a nullish predicate?** KryptonDB's
   matcher now treats `undefined` and `null` as DIFFERENT values (probed with a
   raw OP_MSG client — mongosh serialises JavaScript `undefined` as BSON null,
   so no shell probe can reach it). The index lane, however, still expands a
   nullish predicate to BOTH index keys (`null_undef_keys()`), because it was
   written when the matcher treated the two alike. If the index lane's
   candidate set is not re-checked against the matcher, `{a: null}` would
   return documents holding an explicit `undefined` — a wrong answer.

   So: every query is run twice, once on an INDEXED collection and once on an
   UNINDEXED collection. If the two answers differ, the index lane is
   returning something the matcher would not. Both are compared against
   mongod.

2. **What is mongod's `$sort` order for `undefined` vs `null` vs missing?**
   `expression.rs` says a missing path "sorts STRICTLY BELOW `null`";
   `sort_byte_lane.rs` says "undefined ties null" and a missing field "sorts
   as null". Those cannot both be true. Only mongod can settle it.

The corpus is built with a raw OP_MSG client because `undefined` cannot be
stored or queried from mongosh.

**Comparing answers.** A refusal is NOT an answer: mongod and KryptonDB refuse
the undefined OPERAND with their own wording, and comparing that wording would
manufacture a mismatch out of two agreeing refusals. So every result is
classified as either a *measured answer* or a *refusal*, and only measured
answers are compared for equality. Two refusals agree with each other; a
refusal and an answer do not.

Usage:
    python3 probe_nullish_index_lane.py --mongo 27099 --kryptondb 27199
    python3 probe_nullish_index_lane.py --mongo 27099 --kryptondb 27199 \
        --output scripts/perf-campaign/results/2026-12-05/nullish-index-lane.json
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import mongo_raw as mr  # noqa: E402

DB = "probe_nullish"

# The corpus. `undefined` and `null` are distinct BSON types; id 3 has NO `a`
# field at all, so it is the "missing" case.
CORPUS = [
    (1, mr.doc(mr.e_int32("_id", 1), mr.e_undefined("a"))),
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_null("a"))),
    (3, mr.doc(mr.e_int32("_id", 3))),  # missing `a`
    (4, mr.doc(mr.e_int32("_id", 4), mr.e_int32("a", 7))),
]

# The SAME three values, inserted in the OPPOSITE order.
#
# This is what makes the sort question decidable. With CORPUS the insertion
# order (undefined, null, missing) already agrees with the strict order
# `undefined < null < missing`, so a server that TIES all three and keeps the
# insertion order answers identically — the two hypotheses are
# indistinguishable. With CORPUS_REVERSED the insertion order (missing, null,
# undefined) is the REVERSE of the strict order, so:
#
#   strict order  -> undefined, null, missing  -> ids 3, 2, 1
#   all tied      -> insertion order            -> ids 1, 2, 3
#
# The two answers differ, so the probe can tell them apart.
CORPUS_REVERSED = [
    (1, mr.doc(mr.e_int32("_id", 1))),  # missing `a`
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_null("a"))),
    (3, mr.doc(mr.e_int32("_id", 3), mr.e_undefined("a"))),
    (4, mr.doc(mr.e_int32("_id", 4), mr.e_int32("a", 7))),
]

# Filters, in the order the probe runs them.
FILTERS = [
    ("eq_null", mr.doc(mr.e_null("a"))),
    ("eq_undefined", mr.doc(mr.e_undefined("a"))),
    ("ne_null", mr.doc(mr.e_doc("a", mr.doc(mr.e_null("$ne"))))),
    ("ne_undefined", mr.doc(mr.e_doc("a", mr.doc(mr.e_undefined("$ne"))))),
    ("in_null", mr.doc(mr.e_doc("a", mr.doc(mr.arr("$in", mr.e_null("0")))))),
    ("nin_null", mr.doc(mr.e_doc("a", mr.doc(mr.arr("$nin", mr.e_null("0")))))),
    ("exists_true", mr.doc(mr.e_doc("a", mr.doc(mr.e_bool("$exists", True))))),
    ("exists_false", mr.doc(mr.e_doc("a", mr.doc(mr.e_bool("$exists", False))))),
]

# The code mongod uses for "cannot compare to undefined".
_REFUSAL_CODE = re.compile(r"\((\d+),\s*'")


def refusal(detail):
    """A refusal, with the server's error code when the message carries one."""
    m = _REFUSAL_CODE.search(detail)
    return {"refusal": True, "code": int(m.group(1)) if m else None, "detail": detail}


def is_refusal(v):
    return isinstance(v, dict) and v.get("refusal") is True


def _safe(fn, *args):
    """Run `fn`, returning either its value or a refusal record."""
    try:
        return fn(*args)
    except RuntimeError as exc:
        return refusal(str(exc))


def _count_pipeline(filt):
    """The two-stage pipeline a driver's `count_documents` sends:
    `[{$match: <filt>}, {$count: "n"}]`.

    Each stage is a DOCUMENT, so each is an array element of type 0x03 keyed
    "0", "1", ... — not a raw stage document."""
    stage_match = mr.doc(mr.e_doc("$match", filt))
    stage_count = mr.doc(mr.e_string("$count", "n"))
    return mr.arr_items(mr.e_doc("0", stage_match), mr.e_doc("1", stage_count))


def _count_cmd(conn, coll, filt):
    """`count` command; mongod 8 still answers it, but fall back to the
    aggregation form when the command refuses."""
    try:
        return conn.count(DB, coll, filt)
    except RuntimeError as exc:
        first = refusal(str(exc))
    try:
        out = conn.aggregate(DB, coll, _count_pipeline(filt))
    except RuntimeError as exc:
        return refusal(str(exc))
    if not out:
        return 0
    n = out[0].v.get("n")
    return n.v if isinstance(n, mr.V) else 0


def _count_documents(conn, coll, filt):
    """`countDocuments` — the aggregation form every driver sends."""
    try:
        out = conn.aggregate(DB, coll, _count_pipeline(filt))
    except RuntimeError as exc:
        return refusal(str(exc))
    if not out:
        return 0
    n = out[0].v.get("n")
    return n.v if isinstance(n, mr.V) else 0


def run_server(port, label):
    """Seed, then measure every filter on an indexed and an unindexed copy."""
    out = {"port": port, "label": label, "detail": {}}
    with mr.Conn(port) as conn:
        for coll in ("idx", "noidx"):
            conn.drop(DB, coll)
        conn.insert(DB, "noidx", [d for _, d in CORPUS])
        conn.insert(DB, "idx", [d for _, d in CORPUS])
        conn.create_index(DB, "idx", mr.doc(mr.e_int32("a", 1)), "a_1")

        for name, filt in FILTERS:
            entry = {}
            for coll in ("idx", "noidx"):
                entry[coll] = {
                    "find": _safe(conn.find_ids, DB, coll, filt),
                    "count": _safe(_count_cmd, conn, coll, filt),
                    "countDocuments": _safe(_count_documents, conn, coll, filt),
                }
            out["detail"][name] = entry

        # ---- the sort probe ------------------------------------------------
        # Run over BOTH corpora: the forward one cannot separate a strict
        # order from a tie, the reversed one can.
        sort_asc = mr.doc(mr.e_int32("a", 1))
        sort_desc = mr.doc(mr.e_int32("a", -1))
        out["sort"] = {
            "idx_asc": _safe(conn.find_ids, DB, "idx", mr.doc(), sort_asc),
            "noidx_asc": _safe(conn.find_ids, DB, "noidx", mr.doc(), sort_asc),
            "idx_desc": _safe(conn.find_ids, DB, "idx", mr.doc(), sort_desc),
            "noidx_desc": _safe(conn.find_ids, DB, "noidx", mr.doc(), sort_desc),
        }
        out["sort_values_asc"] = _sorted_values(conn, "idx", sort_asc)
        out["sort_values_desc"] = _sorted_values(conn, "idx", sort_desc)

        # The reversed corpus, in its own collection — once unindexed and once
        # indexed, so the two sort LANES are told apart as well as the two
        # hypotheses.
        conn.drop(DB, "rev")
        conn.drop(DB, "rev_idx")
        conn.insert(DB, "rev", [d for _, d in CORPUS_REVERSED])
        conn.insert(DB, "rev_idx", [d for _, d in CORPUS_REVERSED])
        conn.create_index(DB, "rev_idx", mr.doc(mr.e_int32("a", 1)), "a_1")
        out["sort_reversed"] = {
            "asc": _safe(conn.find_ids, DB, "rev", mr.doc(), sort_asc),
            "desc": _safe(conn.find_ids, DB, "rev", mr.doc(), sort_desc),
            "values_asc": _sorted_values(conn, "rev", sort_asc),
            "values_desc": _sorted_values(conn, "rev", sort_desc),
            "asc_indexed": _safe(conn.find_ids, DB, "rev_idx", mr.doc(), sort_asc),
            "desc_indexed": _safe(conn.find_ids, DB, "rev_idx", mr.doc(), sort_desc),
            "values_asc_indexed": _sorted_values(conn, "rev_idx", sort_asc),
            "values_desc_indexed": _sorted_values(conn, "rev_idx", sort_desc),
        }

        for coll in ("idx", "noidx", "rev", "rev_idx"):
            conn.drop(DB, coll)
    return out


def _sorted_values(conn, coll, sort):
    """The `a` value of every document, in sort order, type-faithful."""
    try:
        docs = conn.find_docs(DB, coll, mr.doc(), sort)
    except RuntimeError as exc:
        return refusal(str(exc))
    out = []
    for d in docs:
        v = d.v.get("a")
        if v is None:
            out.append("<missing>")
        else:
            out.append(v.name if isinstance(v, mr.V) else str(v))
    return out


def _agree(a, b):
    """Do two results agree? Refusals agree with refusals; answers agree only
    when equal. A refusal never agrees with an answer."""
    if is_refusal(a) and is_refusal(b):
        return True
    if is_refusal(a) or is_refusal(b):
        return False
    return a == b


def _classify(v):
    return "refusal" if is_refusal(v) else "measured"


def _json_default(o):
    """`mongo_raw.V` values keep their type, and the type is the point here:
    an `undefined` and a `null` must not collapse into the same JSON."""
    if isinstance(o, mr.V):
        return {"type": o.name, "value": o.v}
    return str(o)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo", type=int, default=27099)
    ap.add_argument("--kryptondb", type=int, default=27199)
    ap.add_argument("--output")
    args = ap.parse_args()

    result = {"corpus": ["undefined", "null", "missing", "int"]}
    result["mongo"] = run_server(args.mongo, "mongod")
    result["kryptondb"] = run_server(args.kryptondb, "kryptondb")
    result["verdict"] = compare(result)

    text = json.dumps(result, indent=2, sort_keys=True, default=_json_default)
    if args.output:
        outp = Path(args.output)
        outp.parent.mkdir(parents=True, exist_ok=True)
        outp.write_text(text + "\n")
        print(f"wrote {outp}")
    else:
        print(text)


def compare(r):
    """Three checks, each reported with the measured/refused split."""
    v = {
        "index_lane_divergences": [],
        "mongo_mismatches": [],
        "refusals": [],
        "rows": {},
        "sort": {},
    }

    # 1. kryptondb's indexed answer vs its own unindexed answer, per server.
    for server in ("mongo", "kryptondb"):
        for name, entry in r[server].get("detail", {}).items():
            for kind in ("find", "count", "countDocuments"):
                indexed = entry["idx"][kind]
                unindexed = entry["noidx"][kind]
                if not _agree(indexed, unindexed):
                    v["index_lane_divergences"].append(
                        {"server": server, "filter": name, "kind": kind,
                         "indexed": indexed, "unindexed": unindexed}
                    )

    # 2. kryptondb vs mongod, server to server, on the UNINDEXED collection
    #    (the index lane is checked separately above).
    for name in r["mongo"]["detail"]:
        row = {}
        for kind in ("find", "count", "countDocuments"):
            m = r["mongo"]["detail"][name]["noidx"][kind]
            k = r["kryptondb"]["detail"][name]["noidx"][kind]
            row[kind] = {
                "mongod": m,
                "kryptondb": k,
                "mongod_kind": _classify(m),
                "kryptondb_kind": _classify(k),
                "agree": _agree(m, k),
            }
            if not _agree(m, k):
                v["mongo_mismatches"].append(
                    {"filter": name, "kind": kind, "mongod": m, "kryptondb": k}
                )
        v["rows"][name] = row

    # 3. the sort order, over BOTH corpora.
    ma = r["mongo"].get("sort_values_asc")
    ka = r["kryptondb"].get("sort_values_asc")
    md = r["mongo"].get("sort_values_desc")
    kd = r["kryptondb"].get("sort_values_desc")
    mrev = r["mongo"].get("sort_reversed", {})
    krev = r["kryptondb"].get("sort_reversed", {})
    v["sort"] = {
        "forward_corpus": {
            "insertion_order": ["undefined", "null", "<missing>", "int"],
            "mongod_asc": ma,
            "kryptondb_asc": ka,
            "mongod_desc": md,
            "kryptondb_desc": kd,
        },
        "reversed_corpus": {
            "insertion_order": ["<missing>", "null", "undefined", "int"],
            "mongod_asc": mrev.get("asc"),
            "kryptondb_asc": krev.get("asc"),
            "mongod_desc": mrev.get("desc"),
            "kryptondb_desc": krev.get("desc"),
            "mongod_asc_indexed": mrev.get("asc_indexed"),
            "kryptondb_asc_indexed": krev.get("asc_indexed"),
            "mongod_desc_indexed": mrev.get("desc_indexed"),
            "kryptondb_desc_indexed": krev.get("desc_indexed"),
        },
        "unindexed_forward_corpus": {
            "mongod_asc": r["mongo"]["sort"].get("noidx_asc"),
            "kryptondb_asc": r["kryptondb"]["sort"].get("noidx_asc"),
            "mongod_desc": r["mongo"]["sort"].get("noidx_desc"),
            "kryptondb_desc": r["kryptondb"]["sort"].get("noidx_desc"),
        },
        "agree": _agree(ma, ka)
        and _agree(md, kd)
        and _agree(mrev.get("asc"), krev.get("asc"))
        and _agree(mrev.get("desc"), krev.get("desc"))
        and _agree(mrev.get("asc_indexed"), krev.get("asc_indexed"))
        and _agree(mrev.get("desc_indexed"), krev.get("desc_indexed")),
        "mongod_indexed_vs_unindexed_agree": _agree(
            r["mongo"]["sort"]["idx_asc"], r["mongo"]["sort"]["noidx_asc"]
        ),
        "kryptondb_indexed_vs_unindexed_agree": _agree(
            r["kryptondb"]["sort"]["idx_asc"], r["kryptondb"]["sort"]["noidx_asc"]
        ),
    }

    # 4. every refusal, so the record says plainly which rows are measured
    #    answers and which are refusals.
    for server in ("mongo", "kryptondb"):
        for name, entry in r[server].get("detail", {}).items():
            for kind in ("find", "count", "countDocuments"):
                for variant in ("idx", "noidx"):
                    val = entry[variant][kind]
                    if is_refusal(val):
                        v["refusals"].append(
                            {"server": server, "filter": name, "kind": kind,
                             "variant": variant, "code": val["code"],
                             "detail": val["detail"]}
                        )

    v["clean"] = not v["index_lane_divergences"] and not v["mongo_mismatches"]
    return v


if __name__ == "__main__":
    main()
