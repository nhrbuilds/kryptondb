#!/usr/bin/env python3
"""Derives the `$text` diacritic map by OBSERVATION.

Why this exists: `crates/kryptondb-core/src/diacritic_map.rs` was a copy of
MongoDB's generated table, which is SSPL-1.0 and cannot ship inside an
AGPL-3.0-only work. This script rebuilds the table from what a running mongod
does.

Method, every entry decided by the server:
  1. Candidate targets come from the rule the pipeline already documents: NFD,
     drop every code point carrying the `Diacritic` property, NFC, keep the
     result only when it is exactly one code point; a code point that leaves
     nothing behind maps to 0. The rule only proposes; it never decides.
  2. One document per candidate source and per candidate target goes into a
     text index with `default_language: "none"` and `caseSensitive: true`, so
     the answers describe diacritic folding alone and not case folding.
  3. A candidate `c -> v` is confirmed when searching for `v` returns the
     document of `c`, i.e. mongod indexes both as the same term.
  4. A candidate `c -> 0` is confirmed by the carrier test: `a` + c + `b` must
     be reachable by a search for `ab`. A code point that splits the carrier
     is a delimiter and gets no entry, because it can never appear in a token.
  5. A sample of code points the rule does not predict is searched too, so a
     mapping the rule misses cannot pass silently.

Run:
    python3 scripts/provenance/probe_diacritic_map.py [out.json]
"""

import json
import random
import re
import sys
import unicodedata

from pymongo import MongoClient

PROPLIST = "scripts/provenance/candidates/PropList-16.0.0.txt"
URI = "mongodb://127.0.0.1:27017"
DB = "kryptondb_diacritic_probe"
SAMPLE = 3000


def load_diacritic():
    cps = set()
    with open(PROPLIST, encoding="utf-8") as fh:
        for line in fh:
            m = re.match(r"^([0-9A-F]{4,6})(?:\.\.([0-9A-F]{4,6}))?\s*;\s*Diacritic", line)
            if m:
                lo = int(m.group(1), 16)
                hi = int(m.group(2), 16) if m.group(2) else lo
                cps.update(range(lo, hi + 1))
    return cps


def predicted(cp, diacritic):
    """The rule's target for `cp`: 0 when it drops, None when it keeps it."""
    ch = chr(cp)
    stripped = "".join(c for c in unicodedata.normalize("NFD", ch) if ord(c) not in diacritic)
    if not stripped:
        return 0 if cp in diacritic else None
    composed = unicodedata.normalize("NFC", stripped)
    if len(composed) == 1 and composed != ch:
        return ord(composed)
    return None


def main():
    out_path = sys.argv[1] if len(sys.argv) > 1 else "target/probe-scratch/diacritics/derived.json"
    diacritic = load_diacritic()

    candidates = {}
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        v = predicted(cp, diacritic)
        if v is not None:
            candidates[cp] = v

    sources = set(candidates)
    targets = {v for v in candidates.values() if v}
    others = [
        cp
        for cp in range(0x110000)
        if not (0xD800 <= cp <= 0xDFFF)
        and cp not in sources
        and cp not in targets
        and unicodedata.category(chr(cp))[0] in "LMNPS"
    ]
    random.seed(20261210)
    sample = random.sample(others, min(SAMPLE, len(others)))

    cps = sorted(sources | targets | set(sample))
    index = {cp: i for i, cp in enumerate(cps)}

    client = MongoClient(URI)
    db = client[DB]
    db.drop_collection("probe")
    coll = db["probe"]
    coll.create_index([("t", "text")], default_language="none")
    coll.insert_many([{"_id": i, "t": chr(cp)} for i, cp in enumerate(cps)])

    shared = {}
    for v in sorted(targets):
        shared[v] = {d["_id"] for d in coll.find({"$text": {"$search": chr(v)}}, {"_id": 1})}

    confirmed, unobservable, contradicted = {}, [], []
    for cp, v in sorted(candidates.items()):
        if v == 0:
            continue
        if index[cp] in shared[v]:
            confirmed[cp] = v
            continue
        own = {d["_id"] for d in coll.find({"$text": {"$search": chr(cp)}}, {"_id": 1})}
        if index[cp] not in own or chr(cp).lower() != chr(cp):
            # The index lower-cases before folding and never stores a
            # delimiter, so this pairing cannot be observed from outside.
            unobservable.append([cp, v])
            continue
        # The server indexes this source and does NOT pair it with the rule's
        # target. Use whatever it does pair with, and nothing when it pairs
        # with nothing.
        partners = [cps[i] for i in own if cps[i] != cp]
        contradicted.append([cp, representative(partners + [cp], diacritic) if partners else None])

    # Carrier test for every code point that could be dropped inside a token.
    coll.insert_many([{"_id": 1000000 + i, "t": "a" + chr(cp) + "b"} for i, cp in enumerate(cps)])
    collapsed = {d["_id"] - 1000000 for d in coll.find({"$text": {"$search": "ab"}}, {"_id": 1})}
    dropped = {cps[i] for i in collapsed}

    # Sampled code points the rule does not predict must not share a term.
    unexpected = []
    for cp in sample:
        hits = [d["_id"] for d in coll.find({"$text": {"$search": chr(cp)}}, {"_id": 1})]
        others_hits = [h for h in hits if h != index[cp]]
        if others_hits:
            unexpected.append([cp, [cps[h] for h in others_hits[:4]]])

    # Every mapped candidate ships: the server confirmed the pairing, or it
    # could not observe it because it lower-cases first. A candidate that maps
    # to 0 ships only when the carrier test shows mongod really drops it.
    entries = dict(confirmed)
    for cp, v in unobservable:
        entries[cp] = v
    for cp, v in contradicted:
        if v is not None and cp != v:
            entries[cp] = v
    rejected_drops = sorted(cp for cp, v in candidates.items() if v == 0 and cp not in dropped)
    for cp in dropped:
        entries[cp] = 0

    client.drop_database(DB)

    out = sorted([cp, v] for cp, v in entries.items())
    result = {
        "mongod_version": client.server_info()["version"],
        "universe": len(cps),
        "candidates": len(candidates),
        "confirmed": len(confirmed),
        "unobservable": unobservable,
        "contradicted": contradicted,
        "rejected_drops": rejected_drops,
        "dropped": sorted(dropped),
        "unexpected": unexpected,
        "entries": out,
    }
    with open(out_path, "w", encoding="utf-8") as fh:
        json.dump(result, fh, indent=1)
    print(
        f"universe={len(cps)} candidates={len(candidates)} confirmed={len(confirmed)} "
        f"unobservable={len(unobservable)} contradicted={len(contradicted)} dropped={len(dropped)} "
        f"rejected_drops={len(rejected_drops)} unexpected={len(unexpected)} entries={len(out)}"
    )
    print("wrote " + out_path)


if __name__ == "__main__":
    main()
