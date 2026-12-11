# History and release recommendation

**Prepared:** 2026-12-11  
**Status: a recommendation only. Nothing in this document has been carried
out.** No tag was moved, no release was cut, no branch was deleted, no
history was rewritten, and nothing was pushed.

## The published state, as it actually is

Everything below was read from the repository and from the public release
page.

| ref | points at | published | assets |
| --- | --- | --- | --- |
| `v1.0.0` | annotated tag → commit `70c760d` ("fix: isolate cross builds and update docs") | 2026-12-01 11:22 | 24 |
| `v1.1.0` | lightweight tag → commit `f38209f` ("fix(tests): the exec directory assertion is portable") | 2026-12-09 13:53 | 14 |
| `origin/main` | commit `ecd0ff4` ("docs(readme): put the KryptonDB vs MongoDB speed table in the README") | — | — |

`origin/main` is **three commits ahead of** `main`: `dac392d`, `e04b855`
and `ecd0ff4`. Those three are documentation commits.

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
| `5db1c6b` | the hashed-index type table's provenance | no | no | no | |
| `cb6b5b5`, `835b379` | the upstream class names and source citations in comments | no | no | no |
| `27aa792` | the S2 notice and the attributions | no | no | no |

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
MongoDB-derived implementations with independently written ones, not by
erasing them. The current tree genuinely does not contain that material,
and the current tree is what the `NOTICE` describes. Rewriting history
would change what the history says without changing what the tree
contains, and it would cost the thing that makes the record useful: that
the repository shows what was derived from where, when, and how it was
replaced. The `NOTICE` file points at the commits by hash. If those
commits were rewritten, the pointers would dangle.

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

**Before publishing, settle the divergence.** `origin/main` is three
commits ahead of `main`. Whatever is published should be built from a tree
that contains both sides. Which way to reconcile is the owner's call;
this document does not assume it.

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