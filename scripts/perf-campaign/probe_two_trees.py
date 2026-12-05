#!/usr/bin/env python3
"""Two kryptondb binaries, one host, alternating rounds: the pre-key tree
(c43a396) and the current tree (eb4461f). The same host at the same moment,
so the environment hits both sides equally."""
import sys, time, statistics
from pymongo import MongoClient

def conn(port):
    c = MongoClient(f"mongodb://127.0.0.1:{port}/?directConnection=true",
                   serverSelectionTimeoutMS=10000, directConnection=True)
    c["abtest"].drop_collection("t")
    return c, c["abtest"]["t"]

servers = [("pre-key", int(sys.argv[1])), ("current", int(sys.argv[2]))]
cl = {name: conn(port) for name, port in servers}

def bench(coll, tag):
    out = {}
    # insert_one
    lat = []
    for i in range(120):
        t = time.perf_counter()
        coll.insert_one({"_id": f"{tag}-i{i}", "i": i, "g": i % 100, "s": f"u{i}"})
        lat.append((time.perf_counter() - t) * 1e6)
    out["insert_one"] = statistics.median(lat)
    # find_one by {i:1}
    lat = []
    for i in range(120):
        t = time.perf_counter()
        list(coll.find({"i": i}, limit=1))
        lat.append((time.perf_counter() - t) * 1e6)
    out["find_one"] = statistics.median(lat)
    # count
    t = time.perf_counter()
    coll.count_documents({"i": {"$gte": 60}})
    out["count"] = (time.perf_counter() - t) * 1e6
    # sort i:-1 limit 100
    t = time.perf_counter()
    list(coll.find({}).sort("i", -1).limit(100))
    out["sort_i_-1"] = (time.perf_counter() - t) * 1e6
    # bulk insert throughput (2000 docs)
    docs = [{"_id": f"{tag}-b{i}", "i": i, "g": i % 100, "s": f"u{i}"} for i in range(2000)]
    t = time.perf_counter()
    coll.insert_many(docs)
    out["bulk_2000_us_per_doc"] = (time.perf_counter() - t) * 1e6 / 2000
    return out

res = {name: [] for name, _ in servers}

for r in range(7):
    order = servers if r % 2 == 0 else list(reversed(servers))
    for name, _ in order:
        c, coll = cl[name]
        res[name].append(bench(coll, f"{name}-{r}"))
for row in res[servers[0][0]][0]:
    a = statistics.median([x[row] for x in res["pre-key"]])
    b = statistics.median([x[row] for x in res["current"]])
    print(f"{row:<24} pre-key {a:>10.1f} us   current {b:>10.1f} us   current/pre-key {b/a:>5.3f}")
for c, _ in cl.values():
    c.close()
