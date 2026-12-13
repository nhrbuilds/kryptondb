#!/usr/bin/env python3
"""A real driver against a real server in the durable mode.

This is the end-to-end half of the durable-mode CI job: it starts the built
`kryptondb` binary with `--data-dir` and `--durability fsync`, drives it with
pymongo, kills it with no chance to flush, and starts it again on the same
data directory. What the driver was told had happened has to still be true.

Everything the mode promises is checked here, because this is the only place
a *client* rather than an engine test sees it:

* an acknowledged insert, update and delete survive the kill;
* a dropped database stays dropped, and a dropped collection stays dropped;
* a created index is still there, an index the driver dropped is gone;
* a view is still a view (and a dropped view is not);
* a renamed collection is at its new name;
* a capped collection has not resurrected what it evicted;
* a pinned database survives a restart still pinned, and a sealed one still
  refuses writes;
* a branch deadline that passed while the server was down does not come back.

Exit status is 0 only when every check passes; a failure prints what failed
and exits 1.
"""

import argparse
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from pymongo import MongoClient, ASCENDING
from pymongo.errors import OperationFailure


class Server:
    """One `kryptondb run` process, started on a port of its own."""

    def __init__(self, binary, data_dir, extra=()):
        self.binary = binary
        self.data_dir = data_dir
        self.extra = list(extra)
        self.proc = None
        self.port = None
        self.uri = None

    def start(self, wait_ready=True):
        args = [
            self.binary,
            "run",
            "--port",
            "0",
            "--no-socket",
            "--data-dir",
            self.data_dir,
            "--durability",
            "fsync",
        ] + self.extra
        self.proc = subprocess.Popen(
            args,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        if not wait_ready:
            return self
        deadline = time.time() + 40
        while time.time() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                if self.proc.poll() is not None:
                    err = self.proc.stderr.read()
                    raise RuntimeError(
                        f"kryptondb exited before reporting readiness:\n{err}"
                    )
                continue
            marker = "mongodb://127.0.0.1:"
            if marker in line:
                self.uri = line.split(marker, 1)[1].split()[0]
                self.uri = marker + self.uri
                self.port = int(self.uri.rsplit(":", 1)[1].rstrip("/"))
            if line.startswith("ready"):
                if not self.uri:
                    raise RuntimeError("the readiness line carried no address")
                return self
        raise RuntimeError("kryptondb never reported readiness")

    def client(self):
        return MongoClient(
            f"mongodb://127.0.0.1:{self.port}",
            serverSelectionTimeoutMS=5000,
            directConnection=True,
        )

    def kill_hard(self):
        """No flush, no checkpoint, no destructor: a crash."""
        if self.proc is None:
            return
        if os.name == "nt":
            self.proc.kill()
        else:
            self.proc.send_signal(signal.SIGKILL)
        try:
            self.proc.wait(timeout=20)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=20)
        self._close_pipes()

    def stop(self):
        if self.proc is None:
            return
        if self.proc.poll() is None:
            if os.name == "nt":
                self.proc.terminate()
            else:
                self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(timeout=20)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=20)
        self._close_pipes()

    def _close_pipes(self):
        for stream in (self.proc.stdout, self.proc.stderr):
            try:
                if stream is not None:
                    stream.close()
            except Exception:
                pass
        self.proc = None


CHECKS = []


def check(name):
    def register(fn):
        CHECKS.append((name, fn))
        return fn

    return register


def seed(client):
    db = client.app
    db.users.insert_many([{"_id": i, "n": i, "tag": f"t{i}"} for i in range(20)])
    db.users.update_one({"_id": 0}, {"$set": {"tag": "updated"}})
    db.users.delete_one({"_id": 1})
    db.users.create_index([("n", ASCENDING)])
    db.users.create_index([("tag", ASCENDING)], name="tag_1")
    # A database that exists only to be dropped.
    client.stale.users.insert_one({"_id": 1})
    client.drop_database("stale")
    client.app.create_collection("gone")
    client.app.gone.insert_one({"_id": 1})
    client.app.drop_collection("gone")
    client.app.create_collection("capped", capped=True, size=512, max=3)
    for i in range(10):
        client.app.capped.insert_one({"_id": i})
    # A view, and a second one that the driver drops.
    client.app.command(
        "create",
        "actives",
        viewOn="users",
        pipeline=[{"$match": {"n": {"$gte": 10}}}],
    )
    client.app.command("create", "scratch", viewOn="users", pipeline=[])
    client.app.drop_collection("scratch")
    # A rename, inside one database and across two.
    client.app.create_collection("before")
    client.app.before.insert_many([{"_id": i} for i in range(4)])
    client.app.before.rename("after")
    client.archive.create_collection("moved")
    client.archive.moved.insert_many([{"_id": i} for i in range(3)])
    client.admin.command({"renameCollection": "archive.moved", "to": "archive.kept"})


def configure(client):
    """The state a driver sets with commands rather than documents."""
    # A sealed template: its contents are frozen, so it must still be frozen
    # after a restart.
    client.app__sealed.users.insert_one({"_id": 1})
    assert client.admin.command({"sealDatabase": "app__sealed"})["sealed"] is True
    # A pin: the janitor never drops it, however stale its deadline.
    assert client.admin.command({"pinDatabase": "archive"})["pinned"] is True


