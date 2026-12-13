#!/usr/bin/env python3
"""End-to-end workflow measurement: agent startup and test-suite wall time.

The per-operation matrix answers "how fast is one command". This harness
answers the workflow question: how long it takes to get an isolated, writable
copy of a fixture into a worker's hands, and how long one fixed test suite
takes when N workers each need their own copy.

Two measurements, both against a live mongod on the same host:

* STARTUP. From starting the server process cold to the first document read
  answered on a fresh per-worker copy of the seeded fixture. A warm variant
  (server already running: copy, then first read) is measured separately and
  labelled as such.
* SUITE. One fixed pymongo suite, identical code for both servers and
  parameterised only by URI, run as N parallel worker processes, each on its
  own isolated copy, including per-worker setup and teardown.

The fixture is app-shaped: three collections (users, orders, sessions), about
50,000 documents, eight secondary indexes, dates, arrays and nested documents,
and a query mix of point reads, range reads, one small aggregation and writes.

House rules, the same ones the per-operation campaign follows:

* both orders inside each run -- KryptonDB first, then mongod first -- so
  neither server keeps the warm host;
* three runs, medians reported with the minimum and maximum beside them;
* the load ceiling (0.6 x cores) is declared before the campaign and enforced
  before each measurement, and the load at the start of each row is recorded;
* a fresh server per measurement, so no measurement inherits another's cache;
* raw output committed beside the record.

Losses stay in: a row where mongod is faster is printed with its ratio.

Usage:
  workflow_bench.py run --kryptondb-bin target/release/kryptondb \\
      --mongod-bin ~/.capy/work/mongodb/bin/mongod \\
      --scales 1,10,50 --runs 3 --out-dir scripts/perf-campaign/results/<date>

Both servers are started the way a user starts them. KryptonDB takes no store
flag: the default is in memory, so nothing it writes survives the process. The
campaign also measures the opt-in durable mode, `--data-dir`: two cold-start
rows, one from an empty store and one from a store that already holds the
fixture. Those rows are labelled as the opt-in mode and change no other row;
`--no-kryptondb-persisted` drops them.
  workflow_bench.py summarize --out-dir scripts/perf-campaign/results/<date>
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import multiprocessing
import os
import pathlib
import shutil
import socket
import statistics
import subprocess
import sys
import time

import host_budget
from pymongo import MongoClient

TEMPLATE_DB = "app"
USERS = "users"
ORDERS = "orders"
SESSIONS = "sessions"
COLLECTIONS = (USERS, ORDERS, SESSIONS)

# Eight secondary indexes over the three collections, rebuilt per worker on
# the copy-based baseline and inherited by a branch.
INDEXES = {
    USERS: [([("email", 1)], "email_1", True),
            ([("created_at", -1)], "created_at_-1", False),
            ([("profile.plan", 1)], "profile.plan_1", False)],
    ORDERS: [([("user_id", 1)], "user_id_1", False),
             ([("created_at", -1)], "created_at_-1", False),
             ([("status", 1)], "status_1", False)],
    SESSIONS: [([("token", 1)], "token_1", True),
               ([("expires_at", 1)], "expires_at_1", False)],
}

STATUSES = ("pending", "paid", "shipped", "refunded")
PLANS = ("free", "pro", "team")
CITIES = ("dhaka", "singapore", "berlin", "austin", "sao-paulo", "nairobi")
OSES = ("android", "ios", "linux", "macos", "windows")
BROWSERS = ("chrome", "firefox", "safari", "edge")
SKUS = tuple("SKU-%04d" % index for index in range(500))

# The query mix is 70 operations per worker: 20 user point reads, 20 orders
# by user, 10 date-range reads, 5 aggregation rows, 5 session-token reads,
# 5 filtered user reads, 3 order inserts, 1 user update, 1 session insert.
MIX_OPERATIONS = 70

# The mode the campaign rows run in: the shipped default, with nothing
# selected on the command line.
STORE = {"mode": "in-memory", "flags": [], "location": "nothing is written to disk"}

# The opt-in mode, measured on its own rows: a store on disk at --data-dir.
DURABLE = {"mode": "durable", "flag": "--data-dir", "location": "<data-dir>",
           "durability": "buffered",
           "durability_note": "a write's log buffer reaches the operating system "
                              "within 100 ms, so a crash can lose the last moment "
                              "of acknowledged writes"}


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def ms(value: float) -> float:
    return value * 1000.0


# --------------------------------------------------------------------------
# The fixture
# --------------------------------------------------------------------------

def object_id(prefix: bytes, counter: int) -> str:
    return (prefix + counter.to_bytes(8, "big")).hex()


def iso(moment: dt.datetime) -> dict:
    return {"$date": moment.strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"}


def build_fixture(directory: pathlib.Path, users: int, orders: int, sessions: int) -> dict:
    """Write an app-shaped fixture as Extended JSON, one document per line.

    Returns the query parameters a worker needs (ids, tokens, date window), so
    the mix is identical on both servers and across runs.
    """
    import random

    rng = random.Random(20261213)
    root = directory / TEMPLATE_DB
    root.mkdir(parents=True, exist_ok=True)
    base = dt.datetime(2026, 1, 1, tzinfo=dt.timezone.utc)

    user_ids = [object_id(b"user", index) for index in range(users)]
    order_ids = [object_id(b"ordr", index) for index in range(orders)]
    session_ids = [object_id(b"sess", index) for index in range(sessions)]
    tokens = ["%032x" % rng.getrandbits(128) for _ in range(sessions)]

    with (root / f"{USERS}.json").open("w", encoding="utf-8") as out:
        for index in range(users):
            created = base + dt.timedelta(minutes=index * 7)
            doc = {
                "_id": {"$oid": user_ids[index]},
                "email": "user%05d@example.test" % index,
                "name": "User %d" % index,
                "tags": [PLANS[index % 3], CITIES[index % 6],
                         "beta" if index % 7 == 0 else "ga"],
                "profile": {
                    "city": CITIES[index % 6],
                    "country": CITIES[index % 6][:2].upper(),
                    "plan": PLANS[index % 3],
                },
                "created_at": iso(created),
                "last_seen": iso(created + dt.timedelta(hours=index % 48)),
                "active": index % 9 != 0,
            }
            out.write(json.dumps(doc, separators=(",", ":")) + "\n")

    with (root / f"{ORDERS}.json").open("w", encoding="utf-8") as out:
        for index in range(orders):
            user = index % users
            created = base + dt.timedelta(minutes=index * 3)
            status = STATUSES[(index // 3) % 4]
            items = [{"sku": SKUS[(index + k) % len(SKUS)],
                      "qty": 1 + (index + k) % 4,
                      "price": round(4.5 + ((index * (k + 3)) % 400) / 10.0, 2)}
                     for k in range(1 + index % 3)]
            shipped = created + dt.timedelta(days=2) if status in ("shipped", "refunded") else None
            doc = {
                "_id": {"$oid": order_ids[index]},
                "user_id": {"$oid": user_ids[user]},
                "status": status,
                "total": round(sum(item["qty"] * item["price"] for item in items), 2),
                "items": items,
                "created_at": iso(created),
                "shipped_at": iso(shipped) if shipped else None,
                "address": {"city": CITIES[user % 6], "country": CITIES[user % 6][:2].upper(),
                            "postcode": "%05d" % (10000 + index % 90000)},
            }
            out.write(json.dumps(doc, separators=(",", ":")) + "\n")

    with (root / f"{SESSIONS}.json").open("w", encoding="utf-8") as out:
        for index in range(sessions):
            user = index % users
            started = base + dt.timedelta(minutes=index * 5)
            doc = {
                "_id": {"$oid": session_ids[index]},
                "user_id": {"$oid": user_ids[user]},
                "token": tokens[index],
                "started_at": iso(started),
                "expires_at": iso(started + dt.timedelta(hours=12)),
                "device": {"os": OSES[index % 5], "browser": BROWSERS[index % 4],
                           "version": "%d.%d" % (index % 20, index % 7)},
                "events": [{"kind": kind, "at": iso(started + dt.timedelta(seconds=offset))}
                           for offset, kind in ((0, "login"), (30, "view"), (90, "search"))],
                "active": index % 5 != 0,
            }
            out.write(json.dumps(doc, separators=(",", ":")) + "\n")

    meta = {
        "collections": {USERS: users, ORDERS: orders, SESSIONS: sessions},
        "documents": users + orders + sessions,
        "indexes": sum(len(specs) for specs in INDEXES.values()),
        "user_ids": user_ids,
        "tokens": tokens,
        "range": {"from": (base + dt.timedelta(days=20)).strftime("%Y-%m-%dT%H:%M:%S.000Z"),
                  "to": (base + dt.timedelta(days=45)).strftime("%Y-%m-%dT%H:%M:%S.000Z")},
    }
    (directory / "fixture-meta.json").write_text(json.dumps(meta), encoding="utf-8")
    return meta


# --------------------------------------------------------------------------
# Servers
# --------------------------------------------------------------------------

def start_kryptondb(binary: str, port: int, seeded: pathlib.Path | None,
                    log: pathlib.Path, workdir: pathlib.Path,
                    store: pathlib.Path | None = None) -> subprocess.Popen:
    """Start the server the way a user does: no flag is the in-memory default.

    `store` selects the opt-in durable mode with `--data-dir`; without it the
    server keeps everything in the heap and writes nothing to disk.
    """
    command = [str(pathlib.Path(binary).resolve()), "run", "--port", str(port), "--no-socket"]
    if store is not None:
        command += ["--data-dir", str(store)]
    if seeded is not None:
        command += ["--seed", str(seeded)]
    workdir.mkdir(parents=True, exist_ok=True)
    handle = log.open("w")
    return subprocess.Popen(command, stdout=handle, stderr=subprocess.STDOUT,
                            stdin=subprocess.DEVNULL, cwd=str(workdir),
                            start_new_session=True)


def start_mongod(binary: str, port: int, dbpath: pathlib.Path,
                 log: pathlib.Path) -> subprocess.Popen:
    dbpath.mkdir(parents=True, exist_ok=True)
    handle = log.open("w")
    return subprocess.Popen([binary, "--dbpath", str(dbpath), "--port", str(port),
                             "--bind_ip", "127.0.0.1", "--quiet"],
                            stdout=handle, stderr=subprocess.STDOUT,
                            stdin=subprocess.DEVNULL, start_new_session=True)


def stop_server(process: subprocess.Popen) -> None:
    if process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=15)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=15)


def client_for(port: int) -> MongoClient:
    return MongoClient(f"mongodb://127.0.0.1:{port}/?directConnection=true",
                       serverSelectionTimeoutMS=800, connectTimeoutMS=800,
                       socketTimeoutMS=120_000, maxPoolSize=4)


def wait_ready(process: subprocess.Popen, port: int, label: str,
               timeout: float = 120) -> tuple[float, MongoClient]:
    """Wait for the listening port, then take the first driver read.

    The port wait is not a driver read: it is what a launcher does before it
    hands the URI to a client. Creating the driver client only once the port
    answers keeps the rows about the servers, not about the driver's
    minimum heartbeat interval after a refused first connection.
    """
    deadline = time.perf_counter() + timeout
    while time.perf_counter() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"{label} exited during startup with code {process.returncode}")
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.05):
                break
        except OSError:
            time.sleep(0.002)
    else:
        raise TimeoutError(f"{label} never started listening within {timeout}s")
    client = client_for(port)
    while time.perf_counter() < deadline:
        try:
            client.admin.command("ping")
            return time.perf_counter(), client
        except Exception:
            time.sleep(0.005)
    raise TimeoutError(f"{label} did not answer a driver read within {timeout}s")


def create_indexes(client: MongoClient, database: str) -> None:
    for collection, specs in INDEXES.items():
        for keys, name, unique in specs:
            client[database][collection].create_index(keys, name=name, unique=unique)


def load_documents(client: MongoClient, database: str, fixture: pathlib.Path,
                   batch: int = 4000) -> None:
    from bson import json_util

    for collection in COLLECTIONS:
        pending = []
        with (fixture / TEMPLATE_DB / f"{collection}.json").open(encoding="utf-8") as source:
            for line in source:
                pending.append(json_util.loads(line))
                if len(pending) == batch:
                    client[database][collection].insert_many(pending, ordered=False)
                    pending.clear()
        if pending:
            client[database][collection].insert_many(pending, ordered=False)


def copy_for_mongod(client: MongoClient, target: str) -> None:
    """The copy-based baseline: $out each collection, then rebuild its indexes."""
    for collection in COLLECTIONS:
        list(client[TEMPLATE_DB][collection].aggregate(
            [{"$out": {"db": target, "coll": collection}}], allowDiskUse=True))
    create_indexes(client, target)


def copy_for_kryptondb(client: MongoClient, target: str) -> None:
    client.admin.command({"forkDatabase": TEMPLATE_DB, "as": target})


COPY = {"kryptondb": copy_for_kryptondb, "mongod": copy_for_mongod}


# --------------------------------------------------------------------------
# The suite: one fixed workload, identical for both servers
# --------------------------------------------------------------------------

def run_mix(database, meta: dict, seed: int) -> int:
    """The realistic query mix, run against one worker's private copy."""
    import random
    from bson import ObjectId

    rng = random.Random(seed)
    users = [ObjectId(value) for value in meta["user_ids"]]
    tokens = meta["tokens"]
    low = dt.datetime.fromisoformat(meta["range"]["from"].replace("Z", "+00:00"))
    high = dt.datetime.fromisoformat(meta["range"]["to"].replace("Z", "+00:00"))
    answered = 0

    for _ in range(20):
        answered += 1 if database[USERS].find_one({"_id": rng.choice(users)}) else 0
    for _ in range(20):
        answered += len(list(database[ORDERS].find({"user_id": rng.choice(users)})
                             .sort("created_at", -1).limit(5)))
    for _ in range(10):
        answered += len(list(database[ORDERS].find({"created_at": {"$gte": low, "$lt": high}})
                             .sort("created_at", -1).limit(20)))
    for _ in range(5):
        answered += len(list(database[ORDERS].aggregate([
            {"$match": {"status": {"$in": ["paid", "shipped"]}, "created_at": {"$gte": low}}},
            {"$group": {"_id": "$status", "orders": {"$sum": 1}, "revenue": {"$sum": "$total"}}},
        ])))
    for _ in range(5):
        answered += 1 if database[SESSIONS].find_one({"token": rng.choice(tokens)}) else 0
    for _ in range(5):
        answered += len(list(database[USERS].find(
            {"profile.plan": rng.choice(PLANS), "active": True}).sort("created_at", -1).limit(10)))
    for index in range(3):
        database[ORDERS].insert_one({
            "_id": ObjectId(),
            "user_id": rng.choice(users),
            "status": "pending",
            "total": 19.99 + index,
            "items": [{"sku": SKUS[index], "qty": 1, "price": 19.99}],
            "created_at": dt.datetime.now(dt.timezone.utc),
            "shipped_at": None,
            "address": {"city": "dhaka", "country": "DH", "postcode": "1207"},
        })
    database[USERS].update_one({"_id": rng.choice(users)},
                               {"$set": {"last_seen": dt.datetime.now(dt.timezone.utc)}})
    database[SESSIONS].insert_one({
        "_id": ObjectId(), "token": "%032x" % rng.getrandbits(128),
        "started_at": dt.datetime.now(dt.timezone.utc),
        "expires_at": dt.datetime.now(dt.timezone.utc) + dt.timedelta(hours=1),
        "device": {"os": "linux", "browser": "chrome", "version": "1.0"},
        "events": [{"kind": "login", "at": dt.datetime.now(dt.timezone.utc)}],
        "active": True,
    })
    if answered == 0:
        raise RuntimeError("the query mix answered nothing")
    return answered


