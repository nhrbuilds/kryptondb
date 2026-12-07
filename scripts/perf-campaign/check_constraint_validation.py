#!/usr/bin/env python3
"""Check the `validationLevel: "constraint"` record against its raw output.

The record (results/2026-12-06/constraint-validation.md) states what
mongod 9.0.8 answers for the level and the rules around it, and where
KryptonDB stands. This script re-derives every claim from the raw probe
output, so the record cannot drift from the measurement.

The answers are compared as they are: the cases use fixed document
ids, so the answers are stable between two runs.

Usage:
  check_constraint_validation.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import sys

# The number of cases the record quotes.
CASES = 28

# The answers, case by case: the 9.0.8 answer and KryptonDB's own.
EXPECTED = {
    "create with validationLevel constraint": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "create with validationLevel constraint and warn": (
        "err 2 BadValue Validation action of 'warn' is not allowed when Validation level is 'constraint'",
        "err 2 BadValue Validation action of 'warn' is not allowed when Validation level is 'constraint'"),
    "create with validationLevel constraint and no validator": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "create with validationLevel strict": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "create with a validator and no level": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "create with validationLevel bogus": (
        "err 2 BadValue Enumeration value 'bogus' for field 'create.validationLevel' is not a valid value.",
        "err 2 BadValue Enumeration value 'bogus' for field 'create.validationLevel' is not a valid value."),
    "create with validationAction bogus": (
        "err 2 BadValue Enumeration value 'yell' for field 'create.validationAction' is not a valid value.",
        "err 2 BadValue Enumeration value 'yell' for field 'create.validationAction' is not a valid value."),
    "create a time-series collection with a validationLevel": (
        "err 72 InvalidOptions constraint_validation_probe.cts: 'timeseries' is not allowed with 'validationLevel'",
        "ok {ok: float(1.0)}"),
    "insert a valid document into a constraint collection": (
        "ok {n: int(1), ok: float(1.0)}",
        "ok {n: int(1), ok: float(1.0)}"),
    "insert an invalid document into a constraint collection": (
        "ok {n: int(0), writeErrors: [{index: int(0), code: int(121), errmsg: str('Document failed validation'), errInfo: {failingDocumentId: int(2), details: {operatorName: str('$gt'), specifiedAs: {...}, reason: str('comparison failed'), consideredValue: int(1)}}}], ok: float(1.0)}",
        "ok {n: int(0), writeErrors: [{index: int(0), code: int(121), errmsg: str('Document failed validation'), errInfo: {failingDocumentId: int(2), details: {operatorName: str('$gt'), specifiedAs: {...}, reason: str('comparison failed'), consideredValue: int(1)}}}], ok: float(1.0)}"),
    "update a valid document into an invalid one": (
        "ok {n: int(0), writeErrors: [{index: int(0), code: int(121), errmsg: str('Plan executor error during update :: caused by :: Document failed validation'), errInfo: {failingDocumentId: int(3), details: {operatorName: str('$gt'), specifiedAs: {...}, reason: str('comparison failed'), consideredValue: int(2)}}}], nModified: int(0), ok: float(1.0)}",
        "ok {n: int(0), writeErrors: [{index: int(0), code: int(121), errmsg: str('Plan executor error during update :: caused by :: Document failed validation'), errInfo: {failingDocumentId: int(3), details: {operatorName: str('$gt'), specifiedAs: {...}, reason: str('comparison failed'), consideredValue: int(2)}}}], nModified: int(0), ok: float(1.0)}"),
    "collMod the validator of a constraint collection": (
        "err 2 BadValue Failed to set validation options :: caused by :: Validator cannot be changed when Validation level is 'constraint'",
        "err 2 BadValue Failed to set validation options :: caused by :: Validator cannot be changed when Validation level is 'constraint'"),
    "collMod a constraint collection to the warn action": (
        "err 2 BadValue Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'",
        "err 2 BadValue Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'"),
    "collMod a constraint collection back to strict": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "collMod a constraint collection to constraint again": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "collMod a strict collection to constraint": (
        "err 2 BadValue Failed to set validation options :: caused by :: Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true",
        "err 2 BadValue Failed to set validation options :: caused by :: Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true"),
    "collMod a collection without a level to constraint": (
        "err 2 BadValue Failed to set validation options :: caused by :: validationLevel can only be changed to 'constraint' from 'strict'",
        "err 2 BadValue Failed to set validation options :: caused by :: validationLevel can only be changed to 'constraint' from 'strict'"),
    "collMod a strict collection to constraint with a validator": (
        "err 2 BadValue Failed to set validation options :: caused by :: Cannot change the validator in the same collMod that upgrades validationLevel to 'constraint'",
        "err 2 BadValue Failed to set validation options :: caused by :: Cannot change the validator in the same collMod that upgrades validationLevel to 'constraint'"),
    "collMod with a bogus validationLevel": (
        "err 2 BadValue Enumeration value 'bogus' for field 'collMod.validationLevel' is not a valid value.",
        "err 2 BadValue Enumeration value 'bogus' for field 'collMod.validationLevel' is not a valid value."),
    "collMod a strict collection to constraint with a validator and warn": (
        "err 2 BadValue Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'",
        "err 2 BadValue Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'"),
    "collMod a moderate collection to constraint with warn": (
        "err 2 BadValue Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'",
        "err 2 BadValue Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'"),
    "the prepare flag and then the upgrade": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "the prepare flag and the upgrade in one collMod": (
        "err 2 BadValue Failed to set validation options :: caused by :: Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true",
        "err 2 BadValue Failed to set validation options :: caused by :: Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true"),
    "the validator cannot change while the flag is set": (
        "err 2 BadValue Failed to set validation options :: caused by :: Validator cannot be changed while prepareConstraintValidationLevel is set. To make validator changes, first run: db.runCommand({collMod: \"<collection>\", prepareConstraintValidationLevel: false})",
        "err 2 BadValue Failed to set validation options :: caused by :: Validator cannot be changed while prepareConstraintValidationLevel is set. To make validator changes, first run: db.runCommand({collMod: \"<collection>\", prepareConstraintValidationLevel: false})"),
    "the prepare flag with a wrong type": (
        "err 14 TypeMismatch BSON field 'collMod.prepareConstraintValidationLevel' is the wrong type 'string', expected types '[int, long, bool, double, decimal]'",
        "err 14 TypeMismatch BSON field 'collMod.prepareConstraintValidationLevel' is the wrong type 'string', expected types '[int, long, bool, double, decimal]'"),
    "the prepare flag on a collection without a level, then the upgrade": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "the upgrade with a document that breaks the validator": (
        "err 12370902 Location12370902 Cannot upgrade validationLevel to 'constraint': the collection contains documents that do not satisfy the validator. First offending document _id: 9 Run db.cw.find({\"$nor\": [{ a: { $gt: 10 } }]}) to find non-compliant documents.",
        "err 12370902 Location12370902 Cannot upgrade validationLevel to 'constraint': the collection contains documents that do not satisfy the validator. First offending document _id: 9 Run db.cw.find({\"$nor\": [{ a: { $gt: 10 } }]}) to find non-compliant documents."),
    "the options of a constraint collection": (
        "ok {validator: {a: {$gt: int(10)}}, validationLevel: str('constraint')}",
        "ok {}"),
}

# The claims the record's sentences rest on, re-derived from the raw
# output: (case title, the 9.0 answer's phrase, KryptonDB's phrase).
CLAIMS = [
    ("create with validationLevel constraint",
     "ok {ok: float(1.0)}",
     "ok {ok: float(1.0)}"),
    ("insert an invalid document into a constraint collection",
     "code: int(121), errmsg: str('Document failed validation')",
     "code: int(121), errmsg: str('Document failed validation')"),
    ("update a valid document into an invalid one",
     "Plan executor error during update :: caused by :: Document failed validation",
     "Plan executor error during update :: caused by :: Document failed validation"),
    ("collMod the validator of a constraint collection",
     "Validator cannot be changed when Validation level is 'constraint'",
     "Validator cannot be changed when Validation level is 'constraint'"),
    ("collMod a constraint collection to the warn action",
     "Validation action of 'warn' is not allowed when Validation level is 'constraint'",
     "Validation action of 'warn' is not allowed when Validation level is 'constraint'"),
    ("collMod a strict collection to constraint",
     "Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true",
     "Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true"),
    ("collMod a collection without a level to constraint",
     "validationLevel can only be changed to 'constraint' from 'strict'",
     "validationLevel can only be changed to 'constraint' from 'strict'"),
    ("collMod a strict collection to constraint with a validator",
     "Cannot change the validator in the same collMod that upgrades validationLevel to 'constraint'",
     "Cannot change the validator in the same collMod that upgrades validationLevel to 'constraint'"),
]

# The OPEN rows the record names: (case title, the 9.0 phrase, the
# KryptonDB phrase).
OPEN_ROWS = [
    ("create a time-series collection with a validationLevel",
     "'timeseries' is not allowed with 'validationLevel'",
     "ok {ok: float(1.0)}"),
    ("the options of a constraint collection",
     "validationLevel: str('constraint')",
     "ok {}"),
]


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, raw says %r"
                               % (name, expected, actual))


def normalize(answer):
    """The answer without the errInfo tail (the id changes per run)."""
    return answer


def parse_raw(path):
    """The raw file -> (order, cases)."""
    cases = {}
    order = []
    current = None
    for line in open(path):
        line = line.rstrip(chr(10))
        if line.startswith("=== CASE "):
            current = {"title": line[len("=== CASE "):]}
            cases[current["title"]] = current
            order.append(current["title"])
        elif current is None:
            continue
        elif ": " in line:
            key, value = line.strip().split(": ", 1)
            current[key.strip()] = value
    return order, cases


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-06")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "constraint-validation-raw.txt")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1
    header = open(raw).read().split("=== CASE")[0]
    order, cases = parse_raw(raw)
    checker = Checker()

    # -- the two references the record names --
    checker.check("the 8.3.9 reference", "mongod 8.3.9" in header, True)
    checker.check("the 9.0 reference", "mongod 9.0.8" in header, True)
    checker.check("case count", len(order), CASES)

    # -- the answers, case by case --
    for title, (answer9, answerk) in EXPECTED.items():
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s 9.0.8" % title,
                      normalize(cases[title]["9.0.8"]), answer9)
        checker.check("%s kryptondb" % title,
                      normalize(cases[title]["kdb"]), answerk)

    # -- how many cases match mongod 9.0.8 word for word --
    matching = 0
    for title in order:
        if cases[title]["9.0.8"] == cases[title]["kdb"]:
            matching += 1
    checker.check("cases that match 9.0.8 word for word", matching, 26)

    # -- the claims the record's sentences rest on --
    for title, in9, ink in CLAIMS:
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s 9.0.8 claims" % title, in9 in cases[title]["9.0.8"],
                      True)
        checker.check("%s kryptondb claims" % title, ink in cases[title]["kdb"],
                      True)

    # -- the open rows the record names --
    for title, in9, ink in OPEN_ROWS:
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s 9.0.8 open row" % title, in9 in cases[title]["9.0.8"],
                      True)
        checker.check("%s kryptondb open row" % title, ink in cases[title]["kdb"],
                      True)

    # -- mongod 8.3.9 refuses the level itself --
    checker.check("8.3.9 refuses the level",
                  "err 72 InvalidOptions Validation level 'constraint' is not "
                  "supported with current FCV" in cases[
                      "create with validationLevel constraint"]["8.3.9"], True)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
