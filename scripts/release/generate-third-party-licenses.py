#!/usr/bin/env python3
"""Generate the third-party licence notice set that ships with a release.

Usage:
    python3 scripts/release/generate-third-party-licenses.py --output dist/THIRD-PARTY-LICENSES

The notice set is derived from the resolved dependency graph of the released
binary, so it cannot drift from Cargo.lock:

* the set of packages that end up in the binary comes from `cargo
  tree --target all`, so it covers every target the project releases for
  and not only the runner's host triple;
* the licence metadata comes from `cargo metadata`;
* every licence and notice file is copied verbatim from the upstream crate
  that publishes it -- nothing here is transcribed.

A few upstream crates publish no licence file of their own. For those the
matching licence text is taken from another crate in the same graph that
does publish it, and the manifest records both the covering licence and
where the text came from. If a package cannot be covered the script fails:
a release must not ship an incomplete notice set.

The output directory holds:

    README.md      what this is and how it was produced
    MANIFEST.md    the package list, the licence texts and their provenance
    BUNDLED.md     the third-party material that is not a Rust dependency
    licenses/      the licence texts the release relies on
    packages/      the upstream licence and notice files, per package

This is a record of attribution. It is not a legal opinion.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

# Upstream files that carry a licence, a copyright notice or an attribution.
NOTICE_FILE_PREFIXES = (
    "LICENSE",
    "LICENCE",
    "COPYING",
    "NOTICE",
    "AUTHORS",
    "PATENTS",
    "COPYRIGHT",
)

# How the licence text of one SPDX id is recognised in an upstream file.
# "filenames" is a preference, used to break ties; "require" and "reject"
# are the authority, checked against the file's text.
LICENCE_TEXT_SOURCES = {
    "0BSD": {
        "filenames": ("license-0bsd",),
        "require": (
            "Permission to use, copy, modify, and/or distribute this software"
            " for any purpose with or without fee is hereby granted",
        ),
        # The ISC text carries an extra "provided that the above copyright
        # notice" clause; the 0BSD text does not.
        "reject": ("this permission notice appear in all copies",),
    },
    "Apache-2.0": {
        "filenames": ("license-apache", "license.apache", "license.apache-2.0"),
        "require": ("Apache License", "Version 2.0, January 2004"),
        "reject": ("LLVM Exceptions",),
    },
    "Apache-2.0 WITH LLVM-exception": {
        "filenames": ("license-apache-2.0_with_llvm-exception",),
        "require": ("Apache License", "LLVM Exceptions"),
    },
    "BSD-2-Clause": {
        "filenames": ("license-bsd",),
        "require": ("Redistribution and use in source and binary forms",),
        "reject": ("Neither the name of",),
    },
    "BSD-3-Clause": {
        "filenames": ("license.bsd-3-clause", "license-bsd", "copying"),
        "require": (
            "Redistribution and use in source and binary forms",
            "Neither the name of",
        ),
    },
    "BSL-1.0": {
        "filenames": ("license-boost",),
        "require": ("Boost Software License",),
    },
    "CC0-1.0": {
        "filenames": (),
        "require": ("CC0 1.0 Universal",),
    },
    "CDLA-Permissive-2.0": {
        "filenames": (),
        "require": ("Community Data License Agreement",),
    },
    "ISC": {
        "filenames": ("license-isc",),
        "require": (
            "Permission to use, copy, modify, and/or distribute this software"
            " for any purpose with or without fee is hereby granted",
            "this permission notice appear in all copies",
        ),
    },
    "LGPL-2.1-or-later": {
        "filenames": (),
        "require": ("GNU LESSER GENERAL PUBLIC LICENSE",),
    },
    "MIT": {
        "filenames": ("license-mit",),
        "require": ("Permission is hereby granted, free of charge",),
        # The Boost text opens with the same sentence.
        "reject": ("Apache License", "Boost Software License"),
    },
    "MPL-2.0": {
        "filenames": ("licence.md", "license-mpl"),
        "require": ("Mozilla Public License Version 2.0",),
    },
    "Unicode-3.0": {
        "filenames": ("license-unicode",),
        "require": ("UNICODE LICENSE V3",),
    },
    "Unlicense": {
        "filenames": ("copying",),
        "require": (
            "This is free and unencumbered software released into the public"
            " domain",
        ),
    },
    "Zlib": {
        "filenames": ("license-zlib",),
        "require": (
            "without any express or implied warranty",
            "Permission is granted to anyone to use this software",
        ),
    },
}

# The third-party material in this repository that is not a Rust dependency.
# Recorded in docs/dependency-and-data-inventory.md, sections 2 and 3.
BUNDLED_MATERIAL = (
    (
        "The S2 Geometry Library",
        "Apache-2.0",
        "https://github.com/google/s2geometry",
        "The 2dsphere distance calculations and the spherical polygon and"
        " containment predicates in crates/kryptondb-core/src/geo.rs implement"
        " algorithms published by the S2 Geometry Library.",
    ),
    (
        "The bundled stop-word candidate lists",
        "Apache-2.0",
        "https://github.com/6/stopwords-json",
        "scripts/provenance/candidates/*.json, copied unchanged from the"
        " upstream repository. They are inputs to the stop-word probe: they"
        " decide which words are asked about, never which words ship.",
    ),
    (
        "The Unicode Character Database property list",
        "Unicode-3.0",
        "https://www.unicode.org/Public/16.0.0/ucd/PropList.txt",
        "scripts/provenance/candidates/PropList-16.0.0.txt, used to know which"
        " code points carry the Diacritic property. It is an input to the"
        " diacritic probe, not a file the binary embeds.",
    ),
)


class Failure(Exception):
    """A condition that must stop the release rather than ship a gap."""


def run(args, cwd):
    proc = subprocess.run(
        args,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise Failure(
            "{} failed with exit code {}\n{}".format(
                " ".join(args), proc.returncode, proc.stderr.strip()
            )
        )
    return proc.stdout


def _split_top(text, keyword):
    """Split on a top-level keyword, ignoring parenthesised groups."""
    parts = []
    current = []
    depth = 0
    for token in text.split():
        if token == "(":
            depth += 1
        elif token == ")":
            depth -= 1
        if depth == 0 and token == keyword:
            parts.append(" ".join(current))
            current = []
            continue
        current.append(token)
    parts.append(" ".join(current))
    return [part.strip() for part in parts if part.strip()]


def _ids_of(group):
    """The ids named by one group, expanding a parenthesised OR group."""
    ids = []
    for part in _split_top(group, "OR"):
        if part.startswith("(") and part.endswith(")"):
            ids.extend(_ids_of(part[1:-1]))
        elif " WITH " in part:
            # An exception is part of the licence id, not a separate id.
            ids.append(part)
        else:
            ids.append(part.rstrip("+"))
    return ids


def licence_ids(expression):
    """The distinct SPDX ids named by a licence expression."""
    if not expression:
        return []
    text = expression.replace("/", " OR ")
    # The parentheses are usually glued to the words around them; separate
    # them so the split below can see the grouping.
    text = re.sub(r"([()])", r" \1 ", text)
    ids = set()
    for alternative in _split_top(text, "OR"):
        for conjunct in _split_top(alternative, "AND"):
            ids.update(_ids_of(conjunct))
    return sorted(ids)


def linked_packages(repo, package):
    """The (name, version) pairs that end up in the released binary."""
    output = run(
        [
            "cargo",
            "tree",
            "--package",
            package,
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--no-dedupe",
            "--format",
            "{p}",
            "--locked",
            # The notice set is the union over every target the project
            # releases for, not just the runner's host triple.
            "--target",
            "all",
        ],
        repo,
    )
    found = set()
    for line in output.splitlines():
        match = re.match(r"^(?P<name>.+?) v(?P<version>\S+)", line.strip())
        if match:
            found.add((match.group("name"), match.group("version")))
    if not found:
        raise Failure("cargo tree returned no packages for " + package)
    return sorted(found)


def package_metadata(repo):
    raw = run(["cargo", "metadata", "--format-version", "1", "--locked"], repo)
    try:
        data = json.loads(raw)
    except ValueError as exc:
        raise Failure(
            "cargo metadata did not return JSON: {}".format(exc)
        ) from exc
    meta = {}
    for package in data["packages"]:
        meta[(package["name"], package["version"])] = package
    return meta


def notice_files(package_dir):
    """The licence, notice and attribution files an upstream crate publishes."""
    found = []
    for entry in sorted(os.listdir(package_dir)):
        if not entry.upper().startswith(NOTICE_FILE_PREFIXES):
            continue
        if not os.path.isfile(os.path.join(package_dir, entry)):
            continue
        found.append(entry)
    return found


def read_text(path):
    with open(path, "r", encoding="utf-8", errors="replace") as handle:
        return handle.read()


def normalise(text):
    """Collapse whitespace, so a hard-wrapped licence text still matches."""
    return " ".join(text.split())


def matches(text, rules):
    flat = normalise(text)
    for phrase in rules.get("require", ()):
        if normalise(phrase) not in flat:
            return False
    for phrase in rules.get("reject", ()):
        if normalise(phrase) in flat:
            return False
    return True


def find_licence_text(candidates, licence_id):
    """The upstream file that carries the licence text of one SPDX id.

    Returns None when no file in the graph carries it.
    """
    rules = LICENCE_TEXT_SOURCES.get(licence_id)
    if rules is None:
        raise Failure(
            "no rule for recognising the licence text of " + licence_id
        )
    preferred = [
        candidate
        for candidate in candidates
        if any(hint in candidate[1].lower() for hint in rules["filenames"])
        and matches(candidate[3], rules)
    ]
    if preferred:
        return preferred[0]
    fallback = [
        candidate for candidate in candidates if matches(candidate[3], rules)
    ]
    if fallback:
        return fallback[0]
    return None


def licence_filename(licence_id):
    """The file name a licence text is stored under."""
    return licence_id.replace(" ", "_")


def copy_file(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, target)


def write_readme(out_dir, package, package_count, licence_count, lock_digest):
    (out_dir / "README.md").write_text(
        """# Third-party notices

