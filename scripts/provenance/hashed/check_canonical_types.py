#!/usr/bin/env python3
"""Check the shipped canonical-type table against a live mongod.

The table in crates/kryptondb-core/src/hashed.rs is read out of the Rust
source, the canonical type of every type is recovered from the server (see
recover_canonical_types.py), and the two are compared.

Usage: check_canonical_types.py [path/to/hashed.rs]
"""
import json
import os
import re
import sys

from pymongo import MongoClient

from recover_canonical_types import URI, recover

# Which arm of the shipped table covers which type: the set of the BSON
# variants the arm names.
ARMS = {
    "minKey": {"MinKey"},
    "maxKey": {"MaxKey"},
    "undefined": {"Undefined"},
    "null": {"Null"},
    "number": {"Int32", "Int64", "Double", "Decimal128"},
    "string": {"String", "Symbol"},
    "symbol": {"String", "Symbol"},
    "object": {"Document"},
    "array": {"Array"},
    "binData": {"Binary"},
    "objectId": {"ObjectId"},
    "bool": {"Boolean"},
    "date": {"DateTime"},
    "timestamp": {"Timestamp"},
    "regex": {"RegularExpression"},
    "dbPointer": {"DbPointer"},
    "javascript": {"JavaScriptCode"},
    "javascriptWithScope": {"JavaScriptCodeWithScope"},
}


def shipped_table(path):
    """The arms of the shipped table, read out of the Rust source."""
    source = open(path).read()
    body = source.split("fn canonical_type", 1)[1].split("fn hash_value", 1)[0]
    arms = []
    for line in body.splitlines():
        match = re.match(r"\s*(Bson::.*?)\s*=>\s*(-?\d+)\s*,\s*$", line)
        if match:
            variants = set(re.findall(r"Bson::(\w+)", match.group(1)))
            arms.append((variants, int(match.group(2)), match.group(1).strip()))
    return arms


def shipped_value(arms, wanted):
    """The number the shipped table holds for a type."""
    values = [value for variants, value, _ in arms if variants == wanted]
    if len(values) == 1:
        return values[0]
    return "?%s" % values


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        os.path.dirname(os.path.abspath(__file__)),
        "..", "..", "..", "crates", "kryptondb-core", "src", "hashed.rs")
    arms = shipped_table(path)
    print("shipped table: %s" % path)
    for variants, value, pattern in arms:
        print("  %-70s %d" % (pattern, value))

    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    recovered = recover(client)
    client.close()

    print("")
    print("%-22s %-10s %-10s %s" % ("type", "shipped", "server", "evidence"))
    bad = 0
    for label, wanted in ARMS.items():
        # The document is searched for together with the number of "no
        # value", so it is stored under its own name.
        key = "document" if label == "object" else label
        entry = recovered["types"].get(key, {})
        found = entry.get("found", [])
        shipped = shipped_value(arms, wanted)
        if len(found) != 1:
            print("%-22s %-10s %-10s NOT RECOVERED" % (label, shipped, "?"))
            bad += 1
            continue
        server = found[0][0]
        evidence = ""
        if "key" in entry:
            evidence = "key %s" % entry["key"]
        elif "key_empty" in entry:
            evidence = "key %s (the document) and %s (the document with one null)"
            evidence %= (entry["key_empty"], entry["key_single"])
        if "bounds" in entry:
            evidence += ", index bounds %s" % ("agree" if entry.get("bounds_agree")
                                             else entry.get("bounds"))
        if shipped != server:
            print("%-22s %-10s %-10s %s  MISMATCH"
                  % (label, shipped, server, evidence))
            bad += 1
        else:
            print("%-22s %-10s %-10s %s" % (label, shipped, server, evidence))

    # The number of "no value" is not a type of the table, but the region
    # of a document, an array and a code-with-scope value ends with it.
    if "none" in recovered:
        print("%-22s %-10s %-10s" % ("noValue", "-", recovered["none"]))

    print("")
    print("the table and the server %s" % ("agree" if bad == 0 else "DISAGREE"))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
