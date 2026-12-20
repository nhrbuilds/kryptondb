#!/usr/bin/env python3
"""Generate the command field table KryptonDB's router refuses on.

The table is NOT written by hand: it is derived from the measured strictness
matrix (strictness-matrix.json, produced by probe_strictness_matrix.py
against mongod 9.0.9), and check_idl_fields.py re-derives it and compares it
with the committed file, so the code and the measurement cannot drift apart.

WHAT THE TABLE SAYS. For each command mongod has an IDL request type with a
closed field set. A field that is not in it is refused with code 40415
(IDLUnknownField) and the message

    BSON field '<IDLTypeName>.<field>' is an unknown field.

The table is a DENY list: it names the fields mongod was MEASURED to refuse
for that command. Fields nobody measured are not refused, because refusing a
field a real client sends would break that client, and the measurement does
not say what mongod does with it. The record states this limit.

The IDL type name is the one mongod puts in its own refusal message. Two
commands are named after the command rather than after their request type
(find and distinct). The measured spelling is the one used, and it is the
one recorded in the strictness-matrix record.

THE SECOND TABLE. A deny list cannot refuse a field nobody measured, which is
the wrong answer for the commands whose closed set is small and can be
enumerated completely: `collMod` with an invented field was answered `ok: 1`
while mongod refused it 40415. For those commands the same generator emits
IDL_CLOSED_FIELDS, the measured KNOWN fields, from a separate probe
(probe_collmod_fields.py, results in collmod-field-set.json). The command
layer still only calls `refused_field`; the data decides which of the two
shapes applies.

Usage:
  gen_idl_fields.py [--matrix MATRIX.json] [--closed CLOSED.json]
                    [--out OUT.rs] [--check]
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# The commands mongod 9.0.9 did not answer with an IDL refusal at all: the
# field set was never exercised (mongod answered another error for every
# candidate field), so there is nothing to refuse.
#
# internalRenameIfOptionsAndIndexesMatch is measured, but KryptonDB does not
# dispatch it, so there is no request to refuse.
NOT_REFUSABLE = {
    "internalRenameIfOptionsAndIndexesMatch",
}

# The IDL type name mongod 9.0.9 uses for two commands whose request type no
# longer names them. Probed on mongo:9.0.9 (2026-12-07): the refusals say
# `find.find` and `distinct.distinct`, not the older
# `FindCommandRequest.find` and `distinctCommandRequest.distinct`. Every
# other command's name is its own.
#
# The fields mongod 9.0.9 ACCEPTS even though an earlier release refused
# them, so they are not refused here. Probed 2026-12-07: `aggregate` accepts
# `allowPartialResults`.
EXEMPT_9_0 = {
    ("aggregate", "allowPartialResults"),
}

TYPE_NAME_9_0 = {
    "find": "find",
    "distinct": "distinct",
}

HEADER = """//! The command field table: the fields mongod refuses, per command.
//!
//! GENERATED FILE -- do not edit by hand. It is derived from the measured
//! strictness matrix by scripts/perf-campaign/gen_idl_fields.py, and
//! scripts/perf-campaign/check_idl_fields.py re-derives it and compares it
//! with this file, so the code and the measurement cannot drift apart.
//!
//! Each entry is (command, IDL type name, the fields mongod refuses for
//! that command). The type name is the one mongod puts in its own refusal
//! message, so the error KryptonDB answers reads exactly like mongod's.

/// A command whose field set mongod closes.
pub struct IdlCommand {
    /// The command name, as it appears in the request body.
    pub command: &'static str,
    /// mongod's IDL request type name, used in the refusal message.
    pub type_name: &'static str,
    /// The fields mongod refuses for this command.
    pub refused: &'static [&'static str],
}

