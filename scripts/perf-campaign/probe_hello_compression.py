#!/usr/bin/env python3
"""P3 — does mongod's hello reply carry a `compression` key when compression
IS negotiated?

The 2026-12-03 driver-shape probe recorded that mongod omits `compression`
from the hello reply, but it does not say whether that probe sent a compressor
list. This one does, and also checks whether the reply frame is OP_COMPRESSED.

Speaks OP_MSG over a raw socket; no driver, no mongosh.

    python3 scripts/perf-campaign/probe_hello_compression.py [host] [port]
"""

import socket
import struct
import sys
import zlib

OP_MSG = 2013
OP_COMPRESSED = 2012


# ----------------------------------------------------------------- BSON encode
def _cstr(s: str) -> bytes:
    return s.encode("utf-8") + b"\x00"


def _el_int32(name: str, v: int) -> bytes:
    return b"\x10" + _cstr(name) + struct.pack("<i", v)


def _el_double(name: str, v: float) -> bytes:
    return b"\x01" + _cstr(name) + struct.pack("<d", v)


def _el_string(name: str, v: str) -> bytes:
    raw = v.encode("utf-8") + b"\x00"
    return b"\x02" + _cstr(name) + struct.pack("<i", len(raw)) + raw


def _el_bool(name: str, v: bool) -> bytes:
    return b"\x08" + _cstr(name) + (b"\x01" if v else b"\x00")


def _el_array(name: str, items: list) -> bytes:
    inner = b""
    for i, item in enumerate(items):
        if isinstance(item, str):
            inner += _el_string(str(i), item)
        elif isinstance(item, bool):
            inner += _el_bool(str(i), item)
        elif isinstance(item, int):
            inner += _el_int32(str(i), item)
        elif isinstance(item, float):
            inner += _el_double(str(i), item)
        else:
            raise TypeError(type(item))
    doc = struct.pack("<i", len(inner) + 5) + inner + b"\x00"
    return b"\x04" + _cstr(name) + doc


def bson_doc(pairs: list) -> bytes:
    body = b""
    for name, value in pairs:
        if isinstance(value, bool):
            body += _el_bool(name, value)
        elif isinstance(value, int):
            body += _el_int32(name, value)
        elif isinstance(value, float):
            body += _el_double(name, value)
        elif isinstance(value, str):
            body += _el_string(name, value)
        elif isinstance(value, list):
            body += _el_array(name, value)
        else:
            raise TypeError(type(value))
    return struct.pack("<i", len(body) + 5) + body + b"\x00"


# ----------------------------------------------------------------- BSON decode
def bson_read_doc(buf: bytes):
    """Yield (name, type_byte, value_bytes) for each top-level element."""
    total = struct.unpack_from("<i", buf, 0)[0]
    i = 4
    out = []
    while i < total - 1:
        ty = buf[i]
        i += 1
        j = buf.index(b"\x00", i)
        name = buf[i:j].decode("utf-8", "replace")
        i = j + 1
        if ty == 0x01:  # double
            val, i = buf[i : i + 8], i + 8
        elif ty == 0x02:  # string
            n = struct.unpack_from("<i", buf, i)[0]
            val, i = buf[i + 4 : i + 4 + n], i + 4 + n
        elif ty in (0x03, 0x04):  # document / array
            n = struct.unpack_from("<i", buf, i)[0]
            val, i = buf[i : i + n], i + n
        elif ty == 0x08:  # bool
            val, i = buf[i : i + 1], i + 1
        elif ty == 0x0A:  # null
            val = b""
        elif ty in (0x10, 0x11, 0x12):  # int32 / timestamp-ish / int64
            w = 4 if ty == 0x10 else 8
            val, i = buf[i : i + w], i + w
        elif ty == 0x07:  # objectid
            val, i = buf[i : i + 12], i + 12
        elif ty == 0x09:  # utc datetime
            val, i = buf[i : i + 8], i + 8
        elif ty == 0x05:  # binary
            n = struct.unpack_from("<i", buf, i)[0]
            val, i = buf[i + 5 : i + 5 + n], i + 5 + n
        else:
            raise ValueError(f"unhandled bson type 0x{ty:02x} for {name!r}")
        out.append((name, ty, val))
    return out


def bson_keys(buf: bytes):
    return [n for n, _t, _v in bson_read_doc(buf)]


def bson_get(buf: bytes, want: str):
    for name, ty, val in bson_read_doc(buf):
        if name == want:
            return ty, val
    return None, None


