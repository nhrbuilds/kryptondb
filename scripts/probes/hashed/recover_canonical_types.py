#!/usr/bin/env python3
"""Recover the canonical type of every BSON type from a live mongod.

How a key is built: the digest is taken over the seed, then the canonical
type of the value (four bytes, little endian), then the region of the
value. The key is the first eight bytes of that digest, read little
endian. So for a value whose region is known, the canonical type is the
one four-byte number that reproduces the key mongod gives.

The probe therefore

  * asks mongod for the key of one value of every type - twice, with
    $toHashedIndexKey and with the bounds of the hashed index mongod
    builds over the value, and checks that the two agree,
  * builds the region of the value in every way the measurement leaves
    open (the order of the two halves of a timestamp, the order of the
    length and the subtype of a binary, and so on),
  * searches the four-byte number for each way, over a wide range, and
    keeps the ones that reproduce the key.

The region of a document, an array and a code-with-scope value ends with
the number of "no value", so those three are searched for together with
it: the empty document and the document that holds one null give two
keys that the same two numbers must reproduce.

A type whose number is found in exactly one way is recovered from the
server. A type whose number is not found, or found in more than one way,
is reported as not recovered.

Usage: recover_canonical_types.py [out.json]
"""
import hashlib
import json
import re
import struct
import sys

from bson.raw_bson import RawBSONDocument
from pymongo import MongoClient

import raw_bson as rb

URI = "mongodb://127.0.0.1:27017/?directConnection=true"

# The seed mongod hashes with.
SEED = struct.pack("<i", 0)

# The range the four-byte number is searched in. Every number that is
# found is reported with the range it was found in.
RANGE = 1 << 20

# The range the numbers that are searched for together are searched in.
PAIR_RANGE = 1 << 10


def key_of(coll, raw):
    """The key mongod gives for one value."""
    coll.drop()
    coll.insert_one(RawBSONDocument(raw))
    rows = list(coll.aggregate([{"$project": {"k": {"$toHashedIndexKey": "$x"}}}]))
    return rows[0]["k"] if rows else None


def bounds_of(client, coll, raw, filter_raw):
    """The bounds mongod reports for the hashed index over one value."""
    coll.drop()
    coll.insert_one(RawBSONDocument(raw))
    coll.create_index([("x", "hashed")])
    plan = client["probe_hash_types"].command(
        "explain", {"find": coll.name, "filter": RawBSONDocument(filter_raw)},
        verbosity="queryPlanner")
    stage = plan.get("queryPlanner", {}).get("winningPlan", {})
    while True:
        if "indexBounds" in stage:
            text = list(stage["indexBounds"].values())[0]
            if isinstance(text, str):
                text = [text]
            numbers = re.findall(r"-?\d+", text[0])
            return [int(number) for number in numbers]
        inner = stage.get("inputStage") or stage.get("queryPlan")
        if not inner:
            return None
        stage = inner


def parse_bound(part):
    """One end of an index bound: a number, or the text of one."""
    if isinstance(part, (list, tuple)):
        return parse_bound(part[0])
    if isinstance(part, str):
        numbers = re.findall(r"-?\d+", part)
        return int(numbers[0])
    if isinstance(part, float):
        return int(part)
    return int(part)


def key_from_digest(digest):
    """The key: the first eight bytes of the digest, read little endian."""
    return int.from_bytes(digest[:8], "little", signed=True)


def search(key, region, span=RANGE):
    """The four-byte numbers that make the key, for one region."""
    found = []
    for tag in range(-span, span + 1):
        digest = hashlib.md5(SEED + struct.pack("<i", tag) + region).digest()
        if key_from_digest(digest) == key:
            found.append(tag)
    return found


def search_document(key_empty, key_single, span=PAIR_RANGE):
    """The number of a document and the number of "no value", together."""
    found = []
    for tag in range(-span, span + 1):
        head = SEED + struct.pack("<i", tag)
        for none in range(-span, span + 1):
            tail = struct.pack("<i", none)
            if key_from_digest(hashlib.md5(head + tail).digest()) != key_empty:
                continue
            # A field is written as its type, then its name, then its region.
            region = struct.pack("<i", 5) + b"a\x00" + tail
            if key_from_digest(hashlib.md5(head + region).digest()) == key_single:
                found.append((tag, none))
    return found