def suite_worker(backend: str, port: int, index: int, meta: dict, results) -> None:
    """One parallel worker: connect, make a private copy, run the mix, tear down."""
    begun = time.perf_counter()
    target = f"suite_{index:03d}"
    client = client_for(port)
    try:
        client.admin.command("ping")
        setup_started = time.perf_counter()
        COPY[backend](client, target)
        setup_done = time.perf_counter()
        answered = run_mix(client[target], meta, seed=7_000 + index)
        mix_done = time.perf_counter()
        if backend == "kryptondb":
            client.admin.command({"dropDatabase": target})
        else:
            client.drop_database(target)
        teardown_done = time.perf_counter()
        results.put({
            "worker": index,
            "setup_ms": ms(setup_done - setup_started),
            "mix_ms": ms(mix_done - setup_done),
            "teardown_ms": ms(teardown_done - mix_done),
            "total_ms": ms(teardown_done - begun),
            "answered": answered,
        })
    except Exception as error:  # a worker failure is a result, not a crash
        results.put({"worker": index, "error": f"{type(error).__name__}: {error}"})
    finally:
        client.close()


# --------------------------------------------------------------------------
# Measurements
# --------------------------------------------------------------------------

class Campaign:
    def __init__(self, args, fixture: pathlib.Path, work: pathlib.Path):
        self.args = args
        self.fixture = fixture
        self.work = work
        self.logs = work / "logs"
        self.logs.mkdir(parents=True, exist_ok=True)
        self.load_ceiling = round((os.cpu_count() or 1) * 0.6, 2)
        self.recorded: list[dict] = []
        self.serial = 0
        self.row_load = round(os.getloadavg()[0], 2)
        self.first_id = _first_user_id(fixture)

    def note(self, entry: dict) -> None:
        entry["ts"] = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        entry["load_before"] = self.row_load
        entry["load_after"] = round(os.getloadavg()[0], 2)
        self.recorded.append(entry)
        print(json.dumps(entry, sort_keys=True), flush=True)

    def mark(self) -> None:
        """The load this row starts under, written into the raw record."""
        self.row_load = round(os.getloadavg()[0], 2)

    def settle(self, label: str) -> None:
        """Wait for the host to come back inside the ceiling, then refuse if not.

        The house rule is a load ceiling declared before the campaign and
        enforced before each run: a run that starts above it is not a
        measurement. Inside a run the previous row's own residue keeps the
        one-minute average high, so refusing per row would only measure this
        harness; the load every row starts under is recorded instead.
        """
        deadline = time.monotonic() + self.args.settle_seconds
        while os.getloadavg()[0] > self.load_ceiling and time.monotonic() < deadline:
            print(f"waiting for load to settle before {label}: "
                  f"{os.getloadavg()[0]:.2f} > {self.load_ceiling}", flush=True)
            time.sleep(5)
        host_budget.guard(host_budget.budget(), self.args.allow_loaded)

    def fresh_kryptondb(self, seeded: pathlib.Path | None, label: str,
                        store: bool = False, restored_from: pathlib.Path | None = None):
        port = free_port()
        self.serial += 1
        log = self.logs / f"{self.serial:04d}-kryptondb-{label}.log"
        workdir = self.work / f"server-{self.serial:04d}-{label}"
        # A directory left by an earlier campaign would hand this start
        # somebody else's store: an "empty" store that already holds the
        # fixture restores instead of seeding, and the last run's worker
        # databases are still there to collide with.
        shutil.rmtree(workdir, ignore_errors=True)
        store_path = None
        if store or restored_from is not None:
            store_path = workdir / "store"
            if restored_from is not None:
                # A copy of a store that already holds the fixture: this start
                # is a restore, and takes no --seed.
                shutil.copytree(restored_from, store_path)
        return start_kryptondb(self.args.kryptondb_bin, port, seeded, log, workdir,
                               store_path), port

    def fresh_mongod(self, dbpath: pathlib.Path, label: str):
        port = free_port()
        self.serial += 1
        log = self.logs / f"{self.serial:04d}-mongod-{label}.log"
        return start_mongod(self.args.mongod_bin, port, dbpath, log), port

    def new_dbpath(self, label: str) -> pathlib.Path:
        self.serial += 1
        return self.work / f"dbpath-{self.serial:04d}-{label}"

    # -- startup ---------------------------------------------------------
    def startup_cold(self, backend: str, variant: str, run: int, order: str) -> dict:
        """Cold process start to the first read answered on a fresh copy."""
        self.mark()
        seeded = None
        dbpath = None
        store = False
        restored = None
        if backend == "kryptondb":
            # The default keeps nothing, so the fixture is loaded by the
            # server's own --seed at start, inside the measured window. In the
            # opt-in mode that load is written to the store like any other
            # write; a store that already holds the fixture skips it.
            seeded = self.fixture if variant in ("empty-storage", "durable-empty") else None
            store = variant in ("durable-empty", "persisted-template")
            if variant == "persisted-template":
                # A store that already holds the fixture: a restored template,
                # the way a CI image holds a mongod dbpath.
                restored = self.args.persisted
        elif variant == "empty-storage":
            dbpath = self.new_dbpath("cold")
        else:
            # The fixture is already in the dbpath, as a restored CI image has it.
            dbpath = self.new_dbpath("preseeded")
            shutil.copytree(self.args.preseeded, dbpath)

        started = time.perf_counter()
        process, port = (self.fresh_kryptondb(seeded, f"cold-{variant}", store, restored)
                         if backend == "kryptondb"
                         else self.fresh_mongod(dbpath, f"cold-{variant}"))
        client = None
        try:
            ready_at, client = wait_ready(process, port, backend)
            if backend == "mongod" and variant == "empty-storage":
                if TEMPLATE_DB in client.list_database_names():
                    raise RuntimeError("the cold dbpath is not empty; refusing to load it twice")
                load_documents(client, TEMPLATE_DB, self.fixture)
                create_indexes(client, TEMPLATE_DB)
            elif backend == "kryptondb":
                create_indexes(client, TEMPLATE_DB)
            template_at = time.perf_counter()
            target = f"cold_worker_{run}"
            COPY[backend](client, target)
            copied_at = time.perf_counter()
            if client[target][USERS].find_one({"_id": self.first_id}) is None:
                raise RuntimeError(f"{backend}: the first read on a fresh copy returned nothing")
            answered_at = time.perf_counter()
            entry = {
                "kind": "startup", "row": "cold", "variant": variant,
                "backend": backend, "run": run, "order": order,
                "total_ms": round(ms(answered_at - started), 2),
                "sub": {
                    "spawn_to_first_read": round(ms(ready_at - started), 2),
                    "first_read_to_template": round(ms(template_at - ready_at), 2),
                    "template_to_copy": round(ms(copied_at - template_at), 2),
                    "copy_to_first_query": round(ms(answered_at - copied_at), 2),
                },
                "server_version": client.server_info()["version"],
            }
            self.note(entry)
            return entry
        finally:
            if client is not None:
                client.close()
            stop_server(process)

    def startup_warm(self, backend: str, run: int, order: str) -> dict:
        """Server already running: copy, then first read. Samples are timed alone."""
        self.mark()
        process = client = None
        samples = []
        try:
            if backend == "kryptondb":
                process, port = self.fresh_kryptondb(self.fixture, "warm")
            else:
                process, port = self.fresh_mongod(self.new_dbpath("warm"), "warm")
            _ready, client = wait_ready(process, port, backend)
            if backend == "mongod":
                load_documents(client, TEMPLATE_DB, self.fixture)
            create_indexes(client, TEMPLATE_DB)
            version = client.server_info()["version"]
            for index in range(self.args.warm_samples):
                target = f"warm_{run}_{index:03d}"
                began = time.perf_counter()
                COPY[backend](client, target)
                if client[target][USERS].find_one({"_id": self.first_id}) is None:
                    raise RuntimeError(f"{backend}: the warm first read returned nothing")
                samples.append(ms(time.perf_counter() - began))
                if backend == "kryptondb":
                    client.admin.command({"dropDatabase": target})
                else:
                    client.drop_database(target)
            entry = {"kind": "startup", "row": "warm", "variant": "warm",
                     "backend": backend, "run": run, "order": order,
                     "samples_ms": [round(value, 3) for value in samples],
                     "median_ms": round(statistics.median(samples), 3),
                     "server_version": version}
            self.note(entry)
            return entry
        finally:
            if client is not None:
                client.close()
            if process is not None:
                stop_server(process)

    # -- suite -----------------------------------------------------------
    def suite(self, backend: str, scale: int, run: int, order: str, meta: dict) -> dict:
        """N parallel workers, each with its own copy, including setup and teardown."""
        self.mark()
        process = client = None
        try:
            if backend == "kryptondb":
                process, port = self.fresh_kryptondb(self.fixture, f"suite-{scale}")
            else:
                process, port = self.fresh_mongod(self.new_dbpath("suite"), f"suite-{scale}")
            _ready, client = wait_ready(process, port, backend)
            if backend == "mongod":
                load_documents(client, TEMPLATE_DB, self.fixture)
            create_indexes(client, TEMPLATE_DB)
            version = client.server_info()["version"]
            client.close()
            client = None

            context = multiprocessing.get_context("fork")
            results = context.Queue()
            started = time.perf_counter()
            workers = [context.Process(target=suite_worker,
                                       args=(backend, port, index, meta, results))
                       for index in range(scale)]
            for worker in workers:
                worker.start()
            rows = [results.get(timeout=self.args.worker_timeout) for _ in workers]
            for worker in workers:
                worker.join(timeout=self.args.worker_timeout)
            wall = time.perf_counter() - started
            errors = [row for row in rows if "error" in row]
            if errors:
                raise RuntimeError(f"{backend} at {scale}: worker failed: {errors[0]['error']}")
            setup = sum(row["setup_ms"] for row in rows)
            teardown = sum(row["teardown_ms"] for row in rows)
            total = sum(row["total_ms"] for row in rows)
            entry = {
                "kind": "suite", "backend": backend, "scale": scale, "run": run, "order": order,
                "wall_ms": round(ms(wall), 2),
                "per_worker_median_ms": round(
                    statistics.median([row["total_ms"] for row in rows]), 2),
                "setup_share": round(setup / total, 4),
                "teardown_share": round(teardown / total, 4),
                "workers": [{key: round(value, 3) for key, value in row.items() if key != "worker"}
                            for row in rows],
                "server_version": version,
            }
            self.note(entry)
            return entry
        finally:
            if client is not None:
                client.close()
            if process is not None:
                stop_server(process)


