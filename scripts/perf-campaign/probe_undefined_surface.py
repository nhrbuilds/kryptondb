#!/usr/bin/env python3
"""The FULL surface of BSON `undefined` against `null` and missing.

mongosh cannot send a real BSON `undefined` (it serialises JavaScript
`undefined` as null), so this uses the raw client in `mongo_raw.py`.

    python3 scripts/perf-campaign/probe_undefined_surface.py 27099   # mongod
    python3 scripts/perf-campaign/probe_undefined_surface.py 27199   # kryptondb

Covers, on one corpus holding an explicit undefined, an explicit null, a
missing field, a string, a number and an array containing both:

* query equality and its negations
* `$type`
* value sort order, with and without an index
* `distinct`, with and without an index
* aggregation `$eq` / `$cmp` / `$group` / `$in`
* an array holding undefined and null
"""

from __future__ import annotations

import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0])

from mongo_raw import (  # noqa: E402
    Conn,
    V,
    arr,
    doc,
    e_array,
    e_bool,
    e_doc,
    e_int32,
    e_null,
    e_regex,
    e_string,
    e_undefined,
)

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 27099
DB = "undef_surface"
COLL = "c"

# _id 1 undefined, 2 null, 3 missing, 4 "v0", 5 5, 6 [undefined, null]
CORPUS = [
    doc(e_int32("_id", 1), e_undefined("s")),
    doc(e_int32("_id", 2), e_null("s")),
    doc(e_int32("_id", 3)),
    doc(e_int32("_id", 4), e_string("s", "v0")),
    doc(e_int32("_id", 5), e_int32("s", 5)),
    doc(
        e_int32("_id", 6),
        e_array("s", doc(e_undefined("0"), e_null("1"))),
    ),
]


