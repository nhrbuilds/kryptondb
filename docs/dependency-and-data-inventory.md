# Dependency, bundled-data and generated-file inventory

**Prepared:** 2026-12-11  
**Scope:** the `main` branch at `a0de7c6`, which is the tag `v1.1.0`
(`f38209f`) plus the seventeen remediation and release commits that follow it.  
**Updated after that scope:** section 1.5 and the figures it gives for
the generated notice set describe the tree after the commit that makes the
notice generator's coverage check strict; the rest of the document
describes `a0de7c6`.  
**What this is:** a record of what in this repository comes from outside
it, under what terms, and where the attribution is. It is not a legal
opinion.

## Method

* The Rust dependency set is the **resolved** set in `Cargo.lock` for the
  workspace, as reported by `cargo metadata --format-version 1 --locked`.
* The licences are the ones the crates declare in their own manifests, as
  reported by the same command. They were not inferred from crate names.
* The licence check is `cargo deny check`, run with the repository's own
  `deny.toml`. Its result on this tree is recorded below.
* The bundled-data and generated-file lists are the tracked files.

```
cargo deny check
```

## 1. Rust dependencies

### 1.1 The check

`cargo deny check` passes on this tree:

```
advisories ok, bans ok, licenses ok, sources ok
```

`cargo deny check licenses` reports `licenses ok`. It also reports three
warnings, which are not failures and are not caused by a licence problem:

| warning | why |
| --- | --- |
| `license-not-encountered`: `AGPL-3.0` | the deprecated SPDX shorthand is allowed so an older checkout still passes; no dependency uses it. The workspace crates themselves declare `AGPL-3.0-only` and are not checked by cargo-deny, because they are unpublished and private. |
| `license-not-encountered`: `MIT-0` | no dependency in the resolved set uses it. |
| `license-not-encountered`: `bzip2-1.0.6` | no dependency in the resolved set uses it. |

`cargo deny check` also reports four `advisory-not-detected` warnings. They
are the ignored advisories in `deny.toml` that no longer match any crate in
the resolved set. The ignore list itself is documented in `deny.toml` and
in [`readiness.md`](readiness.md).

The check runs in CI: `.github/workflows/ci.yml` installs `cargo-deny` and
runs `cargo deny check`.

### 1.2 How many, and under what licences

The resolved graph holds **379 packages outside this workspace** plus the
five workspace crates. Every one of the 379 is under a permissive or a
weak-copyleft licence that is compatible with AGPL-3.0-only.

| declared licence | packages |
| --- | ---: |
| MIT OR Apache-2.0 | 202 |
| MIT | 59 |
| Apache-2.0 OR MIT | 29 |
| Unicode-3.0 | 27 |
| Unlicense OR MIT | 12 |
| MIT/Apache-2.0 | 6 |
| Apache-2.0 | 6 |
| BSD-3-Clause | 5 |
| MPL-2.0+ | 3 |
| Zlib OR Apache-2.0 OR MIT | 3 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 3 |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | 3 |
| Zlib | 2 |
| BSD-3-Clause OR MIT OR Apache-2.0 | 2 |
| MIT OR Apache-2.0 OR LGPL-2.1-or-later | 2 |
| ISC | 2 |
| Unlicense/MIT | 2 |
| BSD-2-Clause OR Apache-2.0 OR MIT | 2 |
| 0BSD OR MIT OR Apache-2.0 | 1 |
| MIT OR Zlib OR Apache-2.0 | 1 |
| (MIT OR Apache-2.0) AND Apache-2.0 | 1 |
| Apache-2.0 AND ISC | 1 |
| MIT/BSD-3-Clause | 1 |
| Apache-2.0 OR ISC OR MIT | 1 |
| Apache-2.0 OR BSL-1.0 | 1 |
| CC0-1.0 | 1 |
| CDLA-Permissive-2.0 | 1 |

### 1.3 The ones worth naming

