#!/usr/bin/env python3
"""Differential: the score of this crate against the score of mongod.

For every case the score mongod reports for the term "alpha" (through
$meta: "textScore") is compared bit for bit with the score the crate's
score_field gives for the same term.
"""
import struct
import subprocess
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
HARNESS = "target/probe-scratch/small-ports/harness_text"
counter = 0


def bits(x):
    return struct.pack(">d", float(x)).hex()


def mongod_score(weight, value):
    global counter
    counter += 1
    name = f"ts_rust_{counter}"
    db[name].drop()
    db.command("createIndexes", name,
               indexes=[{"key": {"t": "text"}, "name": "tx",
                         "weights": {"t": weight}}])
    db[name].insert_many([{"_id": 1, "t": value}])
    out = list(db[name].find({"$text": {"$search": "alpha"}},
                              {"score": {"$meta": "textScore"}}))
    if not out:
        return None
    return out[0]["score"]


FILLER = ["bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet", "kilo", "lima", "mike"]

cases = []
for weight in [1, 2, 3, 5, 7, 10]:
    for count in [1, 2, 3, 5]:
        for extra in [0, 1, 2, 5, 10]:
            words = ["alpha"] * count + [FILLER[i] for i in range(extra)]
            cases.append((weight, " ".join(words)))
# the edges the formula has to get right
cases += [
    (1, "alpha"),
    (5, "alpha"),
    (7, "Alpha"),
    (3, "ALPHA"),
    (2, "alpha "),
    (4, " alpha"),
    (1, "the quick brown fox"),
    (1, "the quick brown fox jumps over the lazy dog"),
    (1, "alpha the"),
    (6, "alpha,alpha;alpha"),
    (1, "alpha-alpha"),
    (2, "alpha alpha alpha alpha alpha"),
    (9, "alpha bravo charlie delta echo"),
]

payload = "".join(f"{w}\t{v}\n" for w, v in cases)
out = subprocess.run([HARNESS], input=payload, capture_output=True, text=True)
rust = out.stdout.splitlines()
assert len(rust) == len(cases), (len(rust), len(cases), out.stderr[:400])

bad = 0
for (weight, value), line in zip(cases, rust):
    want = mongod_score(weight, value)
    if want is None:
        print(f"NO MATCH  w={weight} value={value!r}")
        continue
    if bits(want) != bits(float(line)):
        bad += 1
        print(f"MISMATCH w={weight} value={value!r}: mongod={want!r} ({bits(want)}) "
              f"crate={line} ({bits(float(line))})")
print(f"{len(cases)} cases, {bad} mismatches")
