#!/usr/bin/env python3
"""An answer, rendered so that two servers' answers can be compared bit for bit.

The differential compares what the two servers ANSWER, not what they print.
Two answers that print the same can still be different answers:

* a text score of `0.5833333333333334` and one of `0.5833333333333335` are
  two different doubles, and a score of `-0.0` is not `0.0`;
* an int32 `1`, an int64 `1` and a double `1.0` are three different BSON
  values of three different types, and a group's `$sum` answering the wrong
  one of them is a divergence;
* two decimal128 values print alike and hold different digits.

`render` therefore spells out the BSON type and the exact content of every
value: doubles and decimals by their bits, integers by their width, strings
by their code points. `cursor_rows` and `answer_of` return the same shape
for both servers, and `error_of` returns a refusal the same way.
"""
from __future__ import annotations

import struct

from bson import Binary, Code, DatetimeMS, Decimal128, Int64, MaxKey, MinKey
from bson import ObjectId, Regex, Timestamp


def f64_bits(value: float) -> str:
    """A double's 64 bits, so NaN, -0.0 and a last-digit difference show."""
    return struct.pack(">d", value).hex()


def render(value) -> str:
    """One BSON value, as a string that names its type and keeps every bit."""
    if isinstance(value, bool):
        return "bool:%s" % ("true" if value else "false")
    if isinstance(value, Int64):
        return "i64:%d" % value
    if isinstance(value, int):
        if -(2 ** 31) <= value < 2 ** 31:
            return "i32:%d" % value
        return "i64:%d" % value
    if isinstance(value, float):
        return "f64:%s" % f64_bits(value)
    if isinstance(value, Decimal128):
        return "dec:%s" % value.bid.hex()
    if value is None:
        return "null"
    if isinstance(value, str):
        return "str:%r" % value
    if isinstance(value, (bytes, Binary)):
        return "bin:%s" % bytes(value).hex()
    if isinstance(value, ObjectId):
        return "oid:%s" % value.binary.hex()
    if isinstance(value, Timestamp):
        return "ts:%d:%d" % (value.time, value.inc)
    if isinstance(value, Regex):
        return "re:%r:%r" % (value.pattern, value.flags)
    if isinstance(value, Code):
        return "code:%r" % value
    if isinstance(value, MinKey):
        return "minKey"
    if isinstance(value, MaxKey):
        return "maxKey"
    if isinstance(value, dict):
        # The key order of a document is part of the document: `$group`
        # answers its fields in the order the pipeline named them.
        return "doc{%s}" % ",".join(
            "%s:%s" % (key, render(value[key])) for key in value)
    if isinstance(value, (list, tuple)):
        return "[%s]" % ",".join(render(item) for item in value)
    if isinstance(value, DatetimeMS):
        return "date:%d" % int(value)
    return "%s:%r" % (type(value).__name__, value)


def render_document(document) -> str:
    """A whole document, in its own field order."""
    return render(document) if document is not None else "none"


def cursor_rows(reply) -> list:
    """The documents of a cursor reply, as rendered strings."""
    cursor = reply.get("cursor") if isinstance(reply, dict) else None
    if not isinstance(cursor, dict):
        return []
    return [render(doc) for doc in cursor.get("firstBatch", [])]


def answer_of(reply, keys=("n", "values", "ok")):
    """A command's non-cursor answer: the fields that carry the answer."""
    return render(dict((key, reply[key]) for key in keys if key in reply))


def error_of(error) -> dict:
    """A refusal, as the three things mongod's contract names."""
    details = getattr(error, "details", None)
    if isinstance(details, dict):
        return {"code": getattr(error, "code", None),
                "codeName": details.get("codeName"),
                "errmsg": details.get("errmsg")}
    return {"code": getattr(error, "code", None),
            "codeName": None,
            "errmsg": str(details)}


def describe(run) -> str:
    """One side's outcome, for a failure line."""
    if run.get("ok"):
        return "ok %s" % (run.get("answer"),)
    return "code=%s errmsg=%s" % (run.get("code"), run.get("errmsg"))


def compare(left, right):
    """The two outcomes -> (verdict, detail).

    The verdicts are the ones the rest of the harness uses: `agree`, or a
    refusal on one side only (`one-refuses`), a different refusal
    (`refuses-differ`), or two answers (`values-differ`).
    """
    if left.get("ok") and right.get("ok"):
        if left.get("answer") == right.get("answer"):
            return "agree", "the same answer"
        return ("values-differ",
                "mongod %s / kryptondb %s" % (left.get("answer"),
                                              right.get("answer")))
    if not left.get("ok") and not right.get("ok"):
        same = (left.get("code") == right.get("code")
                and left.get("errmsg") == right.get("errmsg"))
        if same:
            return "agree", "the same refusal"
        return ("refuses-differ",
                "mongod %s / kryptondb %s" % (describe(left), describe(right)))
    return ("one-refuses",
            "mongod %s / kryptondb %s" % (describe(left), describe(right)))
