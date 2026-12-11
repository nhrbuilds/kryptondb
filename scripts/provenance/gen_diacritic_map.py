#!/usr/bin/env python3
"""Writes crates/kryptondb-core/src/diacritic_map.rs from a probe result.

Usage:
    python3 scripts/provenance/gen_diacritic_map.py <derived.json>

`<derived.json>` is what scripts/provenance/probe_diacritic_map.py wrote.
The table is emitted sorted by input code point, which is what `lookup`
binary-searches.
"""

import json
import sys

HEADER = """//! The code points a `$text` index folds when it strips diacritics.
//!
//! GENERATED FILE, do not edit by hand. Regenerate with:
//!
//! ```text
//! python3 scripts/provenance/probe_diacritic_map.py target/probe-scratch/diacritics/derived.json
//! python3 scripts/provenance/gen_diacritic_map.py target/probe-scratch/diacritics/derived.json
//! ```
//!
//! # Provenance
//!
//! Every entry was decided by a running mongod, not copied from MongoDB's
//! generated table. This describes the current file only: the table it
//! replaces was a copy of MongoDB's generated file, and the `NOTICE` file
//! at the repository root records that and the commit that replaced it.
//! The candidate targets come from the rule the pipeline
//! already documents (NFD, drop every code point carrying the `Diacritic`
//! property, NFC, keep the result only when it is exactly one code point),
//! and the server confirms each one: a candidate is kept only when mongod
//! indexes the source and the target as the same term, and a candidate that
//! maps to 0 is kept only when `a` + c + `b` really collapses to `ab`.
//!
//! The index lower-cases before it folds, so a pairing whose source is
//! upper case cannot be observed from outside; those entries come from the
//! rule alone and are reported by the probe as unobservable.
//!
//! Verify the shipped table with `scripts/provenance/check_diacritic_map.py`.
"""

LOOKUP = """
/// Look `c` up in the map.
///
/// `None` means the code point is not in the map and is unchanged. `Some(0)`
/// means a pure diacritic that disappears; any other value is the stripped
/// replacement.
pub fn lookup(c: char) -> Option<u32> {
    let cp = c as u32;
    DIACRITIC_MAP
        .binary_search_by_key(&cp, |&(from, _)| from)
        .ok()
        .map(|i| DIACRITIC_MAP[i].1)
}
"""


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    derived = json.load(open(sys.argv[1], encoding="utf-8"))
    entries = sorted((int(a), int(b)) for a, b in derived["entries"])

    out = [HEADER.rstrip("\n"), LOOKUP.strip("\n"), "#[rustfmt::skip]", "static DIACRITIC_MAP: &[(u32, u32)] = &["]
    for src, dst in entries:
        out.append(f"    (0x{src:04x}, 0x{dst:04x}),")
    out.append("];")
    out.append("")

    path = "crates/kryptondb-core/src/diacritic_map.rs"
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(out))
    print(f"wrote {path} with {len(entries)} entries")


if __name__ == "__main__":
    main()