def recover(client):
    """The canonical type of every type, as the server gives it."""
    coll = client["probe_hash_types"]["recover"]
    bounds_coll = client["probe_hash_types"]["bounds"]
    out = {"range": RANGE, "pair_range": PAIR_RANGE, "types": {}}

    def record(label, type_byte, payload, regions, check_bounds=True):
        """The numbers that make the key mongod gives for one value."""
        raw = rb.one(type_byte, payload)
        key = key_of(coll, raw)
        found = []
        for name, region in regions.items():
            for tag in search(key, region):
                found.append((tag, name))
        entry = {"key": key, "found": found}
        if check_bounds:
            try:
                filt = rb.document(rb.element(type_byte, "x", payload))
                bounds = bounds_of(client, bounds_coll, raw, filt)
                entry["bounds"] = bounds
                entry["bounds_agree"] = (bounds is not None and len(bounds) == 2
                                         and bounds[0] == bounds[1] == key)
            except Exception as error:
                entry["bounds"] = "ERR: " + str(error).split("full error:", 1)[0].strip()[:120]
                entry["bounds_agree"] = False
        out["types"][label] = entry
        print("%-20s key=%-22s found=%-28s bounds agree: %s"
              % (label, key, found, entry.get("bounds_agree")), file=sys.stderr)
        return key

    # The types whose region is empty: the canonical type is the only
    # thing the digest holds besides the seed.
    for label, type_byte in [("null", rb.NULL), ("undefined", rb.UNDEFINED),
                              ("minKey", 0xFF), ("maxKey", 0x7F)]:
        record(label, type_byte, b"", {"empty": b""})

    # The types whose region is a fixed number of bytes.
    record("number", rb.INT64, struct.pack("<q", 5), {"int64": struct.pack("<q", 5)})
    record("bool", rb.BOOLEAN, b"\x01", {"true": b"\x01", "false": b"\x00"})
    record("date", rb.DATETIME, struct.pack("<q", 1767312000000),
           {"millis": struct.pack("<q", 1767312000000)})
    record("objectId", rb.OBJECT_ID, bytes.fromhex("0123456789abcdef01234567"),
           {"bytes": bytes.fromhex("0123456789abcdef01234567")})

    # The timestamp: the two halves can be written in either order.
    record("timestamp", rb.TIMESTAMP, struct.pack("<II", 1, 2),
           {"increment-then-time": struct.pack("<II", 1, 2),
            "time-then-increment": struct.pack("<II", 2, 1)})

    # The binary: the length, the subtype and the payload can be written
    # in more than one order.
    payload = b"\x01\x02"
    record("binData", rb.BINARY, rb.binary(payload),
           {"length-subtype-payload": struct.pack("<i", len(payload)) + b"\x00" + payload,
            "subtype-length-payload": b"\x00" + struct.pack("<i", len(payload)) + payload,
            "length-payload": struct.pack("<i", len(payload)) + payload,
            "length-plus-one-subtype-payload": struct.pack("<i", len(payload) + 1) + b"\x00" + payload})

    # The string and the symbol: the same text, written as either.
    text = "hello"
    for label, type_byte in [("string", rb.STRING), ("symbol", rb.SYMBOL)]:
        record(label, type_byte, rb.string(text),
               {"length-bytes-nul": rb.string(text),
                "bytes-nul": text.encode() + b"\x00"})

    # The javascript: the code is written like a string.
    code = "return 1;"
    record("javascript", rb.JAVASCRIPT, rb.string(code),
           {"length-bytes-nul": rb.string(code),
            "bytes-nul": code.encode() + b"\x00"})

    # The dbpointer: the namespace and the object id.
    namespace = "db.coll"
    oid = bytes.fromhex("0123456789abcdef01234567")
    record("dbPointer", rb.DB_POINTER, rb.string(namespace) + oid,
           {"namespace-oid": rb.string(namespace) + oid,
            "oid-namespace": oid + rb.string(namespace)})

    # The regex: the pattern and the options, each ended by a NUL.
    record("regex", rb.REGEX, b"ab\x00i\x00",
           {"pattern-nul-options-nul": b"ab\x00i\x00",
            "pattern-options-nul": b"abi\x00"})

    # The document and the number of "no value": the empty document and
    # the document that holds one null give two keys that the same two
    # numbers must reproduce.
    key_empty = key_of(coll, rb.one(rb.DOCUMENT, rb.document(b"")))
    key_single = key_of(coll, rb.one(rb.DOCUMENT, rb.document(rb.element(rb.NULL, "a", b""))))
    pairs = search_document(key_empty, key_single)
    out["types"]["document"] = {"key_empty": key_empty, "key_single": key_single,
                                 "found": pairs}
    print("%-20s empty=%-22s single=%-22s found=%s"
          % ("document", key_empty, key_single, pairs), file=sys.stderr)

    if len(pairs) != 1:
        print("the document and the number of no value are not recovered", file=sys.stderr)
    else:
        tag, none = pairs[0]
        out["none"] = none
        out["types"]["noValue"] = {"tag": none}
        print("%-20s %s" % ("noValue", none), file=sys.stderr)

        # The array: the region of the empty array is the number of no
        # value. A hashed index does not take an array, so there are no
        # bounds to compare with.
        record("array", rb.ARRAY, rb.array([]),
               {"no-value": struct.pack("<i", none)}, check_bounds=False)

        # The code with scope: the code, then the scope, then the number
        # of no value.
        scope = rb.document(rb.element(rb.INT32, "a", struct.pack("<i", 1)))
        # The code of a code-with-scope value is written without the
        # length a plain code carries, and the scope is written as the
        # fields of a document.
        region = (code.encode() + b"\x00" + struct.pack("<i", 10) + b"a\x00"
                  + struct.pack("<q", 1) + struct.pack("<i", none))
        record("javascriptWithScope", rb.JAVASCRIPT_WITH_SCOPE,
               rb.javascript_with_scope(code, scope), {"scope": region})

        # A cross-check: a document that holds two fields of two types
        # and an array that holds one element must come out of the same
        # numbers.
        two_fields = rb.document(rb.element(rb.NULL, "a", b"")
                                 + rb.element(rb.INT32, "b", struct.pack("<i", 1)))
        record("document-check", rb.DOCUMENT, two_fields,
               {"two-fields": (struct.pack("<i", 5) + b"a\x00"
                               + struct.pack("<i", 10) + b"b\x00" + struct.pack("<q", 1)
                               + struct.pack("<i", none))},
               check_bounds=False)

        one_element = rb.array([(rb.NULL, b"")])
        record("array-check", rb.ARRAY, one_element,
               {"one-element": struct.pack("<i", 5) + b"0\x00" + struct.pack("<i", none)},
               check_bounds=False)

    return out


