#!/usr/bin/env python3
"""A decimal128 whose magnitude underflows an f64, on the index lane.

WHAT THIS PROBES. The numeric INDEX KEY buckets a value by its f64
approximation and then orders it by an exact decimal suffix. A decimal128
whose magnitude is far below 2^-1022 (about 2.2e-308) underflows that f64
to zero, so without a rule for it its key collides with the key of zero
and the index places it on the wrong side of zero. The SCAN lane compares
the exact value, so the two lanes disagree -- and mongod, which gives a
decimal128 its own key encoding (its own index key tag), agrees with the scan lane.

The rule (fixed in 1.1.0) keeps the value's sign through the smallest
subnormal, so a tiny negative sorts just below zero and a tiny positive
just above it. THIS PROBE IS THE REGRESSION CHECK FOR THAT RULE: the
indexed lane must agree with mongod on every row.

The value probed here is the one the differential sweep generated:
coefficient 9625857827108754835463527271325355 (34 digits), exponent
-2512, negative -- a value of about -9.6e-2479.

Usage: python3 probe_decimal_index_lane.py [--mongo-port 27099]
                                      [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0])

from mongo_raw import Conn, doc, e_decimal, e_doc, e_int32, e_int64  # noqa: E402

# The bytes of the decimal the corpus generated: sign 1, standard form,
# coefficient 9625857827108754835463527271325355, exponent -2512.
WIDE = b"\xab^\xd5\xc0\x0f\xf2\xd9t\xb3\xc6\x1dh\x97\xda\xa1\x9c"

DB = "probe_decimal_index_lane"
COLL = "c"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    args = ap.parse_args()

    servers = {
        "mongod": Conn(args.mongo_port),
        "kryptondb": Conn(args.kryptondb_port),
    }
    filters = (
        ("s $lt 0", doc(e_doc("s", doc(e_int64("$lt", 0))))),
        ("s $eq 0", doc(e_doc("s", doc(e_int64("$eq", 0))))),
        ("s $gt 0", doc(e_doc("s", doc(e_int64("$gt", 0))))),
    )

    print("The value: a negative decimal128 of about -9.6e-2479.")
    print("Its magnitude underflows an f64 to zero; the numeric index key")
    print("keeps its sign through the smallest subnormal, so it must sort")
    print("just below zero.")
    print()
    for label, filt in filters:
        for indexed in (False, True):
            row = []
            for name, c in servers.items():
                db = "%s_%s" % (DB, "idx" if indexed else "scan")
                c.drop(db, COLL)
                c.insert(db, COLL, [doc(e_int32("_id", 0), e_decimal("s", WIDE))])
                if indexed:
                    c.create_index(db, COLL, doc(e_int32("s", 1)), "s_1")
                try:
                    ids = [v.v if hasattr(v, "v") else v for v in c.find_ids(db, COLL, filt)]
                    row.append("%s=%s" % (name, "HIT" if ids else "miss"))
                except Exception as exc:
                    row.append("%s=ERR(%s)" % (name, exc))
            print("%-10s indexed=%-5s %s" % (label, str(indexed), "  ".join(row)))
    for c in servers.values():
        c.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
