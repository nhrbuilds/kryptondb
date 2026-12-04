#!/usr/bin/env python3
"""Check what a client SEES when the connection budget is exhausted.

The server waits for a permit, then refuses with a MongoDB-shaped error
(`ok: 0`, code 24). The point of this check is the DRIVER's view: the
error must arrive as a MongoDB error, not as "connection closed" — a
network error means the agent retries blindly, and a shaped error means it
can read the code and back off.

**The permit is held by a RAW socket.** A pymongo client opens more than one
connection (a monitor and a command connection), so a client holding "the"
permit does not hold exactly one. A bare socket holds exactly one: the
server takes a permit for every connection it accepts, whatever the client
sends on it.

Usage:
    python3 probe_connection_budget.py --uri mongodb://127.0.0.1:27299/?directConnection=true
"""

from __future__ import annotations

import argparse
import socket
import sys

from pymongo import MongoClient
from pymongo.errors import PyMongoError


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--uri", default="mongodb://127.0.0.1:27299/?directConnection=true")
    parser.add_argument("--selection-timeout-ms", type=int, default=30000)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=27299)
    args = parser.parse_args()

    # A bare socket holds the permit: the server takes one for every
    # connection it accepts.
    holder = socket.create_connection((args.host, args.port), timeout=5)
    print("holder: connected, and holds one permit")

    client = MongoClient(args.uri, serverSelectionTimeoutMS=args.selection_timeout_ms)
    try:
        client.admin.command("ping")
    except PyMongoError as error:
        text = str(error)
        # The driver's own short form is `code: 24`; the full error document
        # is `'code': 24`. Either is the server's shaped refusal.
        shaped = "Too many connections" in text and ("code: 24" in text or "'code': 24" in text)
        print(f"client: {type(error).__name__}: {text}")
        print("VERDICT:", "shaped MongoDB error" if shaped else "NOT a shaped error")
        client.close()
        holder.close()
        return 0 if shaped else 1
    print("client: served — the budget was not exhausted")
    client.close()
    holder.close()
    return 1


if __name__ == "__main__":
    sys.exit(main())
