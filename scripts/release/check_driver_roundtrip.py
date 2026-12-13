#!/usr/bin/env python3
"""Start an unpacked KryptonDB binary and round-trip a document with a real driver.

The archive checks prove the tarball unpacks and the binary prints ``ready``.
This proves the thing a user does next: point the official MongoDB Python
driver at the advertised URI, write a document, and read it back — from the
same client and from a second one, so the bytes are the server's and not the
client's memory.

pymongo talks OP_MSG over TCP exactly as any application would; nothing here
is a stand-in for the driver.
"""

import argparse
import datetime
import decimal
import json
import os
import re
import subprocess
import sys
import time

URI_LINE = re.compile(r"TCP\s+(mongodb://[^\s]+)")


def start_server(binary, workdir, timeout):
    os.makedirs(workdir, exist_ok=True)
    log_path = os.path.join(workdir, "server.log")
    log = open(log_path, "w", encoding="utf-8")
    process = subprocess.Popen(
        [binary, "run", "--port", "0", "--no-socket"],
        cwd=workdir,
        stdin=subprocess.DEVNULL,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    uri = None
    ready = False
    deadline = time.time() + timeout
    while time.time() < deadline:
        if process.poll() is not None:
            break
        with open(log_path, encoding="utf-8", errors="replace") as handle:
            text = handle.read()
        match = URI_LINE.search(text)
        if match:
            uri = match.group(1)
        if re.search(r"^ready", text, re.M):
            ready = True
            break
        time.sleep(0.25)
    if not ready or not uri:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
        with open(log_path, encoding="utf-8", errors="replace") as handle:
            sys.stderr.write(handle.read())
        raise SystemExit("server did not reach a ready state with a TCP URI")
    return process, uri, log_path


def stop_server(process, log_path):
    process.terminate()
    try:
        code = process.wait(timeout=20)
    except subprocess.TimeoutExpired:
        process.kill()
        code = process.wait()
    with open(log_path, encoding="utf-8", errors="replace") as handle:
        text = handle.read()
    if os.name != "nt":
        if not re.search(r"^KryptonDB: shut down", text, re.M):
            sys.stderr.write(text)
            raise SystemExit("server did not shut down cleanly on SIGTERM")
        if code != 0:
            raise SystemExit("server exited with %s after SIGTERM" % code)
    return text


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, help="unpacked kryptondb binary")
    parser.add_argument("--workdir", default="driver-check", help="scratch directory for the server log")
    parser.add_argument("--timeout", type=float, default=60.0, help="seconds to wait for readiness")
    args = parser.parse_args()

    try:
        import pymongo
        from bson.decimal128 import Decimal128
    except ImportError:
        raise SystemExit("pymongo is not importable; install it before running this check")

    binary = os.path.abspath(args.binary)
    print("binary: %s" % binary)
    print("driver: pymongo %s" % pymongo.version)

    process, uri, log_path = start_server(binary, args.workdir, args.timeout)
    try:
        print("server: ready, advertising %s" % uri)
        # directConnection: one server, no topology discovery.
        client = pymongo.MongoClient(uri, directConnection=True, serverSelectionTimeoutMS=20000)
        hello = client.admin.command("hello")
        print(
            "hello: ok=%s maxWireVersion=%s isWritablePrimary=%s connectionId=%s"
            % (
                hello.get("ok"),
                hello.get("maxWireVersion"),
                hello.get("isWritablePrimary"),
                hello.get("connectionId"),
            )
        )

        database = client["driver_check"]
        collection = database["roundtrip"]
        document = {
            "_id": "packaged-archive-roundtrip",
            "kind": "packaged-archive",
            "count": 7,
            "ratio": 0.5,
            "amount": Decimal128(decimal.Decimal("12.34")),
            "tags": ["archive", "driver"],
            "nested": {"written_by": "pymongo"},
            "written_at": datetime.datetime(2026, 12, 13, 0, 0, tzinfo=datetime.timezone.utc),
        }
        collection.insert_one(document)
        print("insert_one: %s written" % document["_id"])

        read_back = collection.find_one({"_id": document["_id"]})
        if read_back is None:
            raise SystemExit("find_one returned nothing for the inserted document")
        if read_back["nested"] != document["nested"] or read_back["count"] != 7:
            raise SystemExit("read back a different document: %r" % (read_back,))
        if read_back["amount"] != Decimal128(decimal.Decimal("12.34")):
            raise SystemExit("decimal value did not round trip: %r" % (read_back["amount"],))
        print("find_one: %s" % json.dumps({k: str(v) for k, v in read_back.items()}, sort_keys=True))

        collection.update_one({"_id": document["_id"]}, {"$inc": {"count": 1}})
        print("update_one: count incremented")

        # A second client proves the document lives in the server: nothing in
        # the first client's cache can answer this.
        second = pymongo.MongoClient(uri, directConnection=True, serverSelectionTimeoutMS=20000)
        reread = second["driver_check"]["roundtrip"].find_one({"_id": document["_id"]})
        if reread is None or reread["count"] != 8:
            raise SystemExit("second client did not see the update: %r" % (reread,))
        print("second client: count=%s (write visible across connections)" % reread["count"])

        total = second["driver_check"]["roundtrip"].count_documents({})
        print("count_documents: %s" % total)
        if total < 1:
            raise SystemExit("count_documents returned %s" % total)
        second.close()
        client.close()
    finally:
        stop_server(process, log_path)

    print("PASS: a packaged archive server answered a real driver with a write and a read back")


if __name__ == "__main__":
    main()
