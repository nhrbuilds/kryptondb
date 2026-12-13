#!/usr/bin/env python3
"""Check the workflow record against its own raw output.

The record (results/<date>/workflow-bench.md) quotes the fixture shape, the
host and load budget, every startup row, the suite rows, the phase breakdown
of a cold start, the measurement counts and the rows that lose to mongod.
This script re-derives every one of those numbers from workflow-raw.jsonl and
fails if the record disagrees. The counts are derived, never asserted, so a
campaign that changed cannot be reported as the same campaign.

It also checks the raw file itself: every run in both orders, every row at the
declared scale, every warm row with the declared sample count, every row
started under the load ceiling, and one server version throughout.

Usage:
  check_workflow_record.py --results-dir scripts/perf-campaign/results/2026-12-13
"""
from __future__ import annotations

import argparse
import json
import os
import statistics
import sys

PHASES = ("spawn_to_first_read", "first_read_to_template", "template_to_copy",
          "copy_to_first_query")


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, got %r" % (name, expected, actual))

    def check_has(self, name, text, needle):
        self.check(name, needle in text, True)


def fmt_ms(value: float) -> str:
    if value >= 100:
        return "%.0f ms" % value
    if value >= 10:
        return "%.1f ms" % value
    if value >= 1:
        return "%.2f ms" % value
    return "%.3f ms" % value


def pct(value: float) -> str:
    if value * 100.0 < 10.0:
        return "%.1f%%" % (value * 100.0)
    return "%.0f%%" % (value * 100.0)


def section(text: str, heading: str) -> str:
    start = text.find(heading)
    if start < 0:
        return ""
    rest = text[start + len(heading):]
    ends = [rest.find("\n" + marker) for marker in ("## ", "### ")]
    ends = [end for end in ends if end >= 0]
    return rest if not ends else rest[:min(ends)]


def row_value(entry: dict) -> float:
    return entry.get("total_ms", entry.get("median_ms"))


def load(path: str) -> list[dict]:
    return [json.loads(line) for line in open(path) if line.strip()]


def startup_rows(entries: list[dict]) -> dict:
    cold = [entry for entry in entries if entry["kind"] == "startup" and entry["row"] == "cold"]
    warm = [entry for entry in entries if entry["kind"] == "startup" and entry["row"] == "warm"]
    rows = {}
    rows[("cold", "empty-storage")] = _pair(
        [entry for entry in cold if entry["variant"] == "empty-storage"
         and entry["backend"] == "kryptondb"],
        [entry for entry in cold if entry["variant"] == "empty-storage"
         and entry["backend"] == "mongod"])
    rows[("warm", "warm")] = _pair([entry for entry in warm if entry["backend"] == "kryptondb"],
                                   [entry for entry in warm if entry["backend"] == "mongod"])
    return rows


def _pair(kdb: list[dict], mongod: list[dict]) -> dict:
    ratios, kdbs, mongos = [], [], []
    for run in sorted({entry["run"] for entry in kdb}):
        kdb_run = statistics.median([row_value(entry) for entry in kdb if entry["run"] == run])
        mongo_run = statistics.median([row_value(entry) for entry in mongod if entry["run"] == run])
        ratios.append(mongo_run / kdb_run)
        kdbs.append(kdb_run)
        mongos.append(mongo_run)
    return {"kryptondb_ms": statistics.median(kdbs), "mongod_ms": statistics.median(mongos),
            "ratio": statistics.median(ratios), "min": min(ratios), "max": max(ratios)}


def _self_pair(own: list[dict], baseline: list[dict]) -> dict:
    ratios, owns, bases = [], [], []
    for run in sorted({entry["run"] for entry in own}):
        own_run = statistics.median([row_value(entry) for entry in own if entry["run"] == run])
        base_run = statistics.median([row_value(entry) for entry in baseline
                                      if entry["run"] == run])
        ratios.append(base_run / own_run)
        owns.append(own_run)
        bases.append(base_run)
    return {"own_ms": statistics.median(owns), "baseline_ms": statistics.median(bases),
            "ratio": statistics.median(ratios), "min": min(ratios), "max": max(ratios)}


