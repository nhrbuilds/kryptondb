# Provenance probes and checkers

Everything in this directory is **black-box**: a script talks to a running
MongoDB server over the wire, asks it a question, and records the answer.
No script here reads MongoDB source code, and none of them needs it: the
server's own answers are the specification.

Two kinds of file live here.

* A **probe** asks the server a question and writes the answers down. It
  measures behaviour.
* A **checker** takes what is *shipped* in this repository and asks the
  server whether it is right. It proves the shipped table still agrees with
  the server the tables were derived from.

A **generator** turns probed answers into a Rust source file.

## Requirements

* A MongoDB server the probes can reach. The scripts use
  `mongodb://127.0.0.1:27017` unless a variable says otherwise; the
  measurements these tables came from were taken against **mongod 8.3.9**.
* `python3` with `pymongo` for the Python probes.
* `mongosh` for the JavaScript probes.
* `cargo` (workspace build) for the Rust harnesses.

```sh
python3 -m pip install pymongo
```

**Nothing here runs in CI.** The probes need a server, and the CI runners
have none. The checkers are the reproducible half: point one at a server
and it either agrees with what is shipped or it fails loudly.

## Where the answers are written

Probes write their answers under `target/probe-scratch/`, which is
gitignored scratch space. The *inputs* (the candidate word lists and the
Unicode property list) are committed under `candidates/`, because a
regeneration must not depend on anything outside the repository.

## What is here

### The `$text` stop-word lists — `crates/kryptondb-core/src/stop_words_data.rs`

| file | what it does |
| --- | --- |
| `probe_stop_words.js` | Asks the server whether it indexes a candidate word. A word the server does not index is a stop word. Writes `derived.json`. |
| `gen_stop_words.py` | Turns `derived.json` into `stop_words_data.rs`. |
| `check_stop_words.js` | Re-asks the server about every word the shipped list holds, and every word it does not hold, in both directions. |

```sh
mongosh --quiet --port 27017 scripts/provenance/probe_stop_words.js
python3 scripts/provenance/gen_stop_words.py target/probe-scratch/stopwords/derived.json
mongosh --quiet --port 27017 scripts/provenance/check_stop_words.js
```

The candidate universe and its licences are in
[`candidates/README.md`](candidates/README.md).

### The `$text` score — `crates/kryptondb-core/src/text.rs`

| file | what it does |
| --- | --- |
| `text/probe_text_score.py` | The scores a text index reports, as mongod reports them. |
| `text/probe_text_score2.py` | The same, one case per collection, so the matches of one case cannot contaminate the next. |
| `text/probe_text_score3.py` | How a score is weighted, combined across the indexed fields and phrased. |
| `text/probe_text_score4.py` | The remaining edges of the score: the index options, and the weighted fields that are not part of the index key. |
| `text/probe_text_score5.py` | A weighted field that is not part of the text index key. |
| `text/probe_text_order.py` | Finds the exact expression the server evaluates for a score. |
| `text/probe_text_diff.py` | Pins the exact floating point arithmetic of the score: every score the server reports is compared bit for bit with several candidate formulas, so the order of the operations is derived and not guessed. |
| `text/probe_text_boost.py` | The comparison behind the boost of the whole field value. |
| `text/probe_text_case.py` | Whether that boost comparison is ASCII only or a full Unicode case fold. |
| `text/probe_text_rust_diff.py` | Differential: the score this crate reports for a term against the score mongod reports for it, bit for bit. |

### The diacritic map — `crates/kryptondb-core/src/diacritic_map.rs`

| file | what it does |
| --- | --- |
| `probe_diacritic_map.py` | Proposes candidate diacritic targets using the rule the pipeline documents (NFD, drop every code point carrying the `Diacritic` property, NFC) and lets the server decide each one: a candidate ships only when the server indexes source and target as the same term. |
| `gen_diacritic_map.py` | Turns the probed pairs into `diacritic_map.rs`. |
| `check_diacritic_map.py` | Re-derives the table from the server and compares it with the shipped table. |

```sh
python3 scripts/provenance/probe_diacritic_map.py target/probe-scratch/diacritics/derived.json
python3 scripts/provenance/gen_diacritic_map.py target/probe-scratch/diacritics/derived.json
python3 scripts/provenance/check_diacritic_map.py
```

`candidates/PropList-16.0.0.txt` is the Unicode Character Database
property list that says which code points carry the `Diacritic` property.

### The date parser — `crates/kryptondb-core/src/dateparse.rs`

| file | what it does |
| --- | --- |
| `dateparse/corpus.py` | Builds the corpus of date strings the parser has to answer. |
| `dateparse/probe.py` | Hands the corpus to the server's `$toDate` and records the value *and* the exact refusal wording for every string. |
| `dateparse/compare.py` | Compares the server's answers with the in-tree parser's answers, string by string. |
| `dateparse/harness.rs` | The Rust side of the comparison: it reads one string per line and prints what the in-tree parser answers. |

```sh
python3 scripts/provenance/dateparse/corpus.py > target/probe-scratch/dateparse/corpus.json
python3 scripts/provenance/dateparse/probe.py
python3 scripts/provenance/dateparse/compare.py
```

