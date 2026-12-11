#!/usr/bin/env python3
"""Raw BSON values for every type, so that the exotic ones can be tried too.

pymongo 4 has no class for the undefined type, the symbol type or the
dbpointer type, so the bytes of those are written by hand here.
"""
import struct

# The BSON type bytes.
DOUBLE = 0x01
STRING = 0x02
DOCUMENT = 0x03
ARRAY = 0x04
BINARY = 0x05
UNDEFINED = 0x06
OBJECT_ID = 0x07
BOOLEAN = 0x08
DATETIME = 0x09
NULL = 0x0A
REGEX = 0x0B
DB_POINTER = 0x0C
JAVASCRIPT = 0x0D
SYMBOL = 0x0E
JAVASCRIPT_WITH_SCOPE = 0x0F
INT32 = 0x10
TIMESTAMP = 0x11
INT64 = 0x12
DECIMAL128 = 0x13


def document(elements: bytes) -> bytes:
    """A BSON document."""
    return struct.pack("<i", len(elements) + 5) + elements + b"\x00"


def element(type_byte: int, name: str, value: bytes) -> bytes:
    """One element of a document."""
    return bytes([type_byte]) + name.encode("utf-8") + b"\x00" + value


def array(items) -> bytes:
    """A BSON array."""
    elements = b""
    for index, (type_byte, value) in enumerate(items):
        elements += element(type_byte, str(index), value)
    return document(elements)


def string(text: str) -> bytes:
    """A BSON string."""
    raw = text.encode("utf-8")
    return struct.pack("<i", len(raw) + 1) + raw + b"\x00"


def binary(payload: bytes, subtype: int = 0) -> bytes:
    """A BSON binary value."""
    return struct.pack("<i", len(payload)) + bytes([subtype]) + payload


def javascript_with_scope(code: str, scope: bytes) -> bytes:
    """A BSON code-with-scope value."""
    body = string(code) + scope
    return struct.pack("<i", len(body) + 4) + body


def one(type_byte: int, value: bytes) -> bytes:
    """A document that holds one value of the given type."""
    return document(element(type_byte, "x", value))
