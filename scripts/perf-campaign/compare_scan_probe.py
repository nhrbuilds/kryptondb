#!/usr/bin/env python3
"""Compare two builds of the scan probe, alternating, and log every round.

The scan loop's per-document cost is attributed stage by stage by
`crates/kryptondb-core/examples/scan_probe.rs`. This runs two builds of
that probe -- the baseline tree and the tree under test -- alternately,
so the host's load cannot favour either, and prints every round's numbers.

The raw output is what this tool writes; the numbers are the per-round
times of the two builds, side by side.

Usage:
  compare_scan_probe.py --baseline BIN --candidate BIN [--rounds 5] [--out FILE]
"""
from __future__ import annotations

import argparse
import re
import subprocess


def run(binary):
    """One run of the probe: {stage: (ms, ns/doc)}."""
    out = subprocess.run([binary], capture_output=True, text=True).stdout
    vals = {}
    for line in out.splitlines():
        m = re.match(r"^(.*?)\s+([0-9.]+) ms\s+([0-9.]+) ns/doc$", line)
        if m:
            vals[m.group(1).strip()] = (float(m.group(2)), float(m.group(3)))
    return vals


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--baseline", required=True)
    ap.add_argument("--candidate", required=True)
    ap.add_argument("--rounds", type=int, default=5)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    runs = {"baseline": [], "candidate": []}
    for i in range(args.rounds):
        order = (("baseline", args.baseline), ("candidate", args.candidate))
        if i % 2:
            order = tuple(reversed(order))
        for name, binary in order:
            runs[name].append(run(binary))

    labels = []
    for vals in runs["baseline"]:
        for label in vals:
            if label not in labels:
                labels.append(label)
    lines = []
    for label in labels:
        for name in ("baseline", "candidate"):
            for i, vals in enumerate(runs[name]):
                if label not in vals:
                    continue
                ms, ns = vals[label]
                lines.append("%s | %s | round %d | %.1f ms | %.1f ns/doc"
                             % (label, name, i + 1, ms, ns))

    out = "\n".join(lines) + "\n"
    print(out, end="")
    if args.out:
        with open(args.out, "w") as fh:
            fh.write(out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
