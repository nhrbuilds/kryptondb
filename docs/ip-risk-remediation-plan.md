# KryptonDB IP Risk Review and Remediation Plan

**Prepared:** 2026-12-11  
**Purpose:** Engineering handoff for reducing avoidable intellectual-property and licensing risk. This is not a legal opinion or a guarantee that no one will file a claim.

## Goal

Keep KryptonDB's useful database behavior where possible while establishing accurate code provenance, license compliance, product branding, and a fact-based process for evaluating patent claims. Do not remove features merely because they resemble a broad approach used by another database.

## Verified starting points

These are repository observations, not conclusions about infringement:

- Recent commit subjects explicitly describe MongoDB-derived or ported implementations, followed by rewrites based on observed behavior. Relevant commits include `940d142` (“Rewrite the remaining MongoDB-derived ports from probed behaviour”), `09d8fa6` (“Restructure the four remaining ported bodies in our own form”), `cb6b5b5` (“Remove the remaining MongoDB source citations”), and `835b379` (“Remove the last upstream class names and add the S2 notice”). Inspect the actual diffs and parent revisions; commit titles alone do not determine legal status.
- The current [`NOTICE`](../NOTICE) says no MongoDB source code was included, read, copied, or translated to produce the repository. That statement conflicts with the provenance described in the commit history and must be reconciled before it is relied upon or repeated.
- The workspace license is AGPL-3.0-only. MongoDB source files in its official repository identify SSPL-1.0. Do not assume code from one license can simply be distributed under the other. See [MongoDB's SSPL text](https://github.com/mongodb/mongo/blob/master/LICENSE-Community.txt).
- In this checkout, local `main` was 13 commits ahead of the fetched `origin/main`. Re-check the live GitHub branch, tags, and releases before assuming the local remediation commits are public or that the remote has the same content.
- KryptonDB is described as a local test/development database supporting a subset of MongoDB behavior. The optional `--data-dir` WAL is experimental; database drops and branch expiry are not restart-safe ([CLI option](../crates/kryptondb-cli/src/cli.rs), [startup warning](../crates/kryptondb-cli/src/commands/run.rs)). No specific third-party “restart patent” owner or patent number has been identified. Treat that lead as unverified.
- The repository uses the KryptonDB name and its `NOTICE` includes a non-affiliation statement. The user-facing documentation describes selected MongoDB-driver compatibility and limitations.

## Operating rules for the agent

1. Start with a read-only audit and report findings before making source, license, release, or Git-history changes.
2. Preserve any pre-existing dirty or untracked workspace files. Do not stage, overwrite, or discard them as part of this work.
3. Do not force-push, rewrite public history, delete tags/releases, or remove features during the audit.
4. Do not describe the project as legally cleared, risk-free, or infringing. Separate established facts, allegations, and open questions.
5. Keep useful compatibility behavior unless a specific, supportable reason requires a change.

## Phase 1: Preserve and map distribution

- Record the current commit, all local and remote branches, tags, and the live GitHub state.
- Preserve a full archive of Git refs/history and a separate copy of the current working tree before any cleanup. Keep release binaries, source archives, package files, and publication dates alongside their source commit where possible.
- Identify every public release and repository revision that may contain the older implementations. Distinguish what was merely present in local history from what was actually pushed or shipped.
- If a formal demand or lawsuit arrives, stop deletion or history-rewriting work and preserve relevant records while obtaining jurisdiction-specific advice.

## Phase 2: Build a source-provenance inventory

Inspect the relevant commit diffs and parent versions, not just the current files. At minimum, review the areas named in the provenance commits, including the decimal arithmetic, aggregation accumulators, geo code, date parsing, hashed-index tables, text scoring, and any stop-word or Unicode data.

For every affected file, function, table, test fixture, and documentation passage, record:

| Field | What to capture |
|---|---|
| Component | File, function/table, and relevant release(s) |
| Origin | Original implementation, third-party source, public specification, observed output, or mixed source |
| Source and terms | Repository/version and license, if known |
| History | Commits where material entered, changed, or was removed |
| Current state | Whether source-derived expression remains in current code or artifacts |
| Disposition | Retain, replace, attribute/license, or unresolved—with evidence |

Treat code structure, comments, tests, sample data, generated tables, and behavior-derived data as separate provenance questions. A black-box probe can document behavior; it does not by itself establish the provenance of code that was first written from source.

## Phase 3: Resolve code and license issues

For each item that was copied, translated, ported, or substantially shaped by MongoDB source:

- Determine whether any source-derived expression remains in the current implementation or in a release artifact.
- If it remains, prepare options: replace it with a genuinely independent implementation; obtain permission or use a license path that actually covers it; or remove the affected material. Do not assume that changing names, formatting, or function boundaries resolves the issue.
- If proposing a clean-room reimplementation, give a separate implementer a behavior specification and allowed public references, and keep source-derived code out of their implementation process as far as practical. Preserve the old implementation privately for the audit record.
- Review the applicable license terms before mixing any retained material with AGPL-3.0-only code. Do not change the whole project license unless the project has the rights to do so.
- Preserve user-visible behavior where possible. Copyright concerns about particular code do not automatically require removing the corresponding database operation.

The U.S. Copyright Office explains that copyright protects software expression but not ideas, systems, or methods of operation; this is a general distinction, not a ruling on KryptonDB or on other countries' law. See [Copyright Office FAQ](https://copyright.gov/help/faq/faq-protect.html).

## Phase 4: Correct notices and audit dependencies

- Replace or revise any statement in [`NOTICE`](../NOTICE) that is contradicted by the completed inventory. Describe the history accurately; do not make an absolute “no source was read/copied/translated” claim unless the evidence supports it.
- Confirm attribution and license obligations for S2 Geometry, bundled stop-word candidate files, Unicode data, Rust dependencies, generated files, examples, and test fixtures.
- Keep the provenance method and source records with the project. Make clear which data was copied under a license and which behavior was measured from a running reference server.

## Phase 5: Keep branding factual

- Keep KryptonDB's distinct product name. Avoid MongoDB logos, visual identity, or wording that suggests sponsorship or official status.
- Describe tested compatibility precisely—for example, “supports selected MongoDB drivers and commands”—and retain a clear non-affiliation statement.
- Do not claim complete compatibility if the implementation is a documented subset. Do not remove every factual compatibility reference solely out of fear; assess how the mark is being used and the markets involved.

## Phase 6: Assess patents as a separate, claim-specific workstream

For every identifiable patent lead, record its number, owner, current status, jurisdictions, relevant claim text, and the exact KryptonDB code path alleged to satisfy each claim element. Record a possible match only when there is evidence for the mapping; broad similarity or the same product goal is not enough to conclude infringement.

The earlier warnings about an aggregation pattern, time-series storage, and a third-party restart/recovery patent were not supported here by claim charts. Do not remove those features based on those warnings alone. If a specific claim appears relevant, prepare options to review: design around that claim, seek a license, disable only the affected feature, or obtain a focused legal assessment. Patent rights are territorial, so identify the countries where KryptonDB will be made, used, or distributed.

## Phase 7: Decide what to do with public Git history

**Immediate recommendation: preserve the history and do not rewrite it now.** Do not alter history to hide source use or make the repository appear cleaner. First finish Phases 1–4 and retain a complete archive.

Then decide based on the inventory:

- **No source-derived expression or license problem found in public history/releases:** keep history intact, correct any inaccurate current notice transparently, and document the audit.
- **Confirmed affected code remains in the public branch or release artifacts:** stop including it in future releases until its disposition is clear. After preserving the record, consider a documented cleanup of the public branch or a new clean repository, and assess whether affected releases should be replaced or withdrawn. Get jurisdiction-specific advice if possible before rewriting public history, especially if any formal claim has been made.
- **A history rewrite is chosen:** document the reason as a code-provenance/licensing remediation, preserve the original archive, and coordinate with collaborators. Rewriting Git history does not undo prior downloads, clones, releases, or forks; GitHub notes that forks may require separate cleanup. See [GitHub's repository-history guidance](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/removing-sensitive-data-from-a-repository).

## Release gate and agent deliverables

Do not publish another release until the agent provides:

1. The provenance inventory, including affected files, commits, versions, and artifacts.
2. A resolution for the conflict between commit history and the current `NOTICE`.
3. A proposed code/license disposition for every confirmed source-derived component.
4. A dependency and bundled-data license/attribution inventory.
5. A factual branding and compatibility-language review.
6. A patent-lead table containing identifiable patents and evidence-based claim mappings—or a clear statement that no specific patent lead was substantiated.
7. A recommendation on history and release cleanup, made only after preservation and inventory.

The agent may prepare proposed code and documentation changes in a reviewable branch after the audit. It must not force-push, delete public history or releases, or remove high-value features without explicit owner approval.
