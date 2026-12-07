#!/usr/bin/env python3
"""Generate the command field table KryptonDB's router refuses on.

The table is NOT written by hand: it is derived from the measured strictness
matrix (strictness-matrix.json, produced by probe_strictness_matrix.py
against mongod 8.3.9), and check_idl_fields.py re-derives it and compares it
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
commands changed their spelling in MongoDB 9.0 (find and distinct are now
named after the command, not after the request type); the 9.0 spelling is
used, because 9.0 is the release this table is matched to, and the 8.3.9
spelling is recorded in the strictness-matrix record.

Usage:
  gen_idl_fields.py [--matrix MATRIX.json] [--out OUT.rs] [--check]
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# The commands mongod 8.3.9 did not answer with an IDL refusal at all: the
# field set was never exercised (mongod answered another error for every
# candidate field), so there is nothing to refuse.
#
# internalRenameIfOptionsAndIndexesMatch is measured, but KryptonDB does not
# dispatch it, so there is no request to refuse.
NOT_REFUSABLE = {
    "internalRenameIfOptionsAndIndexesMatch",
}

# The IDL type name mongod 9.0 uses where 9.0 renamed it. Probed on
# mongo:9.0.8 (2026-12-07): 8.3.9 says FindCommandRequest.find and
# distinctCommandRequest.distinct, 9.0.8 says find.find and distinct.distinct.
# Every other command's name is the same on both.
# The fields mongod 9.0 ACCEPTS where 8.3.9 refused them. The release is
# matched to 9.0, so these are not refused. Probed on both (2026-12-07):
# 8.3.9 refuses `allowPartialResults` on aggregate with 40415, 9.0.8 accepts
# it.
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


def render(entries):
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
    return "\n".join(lines)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--matrix",
        default=os.path.join(REPO, "scripts/perf-campaign/results/2026-12-06/strictness-matrix.json"),
    )
    ap.add_argument(
        "--out",
        default=os.path.join(REPO, "crates/kryptondb-server/src/idl_fields.rs"),
    )
    ap.add_argument("--check", action="store_true", help="compare instead of writing")
    args = ap.parse_args()

    text = render(build(args.matrix))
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
