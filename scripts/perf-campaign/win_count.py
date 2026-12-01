#!/usr/bin/env python3
"""The win ledger: how many runs kryptondb won, row by row.

The campaign's own rule (docs/perf-campaign.md): a row counts as WON when
kryptondb was strictly faster in at least half of the runs. The median alone
hides a row that is won 7 times out of 10 and lost 3 times badly, and it
hides a row that is lost every single time by a hair — so both are shown.

Usage: python3 win_count.py <tag> [runs]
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


def main():
    tag = sys.argv[1]
    runs = int(sys.argv[2]) if len(sys.argv) > 2 else 3
    tables = [load(os.path.join(os.environ.get("KRYPTONDB_REF_DIR", "perf-results"), f"bench-{tag}-run{i}.md")) for i in range(1, runs + 1)]

    won = lost = tied = 0
    problems = []
    print(f"{'scale':7} {'workload':44} {'won':>7}  {'median kryptondb/mongod':>18}")
    for key in tables[0]:
        unit = (tables[0][key][0] or tables[0][key][1])[0]
        ratios = []
        for t in tables:
            m = t[key][0]
            n = t[key][1]
            if not m or not n:
                continue
            # A rate row: a HIGHER rate is better, so the ratio inverts.
            ratios.append((n[1] / m[1]) if unit == "rate" else (m[1] / n[1]))
        if not ratios:
            continue
        w = sum(1 for r in ratios if r < 1.0)
        l = sum(1 for r in ratios if r > 1.0)
        med = statistics.median(ratios)
        if w * 2 > len(ratios):
            won += 1
            mark = "WON"
        elif l * 2 > len(ratios):
            lost += 1
            mark = "LOST"
            problems.append((key, w, l, len(ratios), med))
        else:
            tied += 1
            mark = "tie"
        print(f"{key[0]:7} {key[1]:44} {w:>3}/{len(ratios):<3} {mark:>5}  {med:18.2f}")
    print(f"\nkryptondb wins {won}/{won + lost + tied} by the campaign's rule "
          f"(strictly faster in at least half the runs); {lost} lost, {tied} tied")
    if problems:
        print("\nLOST ROWS:")
        for key, w, l, n, med in problems:
            print(f"  {key[0]:7} {key[1]:44} won {w} of {n}, median {med:.2f}x")


if __name__ == "__main__":
    main()
