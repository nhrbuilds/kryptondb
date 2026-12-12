#!/usr/bin/env python3
"""Derive the non-ASCII delimiter table of `kryptondb-core/src/text.rs`.

The tokenizer splits a token on the code points the Unicode Character
Database gives one of seven properties:

    White_Space, Dash, Hyphen, Quotation_Mark, Terminal_Punctuation,
    Pattern_Syntax, STerm

Below U+0080 the tokenizer uses its own ASCII rule instead (see
`is_delimiter`), so this table covers only U+0080 and above. The table is the
union of those properties, restricted to non-ASCII, folded into sorted
inclusive ranges.

The data is Unicode 8.0.0's `PropList.txt`, copied unchanged beside this
script as `../candidates/PropList-8.0.0.txt`. Its answers are what the table
carries; no MongoDB data is involved. `probe_delimiters.py` checks the table
against a running server as well: it asks about every code point here plus a
sample outside it, and the server splits on exactly the code points in the
table.

Usage:
  gen_delimiters.py            # rewrite the table in text.rs
  gen_delimiters.py --check    # exit 1 if the file and the data disagree
"""
from __future__ import annotations

import argparse
import os
import re
import sys

PROPERTIES = (
    "White_Space",
    "Dash",
    "Hyphen",
    "Quotation_Mark",
    "Terminal_Punctuation",
    "Pattern_Syntax",
    "STerm",
)

HERE = os.path.dirname(os.path.abspath(__file__))
PROPLIST = os.path.join(HERE, "..", "candidates", "PropList-8.0.0.txt")
TEXT_RS = os.path.join(HERE, "..", "..", "..", "crates", "kryptondb-core",
                       "src", "text.rs")

BLOCK = re.compile(r"static NON_ASCII_DELIMITERS: &\[\(u32, u32\)\] = &\[\n"
                   r"(?P<body>.*?)\n\];", re.S)
RANGE = re.compile(r"^\s*\((0x[0-9A-Fa-f]+), (0x[0-9A-Fa-f]+)\),$")


def property_union(path: str) -> set[int]:
    """Every code point one of the seven properties covers."""
    covered: set[int] = set()
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            fields = line.split(";")
            if len(fields) < 2 or fields[1].strip() not in PROPERTIES:
                continue
            first, _, last = fields[0].strip().partition("..")
            start = int(first, 16)
            end = int(last, 16) if last else start
            covered.update(range(start, end + 1))
    return covered


def ranges(code_points: set[int]) -> list[tuple[int, int]]:
    ordered = sorted(code_points)
    out: list[tuple[int, int]] = []
    for point in ordered:
        if out and point == out[-1][1] + 1:
            out[-1] = (out[-1][0], point)
        else:
            out.append((point, point))
    return out


def derive() -> list[tuple[int, int]]:
    return ranges({cp for cp in property_union(PROPLIST) if cp >= 0x80})


def render(table: list[tuple[int, int]]) -> str:
    return "\n".join("    (0x%04X, 0x%04X)," % span for span in table)


def shipped(text: str) -> tuple[list[tuple[int, int]], str]:
    match = BLOCK.search(text)
    if not match:
        raise SystemExit("text.rs: the NON_ASCII_DELIMITERS block is not there")
    table = []
    for line in match.group("body").splitlines():
        found = RANGE.match(line)
        if found:
            table.append((int(found.group(1), 16), int(found.group(2), 16)))
    return table, match.group("body")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true",
                    help="compare the table with the data, change nothing")
    args = ap.parse_args()

    wanted = derive()
    with open(TEXT_RS, encoding="utf-8") as fh:
        text = fh.read()
    table, body = shipped(text)

    if table == wanted:
        print("the table matches PropList-8.0.0: %d ranges, %d code points"
              % (len(wanted), sum(b - a + 1 for a, b in wanted)))
        return 0
    if args.check:
        print("MISMATCH: the file has %d ranges, the data gives %d"
              % (len(table), len(wanted)))
        have, want = set(), set()
        for a, b in table:
            have.update(range(a, b + 1))
        for a, b in wanted:
            want.update(range(a, b + 1))
        for cp in sorted(have - want):
            print("  only in the file: U+%04X" % cp)
        for cp in sorted(want - have):
            print("  only in the data: U+%04X" % cp)
        return 1

    with open(TEXT_RS, "w", encoding="utf-8") as fh:
        fh.write(text[:BLOCK.search(text).start("body")] + render(wanted)
                 + text[BLOCK.search(text).end("body"):])
    print("wrote %d ranges (%d code points)" % (len(wanted), len(body) and
          sum(b - a + 1 for a, b in wanted)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
