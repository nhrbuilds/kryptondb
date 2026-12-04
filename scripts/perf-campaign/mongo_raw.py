#!/usr/bin/env python3
"""A minimal raw OP_MSG client with full BSON encode/decode.

mongosh cannot express a real BSON `undefined` — it serialises JavaScript
`undefined` as **null** — so no shell probe can reach the undefined operand or
a stored undefined value. This module speaks the wire protocol directly, so
every type byte is ours and every reply is decoded with its type intact.

Used by the differential harnesses in this directory. It is deliberately
small: no connection pooling, no auth, no TLS, no cursor batching beyond what
the probes need.
"""

from __future__ import annotations

import socket
import struct
from typing import Any

# ---- type bytes ----------------------------------------------------------

T_DOUBLE = 0x01
T_STRING = 0x02
T_DOC = 0x03
T_ARRAY = 0x04
T_BINARY = 0x05
T_UNDEF = 0x06
T_OID = 0x07
T_BOOL = 0x08
T_DATE = 0x09
T_NULL = 0x0A
T_REGEX = 0x0B
T_DBPOINTER = 0x0C
T_CODE = 0x0D
T_SYMBOL = 0x0E
T_CODEWS = 0x0F
T_INT32 = 0x10
T_TS = 0x11
T_INT64 = 0x12
T_DEC128 = 0x13
T_MINKEY = 0xFF
T_MAXKEY = 0x7F

TYPE_NAMES = {
    T_DOUBLE: "double",
    T_STRING: "string",
    T_DOC: "object",
    T_ARRAY: "array",
    T_BINARY: "binData",
    T_UNDEF: "undefined",
    T_OID: "objectId",
    T_BOOL: "bool",
    T_DATE: "date",
    T_NULL: "null",
    T_REGEX: "regex",
    T_DBPOINTER: "dbPointer",
    T_CODE: "javascript",
    T_SYMBOL: "symbol",
    T_CODEWS: "javascriptWithScope",
    T_INT32: "int",
    T_TS: "timestamp",
    T_INT64: "long",
    T_DEC128: "decimal",
    T_MINKEY: "minKey",
    T_MAXKEY: "maxKey",
}


# ---- a decoded value, type-faithful --------------------------------------


class V:
    """One decoded BSON value: its type byte and its Python payload.

    Equality and hashing go through `key()`, so an `undefined` and a `null`
    stay distinguishable — which is the whole point of this module.
    """

    __slots__ = ("ty", "v")

    def __init__(self, ty: int, v: Any):
        self.ty = ty
        self.v = v

    @property
    def name(self) -> str:
        return TYPE_NAMES.get(self.ty, f"0x{self.ty:02x}")

    def key(self):
        return (self.ty, _canonical(self.v))

    def __eq__(self, other):
        return isinstance(other, V) and self.key() == other.key()

    def __hash__(self):
        return hash(self.key())

    def __repr__(self):
        return f"{self.name}({self.v!r})"


def _canonical(v: Any):
    if isinstance(v, dict):
        # Field order matters for a document's identity in BSON, and the
        # probes compare documents, so keep it as an ordered tuple.
        return tuple((k, _canonical(x)) for k, x in v.items())
    if isinstance(v, list):
        return tuple(_canonical(x) for x in v)
    return v


# ---- encoder -------------------------------------------------------------


def cstr(s: str) -> bytes:
    return s.encode("utf-8") + b"\x00"


def el(ty: int, name: str, payload: bytes) -> bytes:
    return bytes([ty]) + cstr(name) + payload


def i32(v: int) -> bytes:
    return struct.pack("<i", v)


def i64(v: int) -> bytes:
    return struct.pack("<q", v)


def _str_payload(s: str) -> bytes:
    b = s.encode("utf-8") + b"\x00"
    return struct.pack("<i", len(b)) + b


def e_double(name: str, v: float) -> bytes:
    return el(T_DOUBLE, name, struct.pack("<d", v))


def e_string(name: str, v: str) -> bytes:
    return el(T_STRING, name, _str_payload(v))


def e_doc(name: str, d: bytes) -> bytes:
    return el(T_DOC, name, d)


def e_array(name: str, d: bytes) -> bytes:
    return el(T_ARRAY, name, d)


def e_binary(name: str, subtype: int, data: bytes) -> bytes:
    return el(T_BINARY, name, struct.pack("<i", len(data)) + bytes([subtype]) + data)


def e_undefined(name: str) -> bytes:
    return el(T_UNDEF, name, b"")


