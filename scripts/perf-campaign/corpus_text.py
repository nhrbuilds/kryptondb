#!/usr/bin/env python3
"""The `$text` corpus: what a text index and a `$text` query must answer.

The differential harness (`ci_differential.py`) runs every case here against
a live mongod and against KryptonDB and compares the two answers exactly.
The corpus is written from the *behaviour* -- the assertions the repository's
own tests and probe scripts already pin -- so a rewrite of `text.rs` can be
checked by something its author did not write:

* `crates/kryptondb-server/tests/text_search.rs` -- tokenizing, stop words,
  stemming, phrases and negation, through the wire;
* `crates/kryptondb-server/tests/text_weights.rs` and `probe_text_weights.py`
  -- the weight's conversion to an int32 and the echo;
* the score formula in the header of `crates/kryptondb-core/src/text.rs`,
  every line of which was measured against a live mongod 9.0.9.

Each case owns its collection: mongod allows ONE text index per collection,
so a shared fixture could not carry two different indexes. The answer of a
case is the list of matching `_id`s with each document's `$meta`
`textScore`, in the cursor's own order, both rendered by `diff_value` -- the
score is compared bit for bit, because the score's last digit is part of the
contract.

A case that the two servers answer differently is a failure unless the
harness lists it as a deliberate one.
"""
from __future__ import annotations

from bson import Decimal128, Int64

import diff_value


DB = "diff_text"

TEXT = {"t": "text"}


