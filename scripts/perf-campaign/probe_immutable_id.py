#!/usr/bin/env python3
"""Measure the IMMUTABLE _ID behaviour of the write paths.

mongod lets a write touch the primary key only when the value it writes is
the value that is already stored. Every other write is refused, and the
refusal differs by path: the operator path ("Performing an update on the
path ..."), the replacement and pipeline path ("After applying the update,
the (immutable) field ... was found to have been altered to ..."), and the
upsert path. Three servers are measured side by side:
  * mongod 8.3.9 on --mongo-port (the reference server),
  * mongod 9.0.8 on --mongo9-port (the MongoDB 9.0 reference),
  * kryptondb on --kryptondb-port.

Usage:
  probe_immutable_id.py --mongo-port 27099 --mongo9-port 27100 \\
      --kryptondb-port 27199 --out results/2026-12-06/immutable-id-raw.json
"""
from __future__ import annotations

import argparse
import json

from bson import Int64
from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "immutable_id_probe"
COLL = "c"


def canon(value):
    """A BSON value rendered with its type, so int 1, long 1 and 1.0 differ."""
    if isinstance(value, dict):
        return "{" + ", ".join("%s: %s" % (k, canon(v)) for k, v in value.items()) + "}"
    if isinstance(value, bool):
        return "bool(%s)" % value
    if isinstance(value, Int64):
        return "long(%s)" % int(value)
    if isinstance(value, int):
        return "int(%s)" % value
    if isinstance(value, float):
        return "double(%s)" % value
    if isinstance(value, str):
        return "str(%s)" % value
    if value is None:
        return "null"
    if isinstance(value, list):
        return "[" + ", ".join(canon(v) for v in value) + "]"
    return repr(value)