/// A command whose WHOLE field set is measured: the fields it knows.
///
/// Unlike an entry above, which names the fields measured as refused, this
/// one closes the set: a field that is not listed is unknown.
pub struct ClosedCommand {
    /// The command name, as it appears in the request body.
    pub command: &'static str,
    /// mongod's IDL request type name, used in the refusal message.
    pub type_name: &'static str,
    /// Every field the command's request type knows, measured.
    pub known: &'static [&'static str],
}
"""


def names_this_field(message, field):
    """Does mongod's refusal name THIS field, at the top level?

    mongod refuses a nested field with the same code and the same codeName:
    "BSON field 'collMod.timeseries.timeField' is an unknown field." is a
    refusal of the NESTED field, not of the command's timeseries field. A
    refusal that names another field says nothing about this one, so only a
    refusal whose path is exactly <type>.<field> closes this field.
    """
    m = re.match(r"^BSON field '([^']+)' is an unknown field\.$", message or "")
    if not m:
        return False
    path = m.group(1).split(".")
    return len(path) == 2 and path[1] == field


def build(matrix):
    with open(matrix) as fh:
        data = json.load(fh)
    out = []
    for command in sorted(data):
        entry = data[command]
        type_name = entry.get("idl_type")
        if type_name is None:
            # mongod never answered this command with an IDL refusal. An EMPTY
            # type name is a real answer (mongod's dbCheck has no IDL request
            # type, so its refusal reads "BSON field '.<field>' is an unknown
            # field.").
            continue
        if command in NOT_REFUSABLE:
            continue
        refused = sorted(
            name
            for name, row in entry["fields"].items()
            if row.get("mongod") == "unknown-field"
            and names_this_field(row.get("mongod_message", ""), name)
            and (command, name) not in EXEMPT_9_0
        )
        if not refused:
            continue
        out.append((command, TYPE_NAME_9_0.get(command, type_name), refused))
    return out


def build_closed(path):
    """The commands whose complete field set was measured, with their fields."""
    with open(path) as fh:
        data = json.load(fh)
    command = data["command"]
    known = sorted(
        name for name, row in data["fields"].items() if row.get("status") == "known"
    )
    if not known:
        return []
    return [(command, TYPE_NAME_9_0.get(command, data["type_name"]), known)]


def render(entries, closed=()):
    lines = [HEADER]
    lines.append("/// Every command whose field set is closed, in alphabetical order.")
    lines.append("pub static IDL_COMMANDS: &[IdlCommand] = &[")
    for command, type_name, refused in entries:
        lines.append("    IdlCommand {")
        lines.append('        command: "%s",' % command)
        lines.append('        type_name: "%s",' % type_name)
        lines.append("        refused: &[")
        for name in refused:
            lines.append('            "%s",' % name)
        lines.append("        ],")
        lines.append("    },")
    lines.append("];")
    lines.append("")
    if closed:
        lines.append("/// Every command whose complete field set is measured, in alphabetical order.")
        lines.append("pub static IDL_CLOSED_FIELDS: &[ClosedCommand] = &[")
        for command, type_name, known in closed:
            lines.append("    ClosedCommand {")
            lines.append('        command: "%s",' % command)
            lines.append('        type_name: "%s",' % type_name)
            lines.append("        known: &[")
            for name in known:
                lines.append('            "%s",' % name)
            lines.append("        ],")
            lines.append("    },")
        lines.append("];")
        lines.append("")
    return "\n".join(lines)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--matrix",
        default=os.path.join(REPO, "scripts/perf-campaign/results/2026-12-13/strictness-matrix.json"),
    )
    ap.add_argument(
        "--closed",
        default=os.path.join(
            REPO, "scripts/perf-campaign/results/2026-12-20/collmod-field-set.json"
        ),
    )
    ap.add_argument(
        "--out",
        default=os.path.join(REPO, "crates/kryptondb-server/src/idl_fields.rs"),
    )
    ap.add_argument("--check", action="store_true", help="compare instead of writing")
    args = ap.parse_args()

    text = render(build(args.matrix), build_closed(args.closed))
    if args.check:
        with open(args.out) as fh:
            have = fh.read()
        if have != text:
            print("DIFFERS: %s is not what the matrix generates" % args.out)
            return 1
        print("the table matches the measured matrix")
        return 0
    with open(args.out, "w") as fh:
        fh.write(text)
    print("wrote %s" % args.out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
