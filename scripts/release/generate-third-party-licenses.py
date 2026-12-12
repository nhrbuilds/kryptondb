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

A few upstream crates publish no licence text of their own. For those the
matching licence text is taken from another crate in the same graph that
does publish it, and the manifest records both the covering licence and
where the text came from.

A package is covered by a licence text, and a licence text is a file that
carries the COMPLETE text of that licence. What "complete" means is
decided per licence, by the clause sets below: every clause of the
licence must be present in the file, so a file that quotes one sentence
of a licence, or that repeats the grant of one licence inside the text of
another, is not the licence's text. A NOTICE, an AUTHORS or a COPYRIGHT
file is shipped as the attribution it is; it counts as a licence text
only when it carries a complete one, judged by that same rule. Where a
crate declares a choice of licences, one alternative that has a text is
enough, and the manifest records which one was chosen; where the
expression joins licences with AND, every conjunct must have a text. A
package that cannot be covered, and a licence id with no text anywhere in
the graph that no alternative covers, fail the script: a release must not
ship an incomplete notice set.

The output directory holds:

    README.md      what this is and how it was produced
    MANIFEST.md    the package list, the licence texts and where each came from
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
import unicodedata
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

# The files that carry an attribution rather than a licence. A file with
# one of these names is shipped as the attribution it is; it counts as a
# licence text only when it carries a complete one.
ATTRIBUTION_FILE_PREFIXES = (
    "NOTICE",
    "AUTHORS",
    "COPYRIGHT",
)

