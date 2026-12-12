#!/usr/bin/env python3
"""Writes crates/kryptondb-core/src/stop_words_data.rs from a probe result.

Usage:
    python3 scripts/probes/gen_stop_words.py <derived.json>

`<derived.json>` is what scripts/probes/probe_stop_words.js wrote. The
table it emits holds every distinct stop word once, with a bit mask of the
languages that drop it; `stop_words_for` expands the mask into a list the
first time a language is asked about, in the code-point order `is_stop_word`
binary-searches.
"""

import json
import sys

LANGS = [
    "danish",
    "dutch",
    "english",
    "finnish",
    "french",
    "german",
    "hungarian",
    "italian",
    "norwegian",
    "portuguese",
    "romanian",
    "russian",
    "spanish",
    "swedish",
    "turkish",
]

HEADER = """//! The `$text` stop words of every language mongod registers.
//!
//! GENERATED FILE, do not edit by hand. Regenerate with:
//!
//! ```text
//! mongosh --quiet --port 27017 scripts/probes/probe_stop_words.js
//! python3 scripts/probes/gen_stop_words.py target/probe-scratch/stopwords/derived.json
//! ```
//!
//! # Where every bit comes from
//!
//! Nothing in the table below was written down by a person. For each language,
//! `scripts/probes/probe_stop_words.js` puts every candidate word in a
//! `$text` index of its own whose default language is that language, asks a
//! running mongod ({version}) to search for the word, and records it only when
//! the server does not find it: a word mongod will not index is a word it
//! treats as a stop word. A word recorded that way is not trusted on the
//! batched answer alone; the probe re-asks it on its own, in a document that
//! also carries a control token, and only counts the word when the control is
//! found and the word is not. This file is that answer, and this generator
//! refuses a probe result that reports even one mismatch between the two
//! passes or one error. The same answers were produced again on mongod 9.0.9,
//! and `check_stop_words.js` confirms them against a live mongod as well.
//!
//! The universe of words asked about is decided by
//! `scripts/probes/candidates/` (Apache-2.0), by a 50k-per-language
//! frequency corpus used as a throwaway probe input (see that directory's
//! README for the source and why it is not committed), and by the words the
//! shipped table already carries, so a regeneration never silently loses one. The
//! universe decides only which words get asked about; every answer is the
//! server's.
//!
//! # Shape
//!
//! The answers are stored transposed. A list per language would repeat a word
//! fifteen times over when several languages drop it, so each distinct word
//! appears once, with a mask of the languages whose server answer included it.
//! `stop_words_for` turns a mask back into a plain sorted list the first time
//! that language is needed; `is_stop_word` binary-searches that list as before.
//!
//! Verify the shipped answers against a running server with
//! `scripts/probes/check_stop_words.js`.
"""


def rust_str(word: str) -> str:
    return '"' + word.replace("\\", "\\\\").replace('"', '\\"') + '"'


