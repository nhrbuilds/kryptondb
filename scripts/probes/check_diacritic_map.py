#!/usr/bin/env python3
"""Verifies the shipped diacritic table against a running mongod.

Two directions, both decided by the server:
  1. every mapped entry must pair: searching for the target must return the
     document of the source, i.e. mongod indexes both as the same term;
  2. every entry that maps to 0 must really drop: `a` + c + `b` must be
     reachable by a search for `ab`.

Entries whose source is upper case cannot be observed, because the index
lower-cases before it folds; they are reported as unobservable, not as
failures.

Run:
    python3 scripts/probes/check_diacritic_map.py
"""

import re
import sys

from pymongo import MongoClient

DATA = "crates/kryptondb-core/src/diacritic_map.rs"
PORT = int(sys.argv[sys.argv.index("--port") + 1]) if "--port" in sys.argv else 27017
URI = "mongodb://127.0.0.1:%d/?directConnection=true" % PORT
DB = "kryptondb_diacritic_check"


def shipped_entries(src: str):
    """Decode the paged table the crate ships back into (source, replacement)."""
    pages = re.search(r"static PAGES: &\[\(u16, u32, u16\)\] = &\[([\s\S]*?)\];", src)
    flat = re.search(r"static ENTRIES: &\[\(u8, u32\)\] = &\[([\s\S]*?)\];", src)
    if not pages or not flat:
        raise SystemExit("the shipped file has no page directory")
    slots = [(int(a, 16), int(b, 16)) for a, b in re.findall(r"\(0x([0-9a-f]+), 0x([0-9a-f]+)\)", flat.group(1))]
    out = []
    for high, first, count in re.findall(r"\(0x([0-9a-f]+), (\d+), (\d+)\)", pages.group(1)):
        high, first, count = int(high, 16), int(first), int(count)
        for low, dst in slots[first : first + count]:
            out.append(((high << 8) | low, dst))
    if len(out) != len(slots):
        raise SystemExit("the page directory does not cover every entry")
    return out


def main() -> int:
    src = open(DATA, encoding="utf-8").read()
    entries = shipped_entries(src)
    mapped = [(c, v) for c, v in entries if v != 0]
    drops = [c for c, v in entries if v == 0]

    client = MongoClient(URI)
    db = client[DB]
    db.drop_collection("probe")
    coll = db["probe"]
    coll.create_index([("t", "text")], default_language="none")

    cps = sorted({c for c, _ in mapped} | {v for _, v in mapped} | set(drops))
    index = {cp: i for i, cp in enumerate(cps)}
    coll.insert_many([{"_id": i, "t": chr(cp)} for i, cp in enumerate(cps)])

    failures = []
    unobservable = 0
    for c, v in mapped:
        hits = {d["_id"] for d in coll.find({"$text": {"$search": chr(v)}}, {"_id": 1})}
        if index[c] in hits:
            continue
        # A source the index never stores cannot be observed: delimiters never
        # appear inside a token, and an upper-case source is lower-cased first.
        own = {d["_id"] for d in coll.find({"$text": {"$search": chr(c)}}, {"_id": 1})}
        if index[c] not in own or chr(c).lower() != chr(c):
            unobservable += 1
            continue
        failures.append(f"{c:#06x} -> {v:#06x} does not pair")

    coll.insert_many([{"_id": 1000000 + i, "t": "a" + chr(cp) + "b"} for i, cp in enumerate(drops)])
    collapsed = {d["_id"] - 1000000 for d in coll.find({"$text": {"$search": "ab"}}, {"_id": 1})}
    for i, cp in enumerate(drops):
        if i not in collapsed:
            failures.append(f"{cp:#06x} -> 0 but mongod keeps it inside a token")

    client.drop_database(DB)

    print(f"entries={len(entries)} mapped={len(mapped)} drops={len(drops)} unobservable={unobservable}")
    if failures:
        for line in failures[:20]:
            print("FAIL " + line)
        print(f"{len(failures)} entry/entries disagree with the server")
        return 1
    print("every observable entry matches the running server")
    return 0


if __name__ == "__main__":
    sys.exit(main())