def _first_user_id(fixture: pathlib.Path):
    from bson import ObjectId

    meta = json.loads((fixture / "fixture-meta.json").read_text(encoding="utf-8"))
    return ObjectId(meta["user_ids"][0])


# --------------------------------------------------------------------------
# Commands
# --------------------------------------------------------------------------

# The mix, shape by shape. Each entry is (name, repetitions, callable builder).
# Repetitions differ because a point read and an aggregation do not cost the
# same; every repetition is one query, and the row is the median per query.
SHAPES = (
    ("user by _id", 400),
    ("orders by user_id, limit 5", 200),
    ("orders by user_id, sort created_at -1, limit 5", 200),
    ("orders created_at range, sort -1, limit 20", 100),
    ("orders $match + $group", 20),
    ("session by token", 200),
    ("users by plan + active, sort -1, limit 10", 100),
)


def shape_calls(database, meta: dict, seed: int):
    """One callable per row of SHAPES, all against the same private copy."""
    import random
    from bson import ObjectId

    rng = random.Random(seed)
    users = [ObjectId(value) for value in meta["user_ids"]]
    tokens = meta["tokens"]
    low = dt.datetime.fromisoformat(meta["range"]["from"].replace("Z", "+00:00"))
    high = dt.datetime.fromisoformat(meta["range"]["to"].replace("Z", "+00:00"))
    return {
        "user by _id": lambda: database[USERS].find_one({"_id": rng.choice(users)}),
        "orders by user_id, limit 5": lambda: list(
            database[ORDERS].find({"user_id": rng.choice(users)}).limit(5)),
        "orders by user_id, sort created_at -1, limit 5": lambda: list(
            database[ORDERS].find({"user_id": rng.choice(users)})
            .sort("created_at", -1).limit(5)),
        "orders created_at range, sort -1, limit 20": lambda: list(
            database[ORDERS].find({"created_at": {"$gte": low, "$lt": high}})
            .sort("created_at", -1).limit(20)),
        "orders $match + $group": lambda: list(database[ORDERS].aggregate([
            {"$match": {"status": {"$in": ["paid", "shipped"]}, "created_at": {"$gte": low}}},
            {"$group": {"_id": "$status", "orders": {"$sum": 1}, "revenue": {"$sum": "$total"}}},
        ])),
        "session by token": lambda: database[SESSIONS].find_one({"token": rng.choice(tokens)}),
        "users by plan + active, sort -1, limit 10": lambda: list(
            database[USERS].find({"profile.plan": rng.choice(PLANS), "active": True})
            .sort("created_at", -1).limit(10)),
    }


