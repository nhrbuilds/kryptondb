#!/usr/bin/env python3
"""Per-feature parity profile: what each parity feature costs, used and unused.

§6.6 of the plan asks three questions for every parity feature:

  1. What does the feature COST when an agent actually uses it?
  2. What does the feature COST IMPOSED when the agent does NOT use it —
     i.e. does having the machinery attached (an index, a validator, a
     collation) slow down the common path that never touches it?
  3. Is the feature on a path agents realistically run?

This script answers 1 and 2 with numbers, against a running server. It
answers neither with a guess: question 3 is a judgement, and it stays in
the document, not in the measurement.

PAIR DESIGN. A pair is only meaningful if the two sides differ in the
FEATURE and in nothing else. Three rules follow, and every row below is
built to obey them:

  * Same index treatment on both sides. A pair that compares an indexed
    scan with an unindexed one measures the INDEX, not the feature. So
    the rows that need an unindexed scan (dec128, expression) run against
    `c_flat`, a twin collection with identical documents and NO
    secondary indexes; the rows that need an index (text, geo) run
    against `c`, which has one.
  * Same match count. Both sides of a pair match the same number of
    documents, so neither window does more matching work than the other.
    Every row records the matched count, so an unequal pair is VISIBLE
    rather than hidden.
  * Same mechanism. Both sides use the same kind of request.

TWO ROWS DO MORE WORK ON THE USED SIDE, AND SAY SO: the `aggregation`
row adds a `$project` and a `$group`, and the `geo` row's `$geoNear`
also sorts every document it returns. Their used/unused gap is therefore
NOT a feature cost — it is the cost of that extra work. They are
reported for the shape of the work, not as a trim signal.

WHAT IS INSIDE THE TIMED WINDOW. Only SERVER work. Every timed call is a
`$count`-shaped request whose result is one small document, so the window
does not include pymongo decoding and materialising thousands of
documents on the client. An earlier shape of this script timed
`list(coll.find(...))`, where the client-side decode was IDENTICAL on both
sides of a pair and therefore diluted the very difference the table
exists to show.

DECISION PROTOCOL (the plan's, §6.6): this script produces numbers only.
A trim candidate is one that is measurably costly ON A PATH AGENTS USE
**and** not required by a driver or ORM agents realistically run. Cost
alone is never sufficient — a driver that gets a wrong answer is worse
than one that gets an error. Nothing is removed in this phase; the owner
decides each trim.

The run is repeated and the MEDIAN is reported: a single run on this host
has been seen to vary by a factor of two between consecutive runs, so a
single number here would be noise dressed up as a measurement.

Usage:
  python scripts/perf-campaign/parity_profile.py \
      --uri "mongodb://127.0.0.1:27199/?directConnection=true" \
      --out scripts/perf-campaign/results/2026-12-05/parity-profile.json
"""

from __future__ import annotations

import argparse
import json
import statistics
import time
from pathlib import Path

try:
    from pymongo import MongoClient
except ImportError as error:  # pragma: no cover - depends on local environment
    raise SystemExit("Install PyMongo 4.x: python -m pip install pymongo") from error

from bson import Decimal128

import host_budget

DB = "profile"
COLL = "c"          # twin WITH the secondary indexes (text, 2dsphere)
FLAT = "c_flat"     # twin WITHOUT any secondary index (unindexed scans)
DOCS = 20_000
REPEATS = 5
ITERATIONS = 20


def documents(docs: int) -> list[dict]:
    return [
        {
            "_id": i,
            "i": i,
            "s": f"alpha beta word{i % 977}",
            "d": float(i),
            "dec": Decimal128(f"{i}.25"),
            "loc": {"type": "Point", "coordinates": [i % 180, i % 90]},
            "nested": {"n": i % 100, "tags": ["x", "y"]},
        }
        for i in range(docs)
    ]


def seed(client: MongoClient, docs: int) -> None:
    """Build the identical document sets the pairs are measured on."""
    client.drop_database(DB)
    db = client[DB]
    rows = documents(docs)
    for name in (COLL, FLAT):
        db[name].insert_many(rows, ordered=False)
    db[COLL].create_index([("i", 1)], name="i_1")
    db[COLL].create_index([("s", "text")], name="s_text")
    db[COLL].create_index([("loc", "2dsphere")], name="loc_2dsphere")


def measure(fn, repeats: int = REPEATS) -> dict:
    """Median-of-repeats seconds per call, plus the per-call microseconds.

    A feature the server does not implement raises here; that is recorded
    as an error, not as a crash, so one missing feature does not cost the
    whole table.
    """
    try:
        fn()  # warm up: first-call costs (plan caches, index builds) are not the feature's cost
        samples = []
        for _ in range(repeats):
            start = time.perf_counter()
            for _ in range(ITERATIONS):
                fn()
            samples.append((time.perf_counter() - start) / ITERATIONS)
    except Exception as error:  # noqa: BLE001 - the failure IS the measurement
        return {"error": f"{type(error).__name__}: {error}"}
    median = statistics.median(samples)
    return {
        "us_per_op": round(median * 1e6, 1),
        "min_us": round(min(samples) * 1e6, 1),
        "max_us": round(max(samples) * 1e6, 1),
        "samples": len(samples),
    }


