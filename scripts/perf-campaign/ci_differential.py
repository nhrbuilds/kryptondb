#!/usr/bin/env python3
"""The CI differential job: mongod and KryptonDB must answer the same.

The roadmap's Tier 3 asks for "a mongod differential job" -- a CI job that
touches mongod and fails on any semantic difference. This is it.

It reuses the repository's own probes -- the case lists and the comparison
rules the records already use -- so CI and the records cannot drift:

* `probe_backlog_matrix` -- the 86-case matrix: values, BSON types, refusals;
* `probe_date_formats` -- 131 date strings, two operators;
* `corpus_text` -- a text index and a `$text` query: tokenizing, stop words,
  diacritic folding, the score and the weighted fields' int32 conversion,
  phrases and negation, and the refusals;
* `corpus_geo` -- the geospatial surface: planar and great-circle distances
  in metres and radians, the near family, containment and intersection, the
  antimeridian and the ring's winding, and the refusals of a query and of a
  write;
* `corpus_accum` -- the accumulators: `$sum`'s widening ladder and its
  compensated lane, `$avg`, `$percentile`/`$median`, the running spread, and
  `$setWindowFields`.

The corpus is 74 text cases, 73 geospatial cases and 199 accumulator cases,
each on its own collection (`$text` remains one index per collection, so the
text cases could share none). A full run -- the two existing probes and the
three new corpora, 694 cases -- takes about 5 s against a loopback mongod,
which is what makes it usable as a gate on every wave.

# The comparison

Every corpus answers the same three questions about a case: what the server
returned (`diff_value.render`, which spells out the BSON type and keeps every
bit of a double and of a decimal), what it refused (code and message), or
both. Two answers agree only when they are equal as *rendered*, so an int32
`1` and a double `1.0` are a divergence, and so are two text scores that
differ in the last bit. A case that answers a SET (`$geoWithin`,
`$geoIntersects`) is compared as a set, because the order of a containment
scan is not part of mongod's contract; every other case is compared in the
order it returned.

# The two lists of differences

`DELIBERATE` holds the differences that cannot be closed, because the two
servers are measuring different things (a random number, the wall clock, the
storage engine's accounting); each entry names its reason and the record
that explains it.

`KNOWN_GAP` holds the differences that are this repository's own: a case
where KryptonDB's shipped answer is wrong, recorded rather than papered
over, so that a rewrite has to close it and so that a green run cannot be
mistaken for it having been closed. A listed case that starts AGREEING is
reported as a note, because then the entry has to come out of the list.

Usage:
  ci_differential.py --mongod-port 27117 --kryptondb-port 27118
  ci_differential.py --mongod-port 27117 --kryptondb-port 27118 --only geo
"""
import argparse
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from pymongo import MongoClient

import corpus_accum
import corpus_geo
import corpus_text
import probe_backlog_matrix as blm
import probe_date_formats as pdf


# The fields that name the SERVER or the SESSION, not the data. mongod
# answers with them; KryptonDB cannot, and a difference there measures the
# machine, not the software.
SERVER_FIELDS = ("$clusterTime", "operationTime", "opTime", "electionId",
                 "commitQuorum", "oidMachine", "host", "localTime", "uuid")


# The divergences the records name as DELIBERATE, with the reason. Each one is
# a difference that cannot be closed, because the two servers are measuring
# different things. Each one is recorded here with its reason.
DELIBERATE = {
    # a random number: the two servers cannot agree by construction
    "research-9.0 2 | expression $rand":
        "a random value",
    # the wall clock: the two servers read it a moment apart
    "research-9.0 2 | expression $currentDate":
        "the wall clock",
    # mongod's WiredTiger allocates in 4 KiB blocks; KryptonDB is in-memory
    "research-9.0 5 | $collStats storageSize and totalIndexSize (engine accounting)":
        "the storage engine's own accounting",
    # the latency counters are the server's own history
    "research-9.0 5 | $collStats latencyStats types":
        "the server's own latency counters",
    # the operations running on the machine at that moment
    "research-9.0 6 | $currentOp on admin":
        "the operations running on the machine",
    # mongod lists every database on the host; KryptonDB only its own
    "research-9.0 6 | $listClusterCatalog on admin":
        "every database on the host",
    "research-9.0 6 | $listCatalog on admin":
        "every database on the host",
    # mongod orders the documents of a tie by its index's internal order,
    # which no other implementation can reproduce (probe_geo_near.py measures
    # it). The geospatial corpus
    # therefore pins its points at distinct distances, and the one case that
    # does put two documents at the same place compares them as a SET.
}


