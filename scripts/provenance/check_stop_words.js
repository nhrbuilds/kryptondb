// Verifies the shipped $text stop-word lists against a running mongod.
//
// Two directions, both decided by the server alone:
//   1. every word the crate ships must be a word mongod drops (no false stop
//      words);
//   2. every word in the candidate universe that mongod drops must be in the
//      shipped list (no missing stop words inside that universe).
//
// Run:
//   mongosh --quiet --port 27017 scripts/provenance/check_stop_words.js
//
// Environment: SW_DATA, SW_CANDIDATES, SW_WIDE (optional wider universe).
//
// The batched first pass inserts each word ALONE, without a shared control
// word: one candidate that stems to a shared control (the French corpus has
// "zèbre", which stems to "zebra") would otherwise make a batch match every
// document. Every word the first pass calls a stop word is then decided on its
// own, in a fresh document that also carries a control token unique to it.

const fs = require("fs");
const path = require("path");

const DATA = process.env.SW_DATA || "crates/kryptondb-core/src/stop_words_data.rs";
const CAND_DIR = process.env.SW_CANDIDATES || "scripts/provenance/candidates";
const WIDE_DIR = process.env.SW_WIDE || "";
const BATCH = 40;
const CONTROL_PREFIX = "zqctrl";

const LANGS = [
  ["danish", "da"],
  ["dutch", "nl"],
  ["english", "en"],
  ["finnish", "fi"],
  ["french", "fr"],
  ["german", "de"],
  ["hungarian", "hu"],
  ["italian", "it"],
  ["norwegian", "no"],
  ["portuguese", "pt"],
  ["romanian", "ro"],
  ["russian", "ru"],
  ["spanish", "es"],
  ["swedish", "sv"],
  ["turkish", "tr"],
];

const WORD_CHAR = /[\p{L}\p{M}']/u;
const HAS_LETTER = /\p{L}/u;
const STARTS_WITH_LETTER = /^\p{L}/u;

// The shipped file holds one row per distinct word with a mask of the
// languages that drop it; expand it here into the lists the crate builds, so
// the check is a check of the shipped answers and not of a re-derivation.
function shippedTables() {
  const src = fs.readFileSync(DATA, "utf8");
  const langs = src.match(/static LANGS: &\[&str\] = &\[([\s\S]*?)\];/);
  const table = src.match(/static STOP_WORDS: &\[\(&str, u16\)\] = &\[([\s\S]*?)\];/);
  if (!langs || !table) throw new Error("no shipped table in " + DATA);
  const names = [];
  const name = /"((?:[^"\\]|\\.)*)"/g;
  let m;
  while ((m = name.exec(langs[1])) !== null) names.push(JSON.parse('"' + m[1] + '"'));
  const rows = [];
  const row = /\("((?:[^"\\]|\\.)*)",\s*0b([01_]+)\)/g;
  while ((m = row.exec(table[1])) !== null) {
    rows.push([JSON.parse('"' + m[1] + '"'), parseInt(m[2].replace(/_/g, ""), 2)]);
  }
  const out = {};
  names.forEach((language, bit) => {
    out[language] = rows.filter((r) => r[1] & (1 << bit)).map((r) => r[0]);
  });
  return out;
}

const SHIPPED = shippedTables();

function shippedWords(lang) {
  if (!SHIPPED[lang]) throw new Error("no shipped list for " + lang);
  return SHIPPED[lang];
}

function tokens(entries, english) {
  const seen = new Set();
  for (const entry of entries) {
    let current = "";
    for (const ch of String(entry).toLowerCase()) {
      if (WORD_CHAR.test(ch) && (ch !== "'" || english)) current += ch;
      else {
        if (current) seen.add(current);
        current = "";
      }
    }
    if (current) seen.add(current);
  }
  return Array.from(seen).filter((t) => HAS_LETTER.test(t) && STARTS_WITH_LETTER.test(t));
}

