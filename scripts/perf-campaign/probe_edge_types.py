#!/usr/bin/env python3
"""Probe the two Stage 0.3 fixes against a LIVE mongod 8.3.9.

Two fixes were made before this probe, and both are silent-wrong-answer
fixes, so neither can be confirmed by reading the code:

1. **`cmp_coll`'s MinKey/MaxKey fallback** (`crates/kryptondb-core/src/
   document.rs`). `cmp_values` has no arm for MinKey/MaxKey, so a range
   bound naming one used to answer NOTHING where mongod answers every
   document. The fix routes those bounds through `cmp_values_total`.

2. **The Decimal128 malformed-value guard** (`crates/kryptondb-core/src/
   dec128.rs` `fits_digits34`, `collection/mod.rs` `has_malformed_decimal`).
   A decimal128 whose coefficient is wider than the 34 digits the type is
   defined to hold is still a value mongod accepts and stores. The old
   `digits34_into` ASSERTED on such a coefficient; the fix makes it
   non-panicking and makes the index lane refuse to index the document
   (the index is marked incomplete and never narrows a query).

The corpus carries, in ONE collection, every value the two fixes are about:
MinKey, MaxKey, a valid decimal, a MALFORMED decimal, and a missing field.
Every query runs twice — once on an INDEXED copy and once on an UNINDEXED
copy — so a fix that only works on one lane is caught. A malformed decimal
in an indexed collection is exactly the case the index guard exists for, so
the indexed lane MUST still answer the same as the unindexed one.

**Comparing answers.** A refusal is NOT an answer: two servers refusing the
same query with different wording agree. Results are classified as
*measured* or *refused*, and only measured answers are compared for
equality.

The corpus is built with a raw OP_MSG client because MinKey/MaxKey and a
malformed decimal cannot be written from mongosh.

Usage:
    python3 probe_edge_types.py --mongo 27099 --kryptondb 27199
    python3 probe_edge_types.py --mongo 27099 --kryptondb 27199 \
        --output scripts/perf-campaign/results/2026-12-05/edge-types.json
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import mongo_raw as mr  # noqa: E402

DB = "probe_edge"


def dec_bytes(coeff: int, exp: int, neg: bool = False) -> bytes:
    """A decimal128 in the small (IEEE 754-2008 BID) form.

    The coefficient occupies the low 113 bits and the biased exponent the
    next 14. A coefficient of `10**34` is one digit wider than the type
    allows, so mongod stores it as a value while no 34-digit encoding can
    name it — the malformed case `fits_digits34` refuses to index.
    """
    biased = (exp + 6176) & 0x3FFF
    v = (biased << 113) | coeff
    if neg:
        v |= 1 << 127
    return v.to_bytes(16, "little")


# The corpus. Every document has an `_id` and a field `a`; document 8 has
# NO `a` at all, so the missing-field case is in the comparison set.
CORPUS = [
    (1, mr.doc(mr.e_int32("_id", 1), mr.e_int32("a", 5))),
    (2, mr.doc(mr.e_int32("_id", 2), mr.e_string("a", "str"))),
    (3, mr.doc(mr.e_int32("_id", 3), mr.e_null("a"))),
    (4, mr.doc(mr.e_int32("_id", 4), mr.e_minkey("a"))),
    (5, mr.doc(mr.e_int32("_id", 5), mr.e_maxkey("a"))),
    (6, mr.doc(mr.e_int32("_id", 6), mr.e_decimal("a", dec_bytes(10**34, 0)))),
    (7, mr.doc(mr.e_int32("_id", 7), mr.e_decimal("a", dec_bytes(15, -1)))),
    (8, mr.doc(mr.e_int32("_id", 8))),
]

# The filters. `minkey`/`maxkey` bounds are the ones the `cmp_coll`
# fallback exists for; the decimal ones cover the malformed value and the
# valid one beside it.
FILTERS = [
    ("gte_minkey", mr.doc(mr.e_doc("a", mr.doc(mr.e_minkey("$gte"))))),
    ("gt_minkey", mr.doc(mr.e_doc("a", mr.doc(mr.e_minkey("$gt"))))),
    ("lte_maxkey", mr.doc(mr.e_doc("a", mr.doc(mr.e_maxkey("$lte"))))),
    ("lt_maxkey", mr.doc(mr.e_doc("a", mr.doc(mr.e_maxkey("$lt"))))),
    ("eq_minkey", mr.doc(mr.e_minkey("a"))),
    ("eq_maxkey", mr.doc(mr.e_maxkey("a"))),
    ("ne_minkey", mr.doc(mr.e_doc("a", mr.doc(mr.e_minkey("$ne"))))),
    ("gte_valid_dec", mr.doc(mr.e_doc("a", mr.doc(mr.e_decimal("$gte", dec_bytes(15, -1)))))),
    ("lt_valid_dec", mr.doc(mr.e_doc("a", mr.doc(mr.e_decimal("$lt", dec_bytes(15, -1)))))),
    ("eq_valid_dec", mr.doc(mr.e_decimal("a", dec_bytes(15, -1)))),
    ("eq_malformed_dec", mr.doc(mr.e_decimal("a", dec_bytes(10**34, 0)))),
    ("gte_malformed_dec", mr.doc(mr.e_doc("a", mr.doc(mr.e_decimal("$gte", dec_bytes(10**34, 0)))))),
    ("type_decimal", mr.doc(mr.e_doc("a", mr.doc(mr.e_string("$type", "decimal"))))),
    ("exists_true", mr.doc(mr.e_doc("a", mr.doc(mr.e_bool("$exists", True))))),
    ("all", mr.doc()),
]

_REFUSAL_CODE = re.compile(r"\((\d+),\s*'")


def refusal(detail):
    """A refusal, with the server's error code when the message carries one."""
    m = _REFUSAL_CODE.search(detail)
    return {"refusal": True, "code": int(m.group(1)) if m else None, "detail": detail}


