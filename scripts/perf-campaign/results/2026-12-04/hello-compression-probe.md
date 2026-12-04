# 2026-12-04 — P3: mongod's hello reply `compression` under real negotiation

Raw-socket OP_MSG probe against a live **mongod 8.3.9** on this host. No driver,
no mongosh — the reply is read off the wire and decoded by hand.

Script: `scripts/perf-campaign/probe_hello_compression.py`

```sh
mongod --dbpath /tmp/kdb-mongo-1204/db --port 27099 --bind_ip 127.0.0.1 \
       --logpath /tmp/kdb-mongo-1204/log/mongod.log --fork
python3 scripts/perf-campaign/probe_hello_compression.py 127.0.0.1 27099
```

---

## Headline — this corrects the 2026-12-03 record

`results/2026-12-03/driver-shape-probe.md:32-36` records *"mongod omits the key
entirely"* and marks the divergence **"Not changed."** That conclusion was
reached from a probe that **did not send a compressor list**.

**mongod DOES emit `compression` in the hello reply — but only when the client's
list contains at least one name the server supports.** Sending a compressor list
is what makes the key appear.

| client's `hello.compression` | reply has `compression` | reply value |
|---|---|---|
| *(absent)* | **no** | — |
| `[]` | **no** | — |
| `["bogus"]` | **no** | — |
| `["noop"]` | **no** | — |
| `["ZSTD","ZLIB"]` | **no** | — |
| `["zlib"]` | yes | `["zlib"]` |
| `["snappy"]` | yes | `["snappy"]` |
| `["zstd"]` | yes | `["zstd"]` |
| `["zstd","zlib"]` | yes | `["zstd","zlib"]` |
| `["zlib","snappy"]` | yes | `["zlib","snappy"]` |
| `["snappy","zlib"]` | yes | `["snappy","zlib"]` |
| `["snappy","zstd","zlib"]` | yes | `["snappy","zstd","zlib"]` |
| `["zlib","zlib"]` | yes | `["zlib","zlib"]` |
| `["zlib","bogus"]` | yes | `["zlib"]` |
| `["bogus","zlib"]` | yes | `["zlib"]` |
| `["zlib","noop"]` | yes | `["zlib"]` |
| `["zstd","bogus","snappy"]` | yes | `["zstd","snappy"]` |
| `["noop","snappy","zlib"]` | yes | `["snappy","zlib"]` |

## The rule

**The reply's `compression` is the client's requested list filtered to the names
the server supports, preserving client order and duplicates — and the key is
omitted entirely when that filtered list is empty.**

Three details that are easy to get wrong:

1. **It is not "the negotiated compressor."** `["zstd","zlib"]` comes back as
   *both* names, not as the single one mongod would pick. KryptonDB's
   `hello_compression_field(negotiated)` returns `[<one name>]`, which is a
   different thing.
2. **`noop` is not in the reply.** `["noop"]` and `["zlib","noop"]` both drop
   it. KryptonDB's `SUPPORTED` is `[Snappy, Zlib, Zstd]` with `NoOp` excluded
   from negotiation (`compression.rs:57`), which agrees — but the *filter* has
   to apply the same exclusion.
3. **Matching is case-sensitive.** `["ZSTD","ZLIB"]` negotiates nothing.
4. **Duplicates survive.** `["zlib","zlib"]` → `["zlib","zlib"]`.

## Frame shape

The hello reply itself is always a plain **OP_MSG (2013)**, never OP_COMPRESSED
(2012) — the client cannot know which compressor to use until it has read the
reply. Compression starts with the next command on the connection. This matches
KryptonDB, whose hello reply is uncompressed for the same reason.

## What KryptonDB does today, and the fix

`crates/kryptondb-server/src/connection.rs:522-527` stamps
`hello_compression_field(negotiated)` into **every** handshake reply:

```rust
if is_handshake_body(&resp.body) {
    resp.body.insert(
        "compression",
        kryptondb_protocol::compression::hello_compression_field(negotiated),
    );
}
```

Two divergences:

1. **The key is always present**, including as `[]` when nothing negotiated.
   mongod omits it. `wire_compression.rs:183-187` pins the empty-array answer.
2. **The value is the single negotiated compressor**, not the supported subset
   of the client's list. `wire_compression.rs:147-150` pins `["zstd"]` for a
   `["zstd","zlib"]` request; mongod answers `["zstd","zlib"]`.

The fix is **not** to remove the key — that was the plan's assumption before
this probe. It is to:

- keep the client's requested list on the connection alongside `negotiated`;
- compute the reply value as that list filtered to `SUPPORTED` names, order- and
  duplicate-preserving;
- insert the key **only when the filtered list is non-empty**.

That makes KryptonDB byte-identical to mongod on every row above, and it is
strictly more informative than what it does now.

`connection.rs:534`/`:540` replace `resp.body` with an awaitable-hello
validation error *after* the stamp, so those replies already lose the field.
Once the key is conditional on a non-empty filtered list, that stays consistent
with mongod, which has no `compression` on an error reply either.
