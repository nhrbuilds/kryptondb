#!/usr/bin/env python3
"""Measure the RECORD LAYOUT: the field order mongod stores a document in.

mongod stores the "_id" FIRST, whatever order the write carried the fields
in. This probe measures that order, and the no-op accounting of a
replacement, against three servers side by side:

  * mongod 8.3.9 on --mongo-port (the reference server),
  * mongod 9.0.8 on --mongo9-port (the MongoDB 9.0 reference),
  * kryptondb on --kryptondb-port.

The documents are hand-built BSON, sent over a raw OP_MSG socket: pymongo
hoists "_id" to the front of every top-level document it encodes, so a
driver-encoded probe cannot answer a question about field order at all.

Usage:
  probe_record_layout.py --mongo-port 27099 --mongo9-port 27100 \\
      --kryptondb-port 27199 --out results/2026-12-06/record-layout-raw.json
"""
from __future__ import annotations

import argparse
import json
import socket
import struct

import bson
from pymongo import MongoClient

DB = "record_layout_probe"
COLL = "c"

# --- the hand-built BSON -------------------------------------------------
# A document is [i32 len][elements][0x00]; an element is
# [type][name][0x00][value]. An array is a document whose keys are the
# element indexes.

T_STR, T_DOC, T_ARR, T_I32, T_BOOL = 0x02, 0x03, 0x04, 0x10, 0x08


def el(name, ty, payload):
    return bytes([ty]) + name.encode() + b"\x00" + payload


def i32(v):
    return struct.pack("<i", v)


def s(v):
    b = v.encode()
    return i32(len(b) + 1) + b + b"\x00"


def boolean(v):
    return b"\x01" if v else b"\x00"


def doc(pairs):
    """The bytes of a document, from its (name, type, payload) elements."""
    body = b"".join(el(n, t, p) for n, t, p in pairs)
    return struct.pack("<i", len(body) + 5) + body + b"\x00"


def arr_of_docs(docs):
    """The bytes of an array of documents."""
    return doc([(str(i), T_DOC, d) for i, d in enumerate(docs)])


def raw_command(port, body_pairs, seqs=None):
    """One OP_MSG command, hand-built, over a raw socket."""
    body = doc(body_pairs)
    payload = struct.pack("<I", 0) + b"\x00" + body
    if seqs:
        ident = b"documents\x00"
        chunk = ident + b"".join(seqs)
        payload += b"\x01" + i32(len(chunk) + 4) + chunk
    header = struct.pack("<iiii", 16 + len(payload), 1, 0, 2013)
    sock = socket.create_connection(("127.0.0.1", port), timeout=20)
    try:
        sock.sendall(header + payload)
        head = sock.recv(16)
        length = struct.unpack("<i", head[:4])[0]
        rest = b""
        while len(rest) < length - 16:
            chunk = sock.recv(length - 16 - len(rest))
            if not chunk:
                break
            rest += chunk
    finally:
        sock.close()
    return bson.decode(rest[5:])


# --- the cases -----------------------------------------------------------