def measure_shapes(args) -> int:
    """Time every shape of the suite's mix, one sample at a time, interleaved.

    Both servers are up at once and their samples alternate, sample by sample,
    with which one goes first alternating too. A window of a few hundred
    repetitions timed as one number is one sample of the host, and for a
    sub-millisecond shape the host moves more than the difference between the
    servers; timing each call and taking that server's median is what makes
    the row resolvable.
    """
    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    work = pathlib.Path(args.work_dir)
    work.mkdir(parents=True, exist_ok=True)
    fixture = work / "fixture"
    meta = build_fixture(fixture, args.users, args.orders, args.sessions)
    host_budget.guard(host_budget.budget(), args.allow_loaded)
    serial = int(time.time())
    lines = []
    for pass_index in range(args.passes):
        serial += 1
        kport = free_port()
        mport = free_port()
        klog = work / f"shapes-{serial}-kryptondb.log"
        mlog = work / f"shapes-{serial}-mongod.log"
        workdir = work / f"shapes-{serial}-server"
        dbpath = work / f"shapes-{serial}-dbpath"
        shutil.rmtree(workdir, ignore_errors=True)
        shutil.rmtree(dbpath, ignore_errors=True)
        kprocess = start_kryptondb(args.kryptondb_bin, kport, fixture, klog, workdir)
        mprocess = start_mongod(args.mongod_bin, mport, dbpath, mlog)
        kclient = mclient = None
        try:
            _kready, kclient = wait_ready(kprocess, kport, "kryptondb")
            _mready, mclient = wait_ready(mprocess, mport, "mongod")
            load_documents(mclient, TEMPLATE_DB, fixture)
            create_indexes(mclient, TEMPLATE_DB)
            create_indexes(kclient, TEMPLATE_DB)
            version = kclient.server_info()["version"]
            COPY["kryptondb"](kclient, "shapes")
            COPY["mongod"](mclient, "shapes")
            kcalls = shape_calls(kclient["shapes"], meta, seed=42)
            mcalls = shape_calls(mclient["shapes"], meta, seed=42)
            for name, samples in SHAPES:
                kcall, mcall = kcalls[name], mcalls[name]
                kcall()  # one warm-up query per server, not timed
                mcall()
                ktimes, mtimes = [], []
                for index in range(samples):
                    first_kdb = index % 2 == 0
                    if first_kdb:
                        started = time.perf_counter()
                        kcall()
                        ktimes.append(ms(time.perf_counter() - started))
                        started = time.perf_counter()
                        mcall()
                        mtimes.append(ms(time.perf_counter() - started))
                    else:
                        started = time.perf_counter()
                        mcall()
                        mtimes.append(ms(time.perf_counter() - started))
                        started = time.perf_counter()
                        kcall()
                        ktimes.append(ms(time.perf_counter() - started))
                load = round(os.getloadavg()[0], 2)
                for backend, times in (("kryptondb", ktimes), ("mongod", mtimes)):
                    line = {"kind": "shape", "backend": backend, "shape": name,
                            "pass": pass_index + 1, "samples": len(times),
                            "method": "interleaved", "warmup": 1,
                            "per_query_ms": round(statistics.median(times), 3),
                            "server_version": version, "load_before": load}
                    lines.append(line)
                    print(json.dumps(line, sort_keys=True), flush=True)
        finally:
            if kclient is not None:
                kclient.close()
            if mclient is not None:
                mclient.close()
            stop_server(kprocess)
            stop_server(mprocess)
    (out_dir / "workflow-mix-shapes.jsonl").write_text(
        "\n".join(json.dumps(line, sort_keys=True) for line in lines) + "\n", encoding="utf-8")
    return 0