| package | version | licence | why it is worth naming |
| --- | --- | --- | --- |
| `im` | 15.1.0 | MPL-2.0+ | weak copyleft. Used as a library dependency, so the copyleft obligation is file-level and is met by the unmodified upstream sources. |
| `bitmaps` | 2.1.0 | MPL-2.0+ | same, pulled in by `im`. |
| `sized-chunks` | 0.6.5 | MPL-2.0+ | same, pulled in by `im`. |
| `icu_collator`, `icu_locale`, `icu_provider` and the ICU 2.x data crates | 2.3.x / 2.4.x | Unicode-3.0 | the Unicode licence requires the notice to travel with the binary; see §4. |
| `unicode-ident`, `unicode-normalization`, `unicode-properties` | 0.1.x | (MIT OR Apache-2.0) AND Unicode-3.0 | permissive, with the Unicode notice also required. |
| `boa_engine` and the `boa_*` crates | 0.22.0 | Unlicense OR MIT | the JavaScript engine behind `$where` and `$accumulator`. Permissive. |
| `webpki-roots` | 1.0.12 | CDLA-Permissive-2.0 | permissive. It is a root-certificate bundle, not code. |
| `tiny-keccak` | 2.0.2 | CC0-1.0 | a public-domain dedication. |
| `r-efi` | 5.3.0, 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | the permissive options apply; the LGPL option is not relied on. |
| `ring` | 0.17.14 | Apache-2.0 AND ISC | both obligations apply. |
| `rustls`, `rustls-webpki`, `untrusted` | 0.23.x, 0.103.x, 0.9.0 | Apache-2.0 OR ISC OR MIT, ISC, ISC | the TLS stack the MongoDB driver links. |
| `zstd`, `zstd-safe`, `zstd-sys` | 0.13.x, 7.4.0, 2.1.2 | BSD-3-Clause | the compression codec in `kryptondb-protocol`. |
| `snap` | 1.1.2 | BSD-3-Clause | the Snappy codec in `kryptondb-protocol`. |

### 1.4 The direct dependencies, per crate

Every direct dependency, with the licence its manifest declares.

**`kryptondb-core`**

| dependency | licence |
| --- | --- |
| `bson` | MIT |
| `boa_engine` | Unlicense OR MIT |
| `chrono` | MIT OR Apache-2.0 |
| `chrono-tz` | MIT OR Apache-2.0 |
| `fancy-regex` | MIT |
| `icu_collator` | Unicode-3.0 |
| `icu_locale` | Unicode-3.0 |
| `icu_provider` | Unicode-3.0 |
| `im` | MPL-2.0+ |
| `md-5` | MIT OR Apache-2.0 |
| `parking_lot` | MIT OR Apache-2.0 |
| `regex` | MIT OR Apache-2.0 |
| `rust-stemmers` | MIT/BSD-3-Clause |
| `rust_decimal` | MIT |
| `serde_json` | MIT OR Apache-2.0 |
| `sha2` | MIT OR Apache-2.0 |
| `thiserror` | MIT OR Apache-2.0 |
| `unicode-normalization` | (MIT OR Apache-2.0) AND Unicode-3.0 |

**`kryptondb-protocol`**

| dependency | licence |
| --- | --- |
| `bson` | MIT |
| `bytes` | MIT |
| `flate2` | MIT OR Apache-2.0 |
| `snap` | BSD-3-Clause |
| `thiserror` | MIT OR Apache-2.0 |
| `tokio-util` | MIT |
| `zstd` | BSD-3-Clause |

**`kryptondb-server`**

| dependency | licence |
| --- | --- |
| `async-trait` | MIT OR Apache-2.0 |
| `bson` | MIT |
| `bytes` | MIT |
| `futures` | MIT OR Apache-2.0 |
| `im` | MPL-2.0+ |
| `md-5` | MIT OR Apache-2.0 |
| `parking_lot` | MIT OR Apache-2.0 |
| `rust_decimal` | MIT |
| `thiserror` | MIT OR Apache-2.0 |
| `tokio` | MIT |
| `tokio-util` | MIT |
| `tracing` | MIT |

**`kryptondb-storage`**

| dependency | licence |
| --- | --- |
| `bson` | MIT |
| `crc32fast` | MIT OR Apache-2.0 |
| `parking_lot` | MIT OR Apache-2.0 |

**`kryptondb-cli`**

| dependency | licence |
| --- | --- |
| `base64` | MIT OR Apache-2.0 |
| `bson` | MIT |
| `clap` | MIT OR Apache-2.0 |
| `futures` | MIT OR Apache-2.0 |
| `mongodb` | Apache-2.0 |
| `serde_json` | MIT OR Apache-2.0 |
| `tokio` | MIT |
| `tracing` | MIT |
| `tracing-subscriber` | MIT |

Development-only dependencies: `libc` (MIT OR Apache-2.0) in `kryptondb-cli`,
and `mongodb` (Apache-2.0) in `kryptondb-server`.

### 1.5 Where the attribution for the dependencies is

