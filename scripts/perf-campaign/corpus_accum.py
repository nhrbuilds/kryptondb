#!/usr/bin/env python3
"""The accumulator corpus: `$sum`, `$avg`, `$percentile`, Welford, windows.

The differential harness (`ci_differential.py`) runs every case here against
a live mongod and against KryptonDB and compares the two answers bit for
bit. The corpus is written from the *behaviour* the repository already pins,
so a rewrite of the accumulators is checked by something its author did not
write:

* the header of `crates/kryptondb-core/src/mongo_sum.rs` -- the two lanes,
  the type-widening ladder and the compensated double sum, each rule
  measured against a live mongod 9.0.9;
* `crates/kryptondb-server/tests/group_accumulators.rs` -- the accumulators
  through the wire, on a 6,000-order corpus;
* `crates/kryptondb-server/tests/window_operators.rs` and the `window_*`
  suites -- `$setWindowFields` and its output operators;
* `scripts/probes/accumulators/probe_acc_diff.py` -- the decimal
  families, which is where the shipped binary is known to disagree.

Every answer is rendered by `diff_value`, so an int32 `6`, an int64 `6` and
a double `6.0` are three different answers, and a double is compared by its
64 bits. That is the whole point of this corpus: the widening ladder is a
contract about TYPES, and a comparison that accepted `6 == 6.0` could not
see a rewrite that broke it.

# The cases that were added to close a measured divergence

Each of these asks the question that the shipped binary answered wrongly, so a
regression fails here rather than in a bug report: the two decimal `$avg`
families, `$percentile` of a single huge decimal, a window `$stdDevPop` and
`$stdDevSamp` (including a window that holds exactly one document, whose answer
is the integer zero), a median and a percentile inside a window, documents
bounds without a `sortBy`, the rank family's width, `$bottomN`'s order, a
`$push` and a `$addToSet` over a missing field, `$mergeObjects` over a value
that is not an object, a `$group` over an empty collection, and the two
arithmetic folds that answer a double where they used to answer an integer
(`$mod` with a double operand, `$divide` inside a decimal).
"""
from __future__ import annotations

import random

from bson import Decimal128, Int64

import diff_value


DB = "diff_accum"


def _values(values):
    """The documents a case aggregates: one `x` per value, in order."""
    return [{"_id": number, "x": value} for number, value in enumerate(values)]


def group(section, title, values, spec):
    """A `$group` over one field of a list of values."""
    return {"_section": section, "_title": title, "docs": _values(values),
            "pipeline": [{"$group": {"_id": None, "v": spec}}]}


def window(section, title, docs, output, **stage):
    """A `$setWindowFields` over a list of documents."""
    body = {"output": output}
    body.update(stage)
    return {"_section": section, "_title": title,
            "docs": [dict(doc) for doc in docs],
            "pipeline": [{"$setWindowFields": body}]}


