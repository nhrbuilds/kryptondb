#!/usr/bin/env python3
"""Check the shipped region table against a live mongod.

The table in crates/kryptondb-core/src/hashed.rs is read out of the Rust
source, the region number of every type is recovered from the server (see
recover_canonical_types.py), and the two are compared.

The source spells the table in three parts, and all three are read here:

  * `enum Region` — the regions, in the order `REGION_NUMBERS` is written
    in, so a variant's position is its index;
  * `const REGION_NUMBERS` — one number per region, in that order;
  * `Region::of` — which BSON types reach which region.

Usage: check_canonical_types.py [path/to/hashed.rs]
"""
import json
import os
import re
import sys

from pymongo import MongoClient

from recover_canonical_types import URI, recover

# Which region the source must send each type to: the set of the BSON
# variants the type covers.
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


def region_order(source):
    """The regions in the order the numbers are written in."""
    body = source.split("enum Region {", 1)[1].split("}", 1)[0]
    body = re.sub(r"//[^\n]*", "", body)
    return [word for word in re.findall(r"[A-Za-z]\w*", body)]


def region_numbers(source):
    """The number each region leads a canonical form with."""
    body = source.split("const REGION_NUMBERS", 1)[1].split("];", 1)[0]
    body = body.split("=", 1)[1]
    body = re.sub(r"//[^\n]*", "", body)
    return [int(number) for number in re.findall(r"-?\d+", body)]


def region_of(source):
    """The BSON variants each region covers, from `Region::of`'s arms."""
    body = source.split("fn of(v: &Bson) -> Region {", 1)[1].split("fn number", 1)[0]
    # An arm whose region is written inside braces spans several lines; fold
    # it back onto one so the arm's variants and its region read together.
    body = re.sub(r"=>\s*\{\s*Region::(\w+)\s*\}", r"=> Region::\1", body)
    arms = []
    for line in body.splitlines():
        match = re.match(r"\s*(Bson::.*?)\s*=>\s*Region::(\w+)\s*,?\s*$", line)
        if match:
            variants = set(re.findall(r"Bson::(\w+)", match.group(1)))
            arms.append((variants, match.group(2)))
    return arms


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        os.path.dirname(os.path.abspath(__file__)),
        "..", "..", "..", "crates", "kryptondb-core", "src", "hashed.rs")
    source = open(path).read()
    order = region_order(source)
    numbers = region_numbers(source)
    arms = region_of(source)
    print("shipped table: %s" % path)
    print("  %d regions, %d numbers, %d arms" % (len(order), len(numbers), len(arms)))
    if len(order) != len(numbers):
        print("the region list and the number list do not line up")
        return 1
    number_of = dict(zip(order, numbers))
    for variants, region in arms:
        print("  %-70s %s = %d"
              % (" | ".join("Bson::" + v for v in sorted(variants)), region,
                 number_of[region]))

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
        regions = [region for variants, region in arms if variants == wanted]
        shipped = number_of[regions[0]] if len(regions) == 1 else "?%s" % regions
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

    # The number of "no value" is not a region of the table, but the region
    # of a document, an array and a code-with-scope value ends with it.
    if "none" in recovered:
        print("%-22s %-10s %-10s" % ("noValue", "-", recovered["none"]))

    print("")
    print("the table and the server %s" % ("agree" if bad == 0 else "DISAGREE"))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
