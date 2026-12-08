#!/usr/bin/env python3
"""Probe the `$exists` predicate: which documents it selects, on every server.

The byte matcher answers `$exists` from the element's presence alone (the
fast path the scan loop needed), so the predicate has to agree with mongod
on every shape: a missing field, an explicit null, an undefined value, an
array, a subdocument, a dotted path, a non-boolean operand, and an operator
document that carries `$exists` beside another operator.

`undefined` is written as RAW BSON: pymongo's encoder has no type for it,
and the corpus and the filters need the real type byte (6), not a stand-in.

Measured against mongod 8.3.9 (27099), mongod 9.0.8 (27100) and KryptonDB
(27199): the three answer the same on every case.

Usage: probe_exists_paths.py [--mongo-port 27099] [--mongo9-port 27100]
                             [--kryptondb-port 27199] [--out FILE]
"""
from __future__ import annotations

import argparse
import struct
import sys

from bson.raw_bson import RawBSONDocument
from pymongo import MongoClient


def bson_doc(elements: bytes) -> bytes:
    """A BSON document out of its raw elements."""
    return struct.pack("<i", 4 + len(elements) + 1) + elements + b"\x00"


def element(ty: int, name: str, payload: bytes = b"") -> bytes:
    return bytes([ty]) + name.encode() + b"\x00" + payload


def undefined(name: str) -> bytes:
    """`name: undefined` — BSON type 6, no payload."""
    return element(0x06, name)


# The corpus: one document per shape the predicate has to tell apart.
CORPUS = [
    {"_id": 0, "a": 1},
    {"_id": 1, "a": None},
    RawBSONDocument(bson_doc(element(0x12, "_id") + struct.pack("<q", 2) + undefined("a"))),
    {"_id": 3, "a": [1, 2]},
    {"_id": 4, "a": {"b": 1}},
    {"_id": 5, "b": 1},
    {"_id": 6, "n": {"x": 1}},
    {"_id": 7, "n": {"y": 2}},
    {"_id": 8, "n": {}},
    {"_id": 9},
]


# The filters: every `$exists` shape, and the operand coercions mongod does.
FILTERS = [
    ("exists true", {"a": {"$exists": True}}),
    ("exists false", {"a": {"$exists": False}}),
    ("exists 1", {"a": {"$exists": 1}}),
    ("exists 0", {"a": {"$exists": 0}}),
    ("exists 2 (truthy)", {"a": {"$exists": 2}}),
    ("exists string (truthy)", {"a": {"$exists": "yes"}}),
    ("exists null (falsy)", {"a": {"$exists": None}}),
    ("exists undefined (falsy)",
     RawBSONDocument(bson_doc(element(0x03, "a", bson_doc(undefined("$exists")))))),
    ("exists true, dotted", {"n.x": {"$exists": True}}),
    ("exists false, dotted", {"n.x": {"$exists": False}}),
    ("exists true, beside $gt", {"a": {"$exists": True, "$gt": 0}}),
    ("exists false, beside $gt", {"a": {"$exists": False, "$gt": 0}}),
    ("exists true, two keys", {"a": {"$exists": True}, "b": {"$exists": False}}),
    ("exists true, missing field", {"zz": {"$exists": True}}),
    ("exists false, missing field", {"zz": {"$exists": False}}),
]


def seed(client):
    db = client["probe_exists"]
    db.drop_collection("c")
    db.c.insert_many(CORPUS)


def answer(client, filt):
    """The selected ids and the count, as the server answers them."""
    db = client["probe_exists"]
    ids = sorted(d["_id"] for d in db.c.find(filt, {"_id": 1}))
    return ids, db.c.count_documents(filt)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    servers = [
        ("mongod 8.3.9", MongoClient("127.0.0.1", args.mongo_port, serverSelectionTimeoutMS=5000)),
        ("mongod 9.0.8", MongoClient("127.0.0.1", args.mongo9_port, serverSelectionTimeoutMS=5000)),
        ("kryptondb 1.1.0", MongoClient("127.0.0.1", args.kryptondb_port, serverSelectionTimeoutMS=5000)),
    ]

    lines = []
    divergent = 0
    for _label, client in servers:
        seed(client)

    for name, filt in FILTERS:
        row = [name]
        answers = []
        for label, client in servers:
            ids, count = answer(client, filt)
            answers.append((ids, count))
            row.append("%s ids=%s count=%d" % (label, ids, count))
        same = all(a == answers[0] for a in answers)
        if not same:
            divergent += 1
        row.append("AGREE" if same else "DIVERGE")
        lines.append(" | ".join(row))

    out = "\n".join(lines) + "\n"
    print(out, end="")
    if args.out:
        with open(args.out, "w") as fh:
            fh.write(out)
    if divergent:
        print("DIVERGED on %d of %d cases" % (divergent, len(FILTERS)))
        return 1
    print("no divergence: %d cases, three servers" % len(FILTERS))
    return 0


if __name__ == "__main__":
    sys.exit(main())
