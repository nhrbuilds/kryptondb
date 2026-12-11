# Branding and compatibility-language review

**Prepared:** 2026-12-11  
**Scope:** `README.md`, `CHANGELOG.md`, and the documents under `docs/`.

## What this review is

A read-through of the user-facing wording for two things:

1. whether a compatibility statement is **factually right**, and
2. whether the **non-affiliation statement** is present where a reader
   will meet it.

This is a wording review. It is not a legal opinion, it does not say that
any wording is legally sufficient, and it does not say that any use of
the words "MongoDB" is or is not permitted. It records what the
repository says, whether that is supported by the repository's own
evidence, and what was changed.

## Result in one paragraph

The compatibility language was, with two exceptions, **accurate and
properly scoped**: the repository repeatedly says it implements a subset,
points at a measured record for the gap, and says plainly that it is not a
replacement for MongoDB. The two things that were wrong were (a) the
`NOTICE` description in `README.md` and `CHANGELOG.md`, which repeated a
claim about MongoDB source that the repository's own history contradicts,
and (b) the **absence of the non-affiliation statement from the user
guide**, which is the document a user is most likely to read on its own.
Both are fixed. One statement was *added* rather than changed, because it
defines what "MongoDB-compatible" means in this project; it does not
weaken any compatibility reference.

## 1. The non-affiliation statement

### Where it was

| file | present? |
| --- | --- |
| `README.md` | **Yes**, in the "License and name" section. |
| `NOTICE` | **No** before this work; **yes** now. |
| `docs/using-kryptondb.md` (the user guide) | **No** before this work; **yes** now. |
| `BRAND.md` | **No** before this work; **yes** now. |
| `docs/readiness.md` | **No** before this work; **yes** now. |
| `docs/agent-db-positioning.md` | **No** before this work; **yes** now. |
| `docs/roadmap.md` | **No** before this work; **yes** now. |
| `CHANGELOG.md` | **No**, and still **no**. |
| `drafts/medium-first-post.md` | Yes, but that file is untracked and out of scope for this change. |

### What was changed, and why

* **`NOTICE`** now carries the non-affiliation statement, in its own
  subsection, next to the provenance history it records. A reader who
  opens the file to find out where the material came from now also sees
  the project's relationship to the trademark owner in the same place.
* **`docs/using-kryptondb.md`** now carries it, in the introduction,
  immediately after the sentence that first uses the phrase
  "MongoDB-compatible". The user guide is the document a user is
  most likely to read alone; until now a reader of that guide alone
  would meet "MongoDB-compatible client or driver" with nothing
  following it.
* **`BRAND.md`, `docs/readiness.md`, `docs/roadmap.md` and
  `docs/agent-db-positioning.md`** carry it too, in the same short form as
  the user guide, and each of them also says what "MongoDB-compatible" means
  here and points at the same measured list of limits. `BRAND.md` is an
  internal guide for the people producing the assets, so the statement is
  there for them. The other three are linked from the README as project
  references, and all three name MongoDB in a product-facing way -- the
  roadmap's product goal, the readiness notes' account of the
  MongoDB-facing surface, and the positioning notes' comparison with Atlas
  -- so a reader who follows the README's links meets the name there.

### What was deliberately not changed

* `CHANGELOG.md` records what changed. It is not a place where a standing
  disclaimer belongs.

## 2. Compatibility language

Every significant compatibility statement was reviewed. The classification
is:

* **Accurate** -- what it says is supported by the repository's own
  measurements or by the code.
* **Accurate, scoped** -- accurate because it names the scope it covers.
* **Changed** -- it said something the evidence does not support.