def cases():
    """The case list: every case a dict with a section, a title and a body."""
    out = []

    def find(section, title, index, docs, search, weights=None, options=None,
             **body):
        """A `find` with a `$text` filter and the score projected."""
        clause = {"$search": search}
        for key in ("$language", "$caseSensitive", "$diacriticSensitive"):
            if key in body:
                clause[key] = body.pop(key)
        case = {"_section": section, "_title": title, "index": index,
                "docs": docs,
                "body": dict({"find": "@coll", "filter": {"$text": clause},
                              "projection": {"_id": 1,
                                             "score": {"$meta": "textScore"}}},
                             **body)}
        if weights is not None:
            case["weights"] = weights
        if options is not None:
            case["options"] = options
        case["ordered"] = "sort" in body
        return case

    add = out.append

    # ------------------------------------------------------------------
    # Tokenization: the delimiter set decides which tokens a value has.
    # ------------------------------------------------------------------
    section = "tokenization"
    add(find(section, "a hyphen splits the word",
             TEXT, [{"_id": 1, "t": "quick-brown fox"},
                    {"_id": 2, "t": "quick brown"}], "quick"))
    add(find(section, "a hyphenated phrase is joined with spaces",
             TEXT, [{"_id": 1, "t": "quick-brown"},
                    {"_id": 2, "t": "quick brown"}], '"quick-brown"'))
    add(find(section, "the english apostrophe does not split",
             TEXT, [{"_id": 1, "t": "don't stop"},
                    {"_id": 2, "t": "dont stop"}], "don't"))
    add(find(section, "the french apostrophe splits",
             TEXT, [{"_id": 1, "t": "l'eau vive"}, {"_id": 2, "t": "leau vive"}],
             "l'eau", options={"default_language": "french"}))
    add(find(section, "an underscore splits",
             TEXT, [{"_id": 1, "t": "foo_bar baz"},
                    {"_id": 2, "t": "foo bar"}], "foo_bar"))
    add(find(section, "a decimal point splits a number",
             TEXT, [{"_id": 1, "t": "version 8.5 shipped"},
                    {"_id": 2, "t": "version 85 shipped"}], "8.5"))
    add(find(section, "a comma splits a number",
             TEXT, [{"_id": 1, "t": "about 1,000 things"},
                    {"_id": 2, "t": "about 1000 things"}], "1000"))
    add(find(section, "unicode punctuation splits",
             TEXT, [{"_id": 1, "t": "«quoted» — dash … ellipsis"}],
             "ellipsis"))
    add(find(section, "case is folded",
             TEXT, [{"_id": 1, "t": "Quick BROWN"}], "quick"))
    add(find(section, "a token of punctuation only is no token",
             TEXT, [{"_id": 1, "t": "alpha --- bravo"}], "---"))
    add(find(section, "a value that is not a string is not indexed",
             TEXT, [{"_id": 1, "t": 42}, {"_id": 2, "t": "alpha"}], "alpha"))
    add(find(section, "an array of strings is indexed",
             TEXT, [{"_id": 1, "t": ["alpha", "bravo"]}], "bravo"))
    add(find(section, "a dotted field is indexed whole",
             {"t.sub": "text"}, [{"_id": 1, "t": {"sub": "alpha"}}], "alpha"))

    # ------------------------------------------------------------------
    # Stop words: the language's list, and the token count that leaves it out.
    # ------------------------------------------------------------------
    section = "stop-words"
    sentence = "the quick brown fox jumps over the lazy dog"
    add(find(section, "the score leaves the stop words out of the count",
             TEXT, [{"_id": 1, "t": sentence}], "fox"))
    add(find(section, "a stop word does not match",
             TEXT, [{"_id": 1, "t": sentence}], "the"))
    add(find(section, "a phrase of stop words only",
             TEXT, [{"_id": 1, "t": sentence}], '"the lazy"'))
    add(find(section, "the spanish stop list",
             TEXT, [{"_id": 1, "t": "el rápido zorro"}, {"_id": 2, "t": "la casa"}],
             "el", options={"default_language": "spanish"}))
    add(find(section, "the german stop list",
             TEXT, [{"_id": 1, "t": "der schnelle braune fuchs"}], "der", options={"default_language": "german"}))
    add(find(section, "the query language overrides the index language",
             TEXT, [{"_id": 1, "t": "el rápido zorro"}], "el",
             **{"$language": "spanish"}))
    add(find(section, "the german stemmer",
             TEXT, [{"_id": 1, "t": "schnelle schneller schnelles"}], "schnell", options={"default_language": "german"}))
    add(find(section, "the turkish casing",
             TEXT, [{"_id": 1, "t": "ISTANBUL ILIK"}], "istanbul",
             **{"$language": "turkish"}, options={"default_language": "turkish"}))
    add(find(section, "the none language has no stemmer",
             TEXT, [{"_id": 1, "t": "running runs"}], "run", options={"default_language": "none"}))
    add(find(section, "the english stemmer",
             TEXT, [{"_id": 1, "t": "running runs ran"}], "run"))
    add(find(section, "a document language override",
             TEXT, [{"_id": 1, "t": "el rápido zorro", "lang": "spanish"}], "el", options={"language_override": "lang"}))

    # ------------------------------------------------------------------
    # Diacritic folding: folded by default, kept when asked.
    # ------------------------------------------------------------------
    section = "diacritics"
    add(find(section, "a diacritic is folded by default",
             TEXT, [{"_id": 1, "t": "café"}], "cafe"))
    add(find(section, "the accented query finds the accented value",
             TEXT, [{"_id": 1, "t": "café"}], "café"))
    add(find(section, "a diacritic-sensitive query does not fold",
             TEXT, [{"_id": 1, "t": "café"}, {"_id": 2, "t": "cafe"}],
             "cafe", **{"$diacriticSensitive": True}))
    add(find(section, "a diacritic-sensitive query matches the accent",
             TEXT, [{"_id": 1, "t": "café"}], "café",
             **{"$diacriticSensitive": True}))
    add(find(section, "a non-ascii letter folds",
             TEXT, [{"_id": 1, "t": "Øre naïve Über"}], "ore"))
    add(find(section, "a folded non-ascii letter matches",
             TEXT, [{"_id": 1, "t": "Øre naïve Über"}], "naïve"))
    add(find(section, "a case-sensitive query does not fold the case",
             TEXT, [{"_id": 1, "t": "Quick brown"}], "Quick",
             **{"$caseSensitive": True}))
    add(find(section, "a case-sensitive query misses the other case",
             TEXT, [{"_id": 1, "t": "Quick brown"}], "quick",
             **{"$caseSensitive": True}))

    # ------------------------------------------------------------------
    # The score: the measured formula, and the weight converted to an int32.
    # ------------------------------------------------------------------
    section = "score"
    add(find(section, "a whole value scores the 1.1 boost",
             TEXT, [{"_id": 1, "t": "alpha"}], "alpha"))
    add(find(section, "the frequency decays",
             TEXT, [{"_id": 1, "t": "alpha alpha"}], "alpha"))
    add(find(section, "the frequency decays three times",
             TEXT, [{"_id": 1, "t": "alpha alpha alpha"}], "alpha"))
    add(find(section, "the coefficient is the term's share",
             TEXT, [{"_id": 1, "t": "alpha beta"}], "alpha"))
    add(find(section, "the coefficient over five tokens",
             TEXT, [{"_id": 1, "t": "alpha beta gamma delta epsilon"}],
             "alpha"))
    add(find(section, "a trailing space loses the boost",
             TEXT, [{"_id": 1, "t": "alpha "}], "alpha"))
    add(find(section, "a weight of five multiplies the score",
             TEXT,
             [{"_id": 1, "t": "alpha beta"}], "alpha", weights={"t": 5}))
    add(find(section, "a one-token value with a weight",
             TEXT,
             [{"_id": 1, "t": "alpha"}], "alpha", weights={"t": 5}))
    add({"_section": section,
         "_title": "an int64 weight that converts past the interval",
         "index": TEXT, "weights": {"t": Int64(2 ** 40)},
         "index_raises": True, "body": None})
    add(find(section, "a double weight truncates toward zero",
             TEXT, [{"_id": 1, "t": "alpha"}], "alpha",
             weights={"t": 2.5}))
    add(find(section, "a decimal weight rounds half to even up",
             TEXT, [{"_id": 1, "t": "alpha"}], "alpha",
             weights={"t": Decimal128("3.5")}))
    add(find(section, "a decimal weight rounds half to even down",
             TEXT, [{"_id": 1, "t": "alpha"}], "alpha",
             weights={"t": Decimal128("2.5")}))
    add(find(section, "two fields accumulate",
             {"a": "text", "b": "text"},
             [{"_id": 1, "a": "alpha", "b": "alpha"}], "alpha"))
    add(find(section, "two weighted fields accumulate",
             {"a": "text", "b": "text"},
             [{"_id": 1, "a": "alpha", "b": "alpha"}], "alpha",
             weights={"a": 2, "b": 3}))
    add(find(section, "the score sorts",
             TEXT, [{"_id": 1, "t": "alpha"},
                    {"_id": 2, "t": "alpha alpha alpha"},
                    {"_id": 3, "t": "alpha beta"}], "alpha",
             sort={"score": {"$meta": "textScore"}}))
    add(find(section, "the score sorts with an id tie-break",
             TEXT, [{"_id": 3, "t": "alpha beta"},
                    {"_id": 1, "t": "alpha beta"},
                    {"_id": 2, "t": "alpha alpha"}], "alpha",
             sort={"score": {"$meta": "textScore"}, "_id": 1}))
    add({"_section": section,
         "_title": "the projection drops the indexed field",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha", "n": 7}],
         "body": {"find": "@coll", "filter": {"$text": {"$search": "alpha"}},
                  "projection": {"t": 0}}})

    # ------------------------------------------------------------------
    # Phrase and negation parsing.
    # ------------------------------------------------------------------
    section = "phrase-and-negation"
    add(find(section, "a phrase needs its words in order",
             TEXT, [{"_id": 1, "t": "the quick brown fox"},
                    {"_id": 2, "t": "the brown quick fox"}],
             '"quick brown"'))
    add(find(section, "a phrase does not skip a word",
             TEXT, [{"_id": 1, "t": "quick jumping brown"}],
             '"quick jump brown"'))
    add(find(section, "a phrase matches at a token start",
             TEXT, [{"_id": 1, "t": "jumping"}], '"jump"'))
    add(find(section, "a phrase is not anchored at a token end",
             TEXT, [{"_id": 1, "t": "the jumping"}], '"jumping"'))
    add(find(section, "a phrase spans punctuation",
             TEXT, [{"_id": 1, "t": "quick, brown."}], '"quick brown"'))
    add(find(section, "a negated term is excluded",
             TEXT, [{"_id": 1, "t": "alpha beta"},
                    {"_id": 2, "t": "alpha gamma"}], "alpha -beta"))
    add(find(section, "a negation alone",
             TEXT, [{"_id": 1, "t": "alpha beta"},
                    {"_id": 2, "t": "alpha gamma"}], "-beta"))
    add(find(section, "a phrase and a negation",
             TEXT, [{"_id": 1, "t": "quick brown fox"},
                    {"_id": 2, "t": "quick brown dog"}],
             '"quick brown" -fox'))
    add(find(section, "an unbalanced quote",
             TEXT, [{"_id": 1, "t": "quick brown fox"}], '"quick brown'))
    add(find(section, "an escaped quote inside a phrase",
             TEXT, [{"_id": 1, "t": 'quick "brown" fox'}],
             '"quick \\"brown\\""'))
    add(find(section, "an empty search",
             TEXT, [{"_id": 1, "t": "alpha"}], ""))

    # ------------------------------------------------------------------
    # Refusals: the code and the wording of a text query mongod will not run.
    # ------------------------------------------------------------------
    section = "refusals"
    add({"_section": section, "_title": "no text index",
         "index": {"t": 1}, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll",
                  "filter": {"$text": {"$search": "alpha"}}}})
    add({"_section": section, "_title": "a search that is not a string",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll", "filter": {"$text": {"$search": 5}}}})
    add({"_section": section, "_title": "a missing search",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll", "filter": {"$text": {}}}})
    add({"_section": section, "_title": "an unknown option",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll",
                  "filter": {"$text": {"$search": "alpha", "$bogus": 1}}}})
    add({"_section": section, "_title": "a case sensitivity that is not a bool",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll",
                  "filter": {"$text": {"$search": "alpha",
                                       "$caseSensitive": "yes"}}}})
    add({"_section": section, "_title": "a language mongod does not know",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll",
                  "filter": {"$text": {"$search": "alpha",
                                       "$language": "klingon"}}}})
    add({"_section": section, "_title": "two text clauses",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll", "filter": {"$and": [
             {"$text": {"$search": "alpha"}},
             {"$text": {"$search": "beta"}}]}}})
    add({"_section": section, "_title": "a text clause inside $nor",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll",
                  "filter": {"$nor": [{"$text": {"$search": "alpha"}}]}}})
    add({"_section": section, "_title": "a natural sort beside a text search",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll",
                  "filter": {"$text": {"$search": "alpha"}},
                  "sort": {"$natural": 1}}})
    add({"_section": section, "_title": "a sort by another field",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha", "n": 1}],
         "body": {"find": "@coll",
                  "filter": {"$text": {"$search": "alpha"}},
                  "sort": {"n": 1}}})
    add({"_section": section, "_title": "a hint on the text index",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"find": "@coll",
                  "filter": {"$text": {"$search": "alpha"}},
                  "hint": "tx"}})
    add({"_section": section, "_title": "a count with a text search",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"},
                                 {"_id": 2, "t": "beta"}],
         "body": {"count": "@coll",
                  "query": {"$text": {"$search": "alpha"}}}})
    add({"_section": section, "_title": "a distinct with a text search",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha", "n": 1}],
         "body": {"distinct": "@coll", "key": "n",
                  "query": {"$text": {"$search": "alpha"}}}})
    add({"_section": section,
         "_title": "an aggregate match with a text search",
         "index": TEXT, "docs": [{"_id": 1, "t": "alpha"}],
         "body": {"aggregate": "@coll",
                  "pipeline": [{"$match": {"$text": {"$search": "alpha"}}},
                               {"$project": {"_id": 1,
                                             "s": {"$meta": "textScore"}}}],
                  "cursor": {}}})

    for number, case in enumerate(out):
        case["collection"] = "c_%03d" % number
    return out