def prepare_preseeded(args, fixture: pathlib.Path, work: pathlib.Path) -> pathlib.Path:
    """A mongod dbpath that already holds the fixture, as a restored CI image has."""
    target = work / "preseeded-dbpath"
    if target.exists():
        shutil.rmtree(target)
    port = free_port()
    process = start_mongod(args.mongod_bin, port, target, work / "preseeded.log")
    try:
        _ready, client = wait_ready(process, port, "mongod preseed")
        try:
            load_documents(client, TEMPLATE_DB, fixture)
            create_indexes(client, TEMPLATE_DB)
        finally:
            client.close()
    finally:
        stop_server(process)
    return target


def prepare_persisted(args, fixture: pathlib.Path, work: pathlib.Path) -> pathlib.Path:
    """A store root whose `.kryptondb/data` already holds the fixture.

    Seeded through the wire into the default store, indexed, and shut down
    cleanly: the shutdown writes a checkpoint, so a start from a copy of this
    directory is a restore and not a re-seed. Each cold row gets its own copy,
    the way the mongod preseeded row gets its own dbpath.
    """
    target = work / "persisted-store"
    shutil.rmtree(target, ignore_errors=True)
    port = free_port()
    process = start_kryptondb(args.kryptondb_bin, port, None, work / "persisted.log",
                              work, target)
    try:
        _ready, client = wait_ready(process, port, "kryptondb preseed")
        try:
            # The fixture arrives through the wire, the way a real template
            # is seeded: a store that is already restored takes no --seed.
            load_documents(client, TEMPLATE_DB, fixture)
            create_indexes(client, TEMPLATE_DB)
        finally:
            client.close()
    finally:
        # A clean stop: the shutdown writes a checkpoint, so a start from
        # this directory is a restore.
        stop_server(process)
    return target