def cases():
    """Every write whose stored layout (or no-op accounting) is measured."""
    seed3 = [("_id", T_I32, i32(1)), ("a", T_I32, i32(1)), ("b", T_I32, i32(2))]
    return [
        # the insert: the "_id" first, in the middle, last, and absent
        {"name": "insert_id_first", "kind": "insert",
         "doc": [("_id", T_I32, i32(5)), ("z", T_I32, i32(1)), ("a", T_I32, i32(2))]},
        {"name": "insert_id_middle", "kind": "insert",
         "doc": [("z", T_I32, i32(1)), ("_id", T_I32, i32(5)), ("a", T_I32, i32(2))]},
        {"name": "insert_id_last", "kind": "insert",
         "doc": [("z", T_I32, i32(1)), ("a", T_I32, i32(2)), ("_id", T_I32, i32(5))]},
        {"name": "insert_no_id", "kind": "insert",
         "doc": [("z", T_I32, i32(1)), ("a", T_I32, i32(2))]},
        # the replacement: the "_id" first, in the middle, last, and absent
        {"name": "replace_id_first", "kind": "replace", "seed": seed3,
         "u": [("_id", T_I32, i32(1)), ("a", T_I32, i32(1)), ("b", T_I32, i32(2))]},
        {"name": "replace_reorder", "kind": "replace", "seed": seed3,
         "u": [("_id", T_I32, i32(1)), ("b", T_I32, i32(2)), ("a", T_I32, i32(1))]},
        {"name": "replace_id_middle", "kind": "replace", "seed": seed3,
         "u": [("a", T_I32, i32(1)), ("_id", T_I32, i32(1)), ("b", T_I32, i32(2))]},
        {"name": "replace_id_last", "kind": "replace", "seed": seed3,
         "u": [("a", T_I32, i32(1)), ("b", T_I32, i32(2)), ("_id", T_I32, i32(1))]},
        {"name": "replace_no_id", "kind": "replace", "seed": seed3,
         "u": [("b", T_I32, i32(2)), ("a", T_I32, i32(1))]},
        {"name": "replace_empty", "kind": "replace",
         "seed": [("_id", T_I32, i32(1))], "u": []},
        # the replacement on a one-field document
        {"name": "replace_one_field_no_id", "kind": "replace",
         "seed": [("_id", T_I32, i32(1))], "u": [("a", T_I32, i32(1))]},
        # the replacement on a two-field document
        {"name": "replace_two_field_no_id", "kind": "replace",
         "seed": [("_id", T_I32, i32(1)), ("a", T_I32, i32(1))],
         "u": [("a", T_I32, i32(1))]},
        # the upsert: a replacement with and without an "_id", and an operator
        {"name": "upsert_replacement", "kind": "upsert",
         "q": [("k", T_I32, i32(1))], "u": [("b", T_I32, i32(1)), ("a", T_I32, i32(2))]},
        {"name": "upsert_replacement_with_id", "kind": "upsert",
         "q": [("k", T_I32, i32(1))],
         "u": [("b", T_I32, i32(1)), ("_id", T_I32, i32(9)), ("a", T_I32, i32(2))]},
        {"name": "upsert_operator", "kind": "upsert",
         "q": [("k", T_I32, i32(1))], "u": [("$set", T_DOC, doc([("q", T_I32, i32(1))]))]},
        {"name": "upsert_operator_two_fields", "kind": "upsert",
         "q": [("b", T_I32, i32(1)), ("a", T_I32, i32(2))],
         "u": [("$set", T_DOC, doc([("q", T_I32, i32(1))]))]},
        # the operator update: a new field, a removed field, a renamed field
        {"name": "set_appends", "kind": "update",
         "seed": [("_id", T_I32, i32(1)), ("a", T_I32, i32(1))],
         "u": [("$set", T_DOC, doc([("n", T_I32, i32(9))]))]},
        {"name": "unset_removes", "kind": "update",
         "seed": [("_id", T_I32, i32(1)), ("x", T_I32, i32(1)), ("y", T_I32, i32(2))],
         "u": [("$unset", T_DOC, doc([("y", T_I32, i32(0))]))]},
        {"name": "rename_keeps_the_position", "kind": "update",
         "seed": [("_id", T_I32, i32(1)), ("x", T_I32, i32(1)), ("y", T_I32, i32(2))],
         "u": [("$rename", T_DOC, doc([("x", T_STR, s("w"))]))]},
        # the pipeline update
        {"name": "pipeline_appends", "kind": "pipeline",
         "seed": [("_id", T_I32, i32(1)), ("a", T_I32, i32(1))],
         "stages": [[("$set", T_DOC, doc([("z", T_I32, i32(2))]))]]},
        # the findAndModify replacement: the order of the value it returns
        {"name": "find_and_modify_replacement", "kind": "fam",
         "seed": seed3,
         "u": [("b", T_I32, i32(1)), ("_id", T_I32, i32(1)), ("a", T_I32, i32(2))]},
    ]


def update_command(port, updates):
    return raw_command(port, [
        ("update", T_STR, s(COLL)),
        ("updates", T_ARR, arr_of_docs(updates)),
        ("$db", T_STR, s(DB)),
    ])


