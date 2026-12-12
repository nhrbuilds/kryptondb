#!/usr/bin/env python3
"""The agent surface's HOOK WIRING, exercised against a live server.

WHY THIS EXISTS. Phase 2's item 5 (the hook installers) was the only part
of the release recorded as unverified: "nothing here has fired these hooks
inside a live Claude Code session". This script fires them.

WHAT IT EXERCISES, and what it does NOT:

  EXERCISED HERE:
    * The installer writes .claude/settings.json, and the file's OWN
      entries are executed -- the exact command and argument triple the
      file records, fed the event JSON on stdin the way a tool feeds it.
    * SubagentStart creates the branch, and the server holds it.
    * PreToolUse rewrites a Bash command, and the REWRITTEN command runs
      with the branch's environment injected, pointing at that branch.
    * The branch inherits the template's documents, and the sealed
      template refuses a write (code 13) while the branch stays writable.
    * SubagentStop retires that branch, by name, and the server drops it.
    * A non-Bash tool call is a no-op, and a command already routed
      through the wrapper is not wrapped twice.
    * The denial path: with the server unreachable, PreToolUse DENIES the
      call rather than letting it run against another database.
    * uninstall removes exactly the three entries the installer owns.

  NOT EXERCISED HERE:
    * Claude Code itself invoking the hooks. This script is not Claude
      Code; it is the contract the tool would drive. 'kryptondb agent
      doctor' therefore still reports the wiring as "verified": false,
      and that stays true.

Usage:
  python3 hook_exercise.py --binary <path/to/kryptondb> [--port 27300]
  python3 hook_exercise.py --binary <path> --out results/hook-exercise.md
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from pymongo import MongoClient

DB = "hook_exercise"
COLL = "items"
# The template database the config names, and the collection the branch
# inherits from it. The seed document goes in HERE, not in DB: DB is only
# the scratch database this script talks to.
TEMPLATE = "app"


def checksum(path: str) -> str:
    """The binary's md5, so the result names the exact build it ran."""
    digest = hashlib.md5()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


