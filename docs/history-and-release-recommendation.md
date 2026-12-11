# History and release recommendation

**Prepared:** 2026-12-11  
**Status: a recommendation only. Nothing in this document has been carried
out.** No tag was moved, no release was cut, no branch was deleted, no
published history was rewritten, and nothing was pushed.

## The published state, as it actually is

Everything below was read from the repository and from the public release
page.

| ref | points at | published | assets |
| --- | --- | --- | --- |
| `v1.0.0` | annotated tag → commit `70c760d` ("fix: isolate cross builds and update docs") | 2026-12-01 11:22 | 22 |
| `v1.1.0` | lightweight tag → commit `f38209f` ("fix(tests): the exec directory assertion is portable") | 2026-12-09 13:53 | 12 |
| `origin/main` | commit `ecd0ff4` ("docs(readme): put the KryptonDB vs MongoDB speed table in the README") | — | — |

The asset counts are the release page's own, read from the GitHub releases
API: `v1.0.0` carries twelve `kryptondb-1.0.0-*` files and ten
`mgx-1.0.0-*` files -- the archives and their `.sha256` sidecars -- and
`v1.1.0` carries twelve `kryptondb-1.1.0-*` files. Neither release has any
release-note text: both release bodies are empty.

`origin/main` and `main` have **diverged**. Measured at `eab679e` -- the
branch tip this document was checked against -- `main` is **16 commits
ahead** of `origin/main` and **3 commits behind** it. The three commits
`origin/main` holds and `main` does not are `dac392d`, `e04b855` and
`ecd0ff4`; all three are documentation commits. The sixteen the other way
are the provenance-remediation commits the [`NOTICE`](../NOTICE) file
records.

**The public history is unchanged.** No published ref was moved, no tag was
rewritten, no branch was deleted and nothing has been pushed: `origin/main`
is still `ecd0ff4`, and `v1.0.0` and `v1.1.0` still point where they
did. What was rebuilt is the **local** `main` branch: the remediation work
was re-committed on top of `v1.1.0` under new hashes, so the pre-reset
commits are no longer ancestors of `main`. The commits themselves, and the
published refs that still contain them, are exactly as they were.

### Which of the remediation commits are in the published refs

Checked with `git merge-base --is-ancestor`, dereferencing the annotated
tag:

| commit | what it replaced | in `v1.0.0`? | in `v1.1.0`? | in `origin/main`? |
| --- | --- | --- | --- | --- |
| `165e3f0` | added the date parser and the zone table, both derived from MongoDB source | no | **yes** | **yes** |
| `414be67` | the `$text` stop-word lists | no | no | no |
| `b184801` | the diacritic map | no | no | no |
| `6542f30` | the date parser | no | no | no |
| `6b1432d` | the geospatial parsing and predicates | no | no | no |
| `940d142` | the decimal128 views, `$sum`, `$percentile`/`$median`, the hashed-index key and type table, the text scoring, the explain filter's child order | no | no | no |
| `a7ce7ab` | the zone-abbreviation table | no | no | no |
| `09d8fa6` | the expression folds and the aggregation accumulators | no | no | no |
| `125283a` | the date parser's relative-unit table | no | no | no |
| `5db1c6b` | the hashed-index type table's provenance | no | no | no |
| `cb6b5b5`, `835b379` | the upstream class names and source citations in comments | no | no | no |
| `27aa792` | the S2 notice and the attributions | no | no | no |

**Where those commits live.** The hashes in that table are the *pre-reset*
commits. They sit on the local branch `archive/pre-reset-2026-12-11` and in
the archive bundle, and **none of them is an ancestor of `main`**. The
sixteen commits on `main` carry the same work under different hashes,
because the remediation was re-committed on top of `v1.1.0`:

| component | pre-reset commit | the commit on `main` |
| --- | --- | --- |
| the `$text` stop-word lists | `414be67` | `15ed7b8` |
| the diacritic map | `b184801` | `582ff9f` |
| the date parser | `6542f30` | `10ce497` |
| the date parser's relative-unit table | `125283a` | `10ce497` |
| the zone-abbreviation table | `a7ce7ab` | `64b1622` |
| the geospatial parsing, predicates and distances | `6b1432d` | `62ba338` |
| the expression folds | `09d8fa6` | `fe6809c` |
| the `$sum`, `$avg`, `$percentile` and `$median` accumulators, and the decimal128 views | `940d142`, `09d8fa6` | `f2c07fe` |
| the hashed-index key and its type table | `940d142`, `5db1c6b` | `d2253cb` |
| the `$text` scoring | `940d142` | `061123a` |
| the explain filter's child order | `940d142` | `9e527b5` |
| the upstream class names and source citations in comments | `cb6b5b5`, `835b379` | `6e7e22d` |
| the S2 notice and the attributions | `27aa792` | `ef9bba3` |
| the third-party probe inputs and their licences | — | `a8694b9` |
| the index of the probes and the checkers | — | `331be64` |
| the four provenance records themselves | — | `1950e99` |

**So:** every published ref still carries the older, MongoDB-derived forms
of the components that existed when it was cut. `v1.0.0` is the exception
for the date parser and the zone table only -- it predates `165e3f0`, so
it does not contain them at all.

## The options

### A. The published releases (`v1.0.0`, `v1.1.0`) and their artefacts

| option | what it does |
| --- | --- |
| **A1. Leave them published, and say so plainly** | The releases stay. The `NOTICE` file and the release notes record that they contain the older forms. |
| **A2. Delete or withdraw the releases** | Removes the artefacts from the release page. Does **not** un-publish what was downloaded, and the tags and commits remain unless they are also removed. |
| **A3. Replace the artefacts in place** | Re-uploads different binaries under the same tag. Breaks the checksum contract: the `.sha256` files are already published, and a consumer that has the old archive cannot tell which build it has. |
| **A4. Publish a new release** | A new tag with new artefacts; the old ones stay. See `B. |

### B. Whether to publish a new release

| option | what it does |
| --- | --- |
| **B1. Publish a new release** | The remediation work becomes downloadable, and the tree it is built from is the one the `NOTICE` describes. |
| **B2. Publish nothing yet** | The remediation lives in the repository only. Anyone who installs today still gets the older forms. |

### C. Public history

| option | what it does |
| --- | --- |
| **C1. Leave it alone** | History stays as it is. |
| **C2. Rewrite history** | Force-push a rewritten `main` that removes the MongoDB-derived forms from every commit. |
| **C3. Remove the refs** | Delete the tags, or the branch, without rewriting what the commits say. |

## The recommendation

### C1 -- leave the public history alone. **This is the default, and the
recommendation.**

The provenance work in this repository was done by **replacing** the
MongoDB-derived implementations, not by erasing them. Each replacement was
written from the **observed behaviour** of a running MongoDB server rather
than by copying MongoDB's source, and the commits that did the work each
say what they measured and against which server. The same author wrote
both sides of the change, though: the earlier forms had been derived from
MongoDB's source, and the replacements were not written by someone who had
never seen it. That is a rewrite of earlier work by the same author, not a
clean-room reimplementation, and it is not offered as one. The current tree
genuinely does not contain the MongoDB-derived material, and the current
tree is what the `NOTICE` describes. Rewriting history
would change what the history says without changing what the tree
contains, and it would cost the thing that makes the record useful: that
the repository shows what was derived from where, when, and how it was
replaced. The `NOTICE` file points at the commits by hash. If those
commits were rewritten, the pointers would dangle. They are worth keeping
resolvable: they are the only record of what the older implementations
were. Note that they are not reachable from `main` today -- the pre-reset
hashes live on `archive/pre-reset-2026-12-11` and in the archive bundle --
and the `NOTICE` file names the `main`-side commits as well, so either
set of pointers can be followed.

Rewriting also does not achieve what people usually hope it will. It
does not un-publish a release, un-download an archive, or un-clone a
fork. What it does do is make the repository's own record incomplete, and
it does so in a way that a reader can discover. That is a worse position
than a complete record that says plainly what happened.

**C3 is also not recommended.** Deleting a tag or a branch removes a
pointer, not the commits: they stay reachable through the release assets,
through the source archives GitHub generates for each tag, and through
anyone's clone. It makes the history *less* navigable and removes the
ability to say what `v1.0.0` was.

### A1 + B1 -- leave the old releases published and plainly described, and
publish a new one.

**On the old releases.** Do not delete them and do not replace the
artefacts in place. A published release with an accurate description is a
better record than a withdrawn one with no explanation. But the
description has to be accurate, and it is not currently: the `v1.1.0`
release notes do not say that the binaries contain the MongoDB-derived
implementations, and the `NOTICE` they shipped does not record the
history. That is the gap to close, and it is a documentation gap, not a
deletion gap.

**On a new release.** Yes, publish one, for the ordinary reason: the
remediated tree should be obtainable, and a release is how this project
distributes itself. Two things it should do that the current release does
not:

1. **Carry the licences.** The release archive currently contains only
   the binary. `LICENSE`, `NOTICE` and the third-party notices should be
   in the archive. The finding and the two ways to close it are in
   [`dependency-and-data-inventory.md`](dependency-and-data-inventory.md)
   `1.5.