def cases():
    """The case list: every case a dict with a section, a title and a pipeline."""
    out = []
    add = out.append

    # ------------------------------------------------------------------
    # `$sum`: the type-widening ladder.
    # ------------------------------------------------------------------
    section = "$sum ladder"
    add(group(section, "small ints answer an int32",
              [1, 2, 3], {"$sum": "$x"}))
    add(group(section, "an int32 that outgrows int32 answers an int64",
              [2 ** 31 - 1, 1], {"$sum": "$x"}))
    add(group(section, "a negative int32 that outgrows int32",
              [-(2 ** 31), -1], {"$sum": "$x"}))
    add(group(section, "an int64 that still fits stays an int64",
              [Int64(2 ** 63 - 2), Int64(1)], {"$sum": "$x"}))
    add(group(section, "an int64 that runs past int64 answers a double",
              [Int64(2 ** 63 - 1), Int64(1)], {"$sum": "$x"}))
    add(group(section, "the smallest int64 stays an int64",
              [Int64(-2 ** 63)], {"$sum": "$x"}))
    add(group(section, "one int64 keeps its width",
              [Int64(7)], {"$sum": "$x"}))
    add(group(section, "a double answers a double",
              [1.5, 2.5], {"$sum": "$x"}))
    add(group(section, "an int and a double answer a double",
              [1, 2.5], {"$sum": "$x"}))
    add(group(section, "a decimal answers a decimal",
              [Decimal128("0.1"), Decimal128("0.2")], {"$sum": "$x"}))
    add(group(section, "a decimal and a double",
              [Decimal128("0.1"), 0.25], {"$sum": "$x"}))
    add(group(section, "a decimal and an int",
              [Decimal128("1.5"), 2], {"$sum": "$x"}))
    add(group(section, "no number at all answers an int32 zero",
              ["a", None], {"$sum": "$x"}))
    add(group(section, "a boolean is not a number",
              [True, True], {"$sum": "$x"}))
    add(group(section, "a non-number among numbers is ignored",
              [1, "a", 2], {"$sum": "$x"}))
    add(group(section, "the unit sum",
              [1, 2], {"$sum": 1}))

    # ------------------------------------------------------------------
    # `$sum`: the compensated lane.
    # ------------------------------------------------------------------
    section = "$sum compensated"
    add(group(section, "ten tenths answer one",
              [0.1] * 10, {"$sum": "$x"}))
    add(group(section, "three tenths keep the rounding of the inputs",
              [0.1, 0.1, 0.1], {"$sum": "$x"}))
    add(group(section, "a huge value swallows nothing",
              [1e100, 1.0, -1e100], {"$sum": "$x"}))
    add(group(section, "two ones after a huge value survive",
              [1e16, 1.0, 1.0], {"$sum": "$x"}))
    add(group(section, "a long run of small values over a large one",
              [1e15] + [1.0] * 4, {"$sum": "$x"}))
    add(group(section, "the sum of a cancelling pair",
              [1e308, 1e308, -1e308, -1e308], {"$sum": "$x"}))
    add(group(section, "a negative zero sum",
              [-0.0, 0.0], {"$sum": "$x"}))
    add(group(section, "a huge decimal sum",
              [Decimal128("1E+4000"), Decimal128("1E+4000")],
              {"$sum": "$x"}))
    add(group(section, "a decimal that cancels",
              [Decimal128("1E+4000"), Decimal128("-1E+4000")],
              {"$sum": "$x"}))

    # ------------------------------------------------------------------
    # `$avg`.
    # ------------------------------------------------------------------
    section = "$avg"
    add(group(section, "an average of ints is a double",
              [1, 2, 3], {"$avg": "$x"}))
    add(group(section, "an average of two ints is a double",
              [1, 2], {"$avg": "$x"}))
    add(group(section, "an average of int64s",
              [Int64(2 ** 40), Int64(2 ** 40 + 2)], {"$avg": "$x"}))
    add(group(section, "an average of doubles",
              [0.1, 0.2, 0.3], {"$avg": "$x"}))
    add(group(section, "an average of decimals",
              [Decimal128("0.1"), Decimal128("0.2")], {"$avg": "$x"}))
    add(group(section, "an average of a mixed decimal and double",
              [Decimal128("1"), 0.1], {"$avg": "$x"}))
    add(group(section, "an average of a single many-digit decimal",
              [Decimal128("123456.7890123456")], {"$avg": "$x"}))
    add(group(section, "an average of no number",
              ["a"], {"$avg": "$x"}))
    add(group(section, "an average that leaves a non-number out",
              [2, "a", 4], {"$avg": "$x"}))
    add(group(section, "an average of a hundred and a third",
              [1, 1, 1, 0], {"$avg": "$x"}))
    add(group(section, "an average of a negative decimal",
              [Decimal128("-518673999.74595"), Decimal128("-518673999.74595")],
              {"$avg": "$x"}))

    # ------------------------------------------------------------------
    # `$avg`: the total is carried into the division as BOTH halves of the
    # compensated pair. These two longs add to a total that needs 60 bits,
    # so the pair is (-1.1595997466578186e18, 331); halving the leading
    # double alone answers -5.797998733289093e+17 and mongod answers
    # -5.797998733289092e+17.
    # ------------------------------------------------------------------
    section = "$avg carry"
    divergent_pair = [Int64(-8993446460436439359), Int64(7833846713778621066)]
    add(group(section, "the average of the pair that showed the carry",
              divergent_pair, {"$avg": "$x"}))
    add(group(section, "the total of that pair",
              divergent_pair, {"$sum": "$x"}))
    add(group(section, "the count of that pair",
              divergent_pair, {"$sum": 1}))

    # The same shape at every count the division can take: a total of three
    # longs, of seven, and of a long run, so the divisor is not only two.
    add(group(section, "three longs whose half a double cannot hold",
              [Int64(-8993446460436439359), Int64(7833846713778621066),
               Int64(1159599746657818293)], {"$avg": "$x"}))
    add(group(section, "seven longs whose total outgrows a double",
              [Int64(-8993446460436439359), Int64(7833846713778621066),
               Int64(6004799503160661), Int64(-6004799503160660),
               Int64(1159599746657818293), Int64(-1), Int64(3)],
              {"$avg": "$x"}))
    add(group(section, "a long run around a large total",
              [Int64(-8993446460436439359), Int64(7833846713778621066)]
              + [Int64(1)] * 5, {"$avg": "$x"}))

    # A seeded sweep over the same shape: two int64s whose total needs more
    # than the 53 bits a double carries and still fits an int64, averaged.
    # Every seed draws the same pairs, so the corpus is the same on both
    # sides of every run.
    random.seed(20261212)
    for index in range(24):
        first = random.randrange(-(2 ** 63), -(2 ** 62))
        second = random.randrange(2 ** 61, 2 ** 62)
        add(group(section, "a seeded pair of longs, sweep %d" % index,
                  [Int64(first), Int64(second)], {"$avg": "$x"}))
        add(group(section, "a seeded pair of doubles, sweep %d" % index,
                  [float(first), float(second)], {"$avg": "$x"}))

    # And a seeded sweep over the decimal lane, where the total is exact and
    # the division is the decimal one: 30-digit coefficients at exponents
    # from -30 to +30, averaged two and three at a time.
    for index in range(12):
        coefficient = random.randrange(10 ** 29, 10 ** 30)
        other = random.randrange(10 ** 29, 10 ** 30)
        exponent = random.randrange(-30, 31)
        add(group(section, "a seeded decimal pair, sweep %d" % index,
                  [Decimal128("%dE%+d" % (coefficient, exponent)),
                   Decimal128("%dE%+d" % (-other, exponent + 7))],
                  {"$avg": "$x"}))
        add(group(section, "a seeded decimal triple, sweep %d" % index,
                  [Decimal128("%dE%+d" % (coefficient, exponent)),
                   Decimal128("%dE%+d" % (other, -exponent)),
                   Decimal128("0.1")], {"$avg": "$x"}))

    # ------------------------------------------------------------------
    # `$percentile` and `$median`: the true-rank tie-break.
    # ------------------------------------------------------------------
    section = "$percentile"
    ten = list(range(1, 11))
    four = [1, 2, 3, 4]
    add(group(section, "the five ranks of ten values",
              ten, {"$percentile": {"input": "$x",
                                    "p": [0.0, 0.25, 0.5, 0.75, 1.0],
                                    "method": "approximate"}}))
    add(group(section, "the five ranks of four values",
              four, {"$percentile": {"input": "$x",
                                     "p": [0.0, 0.25, 0.5, 0.75, 1.0],
                                     "method": "approximate"}}))
    add(group(section, "unequal p values on nine values",
              list(range(1, 10)),
              {"$percentile": {"input": "$x", "p": [0.1, 0.2, 0.33, 0.9],
                               "method": "approximate"}}))
    add(group(section, "a single value",
              [7], {"$percentile": {"input": "$x", "p": [0.0, 0.5, 1.0],
                                    "method": "approximate"}}))
    add(group(section, "a p of one",
              ten, {"$percentile": {"input": "$x", "p": [1.0],
                                    "method": "approximate"}}))
    add(group(section, "a p of zero",
              ten, {"$percentile": {"input": "$x", "p": [0.0],
                                    "method": "approximate"}}))
    add(group(section, "doubles keep their last digit",
              [0.1, 0.2, 0.30000000000000004],
              {"$percentile": {"input": "$x", "p": [0.5, 1.0],
                               "method": "approximate"}}))
    add(group(section, "a huge decimal",
              [Decimal128("1E+4000"), Decimal128("2E+4000")],
              {"$percentile": {"input": "$x", "p": [0.0, 0.25, 0.5],
                               "method": "approximate"}}))
    add(group(section, "a non-number is left out",
              [1, "a", 3],
              {"$percentile": {"input": "$x", "p": [0.5],
                               "method": "approximate"}}))
    add(group(section, "a p outside the unit interval",
              ten, {"$percentile": {"input": "$x", "p": [1.5],
                                    "method": "approximate"}}))
    add(group(section, "a method mongod does not know",
              ten, {"$percentile": {"input": "$x", "p": [0.5],
                                    "method": "exact"}}))
    add(group(section, "a missing method",
              ten, {"$percentile": {"input": "$x", "p": [0.5]}}))
    add(group(section, "an anonymous input",
              ten, {"$percentile": {"p": [0.5], "method": "approximate"}}))
    add(group(section, "the median of ten values",
              ten, {"$median": {"input": "$x", "method": "approximate"}}))
    add(group(section, "the median of four values",
              four, {"$median": {"input": "$x", "method": "approximate"}}))
    add(group(section, "the median of one value",
              [7], {"$median": {"input": "$x", "method": "approximate"}}))
    add(group(section, "the median of no value",
              ["a"], {"$median": {"input": "$x", "method": "approximate"}}))

    # ------------------------------------------------------------------
    # The running spread: Welford's order of operations.
    # ------------------------------------------------------------------
    section = "spread"
    add(group(section, "a population deviation over a large offset",
              [1e9 + 1, 1e9 + 2, 1e9 + 3], {"$stdDevPop": "$x"}))
    add(group(section, "a sample deviation over a large offset",
              [1e9 + 1, 1e9 + 2, 1e9 + 3], {"$stdDevSamp": "$x"}))
    add(group(section, "a population deviation over a cancelling run",
              [1e12, 1, -1e12], {"$stdDevPop": "$x"}))
    add(group(section, "a population deviation of four small values",
              [1, 2, 3, 4], {"$stdDevPop": "$x"}))
    add(group(section, "a sample deviation of four small values",
              [1, 2, 3, 4], {"$stdDevSamp": "$x"}))
    add(group(section, "a sample deviation of one value",
              [3], {"$stdDevSamp": "$x"}))
    add(group(section, "a population deviation of one value",
              [3], {"$stdDevPop": "$x"}))
    add(group(section, "a deviation of tenths",
              [0.1, 0.2, 0.3, 0.4], {"$stdDevPop": "$x"}))
    add(group(section, "a deviation of a mixed run",
              [1, 2.5, Int64(3), 4], {"$stdDevPop": "$x"}))
    add(group(section, "a deviation of no number",
              ["a"], {"$stdDevPop": "$x"}))

    # ------------------------------------------------------------------
    # `$setWindowFields`.
    # ------------------------------------------------------------------
    section = "$setWindowFields"
    rows = [{"_id": number, "a": number, "g": "p" if number < 5 else "q"}
            for number in range(1, 8)]
    add(window(section, "a documents window of two",
               rows, {"s": {"$sum": "$a", "window": {"documents": [-1, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "a range window of two",
               rows, {"s": {"$sum": "$a", "window": {"range": [-1, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "an unbounded window",
               rows, {"s": {"$sum": "$a",
                            "window": {"documents": ["unbounded", "current"]}}},
               sortBy={"a": 1}))
    add(window(section, "the default window accumulates",
               rows, {"s": {"$sum": "$a"}}, sortBy={"a": 1}))
    add(window(section, "an average over a shifted window",
               rows, {"s": {"$avg": "$a", "window": {"documents": [-2, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "a population deviation over a window",
               rows, {"s": {"$stdDevPop": "$a",
                            "window": {"documents": [-1, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "a partition restarts the window",
               rows, {"s": {"$sum": "$a", "window": {"documents": [-1, 0]}}},
               partitionBy="$g", sortBy={"a": 1}))
    add(window(section, "a median over a whole partition",
               rows, {"s": {"$median": {"input": "$a", "method": "approximate"},
                            "window": {"documents": ["unbounded", "unbounded"]}}}))
    add(window(section, "a percentile over a whole partition",
               rows, {"s": {"$percentile": {"input": "$a",
                                            "p": [0.25, 0.75],
                                            "method": "approximate"},
                            "window": {"documents": ["unbounded",
                                                     "unbounded"]}}}))
    add(window(section, "a first and a last over a window",
               rows, {"f": {"$first": "$a", "window": {"documents": [-1, 0]}},
                      "l": {"$last": "$a", "window": {"documents": [-1, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "documents bounds without a sortBy",
               rows, {"s": {"$sum": "$a", "window": {"documents": [-1, 0]}}}))
    add(window(section, "a rank over a sortBy",
               rows, {"r": {"$rank": {}}}, sortBy={"a": -1}))
    add(window(section, "a range window over duplicate values",
               [{"_id": 1, "a": 1}, {"_id": 2, "a": 1}, {"_id": 3, "a": 2}],
               {"s": {"$sum": "$a", "window": {"range": [-1, 0]}}},
               sortBy={"a": 1}))

    # ------------------------------------------------------------------
    # The window accumulators and the selection order.
    # ------------------------------------------------------------------
    section = "$setWindowFields"
    add(window(section, "a sample deviation over a window",
               rows, {"s": {"$stdDevSamp": "$a",
                            "window": {"documents": [-1, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "a deviation over the whole partition",
               rows, {"s": {"$stdDevPop": "$a"}}, sortBy={"a": 1}))
    add(window(section, "a deviation of a one-document window",
               rows, {"s": {"$stdDevPop": "$a",
                            "window": {"documents": [0, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "a deviation of an empty window",
               rows, {"s": {"$stdDevPop": "$a",
                            "window": {"documents": [-1, -1]}}},
               sortBy={"a": 1}))
    add(window(section, "a deviation of equal values in a window",
               [{"_id": index, "a": 5} for index in range(1, 4)],
               {"s": {"$stdDevPop": "$a", "window": {"documents": [-1, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "a median over a sliding window",
               rows, {"s": {"$median": {"input": "$a", "method": "approximate"},
                            "window": {"documents": [-1, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "a median over an empty window",
               rows, {"s": {"$median": {"input": "$a", "method": "approximate"},
                            "window": {"documents": [-1, -1]}}},
               sortBy={"a": 1}))
    add(window(section, "a percentile over a sliding window",
               rows, {"s": {"$percentile": {"input": "$a", "p": [0.5],
                                            "method": "approximate"},
                            "window": {"documents": [-1, 0]}}},
               sortBy={"a": 1}))
    add(window(section, "a percentile's own refusal inside a window",
               rows, {"s": {"$percentile": {"input": "$a", "p": [2.0],
                                            "method": "approximate"}}},
               sortBy={"a": 1}))
    add(window(section, "a missing percentile method inside a window",
               rows, {"s": {"$percentile": {"input": "$a", "p": [0.5]}}},
               sortBy={"a": 1}))
    add(window(section, "unbounded documents bounds without a sortBy",
               rows, {"s": {"$sum": "$a",
                            "window": {"documents": ["unbounded", "unbounded"]}}}))
    add(window(section, "range bounds without a sortBy",
               rows, {"s": {"$sum": "$a", "window": {"range": [-1, 0]}}}))
    add(window(section, "range bounds over a two-field sortBy",
               rows, {"s": {"$sum": "$a", "window": {"range": [-1, 0]}}},
               sortBy={"a": 1, "g": 1}))
    add(window(section, "a dense rank over a sortBy",
               rows, {"r": {"$denseRank": {}}}, sortBy={"a": -1}))
    add(window(section, "a rank without a sortBy",
               rows, {"r": {"$rank": {}}}))
    add(window(section, "a rank over a two-field sortBy",
               rows, {"r": {"$rank": {}}}, sortBy={"a": 1, "g": 1}))
    add(window(section, "a rank over tied values",
               [{"_id": 1, "a": 1}, {"_id": 2, "a": 1}, {"_id": 3, "a": 2}],
               {"r": {"$rank": {}}, "d": {"$denseRank": {}}}, sortBy={"a": 1}))
    add(window(section, "the document number without a sortBy",
               rows, {"r": {"$documentNumber": {}}}))
    add(window(section, "a shift without a sortBy",
               rows, {"s": {"$shift": {"output": "$a", "by": 1}}}))
    add(window(section, "a top N over a window",
               rows, {"s": {"$topN": {"n": 2, "sortBy": {"a": -1},
                                      "output": "$a"}}}, sortBy={"a": 1}))
    add(window(section, "a bottom N over a window",
               rows, {"s": {"$bottomN": {"n": 2, "sortBy": {"a": -1},
                                         "output": "$a"}}}, sortBy={"a": 1}))
    add(window(section, "a push over a missing field",
               [{"_id": 1}, {"_id": 2, "a": 1}],
               {"s": {"$push": "$a"}}, sortBy={"_id": 1}))
    add(window(section, "a merge of a value that is not an object",
               [{"_id": 1, "a": 5}],
               {"s": {"$mergeObjects": "$a"}}, sortBy={"_id": 1}))
    add(window(section, "a concatenation over a window",
               [{"_id": 1, "a": [1, 2]}, {"_id": 2, "a": [2, 3]}],
               {"s": {"$concatArrays": "$a"}}, sortBy={"_id": 1}))
    # `_set`: mongod's window `$setUnion` walks its own hash table, so the
    # order of the union differs from run to run; the case compares it as a set.
    union_case = window(section, "a set union over a window",
                        [{"_id": 1, "a": [1, 2]}, {"_id": 2, "a": [2, 3]}],
                        {"s": {"$setUnion": "$a"}}, sortBy={"_id": 1})
    union_case["_set"] = "s"
    add(union_case)
    add(window(section, "a set union of a value that is not an array",
               [{"_id": 1, "a": 5}],
               {"s": {"$setUnion": "$a"}}, sortBy={"_id": 1}))
    add(window(section, "a concatenation of a value that is not an array",
               [{"_id": 1, "a": "x"}],
               {"s": {"$concatArrays": "$a"}}, sortBy={"_id": 1}))
    add(window(section, "the first N of a window",
               rows, {"s": {"$firstN": {"n": 2, "input": "$a"}}},
               sortBy={"a": -1}))
    add(window(section, "the last N of a window",
               rows, {"s": {"$lastN": {"n": 2, "input": "$a"}}},
               sortBy={"a": -1}))
    add(window(section, "the largest N of a window",
               rows, {"s": {"$maxN": {"n": 2, "input": "$a"}}},
               sortBy={"a": 1}))
    add(window(section, "the smallest N of a window",
               rows, {"s": {"$minN": {"n": 2, "input": "$a"}}},
               sortBy={"a": 1}))

    # ------------------------------------------------------------------
    # `$group` over an empty collection, and the selection order.
    # ------------------------------------------------------------------
    section = "$group edges"
    add(group(section, "no document at all", [], {"$sum": "$x"}))
    add(group(section, "a constant _id over no document", [], {"$count": {}}))
    add(group(section, "a bottom N picks the last n in sort order",
              [3, 1, 2], {"$bottomN": {"n": 2, "sortBy": {"x": -1},
                                       "output": "$x"}}))
    add(group(section, "a top N picks the first n in sort order",
              [3, 1, 2], {"$topN": {"n": 2, "sortBy": {"x": -1}, "output": "$x"}}))
    add({"_section": section, "_title": "a push over a missing field",
         "docs": [{"_id": 1}, {"_id": 2, "x": 1}],
         "pipeline": [{"$group": {"_id": None, "v": {"$push": "$x"}}}]})
    add(group(section, "a merge of a value that is not an object",
              [1], {"$mergeObjects": "$x"}))

    # ------------------------------------------------------------------
    # The percentile corners a huge decimal and an infinity reach.
    # ------------------------------------------------------------------
    section = "$percentile"
    add(group(section, "a decimal infinity at the low end",
              [Decimal128("Infinity")],
              {"$percentile": {"input": "$x", "p": [0.0, 0.25, 0.5, 1.0],
                               "method": "approximate"}}))
    add(group(section, "a negative decimal infinity",
              [Decimal128("-Infinity")],
              {"$percentile": {"input": "$x", "p": [0.0, 0.5, 1.0],
                               "method": "approximate"}}))
    add(group(section, "a hard value beside a huge one",
              [Decimal128("5"), Decimal128("1E+4000")],
              {"$percentile": {"input": "$x", "p": [0.0, 0.5, 1.0],
                               "method": "approximate"}}))

    # ------------------------------------------------------------------
    # The arithmetic folds: the promotion rules the accumulators share.
    # ------------------------------------------------------------------
    section = "fold"
    add({"_section": section, "_title": "a modulo by an integral double",
         "docs": [{"_id": 1, "x": 1}],
         "pipeline": [{"$project": {"_id": 0, "v": {"$mod": [7, 3.0]}}}]})
    add({"_section": section, "_title": "a modulo by a long",
         "docs": [{"_id": 1, "x": 1}],
         "pipeline": [{"$project": {"_id": 0,
                                    "v": {"$mod": [7, Int64(3)]}}}]})
    add({"_section": section, "_title": "a decimal modulo by a double",
         "docs": [{"_id": 1, "x": 1}],
         "pipeline": [{"$project": {"_id": 0,
                                    "v": {"$mod": [Decimal128("7"), 3.0]}}}]})
    add({"_section": section, "_title": "a division of a decimal by four",
         "docs": [{"_id": 1, "x": 1}],
         "pipeline": [{"$project": {"_id": 0,
                                    "v": {"$divide": [Decimal128("1E+2"), 4]}}}]})
    add({"_section": section, "_title": "a subtraction of a double from a decimal",
         "docs": [{"_id": 1, "x": 1}],
         "pipeline": [{"$project": {"_id": 0,
                                    "v": {"$subtract": [Decimal128("1.5"), 0.25]}}}]})

    for number, case in enumerate(out):
        case["collection"] = "c_%03d" % number
    return out


def seed(client):
    """A fresh database: every case builds its own collection."""
    client.drop_database(DB)


def setup(client, case, collection):
    """The collection a case aggregates."""
    db = client[DB]
    db.drop_collection(collection)
    db.create_collection(collection)
    if case.get("docs"):
        db[collection].insert_many([dict(doc) for doc in case["docs"]])


def canonical_set(reply, field):
    """The rows with one field's array in a fixed order.

    A set accumulator keeps its elements in the order mongod's hash table
    walked them, and that order changes between runs -- two consecutive runs
    of mongod 9.0.9 answered `[2, 1, 3]` and `[3, 1, 2]` for the same input.
    The order of that one field is therefore not an answer any implementation
    can compare, and a case that says `_set: "<field>"` is compared with its
    items sorted by their rendered form. What the case still measures is the
    concatenation, the deduplication and the widening of the items.
    """
    cursor = reply.get("cursor") if isinstance(reply, dict) else None
    if not isinstance(cursor, dict):
        return []
    rows = []
    for row in cursor.get("firstBatch", []):
        if isinstance(row, dict) and isinstance(row.get(field), list):
            row = dict(row)
            row[field] = sorted(row[field], key=diff_value.render)
        rows.append(diff_value.render(row))
    return rows


def run(client, case):
    """One case on one server, as the harness's comparable answer."""
    collection = case["collection"]
    setup(client, case, collection)
    try:
        reply = client[DB].command({"aggregate": collection,
                                    "pipeline": case["pipeline"],
                                    "cursor": {}})
    except Exception as error:  # noqa: BLE001 - the refusal IS the answer
        return dict(ok=False, **diff_value.error_of(error))
    if case.get("_set"):
        return {"ok": True, "answer": repr(canonical_set(reply, case["_set"]))}
    return {"ok": True, "answer": repr(diff_value.cursor_rows(reply))}


def compare(left, right):
    """The two servers' answers -> (verdict, detail)."""
    return diff_value.compare(left, right)