def count_pipeline(collection, match: dict, extra: list | None = None) -> int:
    """A `$match` (+ optional stages) ending in `$count`: server-side only."""
    stages = ([{"$match": match}] if match else []) + (extra or []) + [{"$count": "n"}]
    out = list(collection.aggregate(stages))
    return out[0]["n"] if out else 0


def plan_summary(db, coll: str, match: dict) -> str:
    """A best-effort one-line plan summary, so a row's plan is on record.

    Not a parse of mongod's explain grammar — just enough to show whether
    the query was served by an index scan or a collection scan, which is
    the property the pair design depends on.
    """
    try:
        explained = db.command(
            "explain", {"find": coll, "filter": match}, verbosity="queryPlanner"
        )
    except Exception as error:  # noqa: BLE001 - the plan is a nicety, not the measurement
        return f"explain unavailable: {type(error).__name__}"
    if isinstance(explained, dict):
        query = explained.get("queryPlanner", explained)
        stage = query.get("winningPlan", {}) if isinstance(query, dict) else {}
        if isinstance(stage, dict):
            name = stage.get("stage") or stage.get("inputStage", {}).get("stage")
            if name:
                return str(name)
    return "unknown"


def row(name: str, what: str, used_fn, unused_fn, repeats: int, *, plan: str | None = None,
        matched: tuple | None = None) -> dict:
    """One feature row: the used side, the unused twin, and the evidence."""
    entry = {
        "what": what,
        "used": measure(used_fn, repeats),
        "unused": measure(unused_fn, repeats),
    }
    if plan:
        entry["plan"] = plan
    if matched:
        entry["matched_used"], entry["matched_unused"] = matched
    return entry