These files record the third-party work the KryptonDB release binaries are
built on. They are generated, not written by hand.

* `MANIFEST.md` -- every package in the released binary, the licence it
  declares, and the licence and notice files it publishes.
* `BUNDLED.md` -- the third-party material in this repository that is not a
  Rust dependency.
* `licenses/` -- the licence texts the release relies on.
* `packages/` -- the licence, notice and attribution files copied verbatim
  from the upstream crate that publishes them.

They were produced by `scripts/release/generate-third-party-licenses.py`
from the dependency graph of `{package}` as resolved by `Cargo.lock`
(SHA-256 `{lock_digest}`), covering {count} packages and {licences}
licence texts, for every target the project releases for. Re-run the
script after changing a dependency; it reads the lock file, so the set
cannot drift from what was actually built.

KryptonDB itself is licensed AGPL-3.0-only. Its `LICENSE` and `NOTICE`
sit beside this directory in the release archive.

This is a record of attribution. It is not a legal opinion, and it does not
say that any use of the material described here is authorised.
""".format(
            package=package,
            lock_digest=lock_digest,
            count=package_count,
            licences=licence_count,
        ),
        encoding="utf-8",
    )


def write_bundled(out_dir):
    lines = [
        "# Third-party material in this repository that is not a Rust dependency",
        "",
        "The packages listed in `MANIFEST.md` are Rust dependencies. These are",
        "the other things this repository carries from outside it. The full",
        "inventory is in `docs/dependency-and-data-inventory.md` in the source",
        "repository; the `NOTICE` file at the root of the release archive",
        "carries the attributions as well.",
        "",
    ]
    for name, licence_id, upstream, what in BUNDLED_MATERIAL:
        lines.append("## {}".format(name))
        lines.append("")
        lines.append("* **Licence:** {}".format(licence_id))
        lines.append("* **Upstream:** {}".format(upstream))
        lines.append("* **What it is:** {}".format(what))
        lines.append(
            "* **Licence text:** `licenses/{}.txt`".format(
                licence_filename(licence_id)
            )
        )
        lines.append("")
    (out_dir / "BUNDLED.md").write_text(
        "\n".join(lines) + "\n", encoding="utf-8"
    )


def write_manifest(
    out_dir,
    package,
    entries,
    resolved,
    unsourced,
    lock_digest,
    first_party,
):
    header = """# Third-party licence and notice manifest

