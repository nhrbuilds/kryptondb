#!/usr/bin/env python3
"""Probe a REAL BSON `undefined` (type 0x06) against a live server.

mongosh serialises JavaScript `undefined` as BSON **null**, so a shell probe
can never exercise the undefined operand at all. This speaks raw OP_MSG so
the type byte is ours.

    python3 scripts/perf-campaign/probe_undefined_nullish.py 27099
    python3 scripts/perf-campaign/probe_undefined_nullish.py 27199

Records, for a corpus holding an explicit undefined, an explicit null and a
missing field, what `$ne` / `$nin` / `$eq` / `$in` / a bare equality do with
a real undefined operand, and what they do with a null one.
"""

import socket
import struct
import sys

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 27099
DB = "undef_probe"
COLL = "c"

# ---- minimal BSON encoder (only what this probe needs) -------------------

UNDEFINED = 0x06
NULL = 0x0A
INT32 = 0x10
STRING = 0x02
BOOL = 0x08
ARRAY = 0x04
DOCUMENT = 0x03
DOUBLE = 0x01


def cstr(s: str) -> bytes:
    return s.encode("utf-8") + b"\x00"


def el(ty: int, name: str, payload: bytes) -> bytes:
    return bytes([ty]) + cstr(name) + payload


def i32(v: int) -> bytes:
    return struct.pack("<i", v)


def s(v: str) -> bytes:
    b = v.encode("utf-8") + b"\x00"
    return struct.pack("<i", len(b)) + b


def undef(name: str) -> bytes:
    return el(UNDEFINED, name, b"")


def nul(name: str) -> bytes:
    return el(NULL, name, b"")


def i32el(name: str, v: int) -> bytes:
    return el(INT32, name, i32(v))


def streel(name: str, v: str) -> bytes:
    return el(STRING, name, s(v))


def doc(*elements: bytes) -> bytes:
    body = b"".join(elements) + b"\x00"
    return struct.pack("<i", len(body) + 4) + body


def arr(name: str, *items: bytes) -> bytes:
    # A BSON array is a document whose keys are "0", "1", ...
    return el(ARRAY, name, doc(*items))


# ---- OP_MSG --------------------------------------------------------------


def op_msg(body: bytes, request_id: int = 1) -> bytes:
    # OP_MSG: header, flagBits (uint32), then sections. A section is a
    # `kind` BYTE followed by its payload; kind 0 is the body document.
    section = b"\x00" + body
    flags = 0
    total = 16 + 4 + len(section)
    header = struct.pack("<iiii", total, request_id, 0, 2013)  # opcode 2013
    return header + struct.pack("<I", flags) + section


class Conn:
    def __init__(self, port: int):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=20)
        self.rid = 0

    def call(self, command: bytes) -> bytes:
        self.rid += 1
        self.sock.sendall(op_msg(command, self.rid))
        head = b""
        while len(head) < 16:
            chunk = self.sock.recv(16 - len(head))
            if not chunk:
                raise RuntimeError("connection closed")
            head += chunk
        total = struct.unpack("<i", head[:4])[0]
        rest = b""
        while len(rest) < total - 16:
            chunk = self.sock.recv(total - 16 - len(rest))
            if not chunk:
                raise RuntimeError("connection closed")
            rest += chunk
        # Skip the 4-byte flags, then read the sections. A `find` reply is a
        # kind-0 body; a cursor batch arrives as a kind-1 document sequence.
        payload = rest[4:]
        i = 0
        while i < len(payload):
            kind = payload[i]
            i += 1
            if kind == 0:
                n = struct.unpack("<i", payload[i : i + 4])[0]
                return payload[i : i + n]
            if kind == 1:
                n = struct.unpack("<i", payload[i : i + 4])[0]
                sec = payload[i : i + n]
                _, j = read_cstring(sec, 0)
                return sec[j:]
            break
        return payload


# ---- a tiny reader, enough to pull `cursor.firstBatch[]._id` -------------


def read_cstring(buf: bytes, i: int):
    j = buf.index(b"\x00", i)
    return buf[i:j].decode("utf-8", "replace"), j + 1


def skip_value(buf: bytes, i: int, ty: int) -> int:
    if ty == DOUBLE:
        return i + 8
    if ty == STRING:
        n = struct.unpack("<i", buf[i : i + 4])[0]
        return i + 4 + n
    if ty == DOCUMENT or ty == ARRAY:
        n = struct.unpack("<i", buf[i : i + 4])[0]
        return i + n
    if ty == BOOL:
        return i + 1
    if ty in (NULL, UNDEFINED):
        return i
    if ty == INT32:
        return i + 4
    if ty == 0x12:  # int64
        return i + 8
    if ty == 0x07:  # objectId
        return i + 12
    if ty == 0x09:  # datetime
        return i + 8
    raise ValueError(f"unhandled type 0x{ty:02x}")


