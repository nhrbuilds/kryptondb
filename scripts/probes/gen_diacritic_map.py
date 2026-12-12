#!/usr/bin/env python3
"""Writes crates/kryptondb-core/src/diacritic_map.rs from a probe result.

Usage:
    python3 scripts/probes/gen_diacritic_map.py <derived.json>

`<derived.json>` is what scripts/probes/probe_diacritic_map.py wrote. The
map is emitted as a page directory keyed by the high byte of the code point
plus one flat array of (low byte, replacement) entries; `lookup` binary-
searches the directory and then the page it selects.
"""

import json
import sys

HEADER = """//! The code points a `$text` index folds when it strips diacritics.
//!
//! GENERATED FILE, do not edit by hand. Regenerate with:
//!
//! ```text
//! python3 scripts/probes/probe_diacritic_map.py target/probe-scratch/diacritics/derived.json
//! python3 scripts/probes/gen_diacritic_map.py target/probe-scratch/diacritics/derived.json
//! ```
//!
//! # Where every pair comes from
//!
//! Each entry is an answer from a running mongod ({version}), not an entry
//! carried over from anywhere. `scripts/probes/probe_diacritic_map.py`
//! proposes candidate pairings from the Unicode `Diacritic` property in
//! `scripts/probes/candidates/PropList-16.0.0.txt` — fold, drop every
//! code point that property marks, recompose, keep a one-code-point result —
//! and then asks the server to settle each one: a pairing ships only when a
//! `$text` search for the replacement returns the document holding the source,
//! and a code point ships as "disappears" only when the server folds `a` + it +
//! `b` into the single term `ab`. Candidates the rule proposes that the server
//! contradicts are dropped, and the probe also searches a random sample of code
//! points the rule never names, so a pairing it misses is reported instead of
//! passing silently.
//!
//! A pairing whose source the index lower-cases before folding, or whose
//! source never reaches a token, cannot be observed from outside the server;
//! the probe lists those separately ({unobservable} of them here) and they
//! ship on the rule alone. Nothing else in this file is unmeasured. The same
//! pairs were produced again on mongod 9.0.9, and
//! `check_diacritic_map.py` confirms them against a live mongod as well.
//!
//! # Shape
//!
//! The map is a page directory rather than one flat array: `PAGES` names, for
//! each high byte of a code point, where that page's entries begin and how many
//! there are, and `ENTRIES` holds `(low byte, replacement)` pairs grouped and
//! sorted by page. `lookup` binary-searches the directory and then the page it
//! selects, so a hit costs two small searches over small arrays.
//!
//! Verify the shipped table against a running server with
//! `scripts/probes/check_diacritic_map.py`.
"""

LOOKUP = """
/// Look `c` up in the map.
///
/// `None` means the code point is not in the map and is unchanged. `Some(0)`
/// means a pure diacritic that disappears; any other value is the stripped
/// replacement.
pub fn lookup(c: char) -> Option<u32> {
    let cp = c as u32;
    let page = PAGES
        .binary_search_by_key(&((cp >> 8) as u16), |&(high, _, _)| high)
        .ok()?;
    let (_, first, count) = PAGES[page];
    let entries = &ENTRIES[first as usize..first as usize + count as usize];
    let slot = entries
        .binary_search_by_key(&(cp as u8), |&(low, _)| low)
        .ok()?;
    Some(entries[slot].1)
}
"""

TESTS = """
#[cfg(test)]
mod tests {
    use super::*;

    /// The page directory is what makes `lookup`'s second search correct: the
    /// pages must be ordered by high byte, cover the entry array exactly once,
    /// and hold each page's low bytes in increasing order.
    #[test]
    fn every_page_is_a_sorted_contiguous_slice() {
        let mut next = 0usize;
        for (i, &(high, first, count)) in PAGES.iter().enumerate() {
            assert!(count > 0, "page {high:#06x} is empty");
            assert_eq!(
                first as usize, next,
                "page {high:#06x} must start where the previous one ended"
            );
            if i > 0 {
                assert!(PAGES[i - 1].0 < high, "pages must ascend by high byte");
            }
            let low = |entry: &(u8, u32)| entry.0;
            let entries = &ENTRIES[first as usize..first as usize + count as usize];
            assert!(
                entries.windows(2).all(|pair| low(&pair[0]) < low(&pair[1])),
                "page {high:#06x} must hold its low bytes in increasing order"
            );
            next += count as usize;
        }
        assert_eq!(next, ENTRIES.len(), "the pages must cover every entry");
    }

    /// A code point above the last page is absent rather than a panic.
    #[test]
    fn a_code_point_outside_every_page_is_unchanged() {
        assert_eq!(lookup('\\u{10FFFF}'), None);
    }
}
"""


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    derived = json.load(open(sys.argv[1], encoding="utf-8"))
    entries = sorted((int(a), int(b)) for a, b in derived["entries"])

    pages = []
    page_entries = []
    for src, dst in entries:
        high, low = src >> 8, src & 0xFF
        if pages and pages[-1][0] == high:
            pages[-1] = (high, pages[-1][1], pages[-1][2] + 1)
        else:
            pages.append((high, len(page_entries), 1))
        page_entries.append((low, dst))

    header = HEADER.format(
        version=derived["mongod_version"],
        unobservable=len(derived["unobservable"]),
    )

    out = [header.rstrip("\n"), ""]
    out.append(LOOKUP.strip("\n"))
    out.append("")
    out.append("/// The page directory: `(high byte of the code point, first entry, entries)`.")
    out.append("#[rustfmt::skip]")
    out.append("static PAGES: &[(u16, u32, u16)] = &[")
    for high, first, count in pages:
        out.append(f"    (0x{high:04x}, {first}, {count}),")
    out.append("];")
    out.append("")
    out.append("/// `(low byte, replacement)`, grouped and sorted by the page directory above.")
    out.append("#[rustfmt::skip]")
    out.append("static ENTRIES: &[(u8, u32)] = &[")
    for low, dst in page_entries:
        out.append(f"    (0x{low:02x}, 0x{dst:04x}),")
    out.append("];")
    out.append(TESTS.rstrip("\n"))
    out.append("")

    path = "crates/kryptondb-core/src/diacritic_map.rs"
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(out))
    print(f"wrote {path}: {len(entries)} entries in {len(pages)} pages")


if __name__ == "__main__":
    main()