# The differences that are this repository's own, recorded so that a rewrite
# has to close them. Each one is a case where the SHIPPED KryptonDB answers
# something mongod does not; the reason names what the answer should be.
KNOWN_GAP = {
    "containment | $geoIntersects a LineString over points":
        "known gap: a point on a LineString is not reported as intersecting. "
        "KryptonDB matches only at a vertex; mongod also matches a point on "
        "the interior, but only inside one S2 cube face -- on an equatorial "
        "arc one degree either side of the midpoint it matches at longitudes "
        "0-135 and not from 136 east, and off the equator not at all. The "
        "cover is a property of mongod's cells, not of the geometry, so "
        "reproducing it means reproducing that cover",
}


def connect(port):
    client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port,
                         serverSelectionTimeoutMS=5000)
    client.admin.command("ping")
    return client


def strip_server_fields(value):
    """Drop the fields that name the server or the session."""
    if isinstance(value, dict):
        return dict((k, strip_server_fields(v)) for k, v in value.items()
                    if k not in SERVER_FIELDS)
    if isinstance(value, list):
        return [strip_server_fields(v) for v in value]
    return value


def check_backlog(mongo, kdb):
    """The 86-case matrix: every case, compared value by value."""
    failures = []
    count = 0
    excused = {"deliberate": 0, "known-gap": 0}
    for case in blm.cases():
        count += 1
        left = strip_server_fields(blm.run(mongo, case))
        right = strip_server_fields(blm.run(kdb, case))
        verdict, detail = blm.compare(left, right, case.get("focus"),
                                   bool(case.get("order_not_specified")),
                                   case.get("sort_key"))
        title = case["_section"] + " | " + case["_title"]
        if verdict == "agree":
            continue
        if title in DELIBERATE:
            excused["deliberate"] += 1
            continue
        failures.append((title, verdict, detail))
    return failures, count, excused


def check_dates(mongo, kdb):
    """131 date strings, two operators, against the mongod in CI."""
    failures = []
    count = 0
    excused = {"deliberate": 0, "known-gap": 0}
    left_db = mongo["probedateformats"]
    right_db = kdb["probedateformats"]
    for text in pdf.DATE_STRINGS:
        for op, spec in (("$toDate", {"$toDate": text}),
                          ("$dateFromString",
                           {"$dateFromString": {"dateString": text}})):
            count += 1
            left = pdf.answer(left_db, spec)
            right = pdf.answer(right_db, spec)
            if left != right:
                title = "%s | %r" % (op, text)
                failures.append((title, "values-differ",
                                 "mongod %s / kryptondb %s" % (left, right)))
    return failures, count, excused


def check_corpus(corpus, mongo, kdb):
    """One corpus module: every case, both servers, the corpus's own rule.

    A case the two servers answer differently fails the job unless its title
    is in `DELIBERATE` or in `KNOWN_GAP`. A case in either list that now
    AGREES is returned as a note: the entry has gone stale.
    """
    failures = []
    closed = []
    count = 0
    excused = {"deliberate": 0, "known-gap": 0}
    for case in corpus.cases():
        count += 1
        title = case["_section"] + " | " + case["_title"]
        left = corpus.run(mongo, case)
        right = corpus.run(kdb, case)
        verdict, detail = corpus.compare(left, right)
        if verdict == "agree":
            if title in DELIBERATE or title in KNOWN_GAP:
                closed.append(title)
            continue
        if title in DELIBERATE:
            excused["deliberate"] += 1
            continue
        if title in KNOWN_GAP:
            excused["known-gap"] += 1
            continue
        failures.append((title, verdict, detail))
    return failures, count, excused, closed


