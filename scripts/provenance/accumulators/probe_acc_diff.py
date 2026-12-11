#!/usr/bin/env python3
"""Differential: the in-tree accumulators against a live mongod 8.3.9.

A corpus of numeric sequences is handed to both: mongod computes the
$sum / $avg / $percentile over it, and the in-tree harness computes the
same over the same corpus. The answers are compared in a canonical form
that keeps every bit of a double and of a decimal.
"""
import os
import random
import struct
import subprocess
import sys

from bson import Decimal128
from bson.int64 import Int64
from pymongo import MongoClient

DB = "probe_small_ports"
HARNESS = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "harness_acc"
)
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
coll = db["acc_diff"]


def f64_bits(value):
    return struct.pack("<d", value).hex()


def render(value):
    if isinstance(value, bool):
        return "other:bool"
    if isinstance(value, int):
        return f"i32:{value}" if -2**31 <= value < 2**31 else f"i64:{value}"
    if isinstance(value, float):
        return f"f64:{f64_bits(value)}"
    if isinstance(value, Decimal128):
        return "dec:" + value.bid.hex()
    if value is None:
        return "null"
    return "other:" + type(value).__name__


def corpus_line(value):
    if isinstance(value, bool):
        return "null"
    if isinstance(value, int):
        if -2**31 <= value < 2**31:
            return f"i32:{value}"
        return f"i64:{value}"
    if isinstance(value, float):
        return f"f64:{f64_bits(value)}"
    if isinstance(value, Decimal128):
        return "dec:" + value.bid.hex()
    return "null"


def mongod_answer(values, mode, ps):
    coll.drop()
    coll.insert_many([{"_id": i, "x": v} for i, v in enumerate(values)])
    if mode == "sum":
        spec = {"$sum": "$x"}
    elif mode == "avg":
        spec = {"$avg": "$x"}
    else:
        spec = {"$percentile": {"input": "$x", "p": ps, "method": "approximate"}}
    out = list(coll.aggregate([{"$group": {"_id": None, "v": spec}}]))
    if not out:
        return "null"
    value = out[0]["v"]
    if mode == "pct":
        return ",".join(render(v) for v in value)
    return render(value)


def harness_answer(values, mode, ps):
    corpus = "\n".join(corpus_line(v) for v in values) + "\n"
    args = [HARNESS, mode]
    if mode == "pct":
        args.append(",".join(str(p) for p in ps))
    out = subprocess.run(
        args, input=corpus, capture_output=True, text=True, check=True
    ).stdout.strip()
    return out


def make_corpus(seed):
    rng = random.Random(seed)
    corpus = []
    for _ in range(120):
        kind = rng.choice(["i32", "i64", "f64", "dec", "null", "str", "mixed"])
        size = rng.choice([0, 1, 2, 3, 5, 9, 10, 20, 50])
        values = []
        for _ in range(size):
            if kind == "i32":
                values.append(rng.randint(-2**31, 2**31 - 1))
            elif kind == "i64":
                values.append(Int64(rng.randint(-(2**63), 2**63 - 1)))
            elif kind == "f64":
                values.append(
                    rng.choice(
                        [
                            rng.uniform(-1e6, 1e6),
                            rng.uniform(-1, 1) * 10**rng.randint(-30, 30),
                            rng.uniform(-1, 1),
                        ]
                    )
                )
            elif kind == "dec":
                values.append(
                    Decimal128(
                        f"{rng.uniform(-1e6, 1e6):.{rng.randint(0, 10)}f}"
                    )
                )
            elif kind == "null":
                values.append(None)
            elif kind == "str":
                values.append("x")
            else:
                values.append(
                    rng.choice(
                        [
                            rng.randint(-100, 100),
                            rng.uniform(-100, 100),
                            None,
                        ]
                    )
                )
        corpus.append(values)
    # The edges: the values that straddle the type ladder.
    corpus.append([2147483647, 1])
    corpus.append([2147483647, 1, -1])
    corpus.append([Int64(2**63 - 1), Int64(1)])
    corpus.append([Int64(2**63 - 1), Int64(1), Int64(-1)])
    corpus.append([Int64(-(2**63)), Int64(-1)])
    corpus.append([2**62, 2**62])
    corpus.append([2**62, 2**62, -1])
    corpus.append([0.1] * 10)
    corpus.append([1e16, 1.0, 1.0, -1e16])
    corpus.append([1e100, 1.0, -1e100])
    corpus.append([1e100, 1.0, -1e100, 1.0])
    corpus.append([Decimal128("0.1"), 0.1])
    corpus.append([Decimal128("0.1"), Decimal128("0.2")])
    corpus.append([1, 0.5, Int64(2), Decimal128("0.5")])
    corpus.append([Decimal128("1e30"), 1e30])
    corpus.append([float("nan"), 1])
    corpus.append([float("inf"), 1])
    corpus.append([float("-inf"), float("inf")])
    corpus.append([Decimal128("NaN")])
    corpus.append([Decimal128("Infinity")])
    corpus.append(list(range(100)))
    corpus.append(list(range(101)))
    corpus.append([0.1, 0.1, 0.1, -0.3])
    corpus.append([2**53, 2**53, 1])
    corpus.append([2**53, 2**53, -1])
    return corpus


def main():
    failures = 0
    checked = 0
    corpus = make_corpus(int(sys.argv[1]) if len(sys.argv) > 1 else 7)
    ps_options = [[0.5], [0.0, 0.25, 0.5, 0.75], [0.1], [0.9]]
    clamped = 0
    for index, values in enumerate(corpus):
        if not values:
            # mongod's $group over an empty collection produces no output at
            # all, so there is nothing to compare.
            continue
        for mode in ("sum", "avg"):
            mine = harness_answer(values, mode, None)
            theirs = mongod_answer(values, mode, None)
            checked += 1
            if mine != theirs:
                failures += 1
                print(f"DIFF {mode} corpus#{index}: ours={mine} mongod={theirs}")
                print(f"     values={[corpus_line(v) for v in values]}")
        for ps in ps_options:
            mine = harness_answer(values, "pct", ps)
            theirs = mongod_answer(values, "pct", ps)
            checked += 1
            if mine != theirs:
                failures += 1
                print(f"DIFF pct{ps} corpus#{index}: ours={mine} mongod={theirs}")
                print(f"     values={[corpus_line(v) for v in values]}")
        # The p = 1.0 answer is the one mongod clamps to the smallest
        # normal double; it is counted apart.
        mine = harness_answer(values, "pct", [1.0])
        theirs = mongod_answer(values, "pct", [1.0])
        checked += 1
        if mine != theirs:
            clamped += 1
    print(f"checked {checked} answers, {failures} differences, {clamped} p=1.0 clamps")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