# How the licence text of one SPDX id is recognised in an upstream file.
#
# A file is the text of a licence only when it carries that licence's
# COMPLETE text. What "complete" means is decided per licence, here, by
# a set of clauses: every clause of the licence must be present in the
# file. A clause is a tuple of accepted wordings, and the clause is
# present when any one of its wordings is.
#
# The clauses are the parts of a licence that an abbreviation cannot keep:
# the grant, the conditions, the disclaimer of warranty and the
# limitation of liability. A file that quotes one sentence of a licence,
# or that reuses the grant of one licence inside the text of another, does
# not carry the complete text and is not counted.
#
# "filenames" is a preference, used to break ties. "exclude" names the
# phrases that mark a DIFFERENT licence whose terms differ from this
# one: the ISC text is not the 0BSD text, the BSD-3-Clause text is not
# the BSD-2-Clause text, and the Apache text with the LLVM exception is
# not the plain Apache text.
LICENCE_TEXT_SOURCES = {
    # The 0BSD text: the ISC grant, the warranty disclaimer and the
    # limitation of liability, without the clause that keeps the notice.
    "0BSD": {
        "filenames": ("license-0bsd",),
        "clauses": (
            (
                "Permission to use, copy, modify, and/or distribute this"
                " software for any purpose with or without fee is hereby"
                " granted",
            ),
            (
                'The software is provided "as is" and the author disclaims'
                " all warranties",
                'The software is provided "as is" and the authors disclaim'
                " all warranties",
            ),
            (
                "In no event shall the author be liable",
                "In no event shall the authors be liable",
            ),
        ),
        # The ISC text carries an extra "provided that the above copyright
        # notice" clause; the 0BSD text does not, and a file with that
        # clause is the ISC text, not the 0BSD text.
        "exclude": (
            "provided that the above copyright notice and this permission"
            " notice appear in all copies",
        ),
    },
    # The Apache 2.0 text: the nine numbered sections and the closing
    # line. A file that names the licence and quotes a paragraph of it
    # does not carry the text.
    "Apache-2.0": {
        "filenames": ("license-apache", "license.apache", "license.apache-2.0"),
        "clauses": (
            ("Apache License",),
            ("Version 2.0, January 2004",),
            ("1. Definitions.",),
            ("2. Grant of Copyright License.",),
            ("3. Grant of Patent License.",),
            ("4. Redistribution.",),
            ("5. Submission of Contributions.",),
            ("6. Trademarks.",),
            ("7. Disclaimer of Warranty.",),
            ("8. Limitation of Liability.",),
            ("9. Accepting Warranty or Additional Liability.",),
            ("END OF TERMS AND CONDITIONS",),
        ),
        # The file with the LLVM exception carries the Apache text and
        # more; its terms differ, so it is not the plain Apache text.
        "exclude": ("LLVM Exceptions",),
    },
    # The Apache 2.0 text with the LLVM exception appended to it.
    "Apache-2.0 WITH LLVM-exception": {
        "filenames": ("license-apache-2.0_with_llvm-exception",),
        "clauses": (
            ("Apache License",),
            ("Version 2.0, January 2004",),
            ("1. Definitions.",),
            ("9. Accepting Warranty or Additional Liability.",),
            ("END OF TERMS AND CONDITIONS",),
            ("LLVM Exceptions to the Apache 2.0 License",),
        ),
    },
    # The BSD 2-clause text: the redistribution grant, the two notice
    # conditions and the disclaimer.
    "BSD-2-Clause": {
        "filenames": ("license-bsd",),
        "clauses": (
            ("Redistribution and use in source and binary forms",),
            (
                "Redistributions of source code must retain the above"
                " copyright notice",
            ),
            (
                "Redistributions in binary form must reproduce the above"
                " copyright notice",
            ),
            (
                'This software is provided by the copyright holders and'
                ' contributors "as is"',
                'This software is provided by the copyright owners and'
                ' contributors "as is"',
            ),
        ),
        # The third clause. A file that carries it is the BSD-3-Clause
        # text, whose terms differ.
        "exclude": ("Neither the name",),
    },
    # The BSD 3-clause text: the BSD 2-clause text and the endorsement
    # clause.
    "BSD-3-Clause": {
        "filenames": ("license.bsd-3-clause", "license-bsd", "copying"),
        "clauses": (
            ("Redistribution and use in source and binary forms",),
            (
                "Redistributions of source code must retain the above"
                " copyright notice",
            ),
            (
                "Redistributions in binary form must reproduce the above"
                " copyright notice",
            ),
            # The endorsement clause. Some texts name the holder without
            # a preposition, so the clause is matched without one.
            ("Neither the name",),
            (
                'This software is provided by the copyright holders and'
                ' contributors "as is"',
                'This software is provided by the copyright owners and'
                ' contributors "as is"',
            ),
        ),
    },
    # The Boost 1.0 text: the title, the grant, the notice condition and
    # the limitation of liability.
    "BSL-1.0": {
        "filenames": ("license-boost",),
        "clauses": (
            ("Boost Software License - Version 1.0 - August 17th, 2003",),
            (
                "Permission is hereby granted, free of charge, to any"
                " person or organization obtaining a copy of the software",
            ),
            (
                "The copyright notices in the software and this entire"
                " statement",
            ),
            (
                "In no event shall the copyright holders or anyone"
                " distributing the software be liable",
            ),
        ),
    },
    # The CC0 1.0 text: the legal code, the four numbered sections.
    "CC0-1.0": {
        "filenames": (),
        "clauses": (
            ("Creative Commons Legal Code",),
            ("CC0 1.0 Universal",),
            ("1. Copyright and Related Rights.",),
            ("2. Waiver.",),
            ("3. Public License Fallback.",),
            ("4. Limitations and Disclaimers.",),
        ),
    },
    # The CDLA-Permissive 2.0 text: the title and the five numbered
    # sections.
    "CDLA-Permissive-2.0": {
        "filenames": (),
        "clauses": (
            (
                "Community Data License Agreement - Permissive - Version 2.0",
            ),
            ("1. Provision of the Data",),
            ("2. Conditions for Sharing Data",),
            ("3. No Restrictions on Results",),
            ("4. No Warranty; Limitation of Liability",),
            ("5. Definitions",),
        ),
    },
    # The ISC text: the grant with its notice condition, the warranty
    # disclaimer and the limitation of liability.
    "ISC": {
        "filenames": ("license-isc",),
        "clauses": (
            (
                "Permission to use, copy, modify, and/or distribute this"
                " software for any purpose with or without fee is hereby"
                " granted",
            ),
            (
                "provided that the above copyright notice and this permission"
                " notice appear in all copies",
            ),
            (
                'The software is provided "as is" and the author disclaims'
                " all warranties",
                'The software is provided "as is" and the authors disclaim'
                " all warranties",
            ),
            (
                "In no event shall the author be liable",
                "In no event shall the authors be liable",
            ),
        ),
    },
    # The LGPL 2.1 text: the title and the sections that make it the
    # library licence rather than the GPL.
    "LGPL-2.1-or-later": {
        "filenames": (),
        "clauses": (
            ("GNU Lesser General Public License",),
            ("Version 2.1, February 1999",),
            ("0. Additional Definitions.",),
            ("1. Exception to Section 3.",),
            ("16. Distribution of the Library.",),
        ),
    },
    # The MIT text: the grant, the notice condition, the disclaimer of
    # warranty and the limitation of liability. The grant alone is not
    # the text: the Unicode 3.0 text and the Boost text both open with a
    # grant of their own.
    "MIT": {
        "filenames": ("license-mit",),
        "clauses": (
            (
                "Permission is hereby granted, free of charge, to any person"
                " obtaining a copy of this software and associated"
                " documentation files",
            ),
            (
                "without limitation the rights to use, copy, modify, merge,"
                " publish, distribute, sublicense, and/or sell copies",
            ),
            ("The above copyright notice and this permission notice",),
            (
                "shall be included in all copies or substantial portions of"
                " the software",
            ),
            ('The software is provided "as is", without warranty of any kind',),
            (
                "In no event shall the authors or copyright holders be liable"
                " for any claim, damages or other liability",
            ),
        ),
    },
    # The MPL 2.0 text: the ten numbered sections and the exhibit.
    "MPL-2.0": {
        "filenames": ("licence.md", "license-mpl"),
        "clauses": (
            ("Mozilla Public License Version 2.0",),
            ("1. Definitions",),
            ("2. License Grants and Conditions",),
            ("3. Responsibilities",),
            ("4. Inability to Comply Due to Statute or Regulation",),
            ("5. Termination",),
            ("6. Disclaimer of Warranty",),
            ("7. Limitation of Liability",),
            ("8. Litigation",),
            ("9. Miscellaneous",),
            ("10. Versions of the License",),
            ("Exhibit A - Source Code Form License Notice",),
        ),
    },
    # The Unicode 3.0 text: the grant over data files, the disclaimer of
    # warranty, the limitation of liability and the advertising clause.
    "Unicode-3.0": {
        "filenames": ("license-unicode",),
        "clauses": (
            ("UNICODE LICENSE V3",),
            ("COPYRIGHT AND PERMISSION NOTICE",),
            (
                "Permission is hereby granted, free of charge, to any person"
                " obtaining a copy of data files and any associated"
                " documentation",
            ),
            (
                'The data files and software are provided "as is", without'
                " warranty of any kind",
            ),
            (
                "In no event shall the copyright holder or holders included"
                " in this notice be liable",
            ),
            (
                "Except as contained in this notice, the name of a copyright"
                " holder shall not be used",
            ),
        ),
    },
    # The Unlicense text: the dedication, the grant and the pointer to
    # the licence itself.
    "Unlicense": {
        "filenames": ("copying",),
        "clauses": (
            (
                "This is free and unencumbered software released into the"
                " public domain",
            ),
            (
                "Anyone is free to copy, modify, publish, use, compile, sell,"
                " or distribute this software",
            ),
            ("For more information, please refer to https://unlicense.org/",),
        ),
    },
    # The zlib text: the disclaimer of warranty, the grant and the three
    # conditions.
    "Zlib": {
        "filenames": ("license-zlib",),
        "clauses": (
            (
                "This software is provided 'as-is', without any express or"
                " implied warranty",
                'This software is provided "as is", without any express or'
                " implied warranty",
            ),
            (
                "Permission is granted to anyone to use this software for any"
                " purpose",
            ),
            ("The origin of this software must not be misrepresented",),
            ("Altered source versions must be plainly marked as such",),
            (
                "This notice may not be removed or altered from any source"
                " distribution",
            ),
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
        "scripts/probes/candidates/*.json, copied unchanged from the"
        " upstream repository. They are inputs to the stop-word probe: they"
        " decide which words are asked about, never which words ship.",
    ),
    (
        "The Unicode Character Database property list",
        "Unicode-3.0",
        "https://www.unicode.org/Public/16.0.0/ucd/PropList.txt",
        "scripts/probes/candidates/PropList-16.0.0.txt, used to know which"
        " code points carry the Diacritic property. It is an input to the"
        " diacritic probe, not a file the binary embeds.",
    ),
    (
        "The Unicode Character Database property list (8.0.0)",
        "Unicode-3.0",
        "https://www.unicode.org/Public/8.0.0/ucd/PropList.txt",
        "scripts/probes/candidates/PropList-8.0.0.txt, the edition the $text"
        " tokenizer's non-ASCII delimiter table follows. It is an input to"
        " the delimiter generator, not a file the binary embeds.",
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


# A licence expression is read into a tree: an OR node holds its
# alternatives, an AND node its conjuncts, and a leaf is one licence id.
#
#     ("or", [node, ...])
#     ("and", [node, ...])
#     ("id", "MIT")


def _tokenise(expression):
    """The tokens of a licence expression, with the grouping made explicit.

    A slash is the older spelling of OR, and the parentheses are usually
    glued to the words around them.
    """
    text = expression.replace("/", " OR ")
    text = re.sub(r"([()])", r" \1 ", text)
    return text.split()


def _split_top(tokens, keyword):
    """Split on a keyword that is not inside a parenthesised group."""
    parts = []
    current = []
    depth = 0
    for token in tokens:
        if token == "(":
            depth += 1
        elif token == ")":
            depth -= 1
        if depth == 0 and token == keyword:
            parts.append(current)
            current = []
            continue
        current.append(token)
    parts.append(current)
    return [part for part in parts if part]


def parse_expression(expression):
    """Read an SPDX licence expression into a tree.

    Returns None for an empty expression.
    """
    if not expression or not expression.strip():
        return None
    return _parse_or(_tokenise(expression))


def _parse_or(tokens):
    alternatives = _split_top(tokens, "OR")
    if len(alternatives) == 1:
        return _parse_and(alternatives[0])
    return ("or", [_parse_and(part) for part in alternatives])


def _parse_and(tokens):
    conjuncts = _split_top(tokens, "AND")
    if len(conjuncts) == 1:
        return _parse_atom(conjuncts[0])
    return ("and", [_parse_atom(part) for part in conjuncts])


def _parse_atom(tokens):
    if len(tokens) == 1:
        return ("id", tokens[0].rstrip("+"))
    if tokens[0] == "(" and tokens[-1] == ")":
        inner = tokens[1:-1]
        if not inner:
            raise Failure("a licence expression has an empty group")
        return _parse_or(inner)
    if "WITH" in tokens:
        # An exception is part of the licence id, not a licence of its own.
        return ("id", " ".join(tokens))
    raise Failure("cannot read the licence expression: " + " ".join(tokens))


def _walk(node, visit):
    """Call visit with every licence id in a tree."""
    if node[0] == "id":
        visit(node[1])
        return
    for child in node[1]:
        _walk(child, visit)


def licence_ids(expression):
    """The distinct SPDX ids named by a licence expression."""
    node = parse_expression(expression)
    if node is None:
        return []
    found = set()
    _walk(node, found.add)
    return sorted(found)


def required_ids(node):
    """The ids a licence expression cannot do without.

    An id is required when every way of satisfying the expression needs its
    text: a conjunct of an AND, or an id that every alternative of an OR
    names.  The other ids are alternatives, and one covered alternative is
    enough.
    """
    if node is None:
        return set()
    if node[0] == "id":
        return {node[1]}
    if node[0] == "and":
        found = set()
        for child in node[1]:
            found |= required_ids(child)
        return found
    found = None
    for child in node[1]:
        child_ids = required_ids(child)
        found = child_ids if found is None else (found & child_ids)
    return found if found is not None else set()


def describe_expression(node):
    """The expression as text, for the messages and the manifest."""
    if node is None:
        return ""
    if node[0] == "id":
        return node[1]
    joiner = " OR " if node[0] == "or" else " AND "
    return joiner.join(describe_expression(child) for child in node[1])


def unique(items):
    """The items, in order, without repeats."""
    seen = set()
    result = []
    for item in items:
        if item in seen:
            continue
        seen.add(item)
        result.append(item)
    return result


class Coverage:
    """How one licence expression is covered by the texts in the graph.

    `ids` are the ids whose text covers the expression,
    `missing` the ids the expression names that no package in the
    graph publishes, and `own` the ids the package publishes the text
    of itself.
    """

    def __init__(self, ok, ids=(), missing=(), reason="", own=()):
        self.ok = ok
        self.ids = list(ids)
        self.missing = list(missing)
        self.reason = reason
        self.own = list(own)

    @property
    def publishes_text(self):
        """Whether the package publishes the text that covers it."""
        return bool(set(self.ids) & set(self.own))


def cover_expression(node, texts, own=()):
    """Cover a licence expression with the licence texts in the graph.

    An OR is covered when one of its alternatives is; an AND only when
    every one of its conjuncts is.  `own` names the ids the package
    publishes the text of itself, and breaks the tie between alternatives.
    """
    if node is None:
        return Coverage(False, reason="the package declares no licence")
    if node[0] == "id":
        licence_id = node[1]
        if licence_id in texts:
            return Coverage(True, ids=[licence_id], own=own)
        return Coverage(
            False,
            missing=[licence_id],
            reason="no text for `{}` in the graph".format(licence_id),
            own=own,
        )
    children = node[1]
    if node[0] == "and":
        covered = []
        missing = []
        for child in children:
            result = cover_expression(child, texts, own)
            missing.extend(result.missing)
            if not result.ok:
                return Coverage(
                    False, missing=missing, reason=result.reason, own=own
                )
            covered.extend(result.ids)
        return Coverage(True, ids=covered, missing=missing, own=own)
    results = [cover_expression(child, texts, own) for child in children]
    missing = []
    for result in results:
        missing.extend(result.missing)
    usable = [result for result in results if result.ok]
    if not usable:
        return Coverage(
            False,
            missing=missing,
            reason="no alternative of `{}` has a text in the graph".format(
                describe_expression(node)
            ),
            own=own,
        )
    chosen = usable[0]
    for result in usable:
        if set(result.ids) & set(own):
            chosen = result
            break
    return Coverage(True, ids=chosen.ids, missing=missing, own=own)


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


# The typographic punctuation that upstream licence texts use in place of
# the ASCII the clauses are written in.
PUNCTUATION = {
    "\u2018": "'",
    "\u2019": "'",
    "\u201a": "'",
    "\u201b": "'",
    "\u201c": '"',
    "\u201d": '"',
    "\u201e": '"',
    "\u201f": '"',
    "\u00ab": '"',
    "\u00bb": '"',
    "\u2010": "-",
    "\u2011": "-",
    "\u2012": "-",
    "\u2013": "-",
    "\u2014": "-",
    "\u2212": "-",
}


def normalise(text):
    """Fold a licence text into the form the clauses are written in.

    Whitespace is collapsed, so a hard-wrapped licence text still
    matches; the typographic quotes and dashes are folded to their ASCII
    spelling; and the comparison does not care about case.
    """
    folded = "".join(PUNCTUATION.get(char, char) for char in text)
    return " ".join(unicodedata.normalize("NFKC", folded).split()).casefold()


# The clause wordings and the exclude phrases, folded the same way the
# text is, so that the completeness test is a plain substring test.
NORMALISED_SOURCES = {
    licence_id: {
        "filenames": rules["filenames"],
        "clauses": tuple(
            tuple(normalise(wording) for wording in clause)
            for clause in rules["clauses"]
        ),
        "exclude": tuple(
            normalise(phrase) for phrase in rules.get("exclude", ())
        ),
    }
    for licence_id, rules in LICENCE_TEXT_SOURCES.items()
}


def has_complete_text(flat, rules):
    """Whether a normalised file carries the complete text of a licence.

    Every clause of the licence must be present in the file, and none of
    the phrases that mark a different licence may be. A file that quotes
    one sentence of a licence does not pass: the clauses are the parts
    of the licence that an abbreviation cannot keep.
    """
    for clause in rules["clauses"]:
        if not any(wording in flat for wording in clause):
            return False
    for phrase in rules["exclude"]:
        if phrase in flat:
            return False
    return True


def is_attribution_file(filename):
    """Whether a file is an attribution rather than a licence file."""
    return filename.upper().startswith(ATTRIBUTION_FILE_PREFIXES)


def attribution_order(candidate):
    """The order candidates are tried in: licence files before attributions."""
    return (
        1 if is_attribution_file(candidate[1]) else 0,
        candidate[0],
        candidate[1],
    )


def find_licence_text(candidates, licence_id):
    """The upstream file that carries the licence text of one SPDX id.

    Returns None when no file in the graph carries it. A licence file is
    preferred over an attribution file: a NOTICE, an AUTHORS or a
    COPYRIGHT file is used only when it carries a complete licence text
    and no licence file does.
    """
    rules = NORMALISED_SOURCES.get(licence_id)
    if rules is None:
        raise Failure(
            "no rule for recognising the licence text of " + licence_id
        )
    preferred = [
        candidate
        for candidate in candidates
        if any(hint in candidate[1].lower() for hint in rules["filenames"])
        and has_complete_text(candidate[3], rules)
    ]
    if preferred:
        return sorted(preferred, key=attribution_order)[0]
    fallback = [
        candidate
        for candidate in candidates
        if has_complete_text(candidate[3], rules)
    ]
    if fallback:
        return sorted(fallback, key=attribution_order)[0]
    return None


def own_licence_ids(candidates, package_key, ids):
    """The ids whose text a package publishes itself.

    A file carries the text of a licence when it carries the complete
    text of it, whichever file it is: a NOTICE, an AUTHORS or a
    COPYRIGHT file is shipped as the attribution it is, and counts as a
    licence text only when it carries one.
    """
    own = [
        candidate for candidate in candidates if candidate[0] == package_key
    ]
    found = []
    for licence_id in ids:
        if find_licence_text(own, licence_id) is not None:
            found.append(licence_id)
    return found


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

A package is covered by a licence text, and a licence text is a file that
carries the complete text of that licence: every clause of the licence
must be present, so a file that quotes one sentence of a licence, or that
repeats the grant of one licence inside the text of another, is not
counted. A `NOTICE`, an `AUTHORS` or a `COPYRIGHT` file is shipped as
the attribution it is; it counts as a licence text only when it carries a
complete one. Where a crate declares a choice of licences, one
alternative that has a text is enough, and `MANIFEST.md` records which
alternative was chosen; where the expression joins licences with `AND`,
every one of them must have a text. A package that cannot be covered
stops the release rather than shipping a gap.

KryptonDB itself is licensed Apache-2.0. Its `LICENSE` and `NOTICE`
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
    texts,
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
    for licence_id in sorted(texts):
        source = texts[licence_id]
        lines.append(
            "| `{0}` | `licenses/{3}.txt` | `packages/{1}/{2}` |".format(
                licence_id, source[0], source[1], licence_filename(licence_id)
            )
        )
    lines += [
        "",
        "## How a licence text is recognised",
        "",
        "A file is the text of a licence only when it carries that",
        "licence's complete text. What complete means is decided per",
        "licence, by the clause sets in",
        "`scripts/release/generate-third-party-licenses.py`: every clause of",
        "the licence must be present in the file, so a file that quotes one",
        "sentence of a licence, or that repeats the grant of one licence",
        "inside the text of another, does not count. A `NOTICE`, an",
        "`AUTHORS` or a `COPYRIGHT` file is shipped as the attribution it is;",
        "it counts as a licence text only when it carries a complete one.",
        "",
        "| licence | clauses |",
        "| --- | --- |",
    ]
    for licence_id in sorted(texts):
        lines.append(
            "| `{0}` | {1} |".format(
                licence_id, len(LICENCE_TEXT_SOURCES[licence_id]["clauses"])
            )
        )
    lines += [
        "",
        "## Packages",
        "",
        "The `covered by` column names the licence text that covers the",
        "package. Where the crate offers a choice of licences, it names the",
        "alternative that was chosen; where the expression joins licences",
        "with `AND`, it names every one of them.",
        "",
        "| package | version | licence | covered by | files shipped |",
        "| --- | --- | --- | --- | --- |",
    ]
    without_text = []
    for name, version, licence, files, coverage in entries:
        if files:
            shipped = ", ".join(
                "`packages/{}-{}/{}`".format(name, version, item)
                for item in files
            )
        else:
            shipped = "none published by the upstream crate"
        lines.append(
            "| `{0}` | `{1}` | `{2}` | {3} | {4} |".format(
                name,
                version,
                licence.replace("|", "\\|"),
                "`" + "` AND `".join(coverage.ids) + "`",
                shipped,
            )
        )
        if not coverage.publishes_text:
            without_text.append((name, version, licence, files, coverage))
    if without_text:
        lines += [
            "",
            "## Packages that publish no licence text of their own",
            "",
            "Each of these is covered by a licence text this release ships,",
            "taken from another crate in the same graph. Where the crate",
            "offers a choice of licences, the text shipped is one of the",
            "choices the crate itself makes. A `NOTICE`, an `AUTHORS` or a",
            "`COPYRIGHT` file is shipped as the attribution it is; it counts",
            "as a licence text only when it carries a complete one.",
            "",
        ]
        for name, version, licence, files, coverage in without_text:
            parts = [
                "`{} {}` -- declares `{}`".format(
                    name, version, licence
                ),
                "covered by `{}`".format(
                    "` AND `".join(coverage.ids)
                ),
            ]
            missing = unique(coverage.missing)
            if missing:
                parts.append(
                    "{} {} no text in the graph".format(
                        ", ".join("`{}`".format(item) for item in missing),
                        "has" if len(missing) == 1 else "have",
                    )
                )
            if files:
                parts.append(
                    "ships {}".format(
                        ", ".join(
                            "`packages/{}-{}/{}`".format(
                                name, version, item
                            )
                            for item in files
                        )
                    )
                )
            lines.append("* " + "; ".join(parts))
    if unsourced:
        lines += [
            "",
            "## Licence ids with no text in the graph",
            "",
            "These ids appear in a package's declared licence expression, but",
            "no package in the graph publishes their text, so no text file is",
            "shipped for them. Every package that names one is covered by",
            "another alternative:",
            "",
        ]
        for licence_id in unsourced:
            groups = {}
            for name, version, licence, _, coverage in entries:
                if licence_id not in licence_ids(licence):
                    continue
                key = "`" + "` AND `".join(coverage.ids) + "`"
                groups.setdefault(key, []).append(
                    "`{} {}`".format(name, version)
                )
            for key, names in sorted(groups.items()):
                lines.append(
                    "* `{}` -- named by {} package{} covered by {}:".format(
                        licence_id,
                        len(names),
                        "" if len(names) == 1 else "s",
                        key,
                    )
                )
                lines.append("  " + ", ".join(names))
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
                    # The text is folded once, here, so that the
                    # completeness test is a plain substring test.
                    normalise(read_text(source)),
                )
            )
        entries.append(
            [name, version, package["license"] or "", files, None]
        )

    # Every licence id the graph names, and the file that carries its text.
    all_ids = set()
    for _, _, licence, _, _ in entries:
        all_ids.update(licence_ids(licence))
    texts = {}
    for licence_id in sorted(all_ids):
        found = find_licence_text(candidates, licence_id)
        if found is not None:
            texts[licence_id] = found

    # The licence expression of each package, read once.
    expressions = []
    for name, version, licence, _, _ in entries:
        node = parse_expression(licence)
        if node is None:
            raise Failure(
                "{} {} declares no licence".format(name, version)
            )
        expressions.append((node, licence_ids(licence)))

    # A licence id with no text anywhere in the graph is only allowed where
    # another alternative covers the package that names it.
    unsourced = set()
    for licence_id in sorted(all_ids):
        if licence_id in texts:
            continue
        unsourced.add(licence_id)
        for (node, ids), entry in zip(expressions, entries):
            if licence_id not in ids:
                continue
            if licence_id in required_ids(node):
                raise Failure(
                    "the licence id {} has no text in the graph and no"
                    " alternative covers it: {} {} requires it".format(
                        licence_id, entry[0], entry[1]
                    )
                )

    # Every package must be covered by a licence text this release ships.
    # A NOTICE, an AUTHORS or a COPYRIGHT file is shipped as the
    # attribution it is; it counts as a licence text only when it carries
    # a complete one.
    for (node, ids), entry in zip(expressions, entries):
        name, version, licence = entry[0], entry[1], entry[2]
        own = own_licence_ids(
            candidates, "{}-{}".format(name, version), ids
        )
        result = cover_expression(node, texts, own)
        if not result.ok:
            raise Failure(
                "{} {} declares {} and cannot be covered: {}; a release must"
                " not ship an incomplete notice set".format(
                    name, version, licence, result.reason
                )
            )
        entry[4] = result

    # The bundled material names licences too; they must be shippable.
    for _, licence_id, _, _ in BUNDLED_MATERIAL:
        if licence_id not in texts:
            raise Failure(
                "no licence text for the bundled material under " + licence_id
            )

    for licence_id, source in texts.items():
        target = out_dir / "licenses" / (licence_filename(licence_id) + ".txt")
        copy_file(source[2], target)

    write_manifest(
        out_dir,
        args.package,
        entries,
        texts,
        sorted(unsourced),
        lock_digest,
        sorted(first_party),
    )
    write_bundled(out_dir)
    write_readme(
        out_dir, args.package, len(entries), len(texts), lock_digest
    )

    print(
        "third-party notices: {} packages, {} licence texts -> {}".format(
            len(entries), len(texts), out_dir
        )
    )
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Failure as exc:
        print("error: {}".format(exc), file=sys.stderr)
        sys.exit(1)