def run_campaign(args) -> int:
    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    work = pathlib.Path(args.work_dir)
    work.mkdir(parents=True, exist_ok=True)
    # Every measurement gets its own dbpath; a directory left by an earlier
    # campaign would make this one start on top of somebody else's data.
    for stale in work.glob("dbpath-*"):
        shutil.rmtree(stale, ignore_errors=True)
    fixture = work / "fixture"
    meta = build_fixture(fixture, args.users, args.orders, args.sessions)
    print(f"fixture: {meta['documents']} documents in {len(COLLECTIONS)} collections, "
          f"{meta['indexes']} secondary indexes", flush=True)

    plan = host_budget.budget()
    host_budget.guard(plan, args.allow_loaded)
    args.preseeded = prepare_preseeded(args, fixture, work)
    args.persisted = prepare_persisted(args, fixture, work) if args.kryptondb_persisted else None
    scales = [int(value) for value in args.scales.split(",")]

    campaign = Campaign(args, fixture, work)
    campaign.load_ceiling = round(plan["cores"] * 0.6, 2)
    campaign.note({
        "kind": "header",
        "host": {key: plan[key] for key in
                 ("cores", "mem_total_mb", "mem_available_mb", "load1", "load5", "load15")},
        "load_ceiling": campaign.load_ceiling,
        "cores_used": os.cpu_count(),
        "scales": scales,
        "runs": args.runs,
        "warm_samples": args.warm_samples,
        "fixture": {key: meta[key] for key in ("collections", "documents", "indexes")},
        "mix_operations_per_worker": MIX_OPERATIONS,
        "suite_mix": {
            "user_point_reads": 20, "orders_by_user": 20, "orders_date_range": 10,
            "orders_aggregation": 5, "session_token_reads": 5, "users_filtered": 5,
            "writes": 5,
        },
        "date": dt.date.today().isoformat(),
        "store": dict(STORE),
        "durable_mode": dict(DURABLE),
    })

    for run in range(1, args.runs + 1):
        campaign.settle(f"run {run}")
        for order, backends in (("kryptondb-first", ("kryptondb", "mongod")),
                                ("mongod-first", ("mongod", "kryptondb"))):
            for backend in backends:
                campaign.startup_cold(backend, "empty-storage", run, order)
                if backend == "mongod":
                    campaign.startup_cold("mongod", "preseeded-dbpath", run, order)
                if backend == "kryptondb" and args.persisted is not None:
                    campaign.startup_cold("kryptondb", "durable-empty", run, order)
                    campaign.startup_cold("kryptondb", "persisted-template", run, order)
            for backend in backends:
                campaign.startup_warm(backend, run, order)
            for scale in scales:
                for backend in backends:
                    campaign.suite(backend, scale, run, order, meta)

    raw = out_dir / "workflow-raw.jsonl"
    with raw.open("w", encoding="utf-8") as output:
        for entry in campaign.recorded:
            output.write(json.dumps(entry, sort_keys=True) + "\n")
    print(f"results={raw}", flush=True)
    return 0


# --------------------------------------------------------------------------
# Summarize: the per-row tables, derived from the raw file
# --------------------------------------------------------------------------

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


def _value(entry: dict) -> float:
    return entry.get("total_ms", entry.get("median_ms"))