### The relative units — `crates/kryptondb-core/src/dateparse.rs`

The relative words (`ago`, `now`, `noon`, the weekdays, and the unit words)
are measured separately, because the server only reads a relative
expression when the string carries a date of its own.

| file | what it does |
| --- | --- |
| `dateparse-units/make_forms.py` | Builds the strings `"<date> 1 <word> ago"` and its variants. |
| `dateparse-units/probe_units.py` | Measures how far each relative form moves the answer. |
| `dateparse-units/probe_vocab.py` | Measures which words the server treats as relative at all. |
| `dateparse-units/differential.py` | Compares the measured table with the in-tree one. |
| `dateparse-units/show.py` | Prints the measured table. |

### The time-zone abbreviation table — `crates/kryptondb-core/src/zone_abbreviations.rs`

| file | what it does |
| --- | --- |
| `zone/probe_zones.py` | Hands the server `"2026-01-02T03:04:05 <abbreviation>"` and reads back the instant it resolved, so the offset falls out to the second. |
| `zone/sweep_zones.py` | Asks the same question of every one-to-four-letter name, so the table does not depend on anyone's list. |
| `zone/differential.py` | Checks every abbreviation in the shipped table against the server, on several clock readings. |
| `zone/emit_table.py` | Writes `zone_abbreviations.rs` from the probed answers. |

### The geospatial rules — `crates/kryptondb-core/src/geo.rs`

| file | what it does |
| --- | --- |
| `geo/probe_type_names.py` | The type name a refusal prints, for every BSON type. |
| `geo/probe_parse.py` | The coordinate-pair, GeoJSON and shape parsing rules and their refusal wording. |
| `geo/probe_distance.py` | The exact distances, recovered by bisecting the server's own inclusive `$maxDistance` and `$center` thresholds. |
| `geo/probe_planar.py` | The planar polygon boundary rules and the `$center` radius boundary. |
| `geo/probe_write_types.py` | The wording of the write-path refusals. |

The *old/new differential* harness that compared the pre-rewrite `geo.rs`
with the current one is **not** in this directory: it compiled the old
file, which is the MongoDB-derived implementation this repository replaced.
The current file is checked by the unit tests under
`crates/kryptondb-core/tests/` and `crates/kryptondb-server/tests/`.

### The hashed-index key — `crates/kryptondb-core/src/hashed.rs`

| file | what it does |
| --- | --- |
| `hashed/probe_hash.py` | The key the server gives a value for `$toHashedIndexKey`. |
| `hashed/probe_hash_bounds.py` | The same number as it appears in a hashed index's bounds. |
| `hashed/probe_hash_types.py` | The key for every value type. |
| `hashed/model_hash.py` | Rebuilds the whole scheme from the answers and compares it with the server's. |
| `hashed/recover_canonical_types.py` | Brute-forces the canonical type number of every type from the key the server returns. |
| `hashed/check_canonical_types.py` | Reads the shipped type table back out of the source and compares it with the server. |
| `hashed/raw_bson.py` | Shared helper: sends a command as raw BSON. |

### The accumulators — `$sum`, `$avg`, `$percentile`, `$median`

| file | what it does |
| --- | --- |
| `accumulators/probe_sum.py` | How the server's `$sum` and `$avg` widen their type, and when. |
| `accumulators/probe_percentile.py` | The percentile and median rules, including the edge cases. |
| `accumulators/probe_decimal_pct.py` | The percentile rules over decimals. |
| `accumulators/probe_dec_view.py` | How a decimal is viewed as a double. |
| `accumulators/probe_acc_diff.py` | A differential: a corpus of numeric sequences is handed to both the server and the in-tree harness, and the answers are compared bit for bit. |
| `accumulators/harness_sum.rs` | The Rust side of that differential for `$sum` and `$avg`. |
| `accumulators/harness_acc.rs` | The Rust side of that differential for `$percentile` and `$median`. |

The two harnesses are standalone Rust programs that use the *current*
`kryptondb-core`, so they compare the shipped code against the server:

```sh
rustc --edition 2021 -O scripts/provenance/accumulators/harness_acc.rs \
  -o target/probe-scratch/harness_acc \
  --extern bson=$(ls target/debug/deps/libbson-*.rlib | head -1) \
  -L dependency=target/debug/deps
```

### The explain filter's child order — `crates/kryptondb-core/src/explain_filter.rs`

| file | what it does |
| --- | --- |
| `filter/probe_match_order*.py` | The order the server prints the children of a normalized `$and` in, measured pair by pair. |
| `filter/check_filter_order.py` | Replays what the probes pinned on a live server and asks whether KryptonDB prints the same filter, compared as **BSON bytes** so a child in the wrong place fails. Its header lists the two shapes that are known not to agree, and why. |

## What these probes do not do

They measure **behaviour**. A black-box probe can document what a server
answers; it cannot, by itself, establish where the expression in this
repository was first written. The history of that is in the repository's
own commits, and the summary is in the `NOTICE` file at the repository
root.