def rust_table(recovered):
    """The table the recovered numbers make, in the shape the Rust file has."""
    groups = [
        ("Bson::MinKey", ["minKey"]),
        ("Bson::MaxKey", ["maxKey"]),
        ("Bson::Undefined", ["undefined"]),
        ("Bson::Null", ["null"]),
        ("Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)",
         ["number"]),
        ("Bson::String(_) | Bson::Symbol(_)", ["string", "symbol"]),
        ("Bson::Document(_)", ["object"]),
        ("Bson::Array(_)", ["array"]),
        ("Bson::Binary(_)", ["binData"]),
        ("Bson::ObjectId(_)", ["objectId"]),
        ("Bson::Boolean(_)", ["bool"]),
        ("Bson::DateTime(_)", ["date"]),
        ("Bson::Timestamp(_)", ["timestamp"]),
        ("Bson::RegularExpression(_)", ["regex"]),
        ("Bson::DbPointer(_)", ["dbPointer"]),
        ("Bson::JavaScriptCode(_)", ["javascript"]),
        ("Bson::JavaScriptCodeWithScope(_)", ["javascriptWithScope"]),
    ]
    lines = []
    for pattern, labels in groups:
        values = set()
        for label in labels:
            # The document is searched for together with the number of
            # "no value", so it is stored under its own name.
            key = "document" if label == "object" else label
            found = recovered["types"].get(key, {}).get("found", [])
            if len(found) != 1:
                values.add(None)
            else:
                values.add(found[0][0])
        if len(values) != 1 or None in values:
            lines.append("        %s => NOT RECOVERED," % pattern)
        else:
            lines.append("        %s => %d," % (pattern, values.pop()))
    return "\n".join(lines)


def main():
    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    recovered = recover(client)
    client.close()
    json.dump(recovered,
              open(sys.argv[1] if len(sys.argv) > 1 else "recovered.json", "w"),
              indent=1, default=str)
    print("")
    print("the table the server gives:")
    print(rust_table(recovered))
    print("")
    print("the number of no value: %s" % recovered.get("none"))


if __name__ == "__main__":
    main()