def mask_literal(mask: int) -> str:
    bits = format(mask, "016b")
    grouped = "_".join(bits[i : i + 4] for i in range(0, 16, 4))
    return "0b" + grouped


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    derived = json.load(open(sys.argv[1], encoding="utf-8"))
    version = derived["mongod_version"]

    per_language = {}
    seen = set()
    masked = {}
    for bit, lang in enumerate(LANGS):
        entry = derived["languages"].get(lang)
        if not entry or "error" in entry:
            raise SystemExit(f"{lang}: probe result is missing or failed: {entry}")
        if entry["errors"]:
            raise SystemExit(f"{lang}: probe reported errors: {entry['errors'][:3]}")
        if entry["mismatches"]:
            raise SystemExit(f"{lang}: batched and per-word answers disagree: {entry['mismatches'][:3]}")
        words = sorted(set(entry["stop_words"]))
        per_language[lang] = len(words)
        for word in words:
            masked[word] = masked.get(word, 0) | (1 << bit)
            seen.add(word)

    out = [HEADER.format(version=version).rstrip("\n"), ""]
    out.append("use std::sync::OnceLock;")
    out.append("")
    out.append("/// mongod's canonical `$text` language names, in mask-bit order: a word")
    out.append("/// whose mask has bit `i` set is a stop word of `LANGS[i]`.")
    out.append("static LANGS: &[&str] = &[")
    width = max(len(rust_str(lang) + ",") for lang in LANGS)
    for lang in LANGS:
        item = rust_str(lang) + ","
        out.append(f"    {item.ljust(width)} // {per_language[lang]}")
    out.append("];")
    out.append("")
    out.append("/// Every stop word of every language once, with the languages that drop")
    out.append("/// it, sorted by code point so a language's mask-expanded list stays sorted.")
    out.append("#[rustfmt::skip]")
    out.append(f"static STOP_WORDS: &[(&str, u16)] = &[")
    for word in sorted(masked):
        out.append(f"    ({rust_str(word)}, {mask_literal(masked[word])}),")
    out.append("];")
    out.append("")
    out.append("/// Expand `STOP_WORDS` into one sorted list per language, once.")
    out.append("fn lists() -> &'static [Vec<&'static str>] {")
    out.append("    static LISTS: OnceLock<Vec<Vec<&'static str>>> = OnceLock::new();")
    out.append("    LISTS.get_or_init(|| {")
    out.append("        let mut lists = vec![Vec::new(); LANGS.len()];")
    out.append("        for &(word, mask) in STOP_WORDS {")
    out.append("            for (bit, list) in lists.iter_mut().enumerate() {")
    out.append("                if mask & (1 << bit) != 0 {")
    out.append("                    list.push(word);")
    out.append("                }")
    out.append("            }")
    out.append("        }")
    out.append("        lists")
    out.append("    })")
    out.append("}")
    out.append("")
    out.append("/// The list for a canonical language (None for `none`/unknown).")
    out.append("pub(crate) fn stop_words_for(canonical: &str) -> Option<&'static [&'static str]> {")
    out.append("    let bit = LANGS.iter().position(|&language| language == canonical)?;")
    out.append("    Some(lists()[bit].as_slice())")
    out.append("}")
    out.append("")
    out.append("#[cfg(test)]")
    out.append("mod tests {")
    out.append("    use super::*;")
    out.append("")
    out.append("    /// `is_stop_word` binary-searches every list, so each expanded list must")
    out.append("    /// be strictly sorted by code point, which is the order `str` compares in.")
    out.append("    #[test]")
    out.append("    fn every_list_is_strictly_sorted() {")
    out.append("        for (lang, list) in LANGS.iter().zip(lists()) {")
    out.append("            assert!(!list.is_empty(), \"{lang}: no words\");")
    out.append("            for pair in list.windows(2) {")
    out.append("                assert!(")
    out.append("                    pair[0] < pair[1],")
    out.append("                    \"{lang}: {:?} must sort before {:?}\",")
    out.append("                    pair[0],")
    out.append("                    pair[1]")
    out.append("                );")
    out.append("            }")
    out.append("        }")
    out.append("    }")
    out.append("")
    out.append("    /// The mask order in the file is the order callers pass in.")
    out.append("    #[test]")
    out.append("    fn a_language_without_a_list_gets_none() {")
    out.append("        assert!(stop_words_for(\"none\").is_none());")
    out.append("        assert!(stop_words_for(\"klingon\").is_none());")
    out.append("        assert_eq!(stop_words_for(\"English\"), None);")
    out.append("        for (bit, lang) in LANGS.iter().enumerate() {")
    out.append("            assert_eq!(stop_words_for(lang), Some(lists()[bit].as_slice()));")
    out.append("        }")
    out.append("    }")
    out.append("}")
    out.append("")

    body = "\n".join(out)

    path = "crates/kryptondb-core/src/stop_words_data.rs"
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(body)
    print(
        f"wrote {path} from mongod {version}: "
        f"{sum(per_language.values())} words in {len(seen)} rows"
    )


if __name__ == "__main__":
    main()
