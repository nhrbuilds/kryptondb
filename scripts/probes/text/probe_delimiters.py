#!/usr/bin/env python3
"""Which code points does a `$text` index split a token on?

The oracle is one question per code point. A document holds the value
`alpha<c>bravo`; a `$text` search for `alpha` finds it when `c` separates the
two words and does not find it when `c` stays inside one token. That is the
whole delimiter test, asked of a running server rather than of a table.

Every code point the shipped table calls a delimiter is asked, and so is a
fixed sample of the code points it does not call one, so a table that is
merely too small is caught as well as one that is too large.

Usage:
  probe_delimiters.py [--port 27017] [--sample 500]
"""
from __future__ import annotations

import argparse
import os
import random
import re
import sys

from pymongo import MongoClient

DB = "probe_delimiters"
COLLECTION = "terms"
HERE = os.path.dirname(os.path.abspath(__file__))
TEXT_RS = os.path.join(HERE, "..", "..", "..", "crates", "kryptondb-core",
                       "src", "text.rs")
BLOCK = re.compile(r"static NON_ASCII_DELIMITERS: &\[\(u32, u32\)\] = &\[\n"
                   r"(?P<body>.*?)\n\];", re.S)
RANGE = re.compile(r"^\s*\((0x[0-9A-Fa-f]+), (0x[0-9A-Fa-f]+)\),$")


def shipped_table(path: str) -> set[int]:
    with open(path, encoding="utf-8") as fh:
        match = BLOCK.search(fh.read())
    if not match:
        raise SystemExit("%s: the NON_ASCII_DELIMITERS block is not there" % path)
    table: set[int] = set()
    for line in match.group("body").splitlines():
        found = RANGE.match(line)
        if found:
            start, end = int(found.group(1), 16), int(found.group(2), 16)
            table.update(range(start, end + 1))
    return table


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=27017)
    ap.add_argument("--sample", type=int, default=500,
                    help="code points outside the table to ask about as well")
    args = ap.parse_args()

    table = shipped_table(TEXT_RS)
    above = [cp for cp in range(0x80, 0x110000)
             if not (0xD800 <= cp <= 0xDFFF) and cp not in table]
    random.seed(20261212)
    outside = random.sample(above, min(args.sample, len(above)))
    asked = sorted(table | set(outside))

    client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.port,
                         serverSelectionTimeoutMS=5000)
    db = client[DB]
    db.drop_collection(COLLECTION)
    db[COLLECTION].insert_one({"_id": 0, "t": "warm"})
    db.command("createIndexes", COLLECTION,
               indexes=[{"key": {"t": "text"}, "name": "tx"}])
    db[COLLECTION].delete_many({})
    db[COLLECTION].insert_many(
        [{"_id": cp, "t": "alpha" + chr(cp) + "bravo"} for cp in asked])

    found = {doc["_id"] for doc in db[COLLECTION].find(
        {"$text": {"$search": "alpha"}}, {"_id": 1})}

    wrong = []
    for cp in asked:
        splits = cp in found
        claimed = cp in table
        if splits != claimed:
            wrong.append((cp, claimed, splits))

    print("# asked %d code points: %d in the table, %d sampled outside it"
          % (len(asked), len(table), len(outside)))
    print("# the server splits on %d of them" % len(found))
    print("# disagreements between the table and the server: %d" % len(wrong))
    for cp, claimed, splits in wrong:
        print("  U+%04X  table says delimiter=%s, server splits=%s"
              % (cp, claimed, splits))
    client.close()
    return 0 if not wrong else 1


if __name__ == "__main__":
    sys.exit(main())