def extract_errmsg(reply: bytes) -> str:
    """The `errmsg` string and `code` int32 out of an error reply."""
    msg, code = "", ""
    i = reply.find(b"\x02errmsg\x00")
    if i >= 0:
        i += 9
        n = struct.unpack("<i", reply[i : i + 4])[0]
        msg = reply[i + 4 : i + 4 + n - 1].decode("utf-8", "replace")
    j = reply.find(b"\x10code\x00")
    if j >= 0:
        j += 6
        code = struct.unpack("<i", reply[j : j + 4])[0]
    return f"{code} {msg}"


def find_ids(reply: bytes):
    ids = []

    def walk(buf: bytes):
        if len(buf) < 5:
            return
        i = 4
        end = struct.unpack("<i", buf[:4])[0]
        while i < end - 1:
            ty = buf[i]
            if ty == 0x00:
                return
            name, i = read_cstring(buf, i + 1)
            start = i
            try:
                i = skip_value(buf, i, ty)
            except ValueError:
                return
            if name == "_id" and ty == INT32:
                ids.append(struct.unpack("<i", buf[start : start + 4])[0])
            elif ty in (DOCUMENT, ARRAY):
                walk(buf[start:i])

    walk(reply)
    return sorted(set(ids))


def main() -> None:
    c = Conn(PORT)

    # Drop and re-seed: an explicit undefined, an explicit null, a missing
    # field, and one ordinary string so the answers are distinguishable.
    c.call(doc(el(STRING, "drop", s(COLL)), el(STRING, "$db", s(DB))))
    seed = [
        doc(i32el("_id", 1), undef("s")),
        doc(i32el("_id", 2), nul("s")),
        doc(i32el("_id", 3)),
        doc(i32el("_id", 4), streel("s", "v0")),
    ]
    for d in seed:
        reply = c.call(
            doc(
                el(STRING, "insert", s(COLL)),
                arr("documents", el(DOCUMENT, "0", d)),
                el(STRING, "$db", s(DB)),
            )
        )
        # A failed insert must be loud, or every answer below would be
        # measuring an empty collection.
        if b"errmsg" in reply:
            print(f"INSERT FAILED: {reply[:220]!r}")
            return

    print(f"port {PORT}: corpus = 1 undefined, 2 null, 3 missing, 4 \"v0\"")
    print("")

    ne_undef = doc(el(DOCUMENT, "s", doc(undef("$ne"))))
    ne_null = doc(el(DOCUMENT, "s", doc(nul("$ne"))))
    nin_undef = doc(el(DOCUMENT, "s", doc(arr("$nin", undef("0")))))
    nin_null = doc(el(DOCUMENT, "s", doc(arr("$nin", nul("0")))))
    eq_undef = doc(el(DOCUMENT, "s", doc(undef("$eq"))))
    eq_null = doc(el(DOCUMENT, "s", doc(nul("$eq"))))
    in_undef = doc(el(DOCUMENT, "s", doc(arr("$in", undef("0")))))
    in_null = doc(el(DOCUMENT, "s", doc(arr("$in", nul("0")))))
    bare_undef = doc(el(UNDEFINED, "s", b""))
    bare_null = doc(el(NULL, "s", b""))
    exists_true = doc(el(DOCUMENT, "s", doc(el(BOOL, "$exists", b"\x01"))))

    cases = [
        ("bare undefined", bare_undef),
        ("bare null", bare_null),
        ("$eq undefined", eq_undef),
        ("$eq null", eq_null),
        ("$in [undefined]", in_undef),
        ("$in [null]", in_null),
        ("$ne undefined", ne_undef),
        ("$ne null", ne_null),
        ("$nin [undefined]", nin_undef),
        ("$nin [null]", nin_null),
        ("$exists true", exists_true),
    ]

    for label, filt in cases:
        reply = c.call(
            doc(
                el(STRING, "find", s(COLL)),
                el(DOCUMENT, "filter", filt),
                el(DOCUMENT, "projection", doc(i32el("_id", 1))),
                el(STRING, "$db", s(DB)),
            )
        )
        if b"errmsg" in reply:
            # An error reply has no cursor, and reporting it as `[]` would
            # make a refusal look like an empty result set.
            got = "ERROR " + extract_errmsg(reply)
        else:
            got = find_ids(reply)
        print(f"  {label:20s} -> {got}")


if __name__ == "__main__":
    main()
