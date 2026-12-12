// Derives mongod's per-language $text stop-word sets by OBSERVATION.
//
// Why this exists: the stop-word lists this crate ships have to match what a
// running mongod drops from a text index. They used to be transcribed from
// MongoDB's server source tree (SSPL-1.0), which cannot ship inside an
// AGPL-3.0-only work. This script rebuilds them from black-box behaviour:
//
//   a word is a stop word  <=>  a document containing it is NOT reachable by
//                              a $text search for that word.
//
// Nothing here reads MongoDB's source or documentation; it only runs a server
// and records what it answers.
//
// Run:
//   mongosh --quiet --port 27017 scripts/provenance/probe_stop_words.js
//
// Environment:
//   SW_CANDIDATES  directory of <iso>.json candidate lists
//                  (default scripts/provenance/candidates, Apache-2.0)
//   SW_WIDE        optional directory of <iso>.txt frequency lists, one
//                  "word count" per line; widens the universe
//   SW_SHIPPED     optional path to the shipped stop_words_data.rs; its words
//                  join the universe so a regeneration never loses one
//   SW_OUT         output path (default target/probe-scratch/stopwords/derived.json)
//   SW_BATCH       words per $text query (default 40)
//   SW_VERIFY      non-stop words re-checked one by one (default 200)
//
// The candidate universe only decides WHICH words get asked about; membership
// in the output is decided solely by the server's answers.
//
// # Why the documents carry no control word
//
// A shared control word is unsafe here: one candidate that stems to it (the
// French corpus has "zèbre", which stems to "zebra") makes a batched $text
// query match EVERY document, and every word in that batch looks indexed. So
// the batched pass inserts each word alone, and a word that never comes back
// is only a CANDIDATE stop word. Every candidate is then re-checked on its
// own, in a fresh document that also carries a per-document control token:
// the control must be reachable and the word must not be. That second pass is
// what decides the answer.

const fs = require("fs");
const path = require("path");

const CAND_DIR = process.env.SW_CANDIDATES || "scripts/provenance/candidates";
const WIDE_DIR = process.env.SW_WIDE || "";
const SHIPPED = process.env.SW_SHIPPED || "";
const OUT = process.env.SW_OUT || "target/probe-scratch/stopwords/derived.json";
const BATCH = parseInt(process.env.SW_BATCH || "40", 10);
const VERIFY = parseInt(process.env.SW_VERIFY || "200", 10);
const CONTROL_PREFIX = "zqctrl";

// canonical mongod language name -> ISO 639-1 candidate file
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