def build_cases():
    """The measured matrix: every way a write can touch the _id."""
    out = []
    stored = [("i32", 1), ("i64", Int64(1)), ("f64", 1.0), ("str", "1"), ("doc", {"a": 1})]
    written = [("i32", 1), ("i64", Int64(1)), ("f64", 1.0), ("str", "1"),
               ("doc", {"a": 1}), ("docb", {"a": 1, "b": 2}), ("arr", [1, 2])]
    for sk, sv in stored:
        for wk, wv in written:
            out.append({"name": "set_id_%s_over_%s" % (wk, sk), "kind": "update",
                        "seed": [{"_id": sv, "x": 1}], "q": {"x": 1},
                        "u": {"$set": {"_id": wv}}})
    out.append({"name": "set_sub_new", "kind": "update", "seed": [{"_id": {"a": 1}, "x": 1}],
                "q": {"x": 1}, "u": {"$set": {"_id.b": 1}}})
    out.append({"name": "set_sub_same", "kind": "update", "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}],
                "q": {"x": 1}, "u": {"$set": {"_id.b": 2}}})
    out.append({"name": "set_sub_diff", "kind": "update", "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}],
                "q": {"x": 1}, "u": {"$set": {"_id.b": 3}}})
    out.append({"name": "set_sub_scalar", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$set": {"_id.b": 1}}})
    out.append({"name": "set_sub_scalar_str", "kind": "update", "seed": [{"_id": "1", "x": 1}],
                "q": {"x": 1}, "u": {"$set": {"_id.b": 1}}})
    out.append({"name": "unset_sub_absent", "kind": "update", "seed": [{"_id": {"a": 1}, "x": 1}],
                "q": {"x": 1}, "u": {"$unset": {"_id.b": ""}}})
    out.append({"name": "unset_sub_present", "kind": "update", "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}],
                "q": {"x": 1}, "u": {"$unset": {"_id.b": ""}}})
    out.append({"name": "unset_sub_scalar", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$unset": {"_id.b": ""}}})
    out.append({"name": "unset_id_i32", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$unset": {"_id": ""}}})
    out.append({"name": "unset_id_doc", "kind": "update", "seed": [{"_id": {"a": 1}, "x": 1}],
                "q": {"x": 1}, "u": {"$unset": {"_id": ""}}})
    out.append({"name": "rename_to_id", "kind": "update", "seed": [{"_id": 1, "a": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$rename": {"a": "_id"}}})
    out.append({"name": "rename_from_id_sub_absent", "kind": "update", "seed": [{"_id": {"a": 1}, "x": 1}],
                "q": {"x": 1}, "u": {"$rename": {"_id.b": "z"}}})
    out.append({"name": "rename_from_id_sub_present", "kind": "update", "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}],
                "q": {"x": 1}, "u": {"$rename": {"_id.b": "z"}}})
    out.append({"name": "rename_from_id_scalar", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$rename": {"_id.b": "z"}}})
    out.append({"name": "inc_zero_i32", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$inc": {"_id": 0}}})
    out.append({"name": "inc_one_i32", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$inc": {"_id": 1}}})
    out.append({"name": "inc_zero_i64", "kind": "update", "seed": [{"_id": Int64(1), "x": 1}],
                "q": {"x": 1}, "u": {"$inc": {"_id": 0}}})
    out.append({"name": "inc_one_f64", "kind": "update", "seed": [{"_id": 1.0, "x": 1}],
                "q": {"x": 1}, "u": {"$inc": {"_id": 1}}})
    out.append({"name": "inc_doc", "kind": "update", "seed": [{"_id": {"a": 1}, "x": 1}],
                "q": {"x": 1}, "u": {"$inc": {"_id": 1}}})
    out.append({"name": "mul_one_i32", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$mul": {"_id": 1}}})
    out.append({"name": "mul_two_i32", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$mul": {"_id": 2}}})
    out.append({"name": "push_scalar", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$push": {"_id": 1}}})
    out.append({"name": "addtoset_scalar", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$addToSet": {"_id": 1}}})
    for wk, wv in written:
        out.append({"name": "repl_id_%s_over_i32" % wk, "kind": "update", "seed": [{"_id": 1, "x": 1}],
                    "q": {"x": 1}, "u": {"_id": wv, "z": 1}})
    out.append({"name": "repl_no_id", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"z": 1}})
    for wk, wv in written:
        out.append({"name": "pipe_id_%s_over_i32" % wk, "kind": "update", "seed": [{"_id": 1, "x": 1}],
                    "q": {"x": 1}, "u": [{"$set": {"_id": wv}}]})
    out.append({"name": "pipe_unset_id", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": [{"$unset": "_id"}]})
    out.append({"name": "pipe_set_other", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": [{"$set": {"x": 2}}]})
    out.append({"name": "upsert_set_id", "kind": "update", "seed": [], "q": {"x": 1},
                "u": {"$set": {"_id": 7, "y": 2}}, "upsert": True})
    out.append({"name": "upsert_setoninsert_id", "kind": "update", "seed": [], "q": {"x": 1},
                "u": {"$setOnInsert": {"_id": 8}}, "upsert": True})
    out.append({"name": "upsert_conflict", "kind": "update", "seed": [], "q": {"_id": 1},
                "u": {"$set": {"_id": 2}}, "upsert": True})
    out.append({"name": "upsert_equal", "kind": "update", "seed": [], "q": {"_id": 1},
                "u": {"$set": {"_id": 1}}, "upsert": True})
    out.append({"name": "fam_set_same", "kind": "fam", "seed": [{"_id": 1, "x": 1}],
                "q": {"_id": 1}, "u": {"$set": {"_id": 1}}})
    out.append({"name": "fam_set_diff", "kind": "fam", "seed": [{"_id": 1, "x": 1}],
                "q": {"_id": 1}, "u": {"$set": {"_id": 2}}})
    out.append({"name": "fam_repl_diff", "kind": "fam", "seed": [{"_id": 1, "x": 1}],
                "q": {"_id": 1}, "u": {"_id": 2, "x": 9}})
    out.append({"name": "fam_sub_scalar", "kind": "fam", "seed": [{"_id": 1, "x": 1}],
                "q": {"_id": 1}, "u": {"$set": {"_id.b": 1}}})
    out.append({"name": "fam_repl_array", "kind": "fam", "seed": [{"_id": 1, "x": 1}],
                "q": {"_id": 1}, "u": {"_id": [1, 2], "x": 9}})
    out.append({"name": "insert_array_id", "kind": "insert", "seed": [],
                "documents": [{"_id": [1, 2], "x": 1}]})
    out.append({"name": "multi_same_and_diff", "kind": "update",
                "seed": [{"_id": 1, "x": 1}, {"_id": 2, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id": 1}}, "multi": True})
    out.append({"name": "multi_both_diff", "kind": "update",
                "seed": [{"_id": 1, "x": 1}, {"_id": 2, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id": 9}}, "multi": True})
    # The operator paths that were never measured: every modifier that can
    # write a path, applied to the _id itself.
    for op, arg in [("$min", 0), ("$max", 5), ("$bit", {"and": 1}),
                   ("$currentDate", True), ("$pop", 1), ("$pull", 1),
                   ("$pullAll", [1]), ("$setOnInsert", 9)]:
        out.append({"name": "op_%s_id" % op[1:].lower(), "kind": "update",
                    "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                    "u": {op: {"_id": arg}}})
    out.append({"name": "setoninsert_matched_id", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": {"$setOnInsert": {"_id": 9}}})
    out.append({"name": "upsert_set_id_array", "kind": "update", "seed": [],
                "q": {"x": 1}, "u": {"$set": {"_id": [1, 2], "y": 2}}, "upsert": True})
    out.append({"name": "upsert_setoninsert_id_array", "kind": "update", "seed": [],
                "q": {"x": 1}, "u": {"$setOnInsert": {"_id": [1, 2]}}, "upsert": True})
    out.append({"name": "rename_to_id_over_doc", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$rename": {"a": "_id"}}})
    out.append({"name": "rename_to_id_over_str", "kind": "update",
                "seed": [{"_id": "1", "x": 1}], "q": {"x": 1},
                "u": {"$rename": {"a": "_id"}}})
    out.append({"name": "set_id_doc_order", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id": {"b": 2, "a": 1}}}})
    out.append({"name": "set_id_doc_same", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id": {"a": 1, "b": 2}}}})
    out.append({"name": "pipe_set_id_doc_order", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": {"b": 2, "a": 1}}}]})
    out.append({"name": "pipe_addfields_id", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": [{"$addFields": {"_id": 2}}]})
    out.append({"name": "replace_id_doc_over_doc", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"_id": {"a": 1}, "z": 1}})
    out.append({"name": "insert_array_id_multi", "kind": "insert", "seed": [],
                "documents": [{"_id": 1, "x": 1}, {"_id": [1, 2], "x": 2}]})
    out.append({"name": "bulkwrite_array_id", "kind": "bulkwrite", "seed": [],
                "documents": [{"_id": [1, 2], "x": 1}]})
    out.append({"name": "upsert_conflict_f64", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": {"$set": {"_id": 1.0}}, "upsert": True})
    out.append({"name": "upsert_conflict_i64", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": {"$set": {"_id": Int64(1)}}, "upsert": True})
    out.append({"name": "upsert_conflict_setoninsert", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": {"$setOnInsert": {"_id": 2}}, "upsert": True})
    out.append({"name": "upsert_filter_id_only", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": {"$set": {"y": 2}}, "upsert": True})
    out.append({"name": "repl_id_docorder_over_doc", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}], "q": {"x": 1},
                "u": {"_id": {"b": 2, "a": 1}, "z": 1}})
    out.append({"name": "repl_id_docleaf_type", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"_id": {"a": 1.0}, "z": 1}})
    out.append({"name": "pipe_id_docleaf_type", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": {"a": 1.0}}}]})
    out.append({"name": "set_sub_leaf_type", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id.a": 1.0}}})
    # The semantic gaps the first pass left open.
    out.append({"name": "nomatch_set_id", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 99}, "u": {"$set": {"_id": 2}}})
    out.append({"name": "set_id_doc_f64leaf", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id": {"a": 1.0}}}})
    out.append({"name": "inc_sub_present", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$inc": {"_id.b": 1}}})
    out.append({"name": "inc_sub_absent", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$inc": {"_id.c": 1}}})
    out.append({"name": "min_sub_present", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$min": {"_id.b": 0}}})
    out.append({"name": "push_sub", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": [1]}, "x": 1}], "q": {"x": 1},
                "u": {"$push": {"_id.b": 1}}})
    out.append({"name": "max_id_equal", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": {"$max": {"_id": 1}}})
    out.append({"name": "min_id_equal", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": {"$min": {"_id": 1}}})
    out.append({"name": "inc_id_f64", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": {"$inc": {"_id": 1.0}}})
    out.append({"name": "push_doc_id", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$push": {"_id": 1}}})
    out.append({"name": "pull_doc_id", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$pull": {"_id": 1}}})
    out.append({"name": "pop_doc_id", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$pop": {"_id": 1}}})
    out.append({"name": "set_sub_same_exact", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id.a": 1}}})
    out.append({"name": "upsert_match_conflict", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"_id": 1},
                "u": {"$set": {"_id": 2}}, "upsert": True})
    out.append({"name": "pipe_id_f64", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": 1.0}}]})
    out.append({"name": "repl_id_docleaf_i64", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"_id": {"a": Int64(1)}, "z": 1}})
    out.append({"name": "upsert_repl_conflict", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": {"_id": 2, "z": 1}, "upsert": True})
    out.append({"name": "upsert_pipe_conflict", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": [{"$set": {"_id": 2}}], "upsert": True})
    out.append({"name": "rename_to_id_sub", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$rename": {"a": "_id.b"}}})
    # The last gaps: an operator on a sub-path of a SCALAR _id, and the
    # operators the first pass did not cover on a document _id.
    out.append({"name": "inc_sub_scalar", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": {"$inc": {"_id.b": 1}}})
    out.append({"name": "push_sub_scalar", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": {"$push": {"_id.b": 1}}})
    out.append({"name": "min_sub_scalar", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": {"$min": {"_id.b": 0}}})
    out.append({"name": "currentdate_sub", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$currentDate": {"_id.b": True}}})
    out.append({"name": "bit_sub", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$bit": {"_id.b": {"and": 1}}}})
    out.append({"name": "setoninsert_array_matched", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": {"$setOnInsert": {"_id": [1, 2]}}})
    # An array _id can never be stored (mongod refuses the insert), so
    # there is no stored array _id to write over.
    # The upsert conflict comparisons: the replacement and the pipeline
    # paths against a filter _id.
    out.append({"name": "upsert_repl_f64", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": {"_id": 1.0, "z": 1}, "upsert": True})
    out.append({"name": "upsert_pipe_f64", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": [{"$set": {"_id": 1.0}}], "upsert": True})
    out.append({"name": "upsert_repl_equal", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": {"_id": 1, "z": 1}, "upsert": True})
    out.append({"name": "upsert_pipe_equal", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": [{"$set": {"_id": 1}}], "upsert": True})
    out.append({"name": "upsert_repl_noid", "kind": "update", "seed": [],
                "q": {"_id": 1}, "u": {"z": 1}, "upsert": True})
    out.append({"name": "upsert_set_id_i64_nofilter", "kind": "update", "seed": [],
                "q": {"x": 1}, "u": {"$set": {"_id": Int64(7)}}, "upsert": True})
    out.append({"name": "noop_other_field", "kind": "update", "seed": [{"_id": 1, "x": 1}],
                "q": {"x": 1}, "u": {"$set": {"x": 1}}})
    # The paths the first pass left open, measured later (8.3.9 and 9.0.8
    # agree on every row).
    out.append({"name": "pipe_set_doc_disjoint", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": {"z": 9}}}]})
    out.append({"name": "pipe_set_doc_superset", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": {"a": 1, "z": 9}}}]})
    out.append({"name": "pipe_set_doc_same_order", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": {"a": 1, "b": 2}}}]})
    out.append({"name": "pipe_set_doc_reorder", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": {"b": 2, "a": 1}}}]})
    out.append({"name": "pipe_addfields_doc_disjoint", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": [{"$addFields": {"_id": {"z": 9}}}]})
    out.append({"name": "pipe_set_int_to_double", "kind": "update",
                "seed": [{"_id": 1, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": 1.0}}]})
    out.append({"name": "pipe_deep_merge_id", "kind": "update",
                "seed": [{"_id": {"a": {"p": 1}, "k": 1}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id": {"a": {"q": 2}}}}]})
    out.append({"name": "pipe_set_id_leaf_exists", "kind": "update",
                "seed": [{"_id": {"a": {"b": 1}}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id.a.b": 2}}]})
    out.append({"name": "pipe_set_id_sub_new", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": [{"$set": {"_id.b": 1}}]})
    out.append({"name": "pipe_merge_ordinary", "kind": "update",
                "seed": [{"_id": 1, "x": {"a": 1}}], "q": {"_id": 1},
                "u": [{"$set": {"x": {"z": 9}}}]})
    out.append({"name": "pipe_merge_ordinary_scalar", "kind": "update",
                "seed": [{"_id": 1, "x": 5}], "q": {"_id": 1},
                "u": [{"$set": {"x": {"z": 9}}}]})
    out.append({"name": "pipe_merge_ordinary_deep", "kind": "update",
                "seed": [{"_id": 1, "x": {"a": {"p": 1}, "k": 1}}], "q": {"_id": 1},
                "u": [{"$set": {"x": {"a": {"q": 2}}}}]})
    out.append({"name": "op_set_ordinary_replaces", "kind": "update",
                "seed": [{"_id": 1, "x": {"a": 1}}], "q": {"_id": 1},
                "u": {"$set": {"x": {"z": 9}}}})
    out.append({"name": "rename_to_id_b_src", "kind": "update",
                "seed": [{"_id": {"a": 1}, "b": 5, "x": 1}], "q": {"x": 1},
                "u": {"$rename": {"b": "_id.a"}}})
    out.append({"name": "rename_to_id_b_scalar", "kind": "update",
                "seed": [{"_id": 1, "b": 5, "x": 1}], "q": {"x": 1},
                "u": {"$rename": {"b": "_id.b"}}})
    out.append({"name": "rename_to_id_src_scalar", "kind": "update",
                "seed": [{"_id": 1, "b": 5, "x": 1}], "q": {"x": 1},
                "u": {"$rename": {"b": "_id"}}})
    out.append({"name": "rename_from_id_b_doc", "kind": "update",
                "seed": [{"_id": {"a": 1, "b": 2}, "x": 1}], "q": {"x": 1},
                "u": {"$rename": {"_id.b": "z"}}})
    out.append({"name": "set_id_b_new_on_doc", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id.b": 1}}})
    out.append({"name": "set_id_a_b_new", "kind": "update",
                "seed": [{"_id": {"a": {"b": 1}}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id.a.c": 1}}})
    out.append({"name": "set_id_a_scalar_leaf", "kind": "update",
                "seed": [{"_id": {"a": 5}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id.a.b": 1}}})
    out.append({"name": "unset_id_deep", "kind": "update",
                "seed": [{"_id": {"a": {"b": 1}}, "x": 1}], "q": {"x": 1},
                "u": {"$unset": {"_id.a.b": ""}}})
    out.append({"name": "op_set_id_a_b_same", "kind": "update",
                "seed": [{"_id": {"a": {"b": 1}}, "x": 1}], "q": {"x": 1},
                "u": {"$set": {"_id.a.b": 1}}})
    out.append({"name": "op_inc_id_a_new", "kind": "update",
                "seed": [{"_id": {"a": 1}, "x": 1}], "q": {"x": 1},
                "u": {"$inc": {"_id.a": 1}}})
    return out


def stored_docs(db):
    """The collection after the write, rendered with its BSON types."""
    try:
        return [canon(doc) for doc in db[COLL].find({})]
    except Exception as exc:
        return ["<unreadable: %s>" % exc]


def run_case(client, case):
    """One case, measured on one server."""
    db = client[DB]
    try:
        db.drop_collection(COLL)
    except Exception:
        pass
    for doc in case.get("seed", []):
        db[COLL].insert_one(dict(doc))
    kind = case["kind"]
    try:
        if kind == "bulkwrite":
            # bulkWrite may only be run against the admin database, with
            # the target namespace named in nsInfo.
            reply = client["admin"].command({"bulkWrite": 1,
                                             "ops": [{"insert": 0, "document": dict(case["documents"][0])}],
                                             "nsInfo": [{"ns": DB + "." + COLL}]})
        elif kind == "insert":
            reply = db.command({"insert": COLL, "documents": [dict(d) for d in case["documents"]]})
        elif kind == "fam":
            reply = db.command({"findAndModify": COLL, "query": case["q"], "update": case["u"]})
        else:
            entry = {"q": case["q"], "u": case["u"]}
            if case.get("multi"):
                entry["multi"] = True
            if case.get("upsert"):
                entry["upsert"] = True
            reply = db.command({"update": COLL, "updates": [entry]})
    except OperationFailure as exc:
        details = getattr(exc, "details", None) or {}
        return {"kind": "cmderr", "code": details.get("code"), "codeName": details.get("codeName"),
                "errmsg": details.get("errmsg"), "stored": stored_docs(db)}
    if kind == "bulkwrite":
        # The bulkWrite answer is a CURSOR: the failure of an op rides
        # in its firstBatch, not in a writeErrors array.
        batch = ((reply.get("cursor") or {}).get("firstBatch")) or []
        reply = dict(reply)
        reply["_firstBatch"] = [dict(e) for e in batch]
    errors = reply.get("writeErrors") or []
    result = {"kind": "ok" if not errors else "writeerr",
              "n": reply.get("n"), "nModified": reply.get("nModified"),
              "upserted": reply.get("upserted"),
              "firstBatch": reply.get("_firstBatch"),
              "errors": [{"code": e.get("code"), "index": e.get("index"), "errmsg": e.get("errmsg")} for e in errors]}
    if kind == "fam":
        value = reply.get("value")
        result["value"] = canon(value) if value is not None else None
    if result.get("firstBatch"):
        result["summary"] = "firstBatch=%s" % canon(result["firstBatch"])
    result["stored"] = stored_docs(db)
    return result


def summary(result):
    """One case, as the line the checker compares."""
    if result["kind"] == "cmderr":
        return "cmderr code=%s codeName=%s errmsg=%s" % (result["code"], result["codeName"], result["errmsg"])
    if result["kind"] == "writeerr":
        errs = [(e["code"], e["index"], e["errmsg"]) for e in result["errors"]]
        return "writeerr n=%s nModified=%s errs=%s" % (result["n"], result["nModified"], errs)
    batch = result.get("summary")
    if batch:
        return "ok n=%s nModified=%s upserted=%s value=%s %s" % (result["n"], result["nModified"], result["upserted"], result.get("value"), batch)
    return "ok n=%s nModified=%s upserted=%s value=%s" % (result["n"], result["nModified"], result["upserted"], result.get("value"))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--mongo-port", type=int, default=27099)
    parser.add_argument("--mongo9-port", type=int, default=27100)
    parser.add_argument("--kryptondb-port", type=int, default=27199)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    servers = [("mongo8.3.9", args.mongo_port), ("mongo9.0.8", args.mongo9_port), ("kryptondb", args.kryptondb_port)]
    cases = build_cases()
    rows = []
    for name, port in servers:
        client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port, serverSelectionTimeoutMS=8000)
        try:
            for case in cases:
                result = run_case(client, case)
                rows.append({"case": case["name"], "server": name, "result": result, "line": summary(result)})
        finally:
            client.close()
    out = {"cases": [c["name"] for c in cases], "rows": rows}
    with open(args.out, "w") as handle:
        json.dump(out, handle, indent=1, sort_keys=True)
    names = [c["name"] for c in cases]
    by = {}
    for row in rows:
        by.setdefault(row["case"], {})[row["server"]] = row["line"]
    diffs = 0
    for name in names:
        m8 = by[name]["mongo8.3.9"]
        m9 = by[name]["mongo9.0.8"]
        kdb = by[name]["kryptondb"]
        flag = "" if m8 == m9 else "  <<<8v9"
        print("%-26s M: %s%s" % (name, m8[:150], flag))
        if m9 != kdb:
            diffs += 1
            print("%-26s K: %s" % ("", kdb[:150]))
    print("cases=%d diffs=%d" % (len(names), diffs))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())