2. **Say what it is.** The release notes should carry the same provenance
   summary the `NOTICE` does, so that someone who downloads only the
   binary still learns where the material came from.

**Before publishing, settle the divergence.** `main` and `origin/main` have
diverged: `main` is sixteen commits ahead and three behind, measured at
`eab679e`. Whatever is published should be built from a tree that contains
both sides. Which way to reconcile is the owner's call; this document does
not assume it.

### One thing to do first, whatever else is decided

**The archive bundle is in the wrong place.**

The full pre-reset history is preserved in
`target/archive/pre-reset-2026-12-11.bundle`. `git bundle verify` reports
that it records a complete history, and it holds every ref: the
pre-reset `main`, the archive branch, `origin/main`, and both tags.

It is **inside `target/`**, which `.gitignore` excludes, which means it is
untracked and will be removed by `cargo clean`, by a build-tool cache
sweep, or by anyone tidying the directory. The archive of the original
history is the one artefact in this whole remediation that cannot be
recreated from what is left, and it is currently the easiest thing to
destroy by accident.

Move it somewhere durable and keep a second copy off this machine, before
anything else is done. That is a file move, not a history change: it does
not touch any ref, any tag or any release.

## What this recommendation does not say

* It does not say the older implementations in `v1.0.0`, `v1.1.0` and
  `origin/main` are lawful to distribute. That is a question for a
  qualified adviser, in the jurisdictions where the question arises.
* It does not say they are unlawful. It says what they are, where they
  are, and what the options are.
* It does not say the current tree is free of risk. The
  [patent-lead table](patent-leads.md) records what was found, and
  records what was *not* searched for.
* It does not cover the trademark and false-advertising claims in the
  FerretDB case, which are a separate matter from the patent claims.

## What would change this recommendation

| if this turns out to be true | then |
| --- | --- |
| a formal claim, demand or letter reaches the project | stop all cleanup and history work, preserve everything, and get jurisdiction-specific advice before anything else happens. |
| an adviser concludes that the older forms in a published release create a specific exposure | the release question moves from A1 to a decision between withdrawal and a negotiated resolution, and the history question should be revisited with that advice in hand. |
| the owner decides the project should have no public history at all | C2 becomes an option, but it should still be done **after** the archive is durable and **with** the reason written down in the repository. |
| the divergence with `origin/main` turns out to hide a change that matters | reconcile it before publishing anything; the recommendation above assumes the two sides differ only in documentation. |