| what | required by | present? |
| --- | --- | --- |
| the resolved dependency licences | the licences themselves | **Yes**, as a machine-checked allow-list in `deny.toml`, enforced by `cargo deny check` in CI. The allow-list is the project's own record of the decision. |
| the copyright notices of the permissive dependencies | MIT, BSD-2/3, ISC, Zlib, 0BSD, Apache-2.0 | **Yes, in the release artifacts.** The `NOTICE` file credits the S2 library, the stop-word candidate lists and the Unicode property list. The per-crate notices ship in `THIRD-PARTY-LICENSES/packages/`, and the licence texts ship in `THIRD-PARTY-LICENSES/licenses/`. |
| the Unicode notice for the ICU crates | the Unicode licence | **Yes**, in the release artifacts. The `Unicode-3.0` text ships as `THIRD-PARTY-LICENSES/licenses/Unicode-3.0.txt`. |

**How it is closed now.** The release archive and the install path carry
the notice files. A binary distribution under Apache-2.0, MIT, BSD, ISC,
Zlib, the Unicode licence and CDLA normally has to travel with the
corresponding notices, and it now does.

* `scripts/release/generate-third-party-licenses.py` runs in the release
  workflow and builds `THIRD-PARTY-LICENSES/` from the dependency graph of
  `kryptondb-cli` as resolved by `Cargo.lock`: the package list from
  `cargo tree`, the licence metadata from `cargo metadata`, and every
  licence, notice and attribution file copied verbatim from the upstream
  crate that publishes it. Nothing is transcribed.
* only a licence text covers a package, and a licence text is a file that
  carries the complete text of that licence. What "complete" means is
  decided per licence, by the clause sets in the generator: every clause of
  the licence must be present in the file, so a file that quotes one
  sentence of a licence, or that repeats the grant of one licence inside
  the text of another, is not that licence's text. A `NOTICE`, an
  `AUTHORS` or a `COPYRIGHT` file is shipped as the attribution it is; it
  counts as a licence text only when it carries a complete one. Where a
  crate declares a choice of licences, one alternative that has a text is
  enough, and `MANIFEST.md` records which alternative was chosen; where the
  expression joins licences with `AND`, every conjunct must have a text. A
  package that cannot be covered, or a licence id with no text anywhere in
  the graph that no alternative covers, stops the generator with a non-zero
  exit, so the release cannot ship an incomplete notice set.
* the archive root carries `LICENSE`, `NOTICE` and `THIRD-PARTY-LICENSES/`.
  `THIRD-PARTY-LICENSES/` holds `README.md`, `MANIFEST.md`,
  `BUNDLED.md`, `licenses/` -- one text per licence id in the graph that
  publishes one -- and `packages/`, the upstream files per package.
* `install.sh`, `install.ps1` and `install.mjs` place `LICENSE`,
  `NOTICE` and `THIRD-PARTY-LICENSES/` beside the binary they install.
  Each of them replaces the `THIRD-PARTY-LICENSES/` directory rather than
  copying into it, so an upgrade does not leave the notice files of the
  previous version beside a manifest that describes a different set.