def e_oid(name: str, raw: bytes) -> bytes:
    assert len(raw) == 12
    return el(T_OID, name, raw)


def e_bool(name: str, v: bool) -> bytes:
    return el(T_BOOL, name, b"\x01" if v else b"\x00")


def e_date(name: str, millis: int) -> bytes:
    return el(T_DATE, name, i64(millis))


def e_null(name: str) -> bytes:
    return el(T_NULL, name, b"")


def e_regex(name: str, pattern: str, options: str = "") -> bytes:
    return el(T_REGEX, name, cstr(pattern) + cstr(options))


def e_int32(name: str, v: int) -> bytes:
    return el(T_INT32, name, i32(v))


def e_int64(name: str, v: int) -> bytes:
    return el(T_INT64, name, i64(v))


def e_timestamp(name: str, t: int, inc: int) -> bytes:
    return el(T_TS, name, struct.pack("<II", inc, t))


def e_decimal(name: str, raw16: bytes) -> bytes:
    assert len(raw16) == 16
    return el(T_DEC128, name, raw16)


def e_minkey(name: str) -> bytes:
    return el(T_MINKEY, name, b"")


def e_maxkey(name: str) -> bytes:
    return el(T_MAXKEY, name, b"")


def doc(*elements: bytes) -> bytes:
    body = b"".join(elements) + b"\x00"
    return struct.pack("<i", len(body) + 4) + body


def arr(name: str, *items: bytes) -> bytes:
    """A BSON array element: a document whose keys are "0", "1", ..."""
    return e_array(name, doc(*items))


def arr_items(*items: bytes) -> bytes:
    """The payload of an array (used when nesting)."""
    return doc(*items)


# ---- decoder -------------------------------------------------------------


def _read_cstring(buf: bytes, i: int):
    j = buf.index(b"\x00", i)
    return buf[i:j].decode("utf-8", "replace"), j + 1


def _decode_value(buf: bytes, i: int, ty: int):
    if ty == T_DOUBLE:
        return V(ty, struct.unpack("<d", buf[i : i + 8])[0]), i + 8
    if ty == T_STRING:
        n = struct.unpack("<i", buf[i : i + 4])[0]
        return V(ty, buf[i + 4 : i + 4 + n - 1].decode("utf-8", "replace")), i + 4 + n
    if ty in (T_DOC, T_ARRAY):
        n = struct.unpack("<i", buf[i : i + 4])[0]
        sub = buf[i : i + n]
        if ty == T_DOC:
            return V(ty, _decode_doc_body(sub)), i + n
        return V(ty, _decode_array_body(sub)), i + n
    if ty == T_BINARY:
        n = struct.unpack("<i", buf[i : i + 4])[0]
        sub = buf[i + 4]
        return V(ty, (sub, buf[i + 5 : i + 5 + n])), i + 5 + n
    if ty == T_UNDEF:
        return V(ty, None), i
    if ty == T_OID:
        return V(ty, buf[i : i + 12]), i + 12
    if ty == T_BOOL:
        return V(ty, buf[i] == 1), i + 1
    if ty == T_DATE:
        return V(ty, struct.unpack("<q", buf[i : i + 8])[0]), i + 8
    if ty == T_NULL:
        return V(ty, None), i
    if ty == T_REGEX:
        pat, i = _read_cstring(buf, i)
        opt, i = _read_cstring(buf, i)
        return V(ty, (pat, opt)), i
    if ty == T_DBPOINTER:
        n = struct.unpack("<i", buf[i : i + 4])[0]
        s = buf[i + 4 : i + 4 + n - 1].decode("utf-8", "replace")
        return V(ty, (s, buf[i + 4 + n : i + 16 + n])), i + 16 + n
    if ty in (T_CODE, T_SYMBOL):
        n = struct.unpack("<i", buf[i : i + 4])[0]
        return V(ty, buf[i + 4 : i + 4 + n - 1].decode("utf-8", "replace")), i + 4 + n
    if ty == T_CODEWS:
        n = struct.unpack("<i", buf[i : i + 4])[0]
        j = i + n
        scope_len = struct.unpack("<i", buf[j : j + 4])[0]
        return V(ty, None), j + scope_len
    if ty == T_INT32:
        return V(ty, struct.unpack("<i", buf[i : i + 4])[0]), i + 4
    if ty == T_TS:
        inc, t = struct.unpack("<II", buf[i : i + 8])
        return V(ty, (t, inc)), i + 8
    if ty == T_INT64:
        return V(ty, struct.unpack("<q", buf[i : i + 8])[0]), i + 8
    if ty == T_DEC128:
        return V(ty, buf[i : i + 16]), i + 16
    if ty in (T_MINKEY, T_MAXKEY):
        return V(ty, None), i
    raise ValueError(f"unhandled BSON type 0x{ty:02x}")


