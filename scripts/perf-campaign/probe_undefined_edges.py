#!/usr/bin/env python3
"""Edge cases around `undefined` in arrays, `$all` and `$elemMatch`.

    python3 scripts/perf-campaign/probe_undefined_edges.py 27099   # mongod
    python3 scripts/perf-campaign/probe_undefined_edges.py 27199   # kryptondb

Corpus:
    1 undefined
    2 null
    3 missing
    4 [undefined]          an array holding only undefined
    5 [null]               an array holding only null
    6 [undefined, null]
    7 ["v0"]
    8 {a: undefined}       an embedded document holding undefined
    9 {a: null}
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
    e_string,
    e_undefined,
)

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 27099
DB = "undef_edges"
COLL = "c"

CORPUS = [
    doc(e_int32("_id", 1), e_undefined("s")),
    doc(e_int32("_id", 2), e_null("s")),
    doc(e_int32("_id", 3)),
    doc(e_int32("_id", 4), e_array("s", doc(e_undefined("0")))),
    doc(e_int32("_id", 5), e_array("s", doc(e_null("0")))),
    doc(e_int32("_id", 6), e_array("s", doc(e_undefined("0"), e_null("1")))),
    doc(e_int32("_id", 7), e_array("s", doc(e_string("0", "v0")))),
    doc(e_int32("_id", 8), e_doc("s", doc(e_undefined("a")))),
    doc(e_int32("_id", 9), e_doc("s", doc(e_null("a")))),
]


def main() -> None:
    c = Conn(PORT)
    c.drop(DB, COLL)
    c.insert(DB, COLL, CORPUS)

    print(f"port {PORT}")
    print("corpus: 1 undef, 2 null, 3 missing, 4 [undef], 5 [null],")
    print("        6 [undef,null], 7 [\"v0\"], 8 {a:undef}, 9 {a:null}")
    print()

    def ids(filt):
        got = c.find_ids(DB, COLL, filt)
        return [v.v if isinstance(v, V) else v for v in got]

    def show(label, filt):
        try:
            out = ids(filt)
        except Exception as exc:
            out = f"ERROR {exc}"
        print(f"  {label:40s} -> {out}")

    def op(name, payload):
        return doc(e_doc("s", doc(payload)))

    print("plain and equality:")
    show("bare null", doc(e_null("s")))
    show("$eq null", op("s", e_null("$eq")))
    show("$ne null", op("s", e_null("$ne")))
    show("$in [null]", op("s", arr("$in", e_null("0"))))
    show("$nin [null]", op("s", arr("$nin", e_null("0"))))
    show("$not {$eq: null}", op("s", e_doc("$not", doc(e_null("$eq")))))

    print()
    print("$all:")
    show("$all [null]", op("s", arr("$all", e_null("0"))))
    show("$all [null, \"v0\"]", op("s", arr("$all", e_null("0"), e_string("1", "v0"))))
    show("$all [\"v0\"]", op("s", arr("$all", e_string("0", "v0"))))
    show("$all []", op("s", arr("$all")))
    show("$all [null, null]", op("s", arr("$all", e_null("0"), e_null("1"))))

    print()
    print("$elemMatch:")
    show(
        "$elemMatch {$eq: null}",
        op("s", e_doc("$elemMatch", doc(e_null("$eq")))),
    )
    show(
        "$elemMatch {$ne: null}",
        op("s", e_doc("$elemMatch", doc(e_null("$ne")))),
    )

    print()
    print("dotted path into an embedded document:")
    show("s.a null", doc(e_null("s.a")))
    show("s.a $ne null", doc(e_doc("s.a", doc(e_null("$ne")))))
    show("s.a $exists true", doc(e_doc("s.a", doc(e_bool("$exists", True)))))

    print()
    print("$type:")
    for t in ("null", "undefined", "array", "object", "missing"):
        show(f"$type {t}", op("s", e_string("$type", t)))

    print()
    print("sort order:")
    show("sort s:1", doc())
    for sort in (1, -1):
        try:
            got = c.find_ids(DB, COLL, doc(), doc(e_int32("s", sort)))
            print(f"  sort s:{sort:<36} -> {[v.v for v in got]}")
        except Exception as exc:
            print(f"  sort s:{sort:<36} -> ERROR {exc}")

    print()
    print("distinct:")
    reply = c.call(
        doc(e_string("distinct", COLL), e_string("key", "s"), e_string("$db", DB))
    )
    if c.ok(reply):
        vals = reply.get("values")
        if isinstance(vals, V) and vals.ty == 0x04:
            print("  distinct s ->", [f"{v.name}:{v.v!r}" for v in vals.v])
    else:
        print("  distinct s -> ERROR", c.errmsg(reply))

    c.close()


if __name__ == "__main__":
    main()
