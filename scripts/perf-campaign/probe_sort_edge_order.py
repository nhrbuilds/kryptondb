#!/usr/bin/env python3
"""Probe mongod's `$sort` order over the byte lane's edge corpus.

`crates/kryptondb-server/tests/sort_byte_lane.rs` pins a byte-lane order for
a corpus that covers every shape the sort rules distinguish: MinKey, the
field's own empty array, an explicit `undefined`, a MISSING field, an explicit
`null`, numbers of three types, strings, a document, arrays (including an
array whose element is an empty array and an array that expands per element),
a boolean and MaxKey.

The corpus cannot be built from mongosh — it holds a real BSON `undefined`,
and mongosh serialises JavaScript `undefined` as BSON **null** — so this
probe speaks the wire protocol directly, like `mongo_raw.py`.

The corpus is inserted in REVERSE of the hypothesised order as well, so the
probe can separate a strict order from a tie. See `probe_nullish_index_lane.py`
for the same technique applied to the nullish predicates.

Usage:
    python3 probe_sort_edge_order.py --mongo 27099 --kryptondb 27199
    python3 probe_sort_edge_order.py --mongo 27099 --kryptondb 27199 \
        --output scripts/perf-campaign/results/2026-12-05/sort-edge-order.json
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import mongo_raw as mr  # noqa: E402

DB = "probe_sort"

# The edge corpus, byte for byte the one `sort_byte_lane.rs` builds.
EDGE = [
    (1, mr.doc(mr.e_int32("_id", 1), mr.e_minkey("a"))),
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_array("a", mr.doc()))),
    (3, mr.doc(mr.e_int32("_id", 3), mr.e_undefined("a"))),
    (4, mr.doc(mr.e_int32("_id", 4))),
    (5, mr.doc(mr.e_int32("_id", 5), mr.e_null("a"))),
    (6, mr.doc(mr.e_int32("_id", 6), mr.e_int32("a", -1))),
    (7, mr.doc(mr.e_int32("_id", 7), mr.e_int64("a", 1))),
    (8, mr.doc(mr.e_int32("_id", 8), mr.e_double("a", 1.5))),
    (9, mr.doc(mr.e_int32("_id", 9), mr.e_string("a", "x"))),
    (10, mr.doc(mr.e_int32("_id", 10), mr.e_string("a", "xs"))),
    (11, mr.doc(mr.e_int32("_id", 11), mr.e_doc("a", mr.doc(mr.e_int32("b", 1))))),
    (12, mr.doc(mr.e_int32("_id", 12), mr.e_array("a", mr.doc(mr.e_array("0", mr.doc()))))),
    (13, mr.doc(mr.e_int32("_id", 13), mr.e_array("a", mr.doc(
        mr.e_int32("0", 3), mr.e_int32("1", 1))))),
    (14, mr.doc(mr.e_int32("_id", 14), mr.e_bool("a", True))),
    (15, mr.doc(mr.e_int32("_id", 15), mr.e_maxkey("a"))),
]

# The same corpus with the three nullish shapes inserted in the OPPOSITE
# order, so a strict order and a tie produce different answers.
EDGE_REVERSED_NULLISH = [
    (1, mr.doc(mr.e_int32("_id", 1), mr.e_minkey("a"))),
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_array("a", mr.doc()))),
    (3, mr.doc(mr.e_int32("_id", 3))),
    (4, mr.doc(mr.e_int32("_id", 4), mr.e_null("a"))),
    (5, mr.doc(mr.e_int32("_id", 5), mr.e_undefined("a"))),
    (6, mr.doc(mr.e_int32("_id", 6), mr.e_int32("a", -1))),
    (7, mr.doc(mr.e_int32("_id", 7), mr.e_int64("a", 1))),
    (8, mr.doc(mr.e_int32("_id", 8), mr.e_double("a", 1.5))),
    (9, mr.doc(mr.e_int32("_id", 9), mr.e_string("a", "x"))),
    (10, mr.doc(mr.e_int32("_id", 10), mr.e_string("a", "xs"))),
    (11, mr.doc(mr.e_int32("_id", 11), mr.e_doc("a", mr.doc(mr.e_int32("b", 1))))),
    (12, mr.doc(mr.e_int32("_id", 12), mr.e_array("a", mr.doc(mr.e_array("0", mr.doc()))))),
    (13, mr.doc(mr.e_int32("_id", 13), mr.e_array("a", mr.doc(
        mr.e_int32("0", 3), mr.e_int32("1", 1))))),
    (14, mr.doc(mr.e_int32("_id", 14), mr.e_bool("a", True))),
    (15, mr.doc(mr.e_int32("_id", 15), mr.e_maxkey("a"))),
]

# The empty array and the explicit `undefined`, inserted in the OPPOSITE order
# from `EDGE` (undefined first here, the empty array first there).
#
# This is what separates the two models of the empty array's key:
#
#   TIE      the empty array's key IS the undefined key. Both orders are then
#            the insertion order: here 2,3 and there 2,3.
#   DISTINCT the empty array has its own min/max key pair — below undefined
#            ascending, above it descending. Then the empty array comes FIRST
#            ascending in both corpora, and the undefined comes FIRST
#            descending in both.
#
# So `EDGE` (empty array first) and `EDGE_UNDEFINED_FIRST` (undefined first)
# give DIFFERENT ascending answers under DISTINCT and the SAME answer under
# TIE, which is exactly the pair of answers that tells them apart.
EDGE_UNDEFINED_FIRST = [
    (1, mr.doc(mr.e_int32("_id", 1), mr.e_minkey("a"))),
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_undefined("a"))),
    (3, mr.doc(mr.e_int32("_id", 3), mr.e_array("a", mr.doc()))),
    (4, mr.doc(mr.e_int32("_id", 4))),
    (5, mr.doc(mr.e_int32("_id", 5), mr.e_null("a"))),
    (6, mr.doc(mr.e_int32("_id", 6), mr.e_int32("a", -1))),
    (7, mr.doc(mr.e_int32("_id", 7), mr.e_int64("a", 1))),
    (8, mr.doc(mr.e_int32("_id", 8), mr.e_double("a", 1.5))),
    (9, mr.doc(mr.e_int32("_id", 9), mr.e_string("a", "x"))),
    (10, mr.doc(mr.e_int32("_id", 10), mr.e_string("a", "xs"))),
    (11, mr.doc(mr.e_int32("_id", 11), mr.e_doc("a", mr.doc(mr.e_int32("b", 1))))),
    (12, mr.doc(mr.e_int32("_id", 12), mr.e_array("a", mr.doc(mr.e_array("0", mr.doc()))))),
    (13, mr.doc(mr.e_int32("_id", 13), mr.e_array("a", mr.doc(
        mr.e_int32("0", 3), mr.e_int32("1", 1))))),
    (14, mr.doc(mr.e_int32("_id", 14), mr.e_bool("a", True))),
    (15, mr.doc(mr.e_int32("_id", 15), mr.e_maxkey("a"))),
]


# The corpus of `crates/kryptondb-core/tests/regression_audit.rs`'s
# `index_key_set_parity_undefined_null_empty_array`, byte for byte. It mixes
# the nullish shapes with the type groups, and its UNINDEXED order is the one
# the value rules decide.
EDGE_KEY_SET = [
    (1, mr.doc(mr.e_int32("_id", 1), mr.e_array("a", mr.doc()))),
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_undefined("a"))),
    (3, mr.doc(mr.e_int32("_id", 3), mr.e_null("a"))),
    (4, mr.doc(mr.e_int32("_id", 4), mr.e_int32("a", -5))),
    (5, mr.doc(mr.e_int32("_id", 5), mr.e_string("a", "x"))),
    (6, mr.doc(mr.e_int32("_id", 6), mr.e_bool("a", True))),
    (7, mr.doc(mr.e_int32("_id", 7), mr.e_date("a", 1000))),
    (8, mr.doc(mr.e_int32("_id", 8), mr.e_doc("a", mr.doc(mr.e_int32("b", 1))))),
    (9, mr.doc(mr.e_int32("_id", 9), mr.e_oid("a", bytes([1] * 12)))),
    (10, mr.doc(mr.e_int32("_id", 10), mr.e_double("a", 2.5))),
    (11, mr.doc(mr.e_int32("_id", 11), mr.e_minkey("a"))),
    (12, mr.doc(mr.e_int32("_id", 12), mr.e_array("a", mr.doc(
        mr.e_array("0", mr.doc(mr.e_int32("0", 1))))))),
]


def _ids(v):
    if isinstance(v, list):
        return [i.get("value") if isinstance(i, dict) else i for i in v]
    if isinstance(v, dict) and v.get("refusal"):
        return f"REFUSED(code={v.get('code')})"
    return v


def _json_default(o):
    if isinstance(o, mr.V):
        return {"type": o.name, "value": o.v}
    return str(o)


def _safe(fn, *args):
    try:
        return fn(*args)
    except RuntimeError as exc:
        return {"refusal": True, "code": None, "detail": str(exc)}


def _find_ids_collated(conn, coll, sort, collation):
    """The ids a find returns, with a collation on the command.

    A `simple` collation is the PARSED lane in kryptondb — the byte lane is
    collation-free by construction — so this is how the probe covers the
    parsed half of the sort."""
    cmd = [
        mr.e_string("find", coll),
        mr.e_doc("filter", mr.doc()),
        mr.e_doc("sort", sort),
        mr.e_doc("projection", mr.doc(mr.e_int32("_id", 1))),
    ]
    if collation is not None:
        cmd.append(mr.e_doc("collation", collation))
    cmd.append(mr.e_string("$db", DB))
    reply = conn.call(mr.doc(*cmd))
    if not conn.ok(reply):
        raise RuntimeError(f"find failed: {conn.errmsg(reply)}")
    cur = reply["cursor"].v
    batch = cur.get("firstBatch")
    return [d.v["_id"].v for d in batch.v] if batch else []


def run_server(port, label):
    out = {"port": port, "label": label}
    asc = mr.doc(mr.e_int32("a", 1))
    desc = mr.doc(mr.e_int32("a", -1))
    with mr.Conn(port) as conn:
        for coll in ("edge", "edge_rev", "edge_idx", "edge_uf", "keyset", "keyset_idx"):
            conn.drop(DB, coll)
        conn.insert(DB, "keyset", [d for _, d in EDGE_KEY_SET])
        conn.insert(DB, "keyset_idx", [d for _, d in EDGE_KEY_SET])
        conn.create_index(DB, "keyset_idx", mr.doc(mr.e_int32("a", 1)), "a_1")
        conn.insert(DB, "edge", [d for _, d in EDGE])
        conn.insert(DB, "edge_rev", [d for _, d in EDGE_REVERSED_NULLISH])
        conn.insert(DB, "edge_idx", [d for _, d in EDGE])
        conn.insert(DB, "edge_uf", [d for _, d in EDGE_UNDEFINED_FIRST])
        conn.create_index(DB, "edge_idx", mr.doc(mr.e_int32("a", 1)), "a_1")

        out["edge"] = {
            "asc": _safe(conn.find_ids, DB, "edge", mr.doc(), asc),
            "desc": _safe(conn.find_ids, DB, "edge", mr.doc(), desc),
        }
        out["edge_reversed_nullish"] = {
            "asc": _safe(conn.find_ids, DB, "edge_rev", mr.doc(), asc),
            "desc": _safe(conn.find_ids, DB, "edge_rev", mr.doc(), desc),
        }
        out["edge_indexed"] = {
            "asc": _safe(conn.find_ids, DB, "edge_idx", mr.doc(), asc),
            "desc": _safe(conn.find_ids, DB, "edge_idx", mr.doc(), desc),
        }
        out["key_set"] = {
            "asc": _safe(conn.find_ids, DB, "keyset", mr.doc(), asc),
            "desc": _safe(conn.find_ids, DB, "keyset", mr.doc(), desc),
            "asc_indexed": _safe(conn.find_ids, DB, "keyset_idx", mr.doc(), asc),
            "desc_indexed": _safe(conn.find_ids, DB, "keyset_idx", mr.doc(), desc),
        }
        # The PARSED lane: a `simple` collation makes the byte lane decline,
        # so the same queries run the parsed path. It has to agree with mongod
        # too — the two lanes agreeing with each other is not the same claim.
        simple = mr.doc(mr.e_string("locale", "simple"))
        out["edge_collated"] = {
            "asc": _safe(_find_ids_collated, conn, "edge", asc, simple),
            "desc": _safe(_find_ids_collated, conn, "edge", desc, simple),
        }
        out["edge_reversed_nullish_collated"] = {
            "asc": _safe(_find_ids_collated, conn, "edge_rev", asc, simple),
            "desc": _safe(_find_ids_collated, conn, "edge_rev", desc, simple),
        }
        out["edge_undefined_first_collated"] = {
            "asc": _safe(_find_ids_collated, conn, "edge_uf", asc, simple),
            "desc": _safe(_find_ids_collated, conn, "edge_uf", desc, simple),
        }
        out["key_set_collated"] = {
            "asc": _safe(_find_ids_collated, conn, "keyset", asc, simple),
            "desc": _safe(_find_ids_collated, conn, "keyset", desc, simple),
        }
        out["edge_undefined_first"] = {
            "asc": _safe(conn.find_ids, DB, "edge_uf", mr.doc(), asc),
            "desc": _safe(conn.find_ids, DB, "edge_uf", mr.doc(), desc),
        }
        for coll in ("edge", "edge_rev", "edge_idx", "edge_uf", "keyset", "keyset_idx"):
            conn.drop(DB, coll)
        conn.insert(DB, "keyset", [d for _, d in EDGE_KEY_SET])
        conn.insert(DB, "keyset_idx", [d for _, d in EDGE_KEY_SET])
        conn.create_index(DB, "keyset_idx", mr.doc(mr.e_int32("a", 1)), "a_1")
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo", type=int, default=27099)
    ap.add_argument("--kryptondb", type=int, default=27199)
    ap.add_argument("--output")
    args = ap.parse_args()

    result = {"mongo": run_server(args.mongo, "mongod"),
              "kryptondb": run_server(args.kryptondb, "kryptondb")}
    result["verdict"] = {
        "mongod_edge_asc": _ids(result["mongo"]["edge"]["asc"]),
        "mongod_edge_desc": _ids(result["mongo"]["edge"]["desc"]),
        "kryptondb_edge_asc": _ids(result["kryptondb"]["edge"]["asc"]),
        "kryptondb_edge_desc": _ids(result["kryptondb"]["edge"]["desc"]),
        "mongod_reversed_asc": _ids(result["mongo"]["edge_reversed_nullish"]["asc"]),
        "mongod_reversed_desc": _ids(result["mongo"]["edge_reversed_nullish"]["desc"]),
        "kryptondb_reversed_asc": _ids(result["kryptondb"]["edge_reversed_nullish"]["asc"]),
        "kryptondb_reversed_desc": _ids(result["kryptondb"]["edge_reversed_nullish"]["desc"]),
        "mongod_undefined_first_asc": _ids(result["mongo"]["edge_undefined_first"]["asc"]),
        "mongod_undefined_first_desc": _ids(result["mongo"]["edge_undefined_first"]["desc"]),
        "kryptondb_undefined_first_asc": _ids(result["kryptondb"]["edge_undefined_first"]["asc"]),
        "kryptondb_undefined_first_desc": _ids(result["kryptondb"]["edge_undefined_first"]["desc"]),
        "mongod_keyset_asc": _ids(result["mongo"]["key_set"]["asc"]),
        "mongod_keyset_desc": _ids(result["mongo"]["key_set"]["desc"]),
        "mongod_keyset_asc_indexed": _ids(result["mongo"]["key_set"]["asc_indexed"]),
        "mongod_keyset_desc_indexed": _ids(result["mongo"]["key_set"]["desc_indexed"]),
        "kryptondb_keyset_asc": _ids(result["kryptondb"]["key_set"]["asc"]),
        "kryptondb_keyset_desc": _ids(result["kryptondb"]["key_set"]["desc"]),
        "kryptondb_keyset_asc_indexed": _ids(result["kryptondb"]["key_set"]["asc_indexed"]),
        "kryptondb_keyset_desc_indexed": _ids(result["kryptondb"]["key_set"]["desc_indexed"]),
        "mongod_collated_edge_asc": _ids(result["mongo"]["edge_collated"]["asc"]),
        "mongod_collated_edge_desc": _ids(result["mongo"]["edge_collated"]["desc"]),
        "kryptondb_collated_edge_asc": _ids(result["kryptondb"]["edge_collated"]["asc"]),
        "kryptondb_collated_edge_desc": _ids(result["kryptondb"]["edge_collated"]["desc"]),
        "mongod_collated_reversed_asc": _ids(result["mongo"]["edge_reversed_nullish_collated"]["asc"]),
        "mongod_collated_reversed_desc": _ids(result["mongo"]["edge_reversed_nullish_collated"]["desc"]),
        "kryptondb_collated_reversed_asc": _ids(result["kryptondb"]["edge_reversed_nullish_collated"]["asc"]),
        "kryptondb_collated_reversed_desc": _ids(result["kryptondb"]["edge_reversed_nullish_collated"]["desc"]),
        "mongod_collated_undef_first_asc": _ids(result["mongo"]["edge_undefined_first_collated"]["asc"]),
        "mongod_collated_undef_first_desc": _ids(result["mongo"]["edge_undefined_first_collated"]["desc"]),
        "kryptondb_collated_undef_first_asc": _ids(result["kryptondb"]["edge_undefined_first_collated"]["asc"]),
        "kryptondb_collated_undef_first_desc": _ids(result["kryptondb"]["edge_undefined_first_collated"]["desc"]),
        "mongod_collated_keyset_asc": _ids(result["mongo"]["key_set_collated"]["asc"]),
        "mongod_collated_keyset_desc": _ids(result["mongo"]["key_set_collated"]["desc"]),
        "kryptondb_collated_keyset_asc": _ids(result["kryptondb"]["key_set_collated"]["asc"]),
        "kryptondb_collated_keyset_desc": _ids(result["kryptondb"]["key_set_collated"]["desc"]),
    }
    v = result["verdict"]
    v["edge_asc_agree"] = v["mongod_edge_asc"] == v["kryptondb_edge_asc"]
    v["edge_desc_agree"] = v["mongod_edge_desc"] == v["kryptondb_edge_desc"]
    v["reversed_asc_agree"] = v["mongod_reversed_asc"] == v["kryptondb_reversed_asc"]
    v["reversed_desc_agree"] = v["mongod_reversed_desc"] == v["kryptondb_reversed_desc"]
    v["undefined_first_asc_agree"] = (
        v["mongod_undefined_first_asc"] == v["kryptondb_undefined_first_asc"])
    v["undefined_first_desc_agree"] = (
        v["mongod_undefined_first_desc"] == v["kryptondb_undefined_first_desc"])
    v["keyset_asc_agree"] = v["mongod_keyset_asc"] == v["kryptondb_keyset_asc"]
    v["keyset_desc_agree"] = v["mongod_keyset_desc"] == v["kryptondb_keyset_desc"]
    v["keyset_asc_indexed_agree"] = (
        v["mongod_keyset_asc_indexed"] == v["kryptondb_keyset_asc_indexed"])
    v["keyset_desc_indexed_agree"] = (
        v["mongod_keyset_desc_indexed"] == v["kryptondb_keyset_desc_indexed"])
    for label in ("edge", "reversed", "undef_first", "keyset"):
        v[f"collated_{label}_asc_agree"] = (
            v[f"mongod_collated_{label}_asc"] == v[f"kryptondb_collated_{label}_asc"])
        v[f"collated_{label}_desc_agree"] = (
            v[f"mongod_collated_{label}_desc"] == v[f"kryptondb_collated_{label}_desc"])
    v["clean"] = all(
        v[k] for k in ("edge_asc_agree", "edge_desc_agree", "reversed_asc_agree",
                       "reversed_desc_agree", "undefined_first_asc_agree",
                       "undefined_first_desc_agree", "keyset_asc_agree",
                       "keyset_desc_agree", "keyset_asc_indexed_agree",
                       "keyset_desc_indexed_agree",
                       "collated_edge_asc_agree", "collated_edge_desc_agree",
                       "collated_reversed_asc_agree", "collated_reversed_desc_agree",
                       "collated_undef_first_asc_agree",
                       "collated_undef_first_desc_agree",
                       "collated_keyset_asc_agree", "collated_keyset_desc_agree")
    )

    text = json.dumps(result, indent=2, sort_keys=True, default=_json_default)
    if args.output:
        outp = Path(args.output)
        outp.parent.mkdir(parents=True, exist_ok=True)
        outp.write_text(text + "\n")
        print(f"wrote {outp}")
    else:
        print(text)
    print(json.dumps(v, indent=2, default=_json_default))


if __name__ == "__main__":
    main()