def startup_row(entries: list[dict], row: str, variant: str,
                baseline: str | None = None) -> dict:
    """Per-run medians of the two orders, then the median across runs.

    The mongod dbpath variant has no KryptonDB counterpart, so its ratio is
    taken against KryptonDB's cold row from empty storage -- the only cold
    KryptonDB path there is. The record labels that row as such.

    A KryptonDB row with no mongod counterpart of its own (the durable mode
    over a data directory, measured only on request) is compared with
    `baseline`: the mongod row that also starts from a disk that already
    holds the fixture.
    """
    kdb = [entry for entry in entries if entry["row"] == row and entry["variant"] == variant
           and entry["backend"] == "kryptondb"]
    if not kdb and (row, variant) != ("cold", "empty-storage"):
        kdb = [entry for entry in entries if entry["row"] == "cold"
               and entry["variant"] == "empty-storage" and entry["backend"] == "kryptondb"]
    mongo = [entry for entry in entries if entry["row"] == row
             and entry["variant"] == (baseline or variant) and entry["backend"] == "mongod"]
    ratios, kdbs, mongos = [], [], []
    for run in sorted({entry["run"] for entry in kdb}):
        kdb_run = statistics.median([_value(entry) for entry in kdb if entry["run"] == run])
        mongo_run = statistics.median([_value(entry) for entry in mongo if entry["run"] == run])
        ratios.append(mongo_run / kdb_run)
        kdbs.append(kdb_run)
        mongos.append(mongo_run)
    return {"row": row, "variant": variant, "runs": len(ratios),
            "kryptondb_ms": statistics.median(kdbs), "mongod_ms": statistics.median(mongos),
            "ratio": statistics.median(ratios), "min": min(ratios), "max": max(ratios)}


def paired_ratio(own: list[dict], baseline: list[dict]) -> dict:
    """One row against another, per run then median across runs.

    The ratio is the baseline's time divided by the row's own time, so above
    1.00 means the row is the faster of the two.
    """
    ratios, owns, bases = [], [], []
    for run in sorted({entry["run"] for entry in own}):
        own_run = statistics.median([_value(entry) for entry in own if entry["run"] == run])
        base_run = statistics.median([_value(entry) for entry in baseline
                                      if entry["run"] == run])
        ratios.append(base_run / own_run)
        owns.append(own_run)
        bases.append(base_run)
    return {"own_ms": statistics.median(owns), "baseline_ms": statistics.median(bases),
            "ratio": statistics.median(ratios), "min": min(ratios), "max": max(ratios)}


def durable_rows(entries: list[dict]) -> list[dict]:
    """The opt-in mode's cold starts, each against the row that answers it.

    An empty store is compared with the default mode's cold start -- the same
    measurement with the store taken out -- and a store that already holds the
    fixture is compared with the mongod dbpath that holds it. A row that was
    not measured is left out.
    """
    def select(variant: str, backend: str) -> list[dict]:
        return [entry for entry in entries if entry["kind"] == "startup"
                and entry["row"] == "cold" and entry["variant"] == variant
                and entry["backend"] == backend]

    rows = []
    empty = select("durable-empty", "kryptondb")
    if empty:
        rows.append(dict(paired_ratio(empty, select("empty-storage", "kryptondb")),
                         variant="durable-empty",
                         baseline="cold start, the default in-memory mode"))
    restored = select("persisted-template", "kryptondb")
    if restored:
        rows.append(dict(paired_ratio(restored, select("preseeded-dbpath", "mongod")),
                         variant="persisted-template",
                         baseline="mongod 9.0.9, dbpath holding the fixture"))
    return rows


def suite_row(entries: list[dict], scale: int) -> dict:
    """Wall time per run and order, then the median across runs.

    Setup and teardown shares are per-worker durations summed over the workers
    and divided by the summed per-worker total, so they say how much of the
    work each worker did was copy and cleanup.
    """
    rows = [entry for entry in entries if entry["kind"] == "suite" and entry["scale"] == scale]
    ratios, walls, per_worker, setup, teardown = [], {}, {}, {}, {}
    for backend in ("kryptondb", "mongod"):
        walls[backend] = statistics.median(
            statistics.median([entry["wall_ms"] for entry in rows
                               if entry["backend"] == backend and entry["run"] == run])
            for run in sorted({entry["run"] for entry in rows}))
        per_worker[backend] = statistics.median([entry["per_worker_median_ms"] for entry in rows
                                                 if entry["backend"] == backend])
        setup[backend] = statistics.median([entry["setup_share"] for entry in rows
                                            if entry["backend"] == backend])
        teardown[backend] = statistics.median([entry["teardown_share"] for entry in rows
                                               if entry["backend"] == backend])
    for run in sorted({entry["run"] for entry in rows}):
        kdb_run = statistics.median([entry["wall_ms"] for entry in rows
                                     if entry["backend"] == "kryptondb" and entry["run"] == run])
        mongo_run = statistics.median([entry["wall_ms"] for entry in rows
                                       if entry["backend"] == "mongod" and entry["run"] == run])
        ratios.append(mongo_run / kdb_run)
    return {"scale": scale, "walls": walls, "per_worker": per_worker, "setup": setup,
            "teardown": teardown, "ratio": statistics.median(ratios),
            "min": min(ratios), "max": max(ratios)}


BREAKDOWN = ("spawn_to_first_read", "first_read_to_template", "template_to_copy",
             "copy_to_first_query")


def breakdown_rows(entries: list[dict]) -> list[dict]:
    """Median of each sub-phase across every cold order and run, per variant."""
    rows = []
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
            rows.append({
                "variant": variant, "backend": backend,
                "total": statistics.median([entry["total_ms"] for entry in selected]),
                "phases": {phase: statistics.median([entry["sub"][phase] for entry in selected])
                           for phase in BREAKDOWN},
            })
    return rows