def is_refusal(v):
    return isinstance(v, dict) and v.get("refusal") is True


def _safe(fn, *args):
    try:
        return fn(*args)
    except RuntimeError as exc:
        return refusal(str(exc))


def run_server(port, label):
    """Seed, then measure every filter on an indexed and an unindexed copy."""
    out = {"port": port, "label": label, "detail": {}}
    with mr.Conn(port) as conn:
        for coll in ("idx", "noidx"):
            conn.drop(DB, coll)
        docs = [d for _, d in CORPUS]
        conn.insert(DB, "noidx", docs)
        conn.insert(DB, "idx", docs)
        conn.create_index(DB, "idx", mr.doc(mr.e_int32("a", 1)), "a_1")

        for name, filt in FILTERS:
            entry = {}
            for coll in ("idx", "noidx"):
                entry[coll] = {"find": _safe(conn.find_ids, DB, coll, filt)}
            out["detail"][name] = entry

        for coll in ("idx", "noidx"):
            conn.drop(DB, coll)
    return out


def _agree(a, b):
    """Do two results agree? Refusals agree with refusals; answers agree only
    when equal. A refusal never agrees with an answer.

    Answers are compared as SETS of ids. mongod returns documents in INDEX
    order on the indexed lane and in insertion order on the unindexed one, so
    an ordered comparison would report an order-only difference as a
    mismatch — mongod's own two lanes disagree with each other that way.
    """
    if is_refusal(a) and is_refusal(b):
        return True
    if is_refusal(a) or is_refusal(b):
        return False
    return _ids(a) == _ids(b)


def _ids(v):
    """The id set of an answer, order-insensitive."""
    if not isinstance(v, list):
        return v
    return sorted(x.v if isinstance(x, mr.V) else x for x in v)


def _classify(v):
    return "refusal" if is_refusal(v) else "measured"


def _json_default(o):
    if isinstance(o, mr.V):
        return {"type": o.name, "value": o.v}
    return str(o)


def compare(r):
    v = {
        "index_lane_divergences": [],
        "mongo_mismatches": [],
        "refusals": [],
        "rows": {},
    }

    # 1. kryptondb's indexed answer vs its own unindexed answer.
    for name, entry in r["kryptondb"].get("detail", {}).items():
        indexed = entry["idx"]["find"]
        unindexed = entry["noidx"]["find"]
        if not _agree(indexed, unindexed):
            v["index_lane_divergences"].append(
                {"filter": name, "indexed": indexed, "unindexed": unindexed}
            )

    # 2. kryptondb vs mongod, server to server, on BOTH lanes.
    for name in r["mongo"]["detail"]:
        row = {}
        for lane in ("idx", "noidx"):
            m = r["mongo"]["detail"][name][lane]["find"]
            k = r["kryptondb"]["detail"][name][lane]["find"]
            row[lane] = {
                "mongod": m,
                "kryptondb": k,
                "mongod_kind": _classify(m),
                "kryptondb_kind": _classify(k),
                "agree": _agree(m, k),
            }
            if not _agree(m, k):
                v["mongo_mismatches"].append(
                    {"filter": name, "lane": lane, "mongod": m, "kryptondb": k}
                )
        v["rows"][name] = row

    # 3. every refusal, so the record says plainly which rows are measured
    #    answers and which are refusals.
    for server in ("mongo", "kryptondb"):
        for name, entry in r[server].get("detail", {}).items():
            for lane in ("idx", "noidx"):
                val = entry[lane]["find"]
                if is_refusal(val):
                    v["refusals"].append(
                        {"server": server, "filter": name, "lane": lane,
                         "code": val["code"], "detail": val["detail"]}
                    )

    v["clean"] = not v["index_lane_divergences"] and not v["mongo_mismatches"]
    return v


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo", type=int, default=27099)
    ap.add_argument("--kryptondb", type=int, default=27199)
    ap.add_argument("--output")
    args = ap.parse_args()

    result = {
        "corpus": ["int", "string", "null", "minKey", "maxKey",
                   "malformed-decimal", "valid-decimal", "missing"],
    }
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


if __name__ == "__main__":
    main()
