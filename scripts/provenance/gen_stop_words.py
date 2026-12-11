#!/usr/bin/env python3
"""Writes crates/kryptondb-core/src/stop_words_data.rs from a probe result.

Usage:
    python3 scripts/provenance/gen_stop_words.py <derived.json>

`<derived.json>` is what scripts/provenance/probe_stop_words.js wrote. The
generated lists are sorted by code point, which is the order Rust compares
`str` in, so `is_stop_word` can binary-search them.
"""

import json
import sys

LANGS = [
    ("danish", "DANISH"),
    ("dutch", "DUTCH"),
    ("english", "ENGLISH"),
    ("finnish", "FINNISH"),
    ("french", "FRENCH"),
    ("german", "GERMAN"),
    ("hungarian", "HUNGARIAN"),
    ("italian", "ITALIAN"),
    ("norwegian", "NORWEGIAN"),
    ("portuguese", "PORTUGUESE"),
    ("romanian", "ROMANIAN"),
    ("russian", "RUSSIAN"),
    ("spanish", "SPANISH"),
    ("swedish", "SWEDISH"),
    ("turkish", "TURKISH"),
]

HEADER = """//! The `$text` stop words of every language mongod 8.3 registers.
//!
//! GENERATED FILE, do not edit by hand. Regenerate with:
//!
//! ```text
//! mongosh --quiet --port 27017 scripts/provenance/probe_stop_words.js
//! python3 scripts/provenance/gen_stop_words.py target/probe-scratch/stopwords/derived.json
//! ```
//!
//! # Provenance
//!
//! Every word below was DERIVED BY OBSERVATION, not copied: a word is in a
//! list exactly when a live mongod does not index it, which
//! `scripts/provenance/probe_stop_words.js` establishes by inserting the word
//! beside a control word and searching for it. No MongoDB source file or
//! documentation page is read to build these lists. This describes the
//! current file only: the lists it replaces were transcribed verbatim from
//! MongoDB's source tree, and the `NOTICE` file at the repository root
//! records that and the commit that replaced them.
//!
//! The probe asks about a candidate universe; membership is decided only by
//! the server's answers. That universe is described in
//! `scripts/provenance/candidates/README.md` and includes the words an earlier
//! build shipped, so a regeneration never loses one. Entries that can never
//! match a token are absent by construction: the tokenizer splits on ASCII
//! punctuation, so an entry such as `ill.` or `sa-mi` can never be compared
//! against a token, and the tokens it contains are listed on their own.
//!
//! Verify the shipped data against a running server with
//! `scripts/provenance/check_stop_words.js`.
"""


def rust_str(word: str) -> str:
    return '"' + word.replace("\\", "\\\\").replace('"', '\\"') + '"'


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    derived = json.load(open(sys.argv[1], encoding="utf-8"))
    version = derived["mongod_version"]

    out = [HEADER]
    for lang, const in LANGS:
        entry = derived["languages"].get(lang)
        if not entry or "error" in entry:
            raise SystemExit(f"{lang}: probe result is missing or failed: {entry}")
        if entry["errors"]:
            raise SystemExit(f"{lang}: probe reported errors: {entry['errors'][:3]}")
        words = sorted(set(entry["stop_words"]))
        out.append(f"/// The {lang} stop words of mongod {version}, as observed by the probe")
        out.append(f"/// ({len(words)} entries).")
        out.append("#[rustfmt::skip]")
        out.append(f"pub(crate) static STOP_WORDS_{const}: &[&str] = &[")
        for word in words:
            out.append(f"    {rust_str(word)},")
        out.append("];")
        out.append("")

    out.append("/// The list for a canonical language (None for `none`/unknown).")
    out.append("pub(crate) fn stop_words_for(canonical: &str) -> Option<&'static [&'static str]> {")
    out.append("    Some(match canonical {")
    for lang, const in LANGS:
        out.append(f'        "{lang}" => STOP_WORDS_{const},')
    out.append("        _ => return None,")
    out.append("    })")
    out.append("}")
    out.append("")


    out.append("#[cfg(test)]")
    out.append("mod tests {")
    out.append("    use super::*;")
    out.append("")
    out.append("    /// `is_stop_word` binary-searches every list, so each one must be")
    out.append("    /// strictly sorted by code point, which is the order `str` compares in.")
    out.append("    #[test]")
    out.append("    fn every_list_is_strictly_sorted() {")
    out.append("        for (lang, list) in [")
    for lang, const in LANGS:
        out.append(f'            ("{lang}", STOP_WORDS_{const}),')
    out.append("        ] {")
    out.append("            for pair in list.windows(2) {")
    out.append("                assert!(")
    out.append("                    pair[0] < pair[1],")
    out.append('                    "{lang}: {:?} must sort before {:?}",')
    out.append("                    pair[0],")
    out.append("                    pair[1]")
    out.append("                );")
    out.append("            }")
    out.append("        }")
    out.append("    }")
    out.append("}")
    out.append("")

    path = "crates/kryptondb-core/src/stop_words_data.rs"
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(out))
    print(f"wrote {path} from mongod {version}")


if __name__ == "__main__":
    main()