// A candidate is only usable as a probe input when it is ONE token: a candidate
// the tokenizer splits would make "no hit" mean something other than "stop
// word". So every candidate entry is first split the way mongod's tokenizer
// splits it (letters and combining marks, plus the apostrophe for English
// only), and each resulting token is probed on its own. That also recovers the
// stop words hidden inside entries such as "ill." or "sa-mi".
const WORD_CHAR = /[\p{L}\p{M}']/u;
const HAS_LETTER = /\p{L}/u;
const STARTS_WITH_LETTER = /^\p{L}/u;

const db_ = db.getSiblingDB("kryptondb_stopword_probe");

// The shipped file stores one row per distinct word with a mask of the
// languages that drop it, so the reader has to expand the same table the
// generated `stop_words_for` expands.
function shippedTables() {
  if (!SHIPPED || !fs.existsSync(SHIPPED)) return null;
  const src = fs.readFileSync(SHIPPED, "utf8");
  const langs = src.match(/static LANGS: &\[&str\] = &\[([\s\S]*?)\];/);
  const table = src.match(/static STOP_WORDS: &\[\(&str, u16\)\] = &\[([\s\S]*?)\];/);
  if (!langs || !table) throw new Error("cannot read the shipped table in " + SHIPPED);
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

function shippedWords(lang) {
  const tables = shippedTables();
  if (!tables) return [];
  if (!tables[lang]) throw new Error("the shipped table has no list for " + lang);
  return tables[lang];
}

function rawCandidates(iso, lang) {
  const raw = [];
  const json = path.join(CAND_DIR, iso + ".json");
  if (fs.existsSync(json)) raw.push(...JSON.parse(fs.readFileSync(json, "utf8")));
  if (WIDE_DIR) {
    const wide = path.join(WIDE_DIR, iso + ".txt");
    if (fs.existsSync(wide)) {
      for (const line of fs.readFileSync(wide, "utf8").split("\n")) {
        const word = line.split(" ")[0];
        if (word) raw.push(word);
      }
    }
  }
  raw.push(...shippedWords(lang));
  return raw;
}

function candidates(iso, lang) {
  const english = lang === "english";
  const seen = new Set();
  for (const entry of rawCandidates(iso, lang)) {
    let current = "";
    for (const ch of String(entry).toLowerCase()) {
      const keep = WORD_CHAR.test(ch) && (ch !== "'" || english);
      if (keep) {
        current += ch;
      } else {
        if (current) seen.add(current);
        current = "";
      }
    }
    if (current) seen.add(current);
  }
  return Array.from(seen)
    .filter((t) => HAS_LETTER.test(t) && STARTS_WITH_LETTER.test(t))
    .filter((t) => !t.startsWith(CONTROL_PREFIX))
    .sort();
}

// The words of `words` whose document came back in a batched $text query.
// A document that never comes back has no indexed term at all, which is what
// a stop word looks like.
function batchedIndexed(coll, words) {
  const indexed = new Set();
  for (let i = 0; i < words.length; i += BATCH) {
    const batch = words.slice(i, i + BATCH);
    let ids = null;
    try {
      ids = coll
        .find({ $text: { $search: batch.join(" ") } }, { _id: 1 })
        .toArray()
        .map((d) => d._id);
    } catch (e) {
      ids = null;
    }
    if (ids === null) {
      // The batch could not be answered as a whole; ask word by word.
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

const result = {
  mongod_version: db.adminCommand({ buildInfo: 1 }).version,
  derived_at: new Date().toISOString(),
  sources: { candidates: CAND_DIR, wide: WIDE_DIR || null, shipped: SHIPPED || null },
  languages: {},
};

for (const [lang, iso] of LANGS) {
  const coll = db_.getCollection("sw_" + lang);
  coll.drop();
  coll.createIndex({ t: "text" }, { default_language: lang });

  const words = candidates(iso, lang);
  const inserted = coll.insertMany(words.map((w, i) => ({ _id: i, t: w })));
  const insertedCount = Object.keys(inserted.insertedIds || {}).length;
  if (insertedCount !== words.length) {
    result.languages[lang] = { iso, error: "inserted " + insertedCount + " of " + words.length };
    continue;
  }

  // Pass 1: batched, no control word, so no candidate can poison a batch.
  const indexed = batchedIndexed(coll, words);

  // Pass 2: decide every candidate stop word on its own, in a fresh document
  // that also carries a control token unique to that document.
  const candidatesToCheck = words.filter((w) => !indexed.has(w));
  const step = Math.max(1, Math.floor(words.length / VERIFY));
  const sampleIndexed = words.filter((w, i) => indexed.has(w) && i % step === 0);
  const toCheck = candidatesToCheck.concat(sampleIndexed);

  const verifyDocs = toCheck.map((w, k) => ({
    _id: 1000000 + k,
    t: w + " " + CONTROL_PREFIX + k,
  }));
  coll.insertMany(verifyDocs);

  const stop = new Set();
  const errors = [];
  const mismatches = [];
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
    const dropped = !wordHits.includes(id);
    if (dropped) stop.add(w);
    if (dropped === indexed.has(w)) mismatches.push({ word: w, batched: indexed.has(w), single: !dropped });
  });

  result.languages[lang] = {
    iso,
    checked: words.length,
    stop_words: Array.from(stop).sort(),
    verified: toCheck.length,
    mismatches,
    errors,
  };
  print(
    lang.padEnd(11) +
      " checked=" + String(words.length).padStart(6) +
      " stop=" + String(stop.size).padStart(4) +
      " verified=" + String(toCheck.length).padStart(4) +
      " mismatches=" + mismatches.length +
      " errors=" + errors.length
  );
}

db_.dropDatabase();

fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(result, null, 2) + "\n");
print("wrote " + OUT);