def bson_array_strings(buf: bytes):
    """Read an array element's string items.

    `bson_read_doc` hands back a string element's raw bytes INCLUDING the
    trailing NUL and WITHOUT the 4-byte length prefix, so the value is
    everything up to that NUL.
    """
    out = []
    for _name, ty, val in bson_read_doc(buf):
        if ty == 0x02:
            out.append(val[:-1].decode("utf-8", "replace"))
        else:
            out.append(f"<type 0x{ty:02x}>")
    return out


# ----------------------------------------------------------------- wire
def send_op_msg(sock, doc_bytes: bytes, request_id: int = 1):
    # OP_MSG body: flagBits (u32), then one section. Section kind 0 is the
    # body, a single BSON document.
    body = struct.pack("<I", 0) + b"\x00" + doc_bytes
    total = 16 + len(body)
    sock.sendall(
        struct.pack("<iiii", total, request_id, 0, OP_MSG) + body
    )


def read_frame(sock):
    head = b""
    while len(head) < 16:
        chunk = sock.recv(16 - len(head))
        if not chunk:
            raise EOFError("connection closed while reading the header")
        head += chunk
    total, _req, _resp, opcode = struct.unpack("<iiii", head)
    rest = b""
    while len(rest) < total - 16:
        chunk = sock.recv(total - 16 - len(rest))
        if not chunk:
            raise EOFError("connection closed while reading the body")
        rest += chunk
    return opcode, rest


def reply_body(opcode: int, rest: bytes):
    """Return (frame_opcode, compressor_id_or_None, bson_bytes)."""
    if opcode == OP_MSG:
        # flagBits (u32) then section kind 0 + document
        assert rest[4] == 0, f"unexpected section kind {rest[4]}"
        return opcode, None, rest[5:]
    if opcode == OP_COMPRESSED:
        orig_op, uncomp_size, comp_id = struct.unpack_from("<iiB", rest, 0)
        payload = rest[9 : 9 + uncomp_size] if False else rest[9:]
        if comp_id == 0:  # noop
            raw = payload
        elif comp_id == 2:  # zlib
            raw = zlib.decompress(payload)
        else:
            return opcode, comp_id, b""
        assert raw[4] == 0, f"unexpected section kind {raw[4]}"
        return opcode, comp_id, raw[5:]
    return opcode, None, b""


COMPRESSOR_NAMES = {0: "noop", 1: "snappy", 2: "zlib", 3: "zstd"}


def probe(host: str, port: int, label: str, hello_pairs: list):
    with socket.create_connection((host, port), timeout=10) as sock:
        send_op_msg(sock, bson_doc(hello_pairs), request_id=7)
        opcode, rest = read_frame(sock)
        frame_op, comp_id, body = reply_body(opcode, rest)
        keys = bson_keys(body)
        has_compression = "compression" in keys
        comp_value = None
        if has_compression:
            ty, val = bson_get(body, "compression")
            comp_value = bson_array_strings(val) if ty == 0x04 else f"type 0x{ty:02x}"
        print(f"{label}")
        print(f"  request compression : {hello_pairs[1][1] if len(hello_pairs) > 1 else None}")
        print(f"  reply frame opcode  : {frame_op} ({'OP_COMPRESSED' if frame_op == OP_COMPRESSED else 'OP_MSG'})")
        print(f"  reply compressorId  : {comp_id} ({COMPRESSOR_NAMES.get(comp_id, '?')})")
        print(f"  reply has `compression` key : {has_compression}")
        print(f"  reply compression value     : {comp_value}")
        print(f"  reply keys         : {sorted(keys)}")
        print()


def main():
    host = sys.argv[1] if len(sys.argv) > 1 else "127.0.0.1"
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 27099

    probe(host, port, "P3.a hello with NO compression list (control)", [
        ("hello", 1),
        ("$db", "admin"),
    ])
    probe(host, port, "P3.b hello with compression [zlib]", [
        ("hello", 1),
        ("compression", ["zlib"]),
        ("$db", "admin"),
    ])
    probe(host, port, "P3.c hello with compression [zstd, zlib]", [
        ("hello", 1),
        ("compression", ["zstd", "zlib"]),
        ("$db", "admin"),
    ])
    probe(host, port, "P3.d hello with compression [snappy, zlib]", [
        ("hello", 1),
        ("compression", ["snappy", "zlib"]),
        ("$db", "admin"),
    ])
    probe(host, port, "P3.e isMaster with compression [zlib]", [
        ("isMaster", 1),
        ("compression", ["zlib"]),
        ("$db", "admin"),
    ])
    probe(host, port, "P3.f hello with compression [bogus]", [
        ("hello", 1),
        ("compression", ["bogus"]),
        ("$db", "admin"),
    ])


if __name__ == "__main__":
    main()