def seed(client):
    """A fresh database: every case builds its own collection."""
    client.drop_database(DB)


def _index_spec(case):
    """The createIndexes spec a case's index names, options and weights."""
    spec = {"key": case["index"], "name": "tx"}
    spec.update(case.get("options") or {})
    if case.get("weights") is not None:
        spec["weights"] = case["weights"]
    return spec


def setup(client, case, collection):
    """The collection a case reads: its index and its documents."""
    db = client[DB]
    db.drop_collection(collection)
    db.create_collection(collection)
    if case.get("index"):
        db.command({"createIndexes": collection,
                    "indexes": [_index_spec(case)]})
    if case.get("docs"):
        db[collection].insert_many([dict(doc) for doc in case["docs"]])


def _named(body, collection):
    """The command with `@coll` replaced by the case's collection."""
    resolved = {}
    for key, value in body.items():
        resolved[key] = collection if value == "@coll" else value
    return resolved


def run(client, case):
    """One case on one server, as the harness's comparable answer."""
    collection = case["collection"]
    if case.get("index_raises"):
        return _run_index(client, case, collection)
    setup(client, case, collection)
    body = _named(case["body"], collection)
    try:
        reply = client[DB].command(body)
    except Exception as error:  # noqa: BLE001 - the refusal IS the answer
        return dict(ok=False, **diff_value.error_of(error))
    if "cursor" in reply:
        rows = []
        for doc in reply["cursor"].get("firstBatch", []):
            rows.append((doc.get("_id"),
                         diff_value.render(doc.get("score")),
                         diff_value.render(doc)))
        if not case.get("ordered"):
            rows = sorted(rows, key=lambda row: repr(row[0]))
        return {"ok": True, "answer": repr(rows)}
    return {"ok": True, "answer": diff_value.answer_of(reply)}


def _run_index(client, case, collection):
    """A case whose answer is the index creation's own refusal."""
    db = client[DB]
    db.drop_collection(collection)
    db.create_collection(collection)
    try:
        db.command({"createIndexes": collection,
                    "indexes": [_index_spec(case)]})
    except Exception as error:  # noqa: BLE001 - the refusal IS the answer
        return dict(ok=False, **diff_value.error_of(error))
    return {"ok": True, "answer": "accepted"}


def compare(left, right):
    """The two servers' answers -> (verdict, detail)."""
    return diff_value.compare(left, right)