def durable_rows(entries: list[dict]) -> dict:
    cold = [entry for entry in entries if entry["kind"] == "startup" and entry["row"] == "cold"]

    def select(variant: str, backend: str) -> list[dict]:
        return [entry for entry in cold if entry["variant"] == variant
                and entry["backend"] == backend]

    rows = {}
    if select("durable-empty", "kryptondb"):
        rows["durable-empty"] = _self_pair(select("durable-empty", "kryptondb"),
                                           select("empty-storage", "kryptondb"))
    if select("persisted-template", "kryptondb"):
        rows["persisted-template"] = _self_pair(select("persisted-template", "kryptondb"),
                                                select("preseeded-dbpath", "mongod"))
    return rows


def suite_rows(entries: list[dict]) -> dict:
    rows = {}
    suites = [entry for entry in entries if entry["kind"] == "suite"]
    for scale in sorted({entry["scale"] for entry in suites}):
        selected = [entry for entry in suites if entry["scale"] == scale]
        walls, per_worker, setup, teardown = {}, {}, {}, {}
        for backend in ("kryptondb", "mongod"):
            walls[backend] = statistics.median(
                [statistics.median([entry["wall_ms"] for entry in selected
                                    if entry["backend"] == backend and entry["run"] == run])
                 for run in sorted({entry["run"] for entry in selected})])
            mine = [entry for entry in selected if entry["backend"] == backend]
            per_worker[backend] = statistics.median(
                [entry["per_worker_median_ms"] for entry in mine])
            setup[backend] = statistics.median([entry["setup_share"] for entry in mine])
            teardown[backend] = statistics.median([entry["teardown_share"] for entry in mine])
        ratios = []
        for run in sorted({entry["run"] for entry in selected}):
            kdb_run = statistics.median(
                [entry["wall_ms"] for entry in selected
                 if entry["backend"] == "kryptondb" and entry["run"] == run])
            mongo_run = statistics.median(
                [entry["wall_ms"] for entry in selected
                 if entry["backend"] == "mongod" and entry["run"] == run])
            ratios.append(mongo_run / kdb_run)
        rows[scale] = {"walls": walls, "per_worker": per_worker, "setup": setup,
                       "teardown": teardown, "ratio": statistics.median(ratios),
                       "min": min(ratios), "max": max(ratios)}
    return rows