def _decode_doc_body(buf: bytes) -> dict:
    out: dict = {}
    i = 4
    end = struct.unpack("<i", buf[:4])[0]
    while i < end - 1:
        ty = buf[i]
        if ty == 0:
            break
        name, i = _read_cstring(buf, i + 1)
        try:
            v, i = _decode_value(buf, i, ty)
        except (ValueError, struct.error, IndexError):
            break
        out[name] = v
    return out


def _decode_array_body(buf: bytes) -> list:
    d = _decode_doc_body(buf)
    return [d[k] for k in sorted(d, key=lambda k: int(k) if k.isdigit() else 0)]


def decode_doc(buf: bytes) -> dict:
    return _decode_doc_body(buf)


# ---- OP_MSG --------------------------------------------------------------


def op_msg(body: bytes, request_id: int = 1) -> bytes:
    # header, flagBits (uint32), then sections. A section is a `kind` BYTE
    # followed by its payload; kind 0 is the body document.
    section = b"\x00" + body
    total = 16 + 4 + len(section)
    header = struct.pack("<iiii", total, request_id, 0, 2013)
    return header + struct.pack("<I", 0) + section


class Conn:
    def __init__(self, port: int, host: str = "127.0.0.1", timeout: float = 30.0):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.rid = 0

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def call(self, command: bytes) -> dict:
        """Send one command, return the decoded reply document."""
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
        payload = rest[4:]
        i = 0
        while i < len(payload):
            kind = payload[i]
            i += 1
            if kind == 0:
                n = struct.unpack("<i", payload[i : i + 4])[0]
                return decode_doc(payload[i : i + n])
            if kind == 1:
                n = struct.unpack("<i", payload[i : i + 4])[0]
                sec = payload[i : i + n]
                _, j = _read_cstring(sec, 0)
                return decode_doc(sec[j:])
            break
        return decode_doc(payload)

    # -- convenience wrappers ---------------------------------------------

    def ok(self, reply: dict) -> bool:
        v = reply.get("ok")
        return isinstance(v, V) and v.ty == T_DOUBLE and v.v == 1.0

    def errmsg(self, reply: dict):
        v = reply.get("errmsg")
        code = reply.get("code")
        return (
            (code.v if isinstance(code, V) else None),
            (v.v if isinstance(v, V) else None),
        )

    def find_ids(self, db: str, coll: str, filt: bytes, sort: bytes | None = None) -> list:
        """Every `_id` a find returns, ascending, following the cursor."""
        cmd = [e_string("find", coll), e_doc("filter", filt)]
        if sort is not None:
            cmd.append(e_doc("sort", sort))
        cmd.append(e_doc("projection", doc(e_int32("_id", 1))))
        cmd.append(e_string("$db", db))
        reply = self.call(doc(*cmd))
        if not self.ok(reply):
            raise RuntimeError(f"find failed: {self.errmsg(reply)}")
        ids: list = []
        cursor = reply.get("cursor")
        if not isinstance(cursor, V) or cursor.ty != T_DOC:
            return ids
        cur = cursor.v
        batch = cur.get("firstBatch")
        if isinstance(batch, V) and batch.ty == T_ARRAY:
            for d in batch.v:
                if isinstance(d, V) and d.ty == T_DOC:
                    ids.append(d.v.get("_id"))
        cid = cur.get("id")
        while isinstance(cid, V) and cid.v not in (0, None):
            reply = self.call(
                doc(
                    e_int64("getMore", cid.v),
                    e_string("collection", coll),
                    e_string("$db", db),
                )
            )
            if not self.ok(reply):
                break
            cursor = reply.get("cursor")
            if not isinstance(cursor, V) or cursor.ty != T_DOC:
                break
            cur = cursor.v
            batch = cur.get("nextBatch")
            if not isinstance(batch, V) or batch.ty == T_ARRAY:
                for d in batch.v:
                    if isinstance(d, V) and d.ty == T_DOC:
                        ids.append(d.v.get("_id"))
            cid = cur.get("id")
        return ids

    def find_docs(self, db: str, coll: str, filt: bytes, sort: bytes | None = None) -> list:
        """Every full document a find returns, following the cursor."""
        cmd = [e_string("find", coll), e_doc("filter", filt)]
        if sort is not None:
            cmd.append(e_doc("sort", sort))
        cmd.append(e_string("$db", db))
        reply = self.call(doc(*cmd))
        if not self.ok(reply):
            raise RuntimeError(f"find failed: {self.errmsg(reply)}")
        out: list = []
        cursor = reply.get("cursor")
        if not isinstance(cursor, V) or cursor.ty != T_DOC:
            return out
        cur = cursor.v
        batch = cur.get("firstBatch")
        if isinstance(batch, V) and batch.ty == T_ARRAY:
            out.extend(d for d in batch.v if isinstance(d, V) and d.ty == T_DOC)
        cid = cur.get("id")
        while isinstance(cid, V) and cid.v not in (0, None):
            reply = self.call(
                doc(
                    e_int64("getMore", cid.v),
                    e_string("collection", coll),
                    e_string("$db", db),
                )
            )
            if not self.ok(reply):
                break
            cursor = reply.get("cursor")
            if not isinstance(cursor, V) or cursor.ty != T_DOC:
                break
            cur = cursor.v
            batch = cur.get("nextBatch")
            if isinstance(batch, V) and batch.ty == T_ARRAY:
                out.extend(d for d in batch.v if isinstance(d, V) and d.ty == T_DOC)
            cid = cur.get("id")
        return out

    def count(self, db: str, coll: str, filt: bytes) -> int:
        reply = self.call(
            doc(e_string("count", coll), e_doc("query", filt), e_string("$db", db))
        )
        if not self.ok(reply):
            raise RuntimeError(f"count failed: {self.errmsg(reply)}")
        n = reply.get("n")
        return n.v if isinstance(n, V) else 0

    def aggregate(self, db: str, coll: str, pipeline: bytes):
        reply = self.call(
            doc(
                e_string("aggregate", coll),
                e_array("pipeline", pipeline),
                e_doc("cursor", doc()),
                e_string("$db", db),
            )
        )
        if not self.ok(reply):
            raise RuntimeError(f"aggregate failed: {self.errmsg(reply)}")
        cursor = reply.get("cursor")
        if not isinstance(cursor, V) or cursor.ty != T_DOC:
            return []
        batch = cursor.v.get("firstBatch")
        return batch.v if isinstance(batch, V) and batch.ty == T_ARRAY else []

    def insert(self, db: str, coll: str, documents: list[bytes]) -> None:
        items = doc(*[e_doc(str(i), d) for i, d in enumerate(documents)])
        reply = self.call(
            doc(
                e_string("insert", coll),
                e_array("documents", items),
                e_string("$db", db),
            )
        )
        if not self.ok(reply):
            raise RuntimeError(f"insert failed: {self.errmsg(reply)}")

    def drop(self, db: str, coll: str) -> None:
        self.call(doc(e_string("drop", coll), e_string("$db", db)))

    def create_index(self, db: str, coll: str, key: bytes, name: str) -> None:
        reply = self.call(
            doc(
                e_string("createIndexes", coll),
                e_array(
                    "indexes",
                    doc(e_doc("0", doc(e_doc("key", key), e_string("name", name)))),
                ),
                e_string("$db", db),
            )
        )
        if not self.ok(reply):
            raise RuntimeError(f"createIndexes failed: {self.errmsg(reply)}")

    def update_many(self, db: str, coll: str, filt: bytes, update: bytes):
        reply = self.call(
            doc(
                e_string("update", coll),
                e_array(
                    "updates",
                    doc(
                        e_doc(
                            "0",
                            doc(
                                e_doc("q", filt),
                                e_doc("u", update),
                                e_bool("multi", True),
                                e_bool("upsert", False),
                            ),
                        )
                    ),
                ),
                e_string("$db", db),
            )
        )
        if not self.ok(reply):
            return self.errmsg(reply)
        n = reply.get("n")
        return n.v if isinstance(n, V) else 0

    def delete_many(self, db: str, coll: str, filt: bytes):
        reply = self.call(
            doc(
                e_string("delete", coll),
                e_array(
                    "deletes",
                    doc(e_doc("0", doc(e_doc("q", filt), e_int32("limit", 0)))),
                ),
                e_string("$db", db),
            )
        )
        if not self.ok(reply):
            return self.errmsg(reply)
        n = reply.get("n")
        return n.v if isinstance(n, V) else 0