class Server:
    """A KryptonDB server for the exercise, on its own port."""

    def __init__(self, binary: str, port: int):
        self.binary = binary
        self.port = port
        self.proc = None

    def __enter__(self):
        self.proc = subprocess.Popen(
            [self.binary, "run", "--port", str(self.port), "--no-socket"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            stdin=subprocess.DEVNULL,
            start_new_session=True,
        )
        uri = "mongodb://127.0.0.1:%d/?directConnection=true" % self.port
        for _ in range(60):
            try:
                MongoClient(uri, serverSelectionTimeoutMS=500).admin.command("ping")
                return self
            except Exception:
                time.sleep(0.25)
        raise RuntimeError("the server on port %d did not come up" % self.port)

    def __exit__(self, *exc):
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()

    def client(self):
        return MongoClient(
            "mongodb://127.0.0.1:%d/?directConnection=true" % self.port,
            serverSelectionTimeoutMS=3000,
        )


def databases(server) -> list:
    with server.client() as client:
        return sorted(d["name"] for d in client.admin.command("listDatabases")["databases"])


def fire(binary, root, event, payload):
    """Run one hook entry point with the event JSON on stdin."""
    proc = subprocess.run(
        [binary, "agent", "hook", event],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        cwd=str(root),
    )
    return proc.returncode, proc.stdout.strip(), proc.stderr.strip()


class Report:
    """The result, as checks with evidence."""

    def __init__(self):
        self.lines = []
        self.checks = []

    def check(self, ok, name, evidence=""):
        self.checks.append((bool(ok), name, evidence))
        self.lines.append("| %s | %s | %s |" % ("PASS" if ok else "FAIL", name, evidence))

    @property
    def ok(self):
        return all(ok for ok, _, _ in self.checks)

    def body(self, header):
        table = [
            "| Result | Check | Evidence |",
            "|---|---|---|",
        ] + self.lines
        return "\n".join(list(header) + [""] + table + [""])


def run(binary: str, port: int) -> Report:
    report = Report()
    root = Path(tempfile.mkdtemp(prefix="kryptondb-hook-exercise-"))
    try:
        (root / ".kryptondb").mkdir(parents=True)
        (root / ".kryptondb" / "agent.json").write_text(
            json.dumps(
                {
                    "version": 1,
                    "template": "app",
                    "ttl": "10m",
                    "grace": "5s",
                    "server": "127.0.0.1:%d" % port,
                }
            )
        )

        with Server(binary, port) as server:
            # The template: a document to inherit, and sealed so a write to
            # it is refused.
            with server.client() as client:
                client[TEMPLATE][COLL].insert_one({"_id": "template-doc", "i": 0})
                client.admin.command({"sealDatabase": TEMPLATE})

            setup = subprocess.run(
                [binary, "agent", "setup", "--server", "127.0.0.1:%d" % port],
                capture_output=True,
                text=True,
                cwd=str(root),
            )
            report.check(
                setup.returncode == 0,
                "setup installs the hooks",
                "exit=%d" % setup.returncode,
            )

            settings_path = root / ".claude" / "settings.json"
            report.check(
                settings_path.is_file(),
                "the installer wrote .claude/settings.json",
                str(settings_path),
            )
            settings = json.loads(settings_path.read_text())
            hooks = settings.get("hooks", {})
            report.check(
                set(hooks) == {"SubagentStart", "PreToolUse", "SubagentStop"},
                "all three events are wired",
                ", ".join(sorted(hooks)),
            )

            base = {
                "session_id": "sess-exercise",
                "agent_type": "subagent",
                "agent_id": "e1",
                "cwd": str(root),
            }

            def installed_command(event):
                for entry in hooks[event]:
                    for hook in entry["hooks"]:
                        return [hook["command"]] + list(hook.get("args", []))
                raise KeyError(event)

            cmd = installed_command("SubagentStart")
            proc = subprocess.run(
                cmd, input=json.dumps(base), capture_output=True, text=True, cwd=str(root)
            )
            out = proc.stdout.strip()
            report.check(proc.returncode == 0, "SubagentStart exits 0", out[:160])
            branch = ""
            try:
                context = json.loads(out)["hookSpecificOutput"]["additionalContext"]
                branch = context.split("'")[1]
            except Exception:
                pass
            report.check(bool(branch), "SubagentStart names the branch", branch)
            names = databases(server)
            report.check(
                branch in names,
                "the server holds that branch",
                ", ".join(names),
            )

            # PreToolUse: the rewrite, then the rewrite's PURPOSE.
            probe = "echo URI=$MONGODB_URI BRANCH=$KRYPTONDB_BRANCH ISOLATED=$KRYPTONDB_ISOLATED"
            payload = dict(
                base, tool_name="Bash", tool_input={"command": probe, "description": "env"}
            )
            proc = subprocess.run(
                installed_command("PreToolUse"),
                input=json.dumps(payload),
                capture_output=True,
                text=True,
                cwd=str(root),
            )
            out = proc.stdout.strip()
            report.check(proc.returncode == 0, "PreToolUse exits 0", out[:160])
            updated = {}
            rewritten = ""
            try:
                updated = json.loads(out)["hookSpecificOutput"]["updatedInput"]
                rewritten = updated["command"]
            except Exception:
                pass
            report.check(
                "agent exec" in rewritten and "permissionDecision" not in out,
                "the rewrite routes through the wrapper and adds no permission decision",
                rewritten[:160],
            )
            report.check(
                updated.get("description") == "env",
                "the rewrite keeps the tool input's other fields",
                "description=%r" % updated.get("description"),
            )

            ran = subprocess.run(
                ["/bin/sh", "-c", rewritten], capture_output=True, text=True, cwd=str(root)
            )
            env = ran.stdout
            report.check(
                ran.returncode == 0 and branch in env and "ISOLATED=1" in env,
                "the REWRITTEN command runs with that branch's environment injected",
                env.strip().replace("\n", " | "),
            )

            # A non-Bash call is a no-op; a wrapped command is not wrapped twice.
            other = dict(base, tool_name="Read", tool_input={"file_path": "/tmp/x"})
            rc, out, err = fire(binary, root, "pre-tool-use", other)
            report.check(
                rc == 0 and not out,
                "a non-Bash tool call is a no-op",
                "exit=%d output=%r" % (rc, out),
            )
            already = dict(
                base,
                tool_name="Bash",
                tool_input={"command": "kryptondb agent exec -- npm test"},
            )
            rc, out, err = fire(binary, root, "pre-tool-use", already)
            report.check(
                rc == 0 and not out,
                "a command already routed through the wrapper is not wrapped twice",
                "exit=%d output=%r" % (rc, out),
            )

            # Isolation: the branch inherits the template; the seal holds.
            with server.client() as client:
                docs = list(client[branch][COLL].find({}, {"_id": 1}))
                report.check(
                    docs == [{"_id": "template-doc"}],
                    "the branch inherits the template's documents",
                    str(docs),
                )
                try:
                    client[TEMPLATE][COLL].insert_one({"_id": "illegal"})
                    report.check(False, "a write to the sealed template is refused", "ACCEPTED")
                except Exception as error:
                    report.check(
                        getattr(error, "code", None) == 13,
                        "a write to the sealed template is refused with code 13",
                        "code=%s" % getattr(error, "code", None),
                    )
                # The other half of the same guarantee: the agent's OWN branch
                # stays writable. A seal that also froze the branch would
                # make the agent surface useless.
                try:
                    client[branch][COLL].insert_one({"_id": "agent-write", "i": 1})
                    found = client[branch][COLL].find_one({"_id": "agent-write"})
                    report.check(
                        found is not None,
                        "the agent's own branch stays writable",
                        "wrote and read back one document",
                    )
                except Exception as error:
                    report.check(
                        False,
                        "the agent's own branch stays writable",
                        "refused: %s" % error,
                    )

            # SubagentStop: retire that branch, by name.
            proc = subprocess.run(
                installed_command("SubagentStop"),
                input=json.dumps(base),
                capture_output=True,
                text=True,
                cwd=str(root),
            )
            time.sleep(1.0)
            names = databases(server)
            report.check(
                proc.returncode == 0 and branch not in names,
                "SubagentStop retires that branch and the server drops it",
                "exit=%d databases=%s" % (proc.returncode, names),
            )

            # The denial path: the server is gone, the call is denied.
            with Server(binary, free_port()) as other_server:
                dead_port = other_server.port
            config_path = root / ".kryptondb" / "agent.json"
            config = json.loads(config_path.read_text())
            config["server"] = "127.0.0.1:%d" % dead_port
            config_path.write_text(json.dumps(config))
            payload = dict(base, tool_name="Bash", tool_input={"command": "echo should-not-run"})
            rc, out, err = fire(binary, root, "pre-tool-use", payload)
            report.check(
                "deny" in out,
                "with the server unreachable, PreToolUse DENIES the call",
                (out or err)[:160],
            )

            # uninstall removes exactly what the installer owns.
            proc = subprocess.run(
                [binary, "agent", "uninstall"], capture_output=True, text=True, cwd=str(root)
            )
            after = json.loads(settings_path.read_text()) if settings_path.is_file() else {}
            report.check(
                proc.returncode == 0 and not after.get("hooks"),
                "uninstall removes the three entries the installer owns",
                "exit=%d hooks=%s" % (proc.returncode, list(after.get("hooks", {}))),
            )
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return report


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, help="the kryptondb binary to exercise")
    parser.add_argument("--port", type=int, default=0, help="0 picks a free port")
    parser.add_argument("--out", type=Path, help="write the report here")
    args = parser.parse_args()

    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        parser.error("no such binary: %s" % binary)

    port = args.port or free_port()
    report = run(binary, port)

    header = [
        "# The agent surface's hook wiring, exercised against a live server",
        "",
        "Binary: '%s' (md5 %s). Server: '127.0.0.1:%d', a private instance started by this"
        % (binary, checksum(binary), port),
        "script.",
        "",
        "**What this covers.** The installer wrote '.claude/settings.json', and this script",
        "executed the command and argument triple that FILE records, feeding each hook the",
        "event JSON on stdin the way an agent tool feeds it.",
        "",
        "**What this does not cover.** Claude Code itself invoking the hooks. This is the",
        "contract the tool would drive, not the tool. 'kryptondb agent doctor' therefore",
        "still reports the wiring as unverified, and that stays true.",
    ]
    text = report.body(header)
    print(text)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text)
    sys.exit(0 if report.ok else 1)


if __name__ == "__main__":
    main()
