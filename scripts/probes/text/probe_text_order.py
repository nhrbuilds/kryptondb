#!/usr/bin/env python3
"""Find the exact expression mongod evaluates for a text score."""
import itertools
import struct
from fractions import Fraction
from pymongo import MongoClient

DB = "probe_small_ports"
client = MongoClient("mongodb://127.0.0.1:27017")
db = client[DB]
counter = 0


def fresh(weight):
    global counter
    counter += 1
    name = f"ts_ord_{counter}"
    db[name].drop()
    db.command("createIndexes", name,
               indexes=[{"key": {"t": "text"}, "name": "tx",
                         "weights": {"t": weight}}])
    return name


def mongod_score(weight, count, num_tokens):
    filler = ["bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel"]
    words = ["alpha"] * count + [filler[i % len(filler)] for i in range(num_tokens - count)]
    name = fresh(weight)
    db[name].insert_many([{"_id": 1, "t": " ".join(words)}])
    out = list(db[name].find({"$text": {"$search": "alpha"}},
                              {"score": {"$meta": "textScore"}}))
    return out[0]["score"] if out else None


def bits(x):
    return struct.pack(">d", x).hex()


def freq(count):
    total = 0.0
    exp = 0.0
    for _ in range(count):
        exp = exp * 2.0 if exp != 0.0 else 1.0
        total += 1.0 / exp
    return total


def coeff_forms(count, n):
    c, n = float(count), float(n)
    return {
        "A 0.5*count/n+0.5": 0.5 * c / n + 0.5,
        "B 0.5+count/n*0.5": 0.5 + c / n * 0.5,
        "C count/(2n)+0.5": c / (2.0 * n) + 0.5,
        "D (0.5c+0.5n)/n": (0.5 * c + 0.5 * n) / n,
        "E 0.5*(count/n)+0.5": 0.5 * (c / n) + 0.5,
        "F 0.5*(1+count/n)": 0.5 * (1.0 + c / n),
        "G (count+n)/(2n)": (c + n) / (2.0 * n),
    }


def all_exprs(w, f, c, a):
    """Every binary grouping of the four factors."""
    vals = {"w": w, "f": f, "c": c, "a": a}
    out = {}
    for p in itertools.permutations("wfca"):
        a1, a2, a3, a4 = p
        shapes = [
            f"(({a1}*{a2})*{a3})*{a4}",
            f"({a1}*({a2}*{a3}))*{a4}",
            f"{a1}*(({a2}*{a3})*{a4})",
            f"{a1}*({a2}*({a3}*{a4}))",
            f"({a1}*{a2})*({a3}*{a4})",
        ]
        for sh in shapes:
            out[sh] = eval(sh, {}, vals)
    return out


def exact_round(w, f, c, a):
    """The correctly rounded value of the exact rational product."""
    val = Fraction(w) * Fraction(f) * Fraction(c) * Fraction(a)
    return float(val)


cases = []
for weight in [1, 3, 5, 7]:
    for count in [1, 2, 3, 5, 9]:
        for num_tokens in [1, 2, 3, 4, 6, 7, 11, 17]:
            if count > num_tokens:
                continue
            cases.append((weight, count, num_tokens))

data = []
for weight, count, num_tokens in cases:
    got = mongod_score(weight, count, num_tokens)
    if got is None:
        continue
    data.append((weight, count, num_tokens, got))

print(f"{len(data)} cases")

# Which single expression matches every case?
winners = {}
for cname in coeff_forms(1, 1):
    for expr in all_exprs(1.0, 1.0, 1.0, 1.0):
        ok = True
        for weight, count, num_tokens, got in data:
            c = coeff_forms(count, num_tokens)[cname]
            a = 1.1 if (count == 1 and num_tokens == 1) else 1.0
            f = freq(count)
            if bits(eval(expr, {}, {"w": float(weight), "f": f, "c": c, "a": a})) != bits(got):
                ok = False
                break
        if ok:
            winners[(cname, expr)] = True

for key in winners:
    print("MATCHES ALL:", key)

if not winners:
    print("no double expression matches every case; per-case best:")
    for weight, count, num_tokens, got in data:
        c = coeff_forms(count, num_tokens)["A 0.5*count/n+0.5"]
        a = 1.1 if (count == 1 and num_tokens == 1) else 1.0
        f = freq(count)
        exact = exact_round(float(weight), f, c, a)
        best = None
        for expr, val in all_exprs(float(weight), f, c, a).items():
            if bits(val) == bits(got):
                best = expr
                break
        print(f"w={weight} c={count} n={num_tokens}: mongod={got!r} exact={exact!r} "
              f"exact_match={bits(exact) == bits(got)} first_double_match={best}")
