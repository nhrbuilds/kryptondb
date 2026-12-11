#!/usr/bin/env python3
"""Write the new zone_abbreviations.rs from the probed answers."""
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
TARGET = os.path.join(REPO, "crates", "kryptondb-core", "src", "zone_abbreviations.rs")

HEADER = '''//! The time zone abbreviations mongod resolves in a date string.
//!
//! # Provenance
//!
//! Every entry below was measured, not copied. The script
//! `scripts/provenance/zone/probe_zones.py` hands a live mongod 8.3.9
//! (at `mongodb://127.0.0.1:27017`) the string
//! `2026-01-02T03:04:05 <abbreviation>` with `$toDate` and reads back the
//! instant mongod resolved, so the offset is whatever mongod applied, to
//! the second. The script `scripts/provenance/zone/sweep_zones.py` asks
//! that same question of every name of one to four letters; the names longer
//! than that come from the public lists of zone abbreviations -- the system
//! tz database and the published list of time zone abbreviations -- and were
//! probed the same way. A name mongod refuses is not here: the table holds
//! the abbreviations mongod resolves and only those.
//!
//! No MongoDB source code was read, copied or consulted. The names, the
//! offsets and the refusals are the answers of the server.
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
%s];
'''

table = json.load(open("%s/zone_table.json" % HERE))
old = {}
import re
for m in re.finditer(r'\("([a-z0-9]+)", (-?\d+)\)', open("%s/old_zone_abbreviations.rs.bak" % HERE).read()):
    old[m.group(1)] = int(m.group(2))

lines = ['    ("%s", %d),' % (name, table[name]) for name in sorted(table)]
with open(TARGET, "w", encoding="utf-8") as fh:
    fh.write(HEADER)
    fh.write(BODY % "\n".join(lines))

print("wrote %s: %d entries" % (TARGET, len(table)))
print("dropped: %s" % ", ".join(sorted(set(old) - set(table))))
print("added:   %s" % ", ".join(sorted(set(table) - set(old))))
changed = [(n, old[n], table[n]) for n in sorted(set(old) & set(table)) if old[n] != table[n]]
print("values changed: %d of %d overlapping" % (len(changed), len(set(old) & set(table))))
for n, before, after in changed:
    print("   %-6s %+7d min -> %+7d s  (%+d s)" % (n, before, after, after - before * 60))
print("offsets with seconds: %d" % len([n for n in table if table[n] % 60]))