| statement | file | classification |
| --- | --- | --- |
| "accepts MongoDB-compatible clients" | `README.md:11` | **Accurate, scoped** -- it is a statement about the wire protocol a client speaks, not about feature coverage. |
| "separate MongoDB-compatible databases" | `README.md:21` | **Accurate, scoped** -- same sense. |
| "KryptonDB implements a subset of MongoDB's surface." | `README.md:36` | **Accurate** -- and it is the sentence that sets the frame for the comparison table that follows. |
| "KryptonDB is not a replacement for MongoDB: see what is not included." | `README.md` | **Accurate.** |
| "It works with MongoDB drivers for supported commands, but it does not implement every MongoDB feature." | `README.md` | **Accurate.** |
| "No MongoDB source code is included in this repository." | `README.md` | **Changed.** See §3. |
| "a MongoDB-compatible client or driver" (three places) | `docs/using-kryptondb.md` | **Accurate.** |
| "KryptonDB implements a subset of MongoDB commands and behavior. It does not promise full MongoDB compatibility." | `docs/using-kryptondb.md`, *What is not included* | **Accurate** -- and it links to the measured compatibility-surface record. |
| "A single-process MongoDB-compatible server ... Supported behavior is a subset of MongoDB" | `docs/readiness.md:135` | **Accurate.** |
| "KryptonDB is not a drop-in substitute for MongoDB or a production system of record" | `docs/agent-db-positioning.md:73` | **Accurate.** |
| "Make KryptonDB the fastest MongoDB-compatible database for agents" | `docs/roadmap.md:7`, `docs/phase-1-plan.md:15`, `docs/perf-campaign.md:14` | **Accurate** -- a stated product goal, in the past or subjunctive mood, not a claim about present behaviour. |
| "Within its purpose, KryptonDB's data plane is at parity with mongod 8.3.9." | `scripts/perf-campaign/results/2026-12-06/compat-surface.md:56` | **Accurate, scoped** -- it is qualified by "Within its purpose", and the paragraph that follows says which subset the question is about. |
| "Decimal128 arithmetic, native BID128 semantics, byte-parity with mongod." | `docs/mongodb-parity-research-9.0.md:343` | **Accurate, scoped** -- a claim about one component's arithmetic, in a document whose header marks it as a superseded historical snapshot. |
| "what stands between KryptonDB and 100% mongod query-language parity" | `docs/mongodb-parity-research.md:225` | **Accurate** -- it is the heading of a gap list in a superseded historical snapshot, and it describes work remaining rather than work done. |
| the two parity research documents overall | `docs/mongodb-parity-research.md`, `docs/mongodb-parity-research-9.0.md` | **Accurate** -- both open with an explicit "Historical ... snapshot, superseded" banner pointing at the current status documents. |

## 3. The one compatibility-adjacent statement that was wrong

`README.md` said, in the "License and name" section:

> Third-party work is credited in [`NOTICE`](NOTICE): the `2dsphere` geometry
> in `crates/kryptondb-core/src/geo.rs` follows the published algorithms
> of Google's S2 library (Apache-2.0). No MongoDB source code is included
> in this repository.

and `CHANGELOG.md` described the `NOTICE` file as recording "the
statement that no MongoDB source is included in this repository".

**The problem.** The current tree does carry no MongoDB source code, so
the sentence is true as a statement about the *files* in the tree. But it
is unqualified, and in a document whose purpose is to tell a reader where
the project's material came from, it reads as a statement about the whole
development history. The repository's own history says otherwise: the
root commit `27d9c38` carried MongoDB-derived material, `165e3f0` added a
date parser and a zone table derived from MongoDB source, and the
published refs `v1.0.0`, `v1.1.0` and `origin/main` still contain those
older forms. The `NOTICE` file now records that, so the summary line in
the README had to change with it.

**What it says now:**

> Third-party work is credited in [`NOTICE`](NOTICE): the `2dsphere`
> geometry in `crates/kryptondb-core/src/geo.rs` follows the published
> algorithms of Google's S2 library (Apache-2.0). The current tree carries
> no MongoDB source code; the `NOTICE` also records this repository's
> provenance history -- the MongoDB-derived material that earlier versions
> of the tree contained, and the commits that replaced it.

The statement about the current tree is kept, because it is true and
because it is the useful thing for a reader to know. The false
implication is removed, and the reader is sent to the record.

## 4. One statement that was added

`docs/using-kryptondb.md` now says:

> "MongoDB-compatible" here means that the server speaks the wire
> protocol MongoDB drivers use and answers a tested subset of MongoDB's
> commands and behaviour; [what is not included](#what-is-not-included)
> lists the limits.

That is a **definition of the project's own term**, added next to the
non-affiliation statement. It does not remove, weaken or qualify any
factual compatibility reference elsewhere, and it does not claim that
any compatibility is legally cleared. It says what the phrase means in
this repository, which is what the surrounding documentation already
implied.

## 5. What was deliberately left alone

Every factual compatibility reference in the repository was left as it is.
In particular:

* The **performance comparison table** in `README.md` was not touched. It
  is a measurement record with its method, its date, its host and its
  caveats printed directly beneath it, and it compares KryptonDB against
  mongod on named operations rather than making a general claim.
* The **"What is not included"** list in `docs/using-kryptondb.md` was not
  touched. It is the most carefully written compatibility document in the
  repository: it names what is out of scope, links each claim to a
  measurement record, and says each record is re-checked against raw
  probe output by a named script.
* The **measured records** under `scripts/perf-campaign/results/` were not
  touched. They are dated, method-stated and re-checkable by the
  `check_*.py` scripts beside them.
* The **historical audit snapshots** were not touched, except for the
  stale pointer that Step 1 of the remediation corrected. Their banners
  already mark them as superseded.
* The name **KryptonDB** was not changed. The repository uses its own
  name, its own artwork, its own domain, and it makes no claim of
  sponsorship.

## 6. Open questions for whoever owns this

* **The release artefacts carry no licence texts.** The `NOTICE` file is
  in the repository, but the release archive contains only the binary.
  See [`dependency-and-data-inventory.md`](dependency-and-data-inventory.md)
  §1.5. This is the one finding in this review that is a distribution
  question rather than a wording one.
* **The trademark claims in the FerretDB case.** MongoDB's complaint
  alleges false advertising and trademark dilution alongside the patent
  claims. This review is about KryptonDB's own wording; it is not an
  assessment of that exposure. What it does record is that the
  repository uses a distinct name and states its non-affiliation, which
  is the ordinary starting point, not a defence.
* **Whether "MongoDB-compatible" is the right term to keep.** The
  repository defines it precisely now, which is what makes it
  defensible as a description. Whether the term itself is the right one
  for this product in its markets is a question for the owner and, if
  needed, for a adviser in the relevant jurisdiction.

## 7. Corrections after this review

The four provenance records were checked against the tree after this review
was written, and several things in them did not hold. They have been
corrected; the corrections are documentation changes only, and no code and
no test was touched.

| record | what was wrong | what it says now |
| --- | --- | --- |
| `docs/history-and-release-recommendation.md` | the release asset counts (24 and 14) did not match the release page | 22 and 12, and the files are named |
| `docs/history-and-release-recommendation.md` | "origin/main is three commits ahead of main" described one side of a divergence | both sides: `main` is sixteen ahead and three behind, measured at `eab679e` |
| `docs/history-and-release-recommendation.md` | the `NOTICE` pointers were treated as reachable from `main` | they sit on `archive/pre-reset-2026-12-11` and in the bundle; the `main`-side commits are named as well |
| `docs/patent-leads.md` | it said the tree had two `oplog` mentions | 29, in five files, none of them a replication log |
| `docs/patent-leads.md` | it listed US 10,866,868 among the patents "not asserted in the FerretDB case", contradicting its own Count 4 section | it is asserted; the two Atlas deployment patents are the ones that are not |
| `docs/patent-leads.md` | a shard search "returns only comments and an echoed IDL field name" | comments, refusal messages, and the echoed field name |
| `docs/dependency-and-data-inventory.md` | it said all four generated files carry a `GENERATED FILE` header | three do; `zone_abbreviations.rs` carries a `# Provenance` header, and the four checkers are named |

Three corrections were outside those four records:

* the `CHANGELOG.md` said the MongoDB-derived material under
  `target/probe-scratch/` "has been removed from disk". The copies of
  upstream material are gone, but the directory still holds this
  repository's own earlier implementations as the audit record. The
  changelog now says exactly that.
* the `NOTICE` named only the pre-reset commits, which a reader of
  `main` cannot resolve. It now names the commits on `main` as well and
  says where the pre-reset ones live.
* `docs/readiness.md` and `docs/roadmap.md` described the `v1.1.0` tree
  as the current one. Each now says which tree it describes, and the
  readiness notes say that the performance records have not been
  re-measured since the remediation.