function batchedIndexed(coll, words) {
  const indexed = new Set();
  for (let i = 0; i < words.length; i += BATCH) {
    const batch = words.slice(i, i + BATCH);
    let ids = null;
    try {
      ids = coll.find({ $text: { $search: batch.join(" ") } }, { _id: 1 }).toArray().map((d) => d._id);
    } catch (e) {
      ids = null;
    }
    if (ids === null) {
      batch.forEach((w) => {
        if (coll.find({ $text: { $search: w } }, { _id: 1 }).toArray().length > 0) indexed.add(w);
      });
      continue;
    }
    const hit = new Set(ids);
    batch.forEach((w, j) => {
      if (hit.has(i + j)) indexed.add(w);
    });
  }
  return indexed;
}

const db_ = db.getSiblingDB("kryptondb_stopword_check");
let failures = 0;

for (const [lang, iso] of LANGS) {
  const coll = db_.getCollection("chk_" + lang);
  coll.drop();
  coll.createIndex({ t: "text" }, { default_language: lang });

  const shipped = shippedWords(lang);
  const english = lang === "english";
  const universe = tokens(shipped, english);
  const candFile = path.join(CAND_DIR, iso + ".json");
  if (fs.existsSync(candFile)) universe.push(...tokens(JSON.parse(fs.readFileSync(candFile, "utf8")), english));
  if (WIDE_DIR) {
    const wideFile = path.join(WIDE_DIR, iso + ".txt");
    if (fs.existsSync(wideFile)) {
      const lines = fs.readFileSync(wideFile, "utf8").split("\n").map((l) => l.split(" ")[0]);
      universe.push(...tokens(lines, english));
    }
  }
  const words = Array.from(new Set(universe))
    .filter((t) => !t.startsWith(CONTROL_PREFIX))
    .sort();

  const inserted = coll.insertMany(words.map((w, i) => ({ _id: i, t: w })));
  const insertedCount = Object.keys(inserted.insertedIds || {}).length;
  if (insertedCount !== words.length) {
    print("FAIL " + lang + ": inserted " + insertedCount + " of " + words.length);
    failures++;
    continue;
  }

  const indexed = batchedIndexed(coll, words);
  const shippedSet = new Set(shipped);

  // Decide on its own every word that matters: all shipped words, plus every
  // word the batched pass called a stop word but that is not shipped.
  const toCheck = words.filter((w) => shippedSet.has(w) || !indexed.has(w));
  coll.insertMany(
    toCheck.map((w, k) => ({ _id: 1000000 + k, t: w + " " + CONTROL_PREFIX + k }))
  );

  const dropped = new Set();
  const errors = [];
  toCheck.forEach((w, k) => {
    const id = 1000000 + k;
    const control = CONTROL_PREFIX + k;
    let controlHits;
    let wordHits;
    try {
      controlHits = coll.find({ $text: { $search: control } }, { _id: 1 }).toArray().map((d) => d._id);
      wordHits = coll.find({ $text: { $search: w } }, { _id: 1 }).toArray().map((d) => d._id);
    } catch (e) {
      errors.push({ word: w, error: e.codeName || e.name, message: e.message });
      return;
    }
    if (!controlHits.includes(id)) {
      errors.push({ word: w, error: "control token not reachable", message: control });
      return;
    }
    if (!wordHits.includes(id)) dropped.add(w);
  });

  const falseStops = shipped.filter((w) => !dropped.has(w));
  const missing = Array.from(dropped).filter((w) => !shippedSet.has(w));

  if (falseStops.length === 0 && missing.length === 0 && errors.length === 0) {
    print(
      "ok   " + lang.padEnd(11) +
        " shipped=" + String(shipped.length).padStart(4) +
        " probed=" + String(words.length).padStart(6) +
        " decided=" + String(toCheck.length).padStart(5)
    );
  } else {
    failures++;
    print("FAIL " + lang);
    if (falseStops.length) print("  shipped but mongod INDEXES: " + JSON.stringify(falseStops.slice(0, 20)));
    if (missing.length) print("  mongod drops but not shipped: " + JSON.stringify(missing.slice(0, 20)));
    if (errors.length) print("  probe errors: " + JSON.stringify(errors.slice(0, 5)));
  }
}

db_.dropDatabase();

if (failures > 0) {
  print(failures + " language(s) disagree with the server");
  quit(1);
}
print("every shipped stop-word list matches the running server");