def main() -> None:
    c = Conn(PORT)
    c.drop(DB, COLL)
    c.insert(DB, COLL, CORPUS)

    print(f"port {PORT}")
    print("corpus: 1 undefined, 2 null, 3 missing, 4 \"v0\", 5 5, 6 [undefined, null]")
    print()

    def show(label, fn):
        try:
            out = fn()
        except Exception as exc:
            out = f"ERROR {exc}"
        print(f"  {label:38s} -> {out}")

    def ids(filt, sort=None):
        got = c.find_ids(DB, COLL, filt, sort)
        return [v.v if isinstance(v, V) else v for v in got]

    # ---- query equality ------------------------------------------------
    print("query equality:")
    show("bare null", lambda: ids(doc(e_null("s"))))
    show("bare undefined", lambda: ids(doc(e_undefined("s"))))
    show("$eq null", lambda: ids(doc(e_doc("s", doc(e_null("$eq"))))))
    show("$eq undefined", lambda: ids(doc(e_doc("s", doc(e_undefined("$eq"))))))
    show("$ne null", lambda: ids(doc(e_doc("s", doc(e_null("$ne"))))))
    show("$ne undefined", lambda: ids(doc(e_doc("s", doc(e_undefined("$ne"))))))
    show("$in [null]", lambda: ids(doc(e_doc("s", doc(arr("$in", e_null("0")))))))
    show("$in [undefined]", lambda: ids(doc(e_doc("s", doc(arr("$in", e_undefined("0")))))))
    show("$nin [null]", lambda: ids(doc(e_doc("s", doc(arr("$nin", e_null("0")))))))
    show("$nin [undefined]", lambda: ids(doc(e_doc("s", doc(arr("$nin", e_undefined("0")))))))
    show(
        "$not {$eq: null}",
        lambda: ids(
            doc(e_doc("s", doc(e_doc("$not", doc(e_null("$eq"))))))
        ),
    )
    show("$exists true", lambda: ids(doc(e_doc("s", doc(e_bool("$exists", True))))))
    show("$exists false", lambda: ids(doc(e_doc("s", doc(e_bool("$exists", False))))))
    show("$type null", lambda: ids(doc(e_doc("s", doc(e_string("$type", "null"))))))
    show("$type undefined", lambda: ids(doc(e_doc("s", doc(e_string("$type", "undefined"))))))
    show("$all [null]", lambda: ids(doc(e_doc("s", doc(arr("$all", e_null("0")))))))
    show("count {}", lambda: c.count(DB, COLL, doc()))
    show("count bare null", lambda: c.count(DB, COLL, doc(e_null("s"))))
    show("count $ne null", lambda: c.count(DB, COLL, doc(e_doc("s", doc(e_null("$ne"))))))

    # ---- sort order ----------------------------------------------------
    print()
    print("value sort order (unindexed):")
    show("sort s:1", lambda: ids(doc(), doc(e_int32("s", 1))))
    show("sort s:-1", lambda: ids(doc(), doc(e_int32("s", -1))))

    # ---- distinct ------------------------------------------------------
    print()
    print("distinct (unindexed):")
    show("distinct s", lambda: _distinct_values(c, DB, COLL, "s"))

    # ---- aggregation ---------------------------------------------------
    print()
    print("aggregation:")
    show(
        "$eq [$s, null]",
        lambda: _agg_expr(c, doc(e_array("$eq", doc(e_string("0", "$s"), e_null("1"))))),
    )
    show(
        "$eq [$s, undefined]",
        lambda: _agg_expr(
            c, doc(e_array("$eq", doc(e_string("0", "$s"), e_undefined("1"))))
        ),
    )
    show(
        "$cmp [$s, null]",
        lambda: _agg_expr(c, doc(e_array("$cmp", doc(e_string("0", "$s"), e_null("1"))))),
    )
    show(
        "$cmp [$s, undefined]",
        lambda: _agg_expr(
            c, doc(e_array("$cmp", doc(e_string("0", "$s"), e_undefined("1"))))
        ),
    )
    show(
        "$in [$s, [null]]",
        lambda: _agg_expr(
            c, doc(e_array("$in", doc(e_string("0", "$s"), e_array("1", doc(e_null("0"))))))
        ),
    )
    show(
        "$group _id $s",
        lambda: _group_ids(c, DB, COLL, "s"),
    )

    # ---- with an index -------------------------------------------------
    print()
    print("with {s:1}:")
    c.create_index(DB, COLL, doc(e_int32("s", 1)), "s_1")
    show("sort s:1", lambda: ids(doc(), doc(e_int32("s", 1))))
    show("sort s:-1", lambda: ids(doc(), doc(e_int32("s", -1))))
    show("bare null", lambda: ids(doc(e_null("s"))))
    show("$ne null", lambda: ids(doc(e_doc("s", doc(e_null("$ne"))))))
    show("$in [null]", lambda: ids(doc(e_doc("s", doc(arr("$in", e_null("0")))))))
    show("distinct s", lambda: _distinct_values(c, DB, COLL, "s"))
    show("count bare null", lambda: c.count(DB, COLL, doc(e_null("s"))))
    show("count $ne null", lambda: c.count(DB, COLL, doc(e_doc("s", doc(e_null("$ne"))))))

    c.close()


def _distinct_values(c: Conn, db: str, coll: str, field: str):
    reply = c.call(
        doc(
            e_string("distinct", coll),
            e_string("key", field),
            e_string("$db", db),
        )
    )
    if not c.ok(reply):
        return f"ERROR {c.errmsg(reply)}"
    vals = reply.get("values")
    if not isinstance(vals, V) or vals.ty != 0x04:
        return vals
    return [f"{v.name}:{v.v!r}" for v in vals.v]


def _agg_expr(c: Conn, expr: bytes):
    out = c.aggregate(
        DB,
        COLL,
        doc(e_doc("0", doc(e_doc("$project", doc(e_doc("v", expr)))))),
    )
    got = []
    for d in out:
        if isinstance(d, V) and d.ty == 0x03:
            v = d.v.get("v")
            got.append(f"{v.name}:{v.v!r}" if isinstance(v, V) else v)
    return got


def _group_ids(c: Conn, db: str, coll: str, field: str):
    out = c.aggregate(
        db,
        coll,
        doc(
            e_doc(
                "0",
                doc(e_doc("$group", doc(e_string("_id", f"${field}")))),
            )
        ),
    )
    got = []
    for d in out:
        if isinstance(d, V) and d.ty == 0x03:
            v = d.v.get("_id")
            got.append(f"{v.name}:{v.v!r}" if isinstance(v, V) else v)
    return got


if __name__ == "__main__":
    main()
