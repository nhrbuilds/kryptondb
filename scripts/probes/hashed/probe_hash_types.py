#!/usr/bin/env python3
"""Which BSON types does the live mongod take, and what key does it give them?

Each type is written by hand (raw_bson.py), inserted, and hashed twice:
once with $toHashedIndexKey and once by reading the bounds of the hashed
index mongod builds over it. What mongod answers is recorded.
"""
import json
import sys

from bson.raw_bson import RawBSONDocument
from pymongo import MongoClient

import raw_bson as rb

URI = "mongodb://127.0.0.1:27017/?directConnection=true"

CASES = [
    ("double", rb.DOUBLE, rb.struct.pack("<d", 1.5)),
    ("string", rb.STRING, rb.string("hello")),
    ("object", rb.DOCUMENT, rb.document(rb.element(rb.INT32, "a", rb.struct.pack("<i", 1)))),
    ("array", rb.ARRAY, rb.array([(rb.INT32, rb.struct.pack("<i", 1))])),
    ("binData", rb.BINARY, rb.binary(b"\x01\x02")),
    ("undefined", rb.UNDEFINED, b""),
    ("objectId", rb.OBJECT_ID, bytes.fromhex("0123456789abcdef01234567")),
    ("bool", rb.BOOLEAN, b"\x01"),
    ("date", rb.DATETIME, rb.struct.pack("<q", 1767312000000)),
    ("null", rb.NULL, b""),
    ("regex", rb.REGEX, b"ab\x00i\x00"),
    ("dbPointer", rb.DB_POINTER, rb.string("db.coll") + bytes.fromhex("0123456789abcdef01234567")),
    ("javascript", rb.JAVASCRIPT, rb.string("return 1;")),
    ("symbol", rb.SYMBOL, rb.string("sym")),
    ("javascriptWithScope", rb.JAVASCRIPT_WITH_SCOPE,
     rb.javascript_with_scope("return 1;", rb.document(rb.element(rb.INT32, "a", rb.struct.pack("<i", 1))))),
    ("int32", rb.INT32, rb.struct.pack("<i", 5)),
    ("timestamp", rb.TIMESTAMP, rb.struct.pack("<II", 1, 2)),
    ("int64", rb.INT64, rb.struct.pack("<q", 5)),
    ("decimal", rb.DECIMAL128, bytes(16)),
    ("minKey", 0xFF, b""),
    ("maxKey", 0x7F, b""),
]


def keys_of(raw):
    """The two keys mongod gives for one value, and what it says about it."""
    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    coll = client["probe_hash_types"]["types"]
    coll.drop()
    coll.create_index([("x", "hashed")])
    entry = {}
    try:
        coll.insert_one(RawBSONDocument(raw))
        entry["insert"] = "OK"
    except Exception as error:
        entry["insert"] = "ERR: " + str(error).split("full error:", 1)[0].strip()[:160]
        return entry
    try:
        rows = list(coll.aggregate([{"$project": {"k": {"$toHashedIndexKey": "$x"}}}]))
        entry["toHashedIndexKey"] = rows[0]["k"] if rows else None
    except Exception as error:
        entry["toHashedIndexKey"] = "ERR: " + str(error).split("full error:", 1)[0].strip()[:160]
    try:
        plan = client["probe_hash_types"].command(
            "explain", {"find": coll.name, "filter": {"x": {"$eq": None}}},
            verbosity="queryPlanner", document_class=RawBSONDocument)
        stage = plan.get("queryPlanner", {}).get("winningPlan", {})
        while True:
            if "bounds" in stage:
                entry["bounds"] = {k: list(v) for k, v in stage["bounds"].items()}
                break
            inner = stage.get("inputStage") or stage.get("queryPlan")
            if not inner:
                break
            stage = inner
    except Exception as error:
        entry["bounds"] = "ERR: " + str(error).split("full error:", 1)[0].strip()[:160]
    client.close()
    return entry


def main():
    out = {}
    for label, type_byte, payload in CASES:
        entry = keys_of(rb.one(type_byte, payload))
        out[label] = dict(entry, type_byte=type_byte, payload=payload.hex())
        print("%-22s %s" % (label, json.dumps(entry, default=str)), file=sys.stderr)
    json.dump(out, open(sys.argv[1], "w"), indent=1, default=str)


if __name__ == "__main__":
    main()
