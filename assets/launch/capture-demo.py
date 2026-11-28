"""Capture an isolation demo from a locally built mgx CLI and PyMongo."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import time

from pymongo import MongoClient


ROOT = Path(__file__).resolve().parents[2]


def capture(binary: Path, work: Path, port: int) -> dict:
    def command(*args):
        return subprocess.check_output(args, cwd=work, text=True, timeout=10).strip()

    seed = work / "fixtures" / "app"
    seed.mkdir(parents=True)
    (seed / "items.json").write_text('{"_id":"fixture","value":"seed"}\n')
    origin = f"mongodb://127.0.0.1:{port}"
    with (work / "server.log").open("w+") as log:
        server = subprocess.Popen(
            [str(binary), "run", "--no-socket", "--port", str(port),
             "--seed", str(work / "fixtures")],
            cwd=work, stdout=log, stderr=log,
        )
        try:
            deadline = time.monotonic() + 10
            while True:
                log.seek(0)
                if "ready —" in log.read() and server.poll() is None:
                    break
                if server.poll() is not None or time.monotonic() >= deadline:
                    log.seek(0)
                    raise RuntimeError(f"mgx did not report its listener:\n{log.read()}")
                time.sleep(.05)
            args = ("branch", "app", "agent-01", "--ttl", "30m")
            branch_url = command(str(binary), *args, "--uri", origin)
            key = {"_id": "fixture"}
            with (
                MongoClient(branch_url, timeoutMS=5000) as branch,
                MongoClient(origin + "/app", timeoutMS=5000) as template,
            ):
                branch_items = branch.get_default_database()["items"]
                seed_items = template.get_default_database()["items"]
                branch_items.update_one(key, {"$set": {"value": "draft"}})
                branch_value = json.dumps(branch_items.find_one(key)["value"])
                seed_value = json.dumps(seed_items.find_one(key)["value"])
            if (branch_value, seed_value) != ('"draft"', '"seed"'):
                raise RuntimeError(f"unexpected branch and seed values: {branch_value}, {seed_value}")
            command(str(binary), "drop", "agent-01", "--uri", origin)
            return {
                "command": "mgx " + " ".join(args),
                "endpoint": origin,
                "url": branch_url,
                "branch": "agent-01",
                "seed": "app",
                "branch_value": branch_value,
                "seed_value": seed_value,
            }
        finally:
            server.terminate()
            try:
                server.wait(timeout=6)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--port", type=int, default=27027)
    parser.add_argument("--out", type=Path, default=Path(__file__).with_name("demo.json"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix=".mgx-demo-", dir=ROOT) as directory:
        result = capture(args.binary.resolve(strict=True), Path(directory), args.port)
    args.out.write_text(json.dumps(result, indent=2) + "\n")