@check("an acknowledged insert survives the kill")
def _(client):
    docs = list(client.app.users.find().sort("_id"))
    ids = [d["_id"] for d in docs]
    expected = [i for i in range(20) if i != 1]
    assert ids == expected, f"documents came back as {ids}"


@check("an acknowledged update survives the kill")
def _(client):
    doc = client.app.users.find_one({"_id": 0})
    assert doc["tag"] == "updated", f"the update was lost: {doc}"


@check("an acknowledged delete stays deleted")
def _(client):
    assert client.app.users.find_one({"_id": 1}) is None


@check("a created index is still there")
def _(client):
    names = {i["name"] for i in client.app.users.list_indexes()}
    assert names == {"_id_", "n_1", "tag_1"}, f"indexes came back as {names}"


@check("a dropped collection stays dropped")
def _(client):
    assert "gone" not in client.app.list_collection_names()


@check("a dropped database stays dropped")
def _(client):
    assert "stale" not in client.list_database_names()
    assert client.stale.users.count_documents({}) == 0


@check("a view is still a view, and a dropped view is not")
def _(client):
    infos = {c["name"]: c["type"] for c in client.app.list_collections()}
    assert infos.get("actives") == "view", f"actives came back as {infos.get('actives')}"
    assert "scratch" not in infos, "the dropped view came back"
    n = client.app.actives.count_documents({})
    assert n == 10, f"the view answered {n} rather than 10"


@check("a renamed collection is at its new name")
def _(client):
    names = client.app.list_collection_names()
    assert "after" in names and "before" not in names, f"names came back as {names}"
    assert client.app.after.count_documents({}) == 4
    assert "kept" in client.archive.list_collection_names()
    assert "moved" not in client.archive.list_collection_names()


@check("a capped collection has not resurrected what it evicted")
def _(client):
    ids = [d["_id"] for d in client.app.capped.find().sort("_id")]
    assert ids == [7, 8, 9], f"the capped collection came back as {ids}"


@check("a pinned database is still pinned")
def _(client):
    status = client.admin.command({"runtimeStatus": 1})
    pinned = status.get("pinnedDatabases") or []
    assert "archive" in pinned, f"pinned databases came back as {pinned}"


@check("a sealed template still refuses writes")
def _(client):
    status = client.admin.command({"runtimeStatus": 1})
    sealed = status.get("sealedDatabases") or []
    assert "app__sealed" in sealed, f"sealed databases came back as {sealed}"
    try:
        client.app__sealed.users.insert_one({"_id": 2})
    except OperationFailure as e:
        assert e.code == 13, f"the refusal carried code {e.code}"
    else:
        raise AssertionError("the sealed template accepted a write")


@check("a branch whose deadline passed while the server was down does not come back")
def _(client):
    assert "shortlived" not in client.list_database_names(), (
        "the expired branch came back"
    )


def run(binary, keep=False):
    work = tempfile.mkdtemp(prefix="kryptondb-durable-")
    data = os.path.join(work, "data")
    os.makedirs(data, exist_ok=True)
    first = Server(binary, data)
    try:
        first.start()
        client = first.client()
        seed(client)
        configure(client)
        # A branch with a short deadline, which will pass while the server
        # is down. `--durability fsync` means its deadline is on the disk.
        client.admin.command(
            {"forkDatabase": "app", "as": "shortlived", "ttlMillis": 1500}
        )
        assert client.shortlived.users.count_documents({}) == 19
        first.stop()
        time.sleep(2.0)
    finally:
        first.kill_hard()

    second = Server(binary, data)
    failures = []
    try:
        second.start()
        client = second.client()
        for name, fn in CHECKS:
            try:
                fn(client)
                print(f"ok   {name}")
            except Exception as e:  # noqa: BLE001 - every failure is reported
                failures.append((name, e))
                print(f"FAIL {name}: {e}")
        client.close()
    finally:
        second.kill_hard()
        if not keep:
            shutil.rmtree(work, ignore_errors=True)
        else:
            print(f"data directory kept at {data}")
    if failures:
        print(f"\n{len(failures)} check(s) failed", file=sys.stderr)
        return 1
    print(f"\nall {len(CHECKS)} checks passed against a real driver")
    return 0


def resolve_binary(path: str) -> str:
    """The binary's real path, including the name Windows gives an executable."""
    candidate = Path(path)
    if candidate.is_dir():
        candidate = candidate / "kryptondb"
    if not candidate.exists() and candidate.suffix != ".exe":
        # `cargo build` writes `kryptondb.exe` on Windows; the workflows pass
        # the name without a suffix so one step serves every platform.
        with_suffix = candidate.with_name(candidate.name + ".exe")
        if with_suffix.exists():
            candidate = with_suffix
    return str(candidate.resolve())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kryptondb-bin", required=True)
    parser.add_argument("--keep", action="store_true")
    args = parser.parse_args()
    binary = resolve_binary(args.kryptondb_bin)
    if not os.path.exists(binary):
        print(f"no such binary: {binary}", file=sys.stderr)
        return 2
    return run(binary, keep=args.keep)


if __name__ == "__main__":
    sys.exit(main())
