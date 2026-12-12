#!/usr/bin/env python3
"""Write `zone_abbreviations.rs` from the probed answers in `zone_table.json`.

The table is `build_table.py`'s output: `{abbreviation: offset_seconds}`, every
entry an answer a running server gave. This script only lays it out as Rust.

Usage:
  emit_table.py [--table zone_table.json] [--out path/to/zone_abbreviations.rs]
"""
from __future__ import annotations

import argparse
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
DEFAULT_OUT = os.path.join(REPO, "crates", "kryptondb-core", "src", "zone_abbreviations.rs")

HEADER = '''//! The time zone abbreviations mongod resolves in a date string.
//!
//! # Where the answers came from
//!
//! Every entry below was measured. The script
//! `scripts/probes/zone/probe_zones.py` hands a live mongod 9.0.9
//! (at `mongodb://127.0.0.1:27017`) the string
//! `2026-01-02T03:04:05 <abbreviation>` with `$toDate` and reads back the
//! instant mongod resolved, so the offset is whatever mongod applied, to
//! the second. The script `scripts/probes/zone/sweep_zones.py` asks
//! that same question of every name of one to four letters -- all 475,254 of
//! them, the whole alphabet rather than a list -- and a name whose offset is
//! the same on three dates and through `$dateFromString` is kept. Every
//! abbreviation the table carries is four letters or fewer, so the sweep
//! covers its whole universe. A name mongod refuses is not here: the table
//! holds the abbreviations mongod resolves and only those.
//!
//! The names, the offsets and the refusals are the answers of the server.
//! `scripts/probes/zone/differential.py` replays the table against a
//! live server and compares the instants it resolves.
//!
//! # The offsets
//!
//! The value is the offset in **seconds** east of UTC: mongod reads the
//! string as a local clock and subtracts that offset to get the instant.
//! The seconds matter. Several of the abbreviations are the local mean
//! times the tz database records, and their offsets carry seconds -- CMT
//! is -4:16:48, SJMT is -5:36:13 -- so a table of whole minutes would
//! disagree with mongod by seconds.
//!
//! # The single letters
//!
//! The single letters are the military zones, which the tz database does
//! not carry: A is +1, B is +2, ... M is +12, N is -1, ... Y is -12 and Z
//! is 0. J is not a zone, and mongod refuses it, so it is absent.
//!
//! # The words that are not zones
//!
//! mongod's date grammar answers a few words by moving the date rather
//! than by carrying an offset: `now`, `ago`, `noon` and the names of
//! the weekdays. Those are relative expressions, not zones, and they are
//! not in this table.
'''

BODY = '''/// The abbreviation and the offset it carries, in seconds east of UTC.
pub const ZONE_ABBREVIATIONS: &[(&str, i32)] = &[
%s
];
'''


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--table", default=os.path.join(HERE, "zone_table.json"))
    ap.add_argument("--out", default=DEFAULT_OUT)
    args = ap.parse_args()

    table = json.load(open(args.table, encoding="utf-8"))
    lines = ['    ("%s", %d),' % (name, table[name]) for name in sorted(table)]
    with open(args.out, "w", encoding="utf-8") as fh:
        fh.write(HEADER)
        fh.write(BODY % "\n".join(lines))
    print("wrote %s: %d entries" % (args.out, len(table)))
    print("offsets with seconds: %d" % len([n for n in table if table[n] % 60]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
