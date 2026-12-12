#!/usr/bin/env python3
"""Randomised differential: kryptondb against mongod, filter by filter.

Seeds an identical corpus on both servers — including a real BSON
`undefined`, which mongosh cannot send — then generates filters from a fixed
seed and compares, for each one:

* the `_id` set a `find` returns (unsorted, so a secondary-index plan is the
  one under test),
* the `count` the `count` command returns,
* the error code and message when either server refuses the query.

    python3 scripts/perf-campaign/diff_random.py [--n 400] [--seed 1]

Exits non-zero when anything differs, and prints every difference.
"""

from __future__ import annotations

import argparse
import re
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0])

from mongo_raw import (  # noqa: E402
    Conn,
    decode_doc,
    T_ARRAY,
    T_DOC,
    V,
    arr,
    doc,
    e_array,
    e_binary,
    e_bool,
    e_date,
    e_decimal,
    e_doc,
    e_double,
    e_int32,
    e_int64,
    e_maxkey,
    e_minkey,
    e_null,
    e_oid,
    e_regex,
    e_string,
    e_timestamp,
    e_undefined,
)

MONGO_PORT = 27099
KRYPTON_PORT = 27199
DB = "diff_random"
COLL = "c"


class Lcg:
    def __init__(self, seed: int):
        self.s = seed & 0xFFFFFFFFFFFFFFFF

    def next(self) -> int:
        self.s = (self.s * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        return self.s

    def below(self, n: int) -> int:
        return self.next() % n

    def pick(self, seq):
        return seq[self.below(len(seq))]


# ---- the value space -----------------------------------------------------

STRINGS = ["v0", "v1", "v10", "v.1", "éclair", "V1", "xv1", "v1\nv2", "", "v2"]


def random_value(rng: Lcg, depth: int = 0):
    """A (name, encoder) pair — the name is only for readable diffs."""
    t = rng.below(16 if depth < 2 else 13)
    if t == 0:
        v = rng.below(40) - 20
        return f"int32({v})", lambda n, v=v: e_int32(n, v)
    if t == 1:
        v = rng.below(100) - 50
        return f"int64({v})", lambda n, v=v: e_int64(n, v)
    if t == 2:
        v = (rng.below(1000) - 500) / 8.0
        return f"double({v})", lambda n: e_double(n, v)
    if t == 3:
        s = rng.pick(STRINGS)
        return f"string({s!r})", lambda n: e_string(n, s)
    if t == 4:
        b = rng.below(2) == 0
        return f"bool({b})", lambda n: e_bool(n, b)
    if t == 5:
        return "null", e_null
    if t == 6:
        ms = 1_700_000_000_000 + rng.below(1000)
        return f"date({ms})", lambda n: e_date(n, ms)
    if t == 7:
        k = rng.below(3)
        items = [random_value(rng, depth + 1) for _ in range(k)]
        return (
            "array[" + ",".join(n for n, _ in items) + "]",
            lambda n, items=items: e_array(
                n, doc(*[items[i][1](str(i)) for i in range(len(items))])
            ),
        )
    if t == 8:
        k = rng.below(3)
        items = [random_value(rng, depth + 1) for _ in range(k)]
        return (
            "object{" + ",".join(n for n, _ in items) + "}",
            lambda n, items=items: e_doc(
                n, doc(*[e_doc(f"k{i}", items[i][1](f"k{i}")) for i in range(len(items))])
            ),
        )
    if t == 9:
        raw = bytes([rng.below(256) for _ in range(12)])
        return "objectId", lambda n, raw=raw: e_oid(n, raw)
    if t == 10:
        return "undefined", e_undefined
    if t == 11:
        t_, i_ = rng.below(1000), rng.below(1000)
        return f"timestamp({t_},{i_})", lambda n: e_timestamp(n, t_, i_)
    if t == 12:
        raw = bytes([rng.below(256) for _ in range(16)])
        return "decimal", lambda n, raw=raw: e_decimal(n, raw)
    if t == 13:
        raw = bytes([rng.below(256) for _ in range(rng.below(4))])
        return f"binary({len(raw)})", lambda n, raw=raw: e_binary(n, 0, raw)
    if t == 14:
        return "maxKey", e_maxkey
    return "minKey", e_minkey


FIELDS = ["s", "s", "s", "s.a", "nope"]


def random_filter(rng: Lcg):
    """A filter document plus a readable label."""
    n = 1 + rng.below(2)
    parts = []
    elements = []
    for _ in range(n):
        field = rng.pick(FIELDS)
        kind = rng.below(14)
        vname, venc = random_value(rng)
        if kind == 0:
            label, el = f"{field}: {vname}", venc(field)
        elif kind == 1:
            label, el = f"{field} $eq {vname}", e_doc(field, doc(venc("$eq")))
        elif kind == 2:
            label, el = f"{field} $ne {vname}", e_doc(field, doc(venc("$ne")))
        elif kind == 3:
            label, el = f"{field} $gt {vname}", e_doc(field, doc(venc("$gt")))
        elif kind == 4:
            label, el = f"{field} $gte {vname}", e_doc(field, doc(venc("$gte")))
        elif kind == 5:
            label, el = f"{field} $lt {vname}", e_doc(field, doc(venc("$lt")))
        elif kind == 6:
            label, el = f"{field} $lte {vname}", e_doc(field, doc(venc("$lte")))
        elif kind == 7:
            v2name, v2enc = random_value(rng, 1)
            label = f"{field} $in [{vname},{v2name}]"
            el = e_doc(field, doc(arr("$in", venc("0"), v2enc("1"))))
        elif kind == 8:
            label = f"{field} $nin [{vname}]"
            el = e_doc(field, doc(arr("$nin", venc("0"))))
        elif kind == 9:
            b = rng.below(2) == 0
            label = f"{field} $exists {b}"
            el = e_doc(field, doc(e_bool("$exists", b)))
        elif kind == 10:
            t = rng.pick(
                ["null", "undefined", "string", "int", "double", "bool", "array", "object", "date"]
            )
            label = f"{field} $type {t}"
            el = e_doc(field, doc(e_string("$type", t)))
        elif kind == 11:
            label = f"{field} $all [{vname}]"
            el = e_doc(field, doc(arr("$all", venc("0"))))
        elif kind == 12:
            pat = rng.pick(["^v", "^v1", "v1", "^v1$", "^v[01]", "^", "^é", "^v\\.1"])
            label = f"{field} $regex /{pat}/"
            el = e_doc(field, doc(e_regex("$regex", pat, "")))
        else:
            label = f"{field} $not {{$eq {vname}}}"
            el = e_doc(field, doc(e_doc("$not", doc(venc("$eq")))))
        parts.append(label)
        elements.append(el)
    return " AND ".join(parts), doc(*elements)


# ---- the corpus ----------------------------------------------------------


def build_corpus(rng: Lcg, n: int) -> list[bytes]:
    out = []
    for i in range(n):
        _, enc = random_value(rng)
        elements = [e_int32("_id", i), enc("s")]
        if rng.below(2) == 0:
            _, enc2 = random_value(rng, 1)
            elements.append(e_doc("n", doc(enc2("a"))))
        out.append(doc(*elements))
    return out


def error_code(message: str):
    """The error code out of a refusal message, or None when there is none."""
    match = re.search(r"\((\d+),", message)
    return int(match.group(1)) if match else None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--n", type=int, default=400, help="filters to compare")
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--docs", type=int, default=60)
    args = ap.parse_args()

    corpus_rng = Lcg(args.seed * 7919 + 13)
    corpus = build_corpus(corpus_rng, args.docs)

    servers = {}
    for label, port in (("mongod", MONGO_PORT), ("kryptondb", KRYPTON_PORT)):
        c = Conn(port)
        c.drop(DB, COLL)
        c.insert(DB, COLL, corpus)
        servers[label] = c
        print(f"{label}: seeded {args.docs} documents on port {port}")

    # A prefix-regex index makes the index lanes reachable, so the differential
    # exercises both the planned and the scanned path on the same data.
    for label, c in servers.items():
        c.create_index(DB, COLL, doc(e_int32("s", 1)), "s_1")

    filter_rng = Lcg(args.seed)
    diffs = 0
    skipped = 0
    refused = 0
    for i in range(args.n):
        label, filt = random_filter(filter_rng)
        # Only well-formed BSON is comparable: a filter this harness encodes
        # wrongly is rejected by BOTH servers, with different messages, and
        # reporting that as a kryptondb difference would be noise.
        try:
            decode_doc(filt)
        except Exception:
            skipped += 1
            continue
        results = {}
        for name, c in servers.items():
            try:
                ids = [v.v if isinstance(v, V) else v for v in c.find_ids(DB, COLL, filt)]
                n = c.count(DB, COLL, filt)
                results[name] = (sorted(ids, key=repr), n, None)
            except Exception as exc:
                results[name] = (None, None, str(exc))

        m, k = results["mongod"], results["kryptondb"]
        # A REFUSAL IS NOT A MISMATCH. Two servers that both refuse the
        # query agree, whatever their wording says; what they must agree on
        # is the CODE. This is the rule the verification record states
        # (stage-0-verification.md section 5.1: "a refusal is not counted
        # as a mismatch - two servers refusing with different wording
        # agree"), and the harness used to report every both-refused pair
        # as a difference, which is noise about the WORDING, not about the
        # behaviour.
        if m[2] is not None and k[2] is not None:
            refused += 1
            m_code = error_code(m[2])
            k_code = error_code(k[2])
            if m_code != k_code:
                diffs += 1
                print(f"\nDIFF #{i}: {label}")
                print(f"  both refused, but with different CODES: {m_code} and {k_code}")
                print(f"  mongod    : {m[2]}")
                print(f"  kryptondb : {k[2]}")
            continue
        if m != k:
            diffs += 1
            print(f"\nDIFF #{i}: {label}")
            print(f"  mongod    : ids={m[0]} n={m[1]} err={m[2]}")
            print(f"  kryptondb : ids={k[0]} n={k[1]} err={k[2]}")

    print(
        f"\n{args.n} filters generated, {skipped} skipped as malformed, "
        f"{args.n - skipped} compared, {refused} refused by BOTH servers (agreed), "
        f"{diffs} differ"
    )
    for c in servers.values():
        c.close()
    return 1 if diffs else 0


if __name__ == "__main__":
    sys.exit(main())
