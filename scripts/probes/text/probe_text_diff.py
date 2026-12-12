#!/usr/bin/env python3
"""Pin the exact floating point arithmetic of mongod's text score.

For every case the score mongod reported is compared bit for bit with
several candidate formulas, so the order of the operations is derived and
not guessed.
"""
import struct
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
counter = 0


def fresh(weight):
    global counter
    counter += 1
    name = f"ts_diff_{counter}"
    db[name].drop()
    db.command("createIndexes", name,
               indexes=[{"key": {"t": "text"}, "name": "tx",
                         "weights": {"t": weight}}])
    return name


def mongod_score(weight, count, num_tokens):
    """The score of a value with count times 'alpha' and filler words."""
    filler = ["bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel"]
    words = ["alpha"] * count + [filler[i % len(filler)] for i in range(num_tokens - count)]
    name = fresh(weight)
    db[name].insert_many([{"_id": 1, "t": " ".join(words)}])
    out = list(db[name].find({"$text": {"$search": "alpha"}},
                              {"score": {"$meta": "textScore"}}))
    return out[0]["score"] if out else None


def freq(count):
    total = 0.0
    exp = 0.0
    for _ in range(count):
        exp = exp * 2.0 if exp != 0.0 else 1.0
        total += 1.0 / exp
    return total


def bits(x):
    return struct.pack(">d", x).hex()


CANDIDATES = {
    "w*f*c*a": lambda w, c, a: w * c * a,
    "w*(c*a)": lambda w, c, a: w * (c * a),
    "(w*f)*(c*a)": lambda w, c, a: (w * c) * a,
    "w*((f*c)*a)": lambda w, c, a: w * ((c * a)),
}


def coeff_variants(count, num_tokens):
    return {
        "0.5*count/n+0.5": 0.5 * count / num_tokens + 0.5,
        "0.5*(count/n)+0.5": 0.5 * (count / num_tokens) + 0.5,
        "0.5+0.5*count/n": 0.5 + 0.5 * count / num_tokens,
        "count/(2n)+0.5": count / (2.0 * num_tokens) + 0.5,
    }


cases = []
for weight in [1, 3, 5, 7]:
    for count in [1, 2, 3, 5, 9]:
        for num_tokens in [1, 2, 3, 4, 6, 7, 11, 17]:
            if count > num_tokens:
                continue
            cases.append((weight, count, num_tokens))

print("=== the coefficient and the order of the operations ===")
bad = 0
for weight, count, num_tokens in cases:
    got = mongod_score(weight, count, num_tokens)
    if got is None:
        print(f"w={weight} c={count} n={num_tokens} -> no match")
        continue
    f = freq(count)
    adj = 1.0
    for cname, cvalue in coeff_variants(count, num_tokens).items():
        for aname, afun in CANDIDATES.items():
            want = afun(weight, f * cvalue, adj)
            if bits(want) != bits(got):
                bad += 1
                print(f"MISMATCH w={weight} c={count} n={num_tokens} "
                      f"coeff={cname} op={aname}: mongod={got!r} ({bits(got)}) "
                      f"want={want!r} ({bits(want)})")
print(f"{len(cases)} cases, {bad} mismatches")

print()
print("=== the boost of the whole value, with a weight ===")
for weight in [1, 3, 7]:
    name = fresh(weight)
    db[name].insert_many([{"_id": 1, "t": "alpha"}])
    out = list(db[name].find({"$text": {"$search": "alpha"}},
                              {"score": {"$meta": "textScore"}}))
    got = out[0]["score"]
    print(f"weight {weight}: mongod={got!r} 1.1*w={bits(1.1 * weight)} "
          f"w*1.1={bits(weight * 1.1)}")