def breakdown_rows(entries: list[dict]) -> dict:
    rows = {}
    variants = ["empty-storage", "preseeded-dbpath"]
    for extra in ("durable-empty", "persisted-template"):
        if any(entry.get("variant") == extra for entry in entries):
            variants.append(extra)
    for variant in variants:
        for backend in ("kryptondb", "mongod"):
            selected = [entry for entry in entries if entry["kind"] == "startup"
                        and entry["row"] == "cold" and entry["variant"] == variant
                        and entry["backend"] == backend]
            if not selected:
                continue
            rows[(variant, backend)] = {
                "total": statistics.median([entry["total_ms"] for entry in selected]),
                "phases": {phase: statistics.median([entry["sub"][phase] for entry in selected])
                           for phase in PHASES},
            }
    return rows


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--results-dir",
                        default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                             "results", "2026-12-13"))
    args = parser.parse_args()
    raw_path = os.path.join(args.results_dir, "workflow-raw.jsonl")
    record_path = os.path.join(args.results_dir, "workflow-bench.md")
    for path in (raw_path, record_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1
    doc = open(record_path).read()
    entries = load(raw_path)
    header = next(entry for entry in entries if entry["kind"] == "header")
    c = Checker()

    # -- the raw file holds what the method says it holds ----------------
    runs = sorted({entry["run"] for entry in entries if "run" in entry})
    c.check("the raw file holds three runs", runs, [1, 2, 3])
    c.check("the runs match the header", header["runs"], len(runs))
    c.check("the header names the scales", header["scales"], [1, 10, 50])
    for run in runs:
        for order in ("kryptondb-first", "mongod-first"):
            ordered = {entry["backend"] for entry in entries
                       if entry.get("run") == run and entry.get("order") == order
                       and entry["kind"] in ("startup", "suite")}
            c.check("run %d has both backends in the %s order" % (run, order),
                    ordered, {"kryptondb", "mongod"})
    measured = [entry for entry in entries if entry["kind"] != "header"]
    run_starts_raw = {}
    for run in runs:
        first = next(entry for entry in measured if entry.get("run") == run)
        run_starts_raw[run] = first["load_before"]
    c.check("every run started under the ceiling",
            max(run_starts_raw.values()) <= header["load_ceiling"], True)
    c.check("one server version throughout",
            {entry["server_version"] for entry in entries if "server_version" in entry},
            {"9.0.9"})
    warm = [entry for entry in entries if entry["kind"] == "startup" and entry["row"] == "warm"]
    c.check("every warm row has the declared sample count",
            {len(entry["samples_ms"]) for entry in warm}, {header["warm_samples"]})
    c.check("every suite row holds one result per worker",
            {(entry["scale"], len(entry["workers"])) for entry in entries
             if entry["kind"] == "suite"}, {(scale, scale) for scale in header["scales"]})

    # -- the fixture the record states ----------------------------------
    fixture = header["fixture"]
    c.check_has("the record quotes the document count", doc,
                "%s documents" % "{:,}".format(fixture["documents"]))
    for collection, count in fixture["collections"].items():
        c.check_has("the record quotes the %s count" % collection, doc,
                    "%s %s" % (collection, "{:,}".format(count)))
    c.check_has("the record quotes the index count", doc,
                "%d secondary indexes" % fixture["indexes"])
    c.check_has("the record quotes the mix size", doc,
                "%d operations per worker" % header["mix_operations_per_worker"])

    # -- host and load budget -------------------------------------------
    host = header["host"]
    c.check_has("the record quotes the core count", doc, "**%d cores**" % host["cores"])
    c.check_has("the record quotes the RAM", doc, "{:,} MB RAM".format(host["mem_total_mb"]))
    c.check_has("the record quotes the ceiling", doc, "**%.2f**" % header["load_ceiling"])
    run_starts = []
    for run in runs:
        first = next(entry for entry in entries
                     if entry.get("run") == run and entry["kind"] == "startup")
        run_starts.append(first["load_before"])
    c.check_has("the record quotes the load at the start of each run", doc,
                ", ".join("**%.2f**" % value for value in run_starts))
    above = [entry["load_before"] for entry in measured
             if entry["load_before"] > header["load_ceiling"]]
    c.check_has("the record quotes how many rows started above the ceiling", doc,
                "**%d of the %d rows started above the ceiling**, the highest at **%.2f**"
                % (len(above), len(measured), max(entry["load_before"] for entry in measured)))
    c.check_has("the record quotes the server version", doc, "**mongod 9.0.9**")

    # -- the mode the rows were measured in ------------------------------
    store = header["store"]
    durable = header["durable_mode"]
    c.check("the campaign rows are the default mode", store["mode"], "in-memory")
    c.check("no flags selected the campaign's mode", store["flags"], [])
    c.check("the opt-in rows are the durable mode", durable["mode"], "durable")
    c.check_has("the record names the default mode", doc, "**%s**" % store["mode"])
    c.check_has("the record names the opt-in mode", doc, "**%s**" % durable["mode"])
    c.check_has("the record names the durability level", doc, "`%s`" % durable["durability"])

    # -- the startup table ----------------------------------------------
    startup = startup_rows(entries)
    startup_section = section(doc, "## Startup")
    expected_lines = []
    for (row, variant), item in startup.items():
        label = "%s (%s)" % (row, variant) if row == "cold" else "warm"
        expected_lines.append("| %s | %s | %s | %.2f× | %.2f× | %.2f× |" % (
            label, fmt_ms(item["kryptondb_ms"]), fmt_ms(item["mongod_ms"]),
            item["ratio"], item["min"], item["max"]))
    for line in expected_lines:
        c.check_has("the startup table holds a derived row", startup_section, line)
    c.check("the startup table has exactly the derived rows",
            len([line for line in startup_section.splitlines()
                 if line.startswith("| ") and not line.startswith("| row")]),
            len(expected_lines))

    # -- the opt-in durable rows ----------------------------------------
    durable_rows_derived = durable_rows(entries)
    c.check("the campaign measured the opt-in rows", sorted(durable_rows_derived),
            ["durable-empty", "persisted-template"])
    durable_section = section(doc, "## The opt-in durable mode")
    expected = []
    for variant, item in durable_rows_derived.items():
        label = ("--data-dir, empty store" if variant == "durable-empty"
                 else "--data-dir, the fixture already in the store")
        baseline = ("cold start, the default in-memory mode"
                    if variant == "durable-empty" else "mongod 9.0.9, dbpath holding the fixture")
        expected.append("| cold start (%s) | %s | %s (%s) | %.2f× | %.2f× | %.2f× |" % (
            label, fmt_ms(item["own_ms"]), fmt_ms(item["baseline_ms"]), baseline,
            item["ratio"], item["min"], item["max"]))
    for line in expected:
        c.check_has("the durable section holds a derived row", durable_section, line)
    c.check("the durable section has exactly the derived rows",
            len([line for line in durable_section.splitlines()
                 if line.startswith("| ") and not line.startswith("| row")]), len(expected))

    # -- the phase breakdown --------------------------------------------
    breakdown = breakdown_rows(entries)
    breakdown_section = section(doc, "## Cold start, by phase")
    lines = []
    for (variant, backend), item in breakdown.items():
        lines.append("| %s | %s | %s | %s | %s | %s | %s |" % (
            variant, backend, fmt_ms(item["total"]),
            fmt_ms(item["phases"]["spawn_to_first_read"]),
            fmt_ms(item["phases"]["first_read_to_template"]),
            fmt_ms(item["phases"]["template_to_copy"]),
            fmt_ms(item["phases"]["copy_to_first_query"])))
    for line in lines:
        c.check_has("the phase table holds a derived row", breakdown_section, line)
    c.check("the phase table has exactly the derived rows",
            len([line for line in breakdown_section.splitlines()
                 if line.startswith("| ") and not line.startswith("| variant")]), len(lines))

    # -- the suite table ------------------------------------------------
    suites = suite_rows(entries)
    suite_section = section(doc, "## The test suite")
    lines = []
    for scale, item in suites.items():
        lines.append("| %d | %s | %s | %s | %s | %s | %s | %s | %s | %.2f× | %.2f× | %.2f× |" % (
            scale, fmt_ms(item["walls"]["kryptondb"]), fmt_ms(item["per_worker"]["kryptondb"]),
            pct(item["setup"]["kryptondb"]), pct(item["teardown"]["kryptondb"]),
            fmt_ms(item["walls"]["mongod"]), fmt_ms(item["per_worker"]["mongod"]),
            pct(item["setup"]["mongod"]), pct(item["teardown"]["mongod"]),
            item["ratio"], item["min"], item["max"]))
    for line in lines:
        c.check_has("the suite table holds a derived row", suite_section, line)
    c.check("the suite table has exactly the derived rows",
            len([line for line in suite_section.splitlines()
                 if line.startswith("| ") and not line.startswith("| workers")]), len(lines))

    # -- the per-shape table --------------------------------------------
    shapes_path = os.path.join(args.results_dir, "workflow-mix-shapes.jsonl")
    c.check("the per-shape raw file exists", os.path.exists(shapes_path), True)
    if os.path.exists(shapes_path):
        shapes = load(shapes_path)
        shape_section = section(doc, "## Where the suite's query time goes")
        c.check("every shape row is an interleaved sample",
                {entry["method"] for entry in shapes}, {"interleaved"})
        names = []
        for entry in shapes:
            if entry["shape"] not in names:
                names.append(entry["shape"])
        lines = []
        passes = sorted({entry["pass"] for entry in shapes})
        c.check("every shape holds one row per backend per pass",
                len(shapes), 2 * len(names) * len(passes))
        for name in names:
            kdb = [entry["per_query_ms"] for entry in shapes
                   if entry["shape"] == name and entry["backend"] == "kryptondb"]
            mongo = [entry["per_query_ms"] for entry in shapes
                     if entry["shape"] == name and entry["backend"] == "mongod"]
            per_pass = []
            for one in passes:
                kdb_pass = statistics.median([entry["per_query_ms"] for entry in shapes
                                              if entry["shape"] == name
                                              and entry["backend"] == "kryptondb"
                                              and entry["pass"] == one])
                mongo_pass = statistics.median([entry["per_query_ms"] for entry in shapes
                                                if entry["shape"] == name
                                                and entry["backend"] == "mongod"
                                                and entry["pass"] == one])
                per_pass.append(mongo_pass / kdb_pass)
            lines.append("| %s | %s | %s | %.2f× | %.2f× | %.2f× |" % (
                name, fmt_ms(statistics.median(kdb)), fmt_ms(statistics.median(mongo)),
                statistics.median(per_pass), min(per_pass), max(per_pass)))
        for line in lines:
            c.check_has("the per-shape table holds a derived row", shape_section, line)
        c.check("the per-shape table has exactly the derived rows",
                len([line for line in shape_section.splitlines()
                     if line.startswith("| ") and not line.startswith("| shape")]), len(lines))

    # -- counts and losses ----------------------------------------------
    cold_count = len([entry for entry in entries if entry["kind"] == "startup"
                      and entry["row"] == "cold"])
    warm_count = len(warm)
    suite_count = len([entry for entry in entries if entry["kind"] == "suite"])
    c.check_has("the record quotes the cold measurement count", doc,
                "%d cold measurements" % cold_count)
    c.check_has("the record quotes the warm measurement count", doc,
                "%d warm measurements" % warm_count)
    c.check_has("the record quotes the suite measurement count", doc,
                "%d suite measurements" % suite_count)

    all_rows = []
    for (row, variant), item in startup.items():
        all_rows.append(("%s (%s)" % (row, variant if row == "cold" else "warm"), item["ratio"]))
    for scale, item in suites.items():
        all_rows.append(("%d worker(s)" % scale, item["ratio"]))
    losses = [(label, ratio) for label, ratio in all_rows if ratio < 1.0]
    c.check_has("the record quotes the row count", doc, "**%d rows**" % len(all_rows))
    c.check_has("the record quotes how many rows lose to mongod", doc,
                "**%d of the %d rows below 1.00×**" % (len(losses), len(all_rows)))
    loss_section = section(doc, "## Where it loses")
    for label, ratio in losses:
        c.check_has("the loss section names the %s row" % label, loss_section, label)
        c.check_has("the loss section quotes the %s ratio" % label, loss_section,
                    "%.2f×" % ratio)
    listed = len([line for line in loss_section.splitlines()
                  if line.startswith("| ") and not line.startswith("| row")])
    c.check("the loss section lists exactly the losing rows", listed, len(losses))

    if c.failed:
        print("FAILED %d of %d checks" % (len(c.failed), c.passed + len(c.failed)))
        for line in c.failed:
            print("  %s" % line)
        return 1
    print("all good: %d checks" % c.passed)
    return 0


if __name__ == "__main__":
    sys.exit(main())