def every_title():
    """The title of every case the harness runs, in one set."""
    titles = set()
    for case in blm.cases():
        titles.add(case["_section"] + " | " + case["_title"])
    import probe_date_formats as _pdf
    for text in _pdf.DATE_STRINGS:
        for op in ("$toDate", "$dateFromString"):
            titles.add("%s | %r" % (op, text))
    for corpus in (corpus_text, corpus_geo, corpus_accum):
        for case in corpus.cases():
            titles.add(case["_section"] + " | " + case["_title"])
    return titles


def stale_keys():
    """The keys of the two lists that name no case any more."""
    known = every_title()
    dead = []
    for table in (DELIBERATE, KNOWN_GAP):
        for title in table:
            if title not in known:
                dead.append(title)
    return dead


CHECKS = (
    ("backlog", check_backlog, None),
    ("dates", check_dates, None),
    ("text", None, corpus_text),
    ("geo", None, corpus_geo),
    ("accum", None, corpus_accum),
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--mongod-port", type=int, default=27117)
    parser.add_argument("--kryptondb-port", type=int, default=27118)
    parser.add_argument("--only", default=None,
                        help="a comma separated subset of: %s"
                             % (",".join(name for name, _, _ in CHECKS),))
    args = parser.parse_args()

    wanted = None
    if args.only:
        wanted = set(part.strip() for part in args.only.split(","))
        unknown = wanted - set(name for name, _, _ in CHECKS)
        if unknown:
            parser.error("unknown check(s): %s" % (",".join(sorted(unknown)),))

    dead = stale_keys()
    if dead:
        print("FAILED: %d listed case(s) no longer exist" % len(dead))
        for title in dead:
            print("  %s" % title)
        return 1

    mongo = connect(args.mongod_port)
    kdb = connect(args.kryptondb_port)
    failures = []
    closed = []
    timings = []
    try:
        if wanted is None or "backlog" in wanted or "dates" in wanted:
            # the probes' own fixtures: the collections, the documents and the
            # indexes the cases read. The database is dropped first: the
            # matrix seeds a time-series collection, and mongod refuses to drop
            # `system.views` while one is present, so a second run against the
            # same server would otherwise fail before the first case.
            for client in (mongo, kdb):
                client.drop_database(blm.DB)
                blm.seed(client)
                blm.setup_extra(client)
        for name, check, corpus in CHECKS:
            if wanted is not None and name not in wanted:
                continue
            if corpus is not None:
                for client in (mongo, kdb):
                    corpus.seed(client)
            started = time.perf_counter()
            gone = []
            if corpus is None:
                found, count, excused = check(mongo, kdb)
            else:
                found, count, excused, gone = check_corpus(corpus, mongo, kdb)
            elapsed = time.perf_counter() - started
            timings.append((name, count, elapsed, excused))
            failures.extend(found)
            closed.extend(gone)
    finally:
        mongo.close()
        kdb.close()

    for name, count, elapsed, excused in timings:
        print("# %-8s %4d cases  %6.3f s  deliberate %d, known gap %d"
              % (name, count, elapsed, excused["deliberate"],
                 excused["known-gap"]))
    print("# total    %4d cases  %6.3f s"
          % (sum(count for _, count, _, _ in timings),
             sum(elapsed for _, _, elapsed, _ in timings)))
    for title in closed:
        print("# NOTE the listed case now agrees, remove it from the list: %s"
              % title)

    if failures:
        print("FAILED: %d divergence(s) between mongod and kryptondb"
              % len(failures))
        for title, verdict, detail in failures:
            print("  %s" % title)
            print("     %s: %s" % (verdict, detail))
        return 1
    print("no divergence: the mongod in CI and kryptondb answer the same")
    return 0


if __name__ == "__main__":
    sys.exit(main())