def profile(client: MongoClient, repeats: int) -> dict:
    db = client[DB]
    coll = db[COLL]
    flat = db[FLAT]
    out: dict = {
        "docs": db[COLL].count_documents({}),
        "mechanism": "server-side $count; no client decode inside the timed window",
        "indexes": {
            COLL: ["i_1", "s_text", "loc_2dsphere"],
            FLAT: [],
        },
        "features": {},
    }

    # --- baseline: a plain indexed range scan, the shape most agents run.
    out["features"]["baseline_indexed_scan"] = {
        "what": "an $match on the indexed int field — the plainest agent query",
        "plan": plan_summary(db, COLL, {"i": {"$gte": DOCS // 2}}),
        "used": measure(
            lambda: count_pipeline(coll, {"i": {"$gte": DOCS // 2}}), repeats
        ),
    }

    # --- expression.rs: a $expr filter versus the plain filter it replaces.
    # Unindexed on both sides (c_flat), and both sides match the same
    # documents, so the only difference is $expr itself.
    out["features"]["expression"] = row(
        "expression",
        "$expr versus the plain filter it replaces (same result size, both unindexed)",
        lambda: count_pipeline(flat, {"$expr": {"$gte": ["$i", DOCS // 2]}}),
        lambda: count_pipeline(flat, {"i": {"$gte": DOCS // 2}}),
        repeats,
        plan=plan_summary(db, FLAT, {"i": {"$gte": DOCS // 2}}),
        matched=(
            count_pipeline(flat, {"$expr": {"$gte": ["$i", DOCS // 2]}}),
            count_pipeline(flat, {"i": {"$gte": DOCS // 2}}),
        ),
    )

    # --- aggregation.rs: a real pipeline versus a one-stage pipeline.
    out["features"]["aggregation"] = row(
        "aggregation",
        "a $match/$project/$group pipeline versus a one-stage $match pipeline",
        lambda: count_pipeline(
            coll,
            {"i": {"$gte": DOCS // 2}},
            [
                {"$project": {"bucket": {"$mod": ["$i", 10]}, "_id": 0}},
                {"$group": {"_id": "$bucket", "n": {"$sum": 1}}},
            ],
        ),
        lambda: count_pipeline(coll, {"i": {"$gte": DOCS // 2}}),
        repeats,
        plan=plan_summary(db, COLL, {"i": {"$gte": DOCS // 2}}),
        matched=(
            count_pipeline(
                coll,
                {"i": {"$gte": DOCS // 2}},
                [
                    {"$project": {"bucket": {"$mod": ["$i", 10]}, "_id": 0}},
                    {"$group": {"_id": "$bucket", "n": {"$sum": 1}}},
                ],
            ),
            count_pipeline(coll, {"i": {"$gte": DOCS // 2}}),
        ),
    )

    # --- dec128.rs: a Decimal128 field versus the identical int field.
    # Unindexed on both sides (c_flat), same thresholds, same documents.
    out["features"]["dec128"] = row(
        "dec128",
        "a range filter on a Decimal128 field versus the identical int field "
        "(both unindexed, same documents matched)",
        lambda: count_pipeline(flat, {"dec": {"$gte": Decimal128("5000.25")}}),
        lambda: count_pipeline(flat, {"i": {"$gte": 5000}}),
        repeats,
        plan=plan_summary(db, FLAT, {"i": {"$gte": 5000}}),
        matched=(
            count_pipeline(flat, {"dec": {"$gte": Decimal128("5000.25")}}),
            count_pipeline(flat, {"i": {"$gte": 5000}}),
        ),
    )

    # --- geo.rs: $geoNear versus the plain scan.
    # No maxDistance: $geoNear then returns every document, so it matches
    # the same count as the plain scan and the difference is the distance
    # computation and the ordering it imposes.
    out["features"]["geo"] = row(
        "geo",
        "$geoNear (no distance limit) versus a plain $match on the same collection",
        lambda: count_pipeline(
            coll,
            {},
            [
                {
                    "$geoNear": {
                        "near": {"type": "Point", "coordinates": [10, 10]},
                        "distanceField": "d",
                        "spherical": True,
                    }
                }
            ],
        ),
        lambda: count_pipeline(coll, {"i": {"$gte": 0}}),
        repeats,
        matched=(
            count_pipeline(
                coll,
                {},
                [
                    {
                        "$geoNear": {
                            "near": {"type": "Point", "coordinates": [10, 10]},
                            "distanceField": "d",
                            "spherical": True,
                        }
                    }
                ],
            ),
            count_pipeline(coll, {"i": {"$gte": 0}}),
        ),
    )

    # --- text.rs: $text search versus an equality scan on the same field.
    # A RARE term, so both sides match the same ~20 documents: a common
    # term ("alpha" is in every document) would make the text side match
    # 20,000 documents and the equality side 21, and the two windows would
    # not be comparable.
    out["features"]["text"] = row(
        "text",
        "$text search for a rare term versus an equality scan on the same term",
        lambda: count_pipeline(coll, {"$text": {"$search": "word199"}}),
        lambda: count_pipeline(coll, {"s": "alpha beta word199"}),
        repeats,
        plan=plan_summary(db, COLL, {"s": "alpha beta word199"}),
        matched=(
            count_pipeline(coll, {"$text": {"$search": "word199"}}),
            count_pipeline(coll, {"s": "alpha beta word199"}),
        ),
    )

    # --- json_schema.rs: a validating insert versus an unvalidated one.
    validator = {
        "$jsonSchema": {
            "bsonType": "object",
            "required": ["i", "s"],
            "properties": {"i": {"bsonType": "int"}, "s": {"bsonType": "string"}},
        }
    }
    try:
        db.drop_collection("v")
        db.drop_collection("p")
        validated = db.create_collection("v", validator=validator)
        plain = db.create_collection("p")
    except Exception as error:  # noqa: BLE001 - recorded, not fatal
        out["features"]["json_schema"] = {
            "what": "an insert into a validated collection versus an unvalidated twin",
            "error": f"could not create the validated collections: {type(error).__name__}: {error}",
        }
        return out

    counter = {"n": 0}

    def validated_insert() -> None:
        counter["n"] += 1
        validated.insert_one({"_id": counter["n"], "i": counter["n"], "s": "beta"})

    def plain_insert() -> None:
        counter["n"] += 1
        plain.insert_one({"_id": counter["n"], "i": counter["n"], "s": "beta"})

    out["features"]["json_schema"] = {
        "what": "an insert into a validated collection versus an unvalidated twin",
        "used": measure(validated_insert, repeats),
        "unused": measure(plain_insert, repeats),
    }

    # --- collation.rs: a collated comparison versus the binary one.
    out["features"]["collation"] = {
        "what": "a $match with a non-simple collation versus the same $match without one",
        "used": measure(
            lambda: coll.count_documents(
                {"s": "alpha beta word1"}, collation={"locale": "en", "strength": 3}
            ),
            repeats,
        ),
        "unused": measure(
            lambda: coll.count_documents({"s": "alpha beta word1"}), repeats
        ),
        "matched_used": coll.count_documents(
            {"s": "alpha beta word1"}, collation={"locale": "en", "strength": 3}
        ),
        "matched_unused": coll.count_documents({"s": "alpha beta word1"}),
    }

    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--uri", default="mongodb://127.0.0.1:27199/?directConnection=true"
    )
    parser.add_argument("--docs", type=int, default=DOCS)
    parser.add_argument("--repeats", type=int, default=REPEATS)
    parser.add_argument("--out", type=Path)
    host_budget.add_arguments(parser)
    args = parser.parse_args()

    # This harness is single-threaded, but it is still pinned and the
    # machine is still checked: a busy host would put noise into every row.
    _, _, budget_line = host_budget.start(args, need_mb=512)

    client = MongoClient(args.uri, serverSelectionTimeoutMS=10000)
    try:
        seed(client, args.docs)
        result = profile(client, args.repeats)
        result["host_budget"] = budget_line
        result["host_load_at_end"] = host_budget.load_after()
    finally:
        client.close()

    print(json.dumps(result, indent=2, sort_keys=True))
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