def run_case(port, case):
    """One case, measured on one server."""
    kind = case["kind"]
    if kind == "insert":
        reply = raw_command(port, [
            ("insert", T_STR, s(COLL)), ("$db", T_STR, s(DB)),
        ], seqs=[doc(case["doc"])])
        return {"ok": reply.get("ok"), "n": reply.get("n")}
    if kind == "replace":
        raw_command(port, [
            ("insert", T_STR, s(COLL)), ("$db", T_STR, s(DB)),
        ], seqs=[doc(case["seed"])])
        u = doc(case["u"])
        one = doc([("q", T_DOC, doc([("_id", T_I32, i32(1))])), ("u", T_DOC, u)])
        reply = update_command(port, [one])
        second = update_command(port, [one])
        return {"ok": reply.get("ok"), "n": reply.get("n"),
                "nmod": reply.get("nModified"), "nmod2": second.get("nModified")}
    if kind == "upsert":
        u = doc(case["u"])
        one = doc([("q", T_DOC, doc(case["q"])), ("u", T_DOC, u),
                   ("upsert", T_BOOL, boolean(True))])
        reply = update_command(port, [one])
        return {"ok": reply.get("ok"), "n": reply.get("n"),
                "nmod": reply.get("nModified")}
    if kind == "update":
        raw_command(port, [
            ("insert", T_STR, s(COLL)), ("$db", T_STR, s(DB)),
        ], seqs=[doc(case["seed"])])
        u = doc(case["u"])
        one = doc([("q", T_DOC, doc([("_id", T_I32, i32(1))])), ("u", T_DOC, u)])
        reply = update_command(port, [one])
        return {"ok": reply.get("ok"), "n": reply.get("n"),
                "nmod": reply.get("nModified")}
    if kind == "pipeline":
        raw_command(port, [
            ("insert", T_STR, s(COLL)), ("$db", T_STR, s(DB)),
        ], seqs=[doc(case["seed"])])
        stages = arr_of_docs([doc(stage) for stage in case["stages"]])
        one = doc([("q", T_DOC, doc([("_id", T_I32, i32(1))])), ("u", T_ARR, stages)])
        reply = update_command(port, [one])
        return {"ok": reply.get("ok"), "n": reply.get("n"),
                "nmod": reply.get("nModified")}
    if kind == "fam":
        raw_command(port, [
            ("insert", T_STR, s(COLL)), ("$db", T_STR, s(DB)),
        ], seqs=[doc(case["seed"])])
        u = doc(case["u"])
        reply = raw_command(port, [
            ("findAndModify", T_STR, s(COLL)),
            ("query", T_DOC, doc([("_id", T_I32, i32(1))])),
            ("update", T_DOC, u),
            ("new", T_BOOL, boolean(True)),
            ("$db", T_STR, s(DB)),
        ])
        value = reply.get("value")
        order = list(value.keys()) if isinstance(value, dict) else None
        return {"ok": reply.get("ok"), "value_order": order}
    raise AssertionError("unknown kind %r" % kind)


def stored_order(client):
    """The field order of the document the write left behind."""
    docs = list(client[DB][COLL].find())
    if not docs:
        return None
    return list(docs[0].keys())


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    servers = [
        ("mongo8.3.9", args.mongo_port),
        ("mongo9.0.8", args.mongo9_port),
        ("kryptondb", args.kryptondb_port),
    ]
    clients = {
        tag: MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port,
                         serverSelectionTimeoutMS=8000, socketTimeoutMS=45000)
        for tag, port in servers
    }

    rows = []
    for case in cases():
        for tag, port in servers:
            client = clients[tag]
            try:
                client[DB].drop_collection(COLL)
            except Exception:  # noqa: BLE001
                pass
            try:
                result = run_case(port, case)
            except Exception as exc:  # noqa: BLE001
                result = {"error": "%s: %s" % (type(exc).__name__, exc)}
            order = stored_order(client)
            row = {"case": case["name"], "server": tag}
            row.update(result)
            row["order"] = order
            rows.append(row)

    payload = {"cases": [c["name"] for c in cases()], "rows": rows}
    with open(args.out, "w") as handle:
        json.dump(payload, handle, indent=1, sort_keys=True)
    print("cases=%d rows=%d" % (len(cases()), len(rows)))
    for tag, client in clients.items():
        try:
            client.drop_database(DB)
        except Exception:  # noqa: BLE001
            pass
        client.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