This is option 2 above: the notice set is generated from the resolved graph
at release time, so it cannot drift from `Cargo.lock`. It covers the 370
packages in the `kryptondb-cli` binary's graph, taken with `cargo tree
--target all` so that it covers every target the project releases for. The
nine packages of the 379 in the resolved set that it leaves out are in
`Cargo.lock` but are not linked into the released binary: they sit behind
optional features that are switched off.

The generated set carries 13 licence texts, and the upstream licence and
notice files of 355 of the 370 packages. Sixteen of them publish no
licence text of their own, and `MANIFEST.md` records which licence covers
each of them: fifteen publish no licence file at all, and `untrusted 0.9.0`
publishes a `LICENSE.txt` whose lines carry comment markers, so the ISC
text it carries is not a contiguous text. The other 354 publish a licence
text of their own. Two licence ids in the graph, `Unlicense` and
`LGPL-2.1-or-later`, are offered as alternatives and published by no
package in the graph, so no text file is shipped for them. The packages
that offer `Unlicense` also offer MIT, whose text does ship, and the two
that offer `LGPL-2.1-or-later` also offer MIT and Apache-2.0, whose texts
do ship.

The published releases `v1.0.0` and `v1.1.0` predate this change: their
archives carry the binary and nothing else. This section describes the
current tree and the workflow that packages it.

## 2. Bundled data files

| file | what it is | licence | attribution |
| --- | --- | --- | --- |
| `scripts/provenance/candidates/*.json` (15 files) | per-language stop-word **candidate** lists, copied unchanged from <https://github.com/6/stopwords-json> | Apache-2.0 (declared in the upstream `package.json`) | **Yes** — `scripts/provenance/candidates/README.md` names the upstream, the files and the licence; the `NOTICE` file names them again. |
| `scripts/provenance/candidates/PropList-16.0.0.txt` | the Unicode Character Database property list, from <https://www.unicode.org/Public/16.0.0/ucd/PropList.txt> | the Unicode licence | **Yes** — `scripts/provenance/candidates/README.md` and the `NOTICE` file. |

These two are the **only** third-party data files in the tracked tree.
They are inputs to the probes; they decide which words and which code
points are *asked about*, never what ships.

One upstream corpus is deliberately **not** committed:
[`hermitdave/FrequencyWords`](https://github.com/hermitdave/FrequencyWords)
(CC-BY-SA 4.0). It is a throwaway probe input, and its share-alike terms
would attach to this repository. `scripts/provenance/candidates/README.md`
records the decision and says how to re-download it.

## 3. Generated files

| file | generated by | what it holds |
| --- | --- | --- |
| `crates/kryptondb-core/src/stop_words_data.rs` | `scripts/provenance/gen_stop_words.py` | the `$text` stop words, decided by a running server |
| `crates/kryptondb-core/src/diacritic_map.rs` | `scripts/provenance/gen_diacritic_map.py` | the diacritic-folding table, decided by a running server |
| `crates/kryptondb-core/src/zone_abbreviations.rs` | `scripts/provenance/zone/emit_table.py` | the time-zone abbreviations and their offsets, measured to the second |
| `crates/kryptondb-server/src/idl_fields.rs` | `scripts/perf-campaign/gen_idl_fields.py` | the command field table the router refuses on, derived from the measured strictness matrix |

Three of the four carry a `GENERATED FILE` header naming their generator.
The fourth, `crates/kryptondb-core/src/zone_abbreviations.rs`, carries a
`# Provenance` header instead: it names the generator
(`scripts/provenance/zone/emit_table.py`), the server the table was
measured against, and the fact that the table it replaces was a
transcription of MongoDB's `timezonemap.h`. It is generated in the same
sense; the marker is worded differently.

Each of the four has a checker that compares the shipped table with the
server it was derived from, so the code and the measurement cannot drift
apart: `scripts/provenance/check_stop_words.js`,
`scripts/provenance/check_diacritic_map.py`,
`scripts/provenance/zone/differential.py` and
`scripts/perf-campaign/check_idl_fields.py`.

These are first-party files. The tables in them were **measured**, not
copied; the `NOTICE` file records the history of the ones that were
copied before.

`crates/kryptondb-core/src/dateparse.rs` is **not** generated. It is
hand-written against the measured specification, and
`crates/kryptondb-core/tests/date_formats.rs` pins that specification.

## 4. Examples and test fixtures

| what | count | licence | attribution |
| --- | ---: | --- | --- |
| Rust examples (`crates/*/examples/*.rs`) | 26 | first-party, AGPL-3.0-only | the repository's own licence |
| `examples/fixtures/app/items.json` | 1 (88 bytes, two documents) | first-party | the repository's own licence |
| `crates/kryptondb-core/tests/date_formats.rs` and the other test files | the test suite | first-party | the repository's own licence |
| `scripts/perf-campaign/results/**` | the measurement records | first-party | the repository's own licence |
| `assets/*.png`, `assets/*.svg` | the icon and banner artwork | first-party | the repository's own licence |

No example, fixture, test file or measurement record in the tracked
tree carries third-party material. The measurement records do quote MongoDB's
error wording and command shapes, because matching those is what the records
measure.

The SVG assets name `Inter` as a preferred font family, with Arial
and the generic `sans-serif` as fallbacks. No font file is embedded, so
nothing is redistributed with the artwork; the renderer supplies the glyphs.

## 5. What this inventory does not cover

* **The published releases.** `v1.0.0` and `v1.1.0` contain the older
  implementations, and the material they carry is described in the
  `NOTICE` file. This inventory covers the current tree only.
* **The workspace crates' own licence.** `AGPL-3.0-only`, declared in
  `Cargo.toml` and in `LICENSE`. `cargo-deny` does not check them, because
  they are unpublished.
* **Patent questions.** Those are a separate workstream; see
  [`patent-leads.md`](patent-leads.md).
* **Whether any of this is sufficient in any jurisdiction.** This document
  records what the repository contains and what it says about itself. It
  is not legal advice, and nothing here should be read as saying that any
  use is authorised.