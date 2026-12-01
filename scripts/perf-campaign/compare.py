#!/usr/bin/env python3
"""Median-of-N comparison of the bench_parity runs.

Usage: compare.py <tag> [runs]

Reads <probe-workspace>/bench-<tag>-run<N>.md and prints the median of
each row for both servers, with the kryptondb/mongod ratio and the verdict.

Every time is normalized to milliseconds; a docs/s row is a rate (higher is
better, so the ratio is inverted).
"""
import re
import statistics
import os
import sys

UNITS = ("docs/s", "µs", "ms", "s")


def norm(cell):
    cell = cell.strip()
    m = re.match(r"^([\d.]+)\s*([^\d]*)$", cell)
    if not m:
        return None
    value = float(m.group(1))
    unit = m.group(2).strip()
    scale = 1.0
    # A scale prefix is a lower-case k or an upper-case M (the bench prints
    # "54.0k docs/s"); the unit's own m in "ms" is lower-case, so it is
    # never mistaken for one.
    if unit[:1] in ("k", "M"):
        scale = 1000.0 if unit[0] == "k" else 1_000_000.0
        unit = unit[1:].strip()
    if unit == "docs/s":
        return ("rate", value * scale)
    if unit == "µs":
        return ("ms", value * scale / 1000.0)
    if unit == "ms":
        return ("ms", value * scale)
    if unit == "s":
        return ("ms", value * scale * 1000.0)
    return None


def load(path):
    rows = {}
    for line in open(path):
        if not line.startswith("|"):
            continue
        parts = [x.strip() for x in line.strip("|").split("|")]
        if len(parts) < 4 or parts[0] == "Scale" or parts[0].startswith("---"):
            continue
        rows[(parts[0], parts[1])] = (norm(parts[2]), norm(parts[3]))
    return rows


def median(values):
    values = [v for v in values if v is not None]
    return statistics.median(values) if values else None


def main():
    tag = sys.argv[1]
    runs = int(sys.argv[2]) if len(sys.argv) > 2 else 3
    tables = [load(os.path.join(os.environ.get("KRYPTONDB_REF_DIR", "perf-results"), f"bench-{tag}-run{i}.md")) for i in range(1, runs + 1)]
    wins = losses = 0
    loss_rows = []
    print(f"{'scale':7} {'workload':44} {'kryptondb':>12} {'mongod':>12} {'kryptondb/mongod':>11}  verdict")
    for key in tables[0]:
        ms = [t[key][0] for t in tables]
        ns = [t[key][1] for t in tables]
        unit = (ms[0] or ns[0])[0]
        m = median([v[1] for v in ms if v])
        n = median([v[1] for v in ns if v])
        if not m or not n:
            continue
        ratio = (n / m) if unit == "rate" else (m / n)
        verdict = "WIN" if ratio <= 1.05 else "LOSS"
        if ratio <= 1.05:
            wins += 1
        else:
            losses += 1
            loss_rows.append((key, m, n, ratio))
        fmt = (lambda x: f"{x:.4g}") if unit == "ms" else (lambda x: f"{x / 1000:.1f}k/s")
        print(f"{key[0]:7} {key[1]:44} {fmt(m):>12} {fmt(n):>12} {ratio:11.2f}  {verdict}")
    print(f"\nkryptondb wins {wins}/{wins + losses}; losses {losses}")
    if loss_rows:
        print("\nLOSSES:")
        for key, m, n, ratio in loss_rows:
            print(f"  {key[0]:7} {key[1]:44} {m:10.4g} vs {n:10.4g}  {ratio:.2f}x")


if __name__ == "__main__":
    main()