Generated by `scripts/release/generate-third-party-licenses.py` from
the dependency graph of `{package}` as resolved by `Cargo.lock`
(SHA-256 `{lock_digest}`).
""".format(package=package, lock_digest=lock_digest)
    lines = header.splitlines() + [
        "",
        "## Licence texts",
        "",
        "| licence | text | copied from |",
        "| --- | --- | --- |",
    ]
    for licence_id in sorted(resolved):
        source = resolved[licence_id]
        lines.append(
            "| `{0}` | `licenses/{3}.txt` | `packages/{1}/{2}` |".format(
                licence_id, source[0], source[1], licence_filename(licence_id)
            )
        )
    lines += [
        "",
        "## Packages",
        "",
        "| package | version | licence | files shipped |",
        "| --- | --- | --- | --- |",
    ]
    without_file = []
    for name, version, licence, files, covering in entries:
        if files:
            shipped = ", ".join(
                "`packages/{}-{}/{}`".format(name, version, item)
                for item in files
            )
        else:
            shipped = (
                "none published by the upstream crate; covered by"
                " `licenses/{}.txt`".format(licence_filename(covering))
            )
            without_file.append((name, version, licence, covering))
        lines.append(
            "| `{0}` | `{1}` | `{2}` | {3} |".format(
                name, version, licence.replace("|", "\\|"), shipped
            )
        )
    if without_file:
        lines += [
            "",
            "## Packages that publish no licence file of their own",
            "",
            "Each of these is covered by the licence text named above. Where the",
            "crate offers a choice of licences, the text shipped is one of the",
            "choices the crate itself makes.",
            "",
        ]
        for name, version, licence, covering in without_file:
            lines.append(
                "* `{} {}` -- declares `{}`, covered by `{}`".format(
                    name, version, licence, covering
                )
            )
    if unsourced:
        lines += [
            "",
            "## Licence ids with no text in the graph",
            "",
            "These ids appear in a package's declared licence expression, but",
            "no package in the graph publishes their text, so no text file is",
            "shipped for them:",
            "",
        ]
        for licence_id in unsourced:
            lines.append("* `{}`".format(licence_id))
    if first_party:
        lines += [
            "",
            "## This repository's own crates",
            "",
            "These are first-party and are covered by the `LICENSE` and",
            "`NOTICE` beside this directory:",
            "",
        ]
        for name, version in first_party:
            lines.append("* `{} {}`".format(name, version))
    (out_dir / "MANIFEST.md").write_text(
        "\n".join(lines) + "\n", encoding="utf-8"
    )


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Generate the third-party licence notice set for a release."
    )
    parser.add_argument(
        "--package",
        default="kryptondb-cli",
        help="the package whose binary is released (default: kryptondb-cli)",
    )
    parser.add_argument(
        "--output", required=True, help="the directory to write the notice set into"
    )
    parser.add_argument(
        "--repo",
        default=".",
        help="the repository root (default: the current directory)",
    )
    args = parser.parse_args(argv)

    repo = Path(args.repo).resolve()
    out_dir = Path(args.output).resolve()
    lock_path = repo / "Cargo.lock"
    if not lock_path.is_file():
        raise Failure("no Cargo.lock in " + str(repo))
    lock_digest = hashlib.sha256(lock_path.read_bytes()).hexdigest()

    meta = package_metadata(repo)
    packages = linked_packages(repo, args.package)

    # Start from a clean set so a stale file can never survive into a release.
    for name in ("packages", "licenses"):
        target = out_dir / name
        if target.is_dir():
            shutil.rmtree(target)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "licenses").mkdir(parents=True, exist_ok=True)
    (out_dir / "packages").mkdir(parents=True, exist_ok=True)

    entries = []
    candidates = []
    first_party = []
    for name, version in packages:
        package = meta.get((name, version))
        if package is None:
            raise Failure(
                "{} {} is in the graph but not in cargo metadata".format(
                    name, version
                )
            )
        if package["source"] is None:
            first_party.append((name, version))
            continue
        package_dir = Path(package["manifest_path"]).parent
        files = notice_files(package_dir)
        for filename in files:
            source = package_dir / filename
            target = out_dir / "packages" / "{}-{}".format(name, version) / filename
            copy_file(source, target)
            candidates.append(
                (
                    "{}-{}".format(name, version),
                    filename,
                    str(source),
                    read_text(source),
                )
            )
        entries.append(
            [name, version, package["license"] or "UNKNOWN", files, None]
        )

    # Every licence id the graph names, and the file that carries its text.
    all_ids = set()
    for _, _, licence, _, _ in entries:
        all_ids.update(licence_ids(licence))
    resolved = {}
    unsourced = set()
    for licence_id in sorted(all_ids):
        found = find_licence_text(candidates, licence_id)
        if found is None:
            unsourced.add(licence_id)
        else:
            resolved[licence_id] = found

    # A package that publishes no licence file of its own must still be
    # covered by a licence text this release ships.
    for entry in entries:
        name, version, licence, files, _ = entry
        if files:
            continue
        choices = [
            licence_id
            for licence_id in licence_ids(licence)
            if licence_id in resolved
        ]
        if not choices:
            raise Failure(
                "{} {} publishes no licence file and no licence text for {} is"
                " available in the graph".format(name, version, licence)
            )
        entry[4] = choices[0]

    # The bundled material names licences too; they must be shippable.
    for _, licence_id, _, _ in BUNDLED_MATERIAL:
        if licence_id not in resolved:
            raise Failure(
                "no licence text for the bundled material under " + licence_id
            )

    for licence_id, source in resolved.items():
        target = out_dir / "licenses" / (licence_filename(licence_id) + ".txt")
        copy_file(source[2], target)

    write_manifest(
        out_dir,
        args.package,
        entries,
        resolved,
        sorted(unsourced),
        lock_digest,
        sorted(first_party),
    )
    write_bundled(out_dir)
    write_readme(
        out_dir, args.package, len(entries), len(resolved), lock_digest
    )

    print(
        "third-party notices: {} packages, {} licence texts -> {}".format(
            len(entries), len(resolved), out_dir
        )
    )
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Failure as exc:
        print("error: {}".format(exc), file=sys.stderr)
        sys.exit(1)
