#!/usr/bin/env python3
"""Extract the CHANGELOG section for a release tag into a release-notes file.

The release workflow runs this on every matrix job and hands the result to
the release action as ``body_path``, so the extraction has to be byte-for-byte
deterministic: the same CHANGELOG and the same tag must always produce the
same body, whatever the runner's line endings are.

A tag names its section twice over. ``v1.1.0`` matches ``## [1.1.0]``;
``v1.1.0-rc.1`` matches ``## [1.1.0-rc.1]`` when the changelog keeps a
section per prerelease, and falls back to ``## [1.1.0]`` when it does not,
because a prerelease is a release candidate for that version. When neither
exists the script fails: a release with a blank notes page is worse than a
release that stops and says why.
"""

import argparse
import hashlib
import re
import sys

HEADING = re.compile(r"^## \[(?P<version>[^\]]+)\]")


def read_changelog(path):
    # newline=None turns CRLF and CR into LF, so a Windows checkout (git's
    # autocrlf) and a Linux checkout yield the same text.
    with open(path, encoding="utf-8", newline=None) as handle:
        return handle.read()


def sections(lines):
    """Yield (version, start_index, end_index) for each level-2 heading."""
    fences = 0
    headings = []
    for index, line in enumerate(lines):
        stripped = line.lstrip()
        if stripped.startswith("```") or stripped.startswith("~~~"):
            fences += 1
            continue
        if fences % 2:
            continue
        if line.startswith("#"):
            headings.append((index, line))
    for position, (index, line) in enumerate(headings):
        match = HEADING.match(line)
        if not match:
            continue
        end = len(lines)
        for later_index, later_line in headings[position + 1 :]:
            if later_line.startswith("# ") or later_line.startswith("## "):
                end = later_index
                break
        yield match.group("version"), index, end


def candidates(tag):
    version = tag[1:] if tag.startswith("v") else tag
    names = [version]
    if "-" in version:
        names.append(version.split("-", 1)[0])
    return names


def extract(text, tag):
    lines = text.split("\n")
    found = {}
    for version, start, end in sections(lines):
        found.setdefault(version, (start, end))
    for name in candidates(tag):
        if name in found:
            start, end = found[name]
            body = lines[start:end]
            while body and not body[-1].strip():
                body.pop()
            while body and body[0].strip() == "---":
                body.pop(0)
                while body and not body[0].strip():
                    body.pop(0)
            return name, "\n".join(body) + "\n"
    known = ", ".join(sorted(found)) or "none"
    raise SystemExit(
        "no CHANGELOG section for tag %s (looked for %s; sections present: %s)"
        % (tag, ", ".join(candidates(tag)), known)
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True, help="release tag, e.g. v1.1.0 or v1.1.0-rc.1")
    parser.add_argument("--changelog", default="CHANGELOG.md")
    parser.add_argument("--output", help="write the body here instead of stdout")
    args = parser.parse_args()

    version, body = extract(read_changelog(args.changelog), args.tag)
    if args.output:
        with open(args.output, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(body)
    else:
        sys.stdout.write(body)
    digest = hashlib.sha256(body.encode("utf-8")).hexdigest()
    heading = body.split("\n", 1)[0]
    print(
        "release notes: tag=%s section=[%s] %d bytes sha256=%s (%s)"
        % (args.tag, version, len(body.encode("utf-8")), digest, heading),
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()