def summarize(out_dir: pathlib.Path) -> int:
    raw = out_dir / "workflow-raw.jsonl"
    entries = [json.loads(line) for line in raw.read_text(encoding="utf-8").splitlines()
               if line.strip()]
    header = next(entry for entry in entries if entry["kind"] == "header")
    startup = [entry for entry in entries if entry["kind"] == "startup"]

    out = ["# Workflow bench: per-row medians", "",
           "Derived from `workflow-raw.jsonl` by `workflow_bench.py summarize`.", "",
           "## Startup", "",
           "| row | kryptondb | mongod 9.0.9 | median | min | max |",
           "|---|---:|---:|---:|---:|---:|"]
    rows = [("cold", "empty-storage", None), ("warm", "warm", None)]
    for row, variant, baseline in rows:
        item = startup_row(startup, row, variant, baseline)
        label = "%s (%s)" % (row, variant) if row == "cold" else "warm"
        out.append("| %s | %s | %s | %.2f× | %.2f× | %.2f× |" % (
            label, fmt_ms(item["kryptondb_ms"]), fmt_ms(item["mongod_ms"]),
            item["ratio"], item["min"], item["max"]))
    durable = durable_rows(entries)
    if durable:
        out += ["", "## The opt-in durable mode", "",
                ("| row | kryptondb | baseline | median | min | max |"), "",
                "|---|---:|---:|---:|---:|---:|"]
        for item in durable:
            label = ("--data-dir, empty store" if item["variant"] == "durable-empty"
                     else "--data-dir, the fixture already in the store")
            out.append("| cold start (%s) | %s | %s (%s) | %.2f× | %.2f× | %.2f× |" % (
                label, fmt_ms(item["own_ms"]), fmt_ms(item["baseline_ms"]),
                item["baseline"], item["ratio"], item["min"], item["max"]))
    out += ["", "## Cold start, by phase (median over both orders and all runs)", "",
            "| variant | backend | total | port to first read | first read to template "
            "| template to copy | copy to first query |",
            "|---|---|---:|---:|---:|---:|---:|"]
    for item in breakdown_rows(entries):
        phases = item["phases"]
        out.append("| %s | %s | %s | %s | %s | %s | %s |" % (
            item["variant"], item["backend"], fmt_ms(item["total"]),
            fmt_ms(phases["spawn_to_first_read"]), fmt_ms(phases["first_read_to_template"]),
            fmt_ms(phases["template_to_copy"]), fmt_ms(phases["copy_to_first_query"])))
    out += ["", "## Suite", "",
            ("| workers | kryptondb wall | kdb per-worker | kdb setup | kdb teardown | "
             "mongod wall | mongod per-worker | mongod setup | mongod teardown "
             "| median | min | max |"),
            "|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for scale in header["scales"]:
        item = suite_row(entries, scale)
        out.append("| %d | %s | %s | %s | %s | %s | %s | %s | %s | %.2f× | %.2f× | %.2f× |" % (
            scale, fmt_ms(item["walls"]["kryptondb"]), fmt_ms(item["per_worker"]["kryptondb"]),
            pct(item["setup"]["kryptondb"]), pct(item["teardown"]["kryptondb"]),
            fmt_ms(item["walls"]["mongod"]), fmt_ms(item["per_worker"]["mongod"]),
            pct(item["setup"]["mongod"]), pct(item["teardown"]["mongod"]),
            item["ratio"], item["min"], item["max"]))
    shapes_path = out_dir / "workflow-mix-shapes.jsonl"
    if shapes_path.exists():
        shapes = [json.loads(line) for line in shapes_path.read_text(encoding="utf-8").splitlines()
                  if line.strip()]
        out += ["", "## Where the suite's query time goes (one query, median per query)", "",
                "| shape | kryptondb | mongod 9.0.9 | median | min | max |",
                "|---|---:|---:|---:|---:|---:|"]
        passes = sorted({entry["pass"] for entry in shapes})
        for name, _reps in SHAPES:
            kdb = [entry["per_query_ms"] for entry in shapes
                   if entry["shape"] == name and entry["backend"] == "kryptondb"]
            mongo = [entry["per_query_ms"] for entry in shapes
                     if entry["shape"] == name and entry["backend"] == "mongod"]
            if not kdb or not mongo:
                continue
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
            out.append("| %s | %s | %s | %.2f× | %.2f× | %.2f× |" % (
                name, fmt_ms(statistics.median(kdb)), fmt_ms(statistics.median(mongo)),
                statistics.median(per_pass), min(per_pass), max(per_pass)))
    (out_dir / "workflow-medians.md").write_text("\n".join(out) + "\n", encoding="utf-8")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    run_parser = sub.add_parser("run")
    run_parser.add_argument("--kryptondb-bin", default="target/release/kryptondb")
    run_parser.add_argument("--mongod-bin", default="mongod")
    run_parser.add_argument("--users", type=int, default=5_000)
    run_parser.add_argument("--orders", type=int, default=40_000)
    run_parser.add_argument("--sessions", type=int, default=5_000)
    run_parser.add_argument("--scales", default="1,10,50")
    run_parser.add_argument("--runs", type=int, default=3)
    run_parser.add_argument("--warm-samples", type=int, default=12)
    run_parser.add_argument("--kryptondb-persisted", action=argparse.BooleanOptionalAction,
                            default=True,
                            help="also measure a cold start from a store that already holds "
                                 "the fixture (on by default; --no-kryptondb-persisted drops it)")
    run_parser.add_argument("--settle-seconds", type=float, default=600)
    run_parser.add_argument("--worker-timeout", type=float, default=900)
    run_parser.add_argument("--out-dir", required=True)
    run_parser.add_argument("--work-dir",
                            default=str(pathlib.Path.home() / ".capy/work/workflow-bench"))
    host_budget.add_arguments(run_parser)

    shapes_parser = sub.add_parser("shapes")
    shapes_parser.add_argument("--kryptondb-bin", default="target/release/kryptondb")
    shapes_parser.add_argument("--mongod-bin", default="mongod")
    shapes_parser.add_argument("--users", type=int, default=5_000)
    shapes_parser.add_argument("--orders", type=int, default=40_000)
    shapes_parser.add_argument("--sessions", type=int, default=5_000)
    shapes_parser.add_argument("--passes", type=int, default=3)
    shapes_parser.add_argument("--out-dir", required=True)
    shapes_parser.add_argument("--work-dir",
                               default=str(pathlib.Path.home() / ".capy/work/workflow-bench"))
    host_budget.add_arguments(shapes_parser)

    sum_parser = sub.add_parser("summarize")
    sum_parser.add_argument("--out-dir", required=True)

    args = parser.parse_args()
    if args.command == "summarize":
        return summarize(pathlib.Path(args.out_dir))
    if args.command == "shapes":
        return measure_shapes(args)
    return run_campaign(args)


if __name__ == "__main__":
    sys.exit(main())
