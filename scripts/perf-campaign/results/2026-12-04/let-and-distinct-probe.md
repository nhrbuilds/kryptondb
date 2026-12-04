# 2026-12-04 — `$lookup` `let` missing binding, and `distinct` on a non-plain index

Probe against a live **mongod 8.3.9** on this host (`--port 27099`, throwaway
`--dbpath`). Reproducible scripts:

- `scripts/perf-campaign/probe_let_and_distinct.js` — P1, P2, P4, P5, P6
- `scripts/perf-campaign/probe_sparse_distinct.js` — Q1 (sparse, sharpened), Q2

P3 (the hello reply when compression is negotiated) needs a raw socket and is
recorded separately in `hello-compression-probe.md`.

Fixtures used by P1/Q2:

```
L: {_id:"miss"} {_id:"null",k:null} {_id:"undef",k:undefined} {_id:"empty",k:[]}
   {_id:"arrnull",k:[null]} {_id:"val",k:"a"} {_id:"num",k:5}
F: {_id:1,k:null} {_id:2} {_id:3,k:undefined} {_id:4,k:[]} {_id:5,k:"a"} {_id:6,k:5}
```

The shape under test is
`{$lookup:{from:"F", let:{v:"$k"}, pipeline:[<sub>], as:"j"}}`, reporting
`sorted(j._id)` per local document.

---

## Headline

**mongod treats a missing `let` variable and `$$REMOVE` as the same value**, and
that value is *missing* — not `null`, not `MinKey`. Every probed row agrees.
This means `Bson::MinKey` — which KryptonDB already uses in-band for
`$$REMOVE` — **is** the right marker, and no new sentinel is needed. It also
means KryptonDB's existing `$$REMOVE` handling is wrong in two probed rows and
gets fixed by the same change.

**Four of the five `distinct` index kinds must fall back to a scan**, because
mongod does. **Sparse must NOT** — mongod uses `DISTINCT_SCAN` on a sparse index
and KryptonDB's sparse-index answer already matches it.

---

## P1 — `$lookup` `let` binding a MISSING local field

`let:{v:"$k"}` with `k` absent on the local document.

| sub-pipeline | `miss` | `null` | `undef` | `empty` | `arrnull` | `val` | `num` |
|---|---|---|---|---|---|---|---|
| `$expr $eq` | **`[2]`** | `[1,3]` | `[1,3]` | `[4]` | `[]` | `[5]` | `[6]` |
| `$expr $ne` | `[1,3,4,5,6]` | `[2,4,5,6]` | `[2,4,5,6]` | `[1,2,3,5,6]` | `[1,2,3,4,5,6]` | `[1,2,3,4,6]` | `[1,2,3,4,5]` |
| `$expr $in` (`["$k",["$$v"]]`) | **`[1,3]`** | `[1,3]` | `[1,3]` | `[4]` | `[]` | `[5]` | `[6]` |
| `$expr {$cmp:==0}` | **`[2]`** | `[1,3]` | `[1,3]` | `[4]` | `[]` | `[5]` | `[6]` |
| `$expr {$type:$$v}=="missing"` | `[1,2,3,4,5,6]` | `[]` | `[]` | `[]` | `[]` | `[]` | `[]` |
| `$expr $eq`, `$$v` on the **left** | `[2]` | `[1]` | — | — | — | `[3]` | — |
| `$expr $gt`, `$$v` on the **left** | `[]` | `[2]` | — | — | — | `[1,2]` | — |
| `$expr $lte`, `$$v` on the **left** | `[1,2,3]` | `[1,3]` | — | — | — | `[3]` | — |
| `$expr $eq` inside `$and` | `[2]` | `[1]` | — | — | — | `[3]` | — |
| `$expr $not:[$eq]` | `[1,3]` | `[2,3]` | — | — | — | `[1,2]` | — |
| `$expr $eq` inside `$or` | `[2,3]` | `[1,3]` | — | — | — | `[3]` | — |

Reading:

- **`$eq`, `$ne`, `$cmp`, `$gt`, `$gte`, `$lt`, `$lte` all see missing as
  missing.** `miss` matches only foreign-`2` (the foreign document whose `k` is
  absent). `$lte` with a missing left operand is true for every foreign value —
  missing sorts below everything. `$gt` with a missing left operand is false for
  every foreign value.
- **`$type` of a missing `let` variable is `"missing"`**, not `"null"`.
- **`$in` is asymmetric, and this is the subtle one.** The **needle** keeps
  missing (a missing needle is in nothing — `Q2.h`: `miss` → `[]`); the
  **haystack** collapses missing to null (`P1.c`: `miss` → `[1,3]`, i.e. foreign
  `null` and `undefined` match a haystack element that came from a missing
  `$$v`). KryptonDB's `apply_comparison` already evaluates the haystack with
  `eval_expression_ctx` and the needle with `eval_cmp_operand`, which is the
  right split — it only needs the haystack's `$$REMOVE` to collapse to null.

### Positions where a missing `let` variable is NOT a comparison operand

| shape | `miss` | `null` | `undef` | `empty` | `arrnull` | `val` | `num` |
|---|---|---|---|---|---|---|---|
| `$project:{v:"$$v"}` | **`v` absent** | `v:null` | `v:null` | `v:[]` | `v:[null]` | `v:"a"` | `v:5` |
| `$$v.sub` | `[2]` | `[2]` | `[2]` | `[4]` | `[4]` | `[2]` | `[2]` |
| `{$toString:"$$v"}` | `""` | `""` | — | — | — | `"a"` | — |
| `{$ifNull:["$$v","dflt"]}` | `"dflt"` | `"dflt"` | — | — | — | `"a"` | — |

- In `$project` a missing `let` variable **omits the field entirely** — it does
  not emit `null`. KryptonDB already does this, because `$$REMOVE` resolves to
  `Bson::MinKey` and the `$project` computed-field path drops the marker.
- `$$v.sub` resolves to **missing** for a scalar or missing `v`, and to `[]` for
  an array `v` (both `empty` and `arrnull` → `[4]`, i.e. foreign `k: []`).
  KryptonDB's `resolve_var_path` returns `None` → `Bson::Null` for the scalar
  cases, which is a divergence in an exotic shape. **Recorded, not fixed** — see
  "Deliberately left alone".
- `$toString` and `$ifNull` treat a missing `let` variable as **null**. So
  `Bson::MinKey` must be nullish for `$ifNull`; today it is not
  (`eval_if_null` at `expression.rs:2808` tests `value != Bson::Null`).

### Two shapes mongod refuses or does not substitute

| shape | mongod |
|---|---|
| plain `$match:{k:"$$v"}` (not `$expr`) | **`[]` for every local, including `val` and `num`** |
| plain `$match:{k:{$in:["$$v"]}}` | `[]` for every local |
| `let:{v:{$add:["$k",0]}}` | **error 14 TypeMismatch**, `"$add only supports numeric or date types, not array"` |
| `$expr:{$nin:[...]}` | **error 168 InvalidPipelineOperator**, `"Unrecognized expression '$nin'"` |

- mongod does **not** substitute a `$$var` in a plain (non-`$expr`) `$match`
  predicate at all — it matches nothing even when the variable is present and
  the value would match. KryptonDB substitutes textually and would match. That
  is a **separate, pre-existing divergence** in an obscure shape. Recorded, not
  fixed.
- KryptonDB's `.unwrap_or(Bson::Null)` at `aggregation.rs:3120` swallows a
  `let`-expression *error* into `null` where mongod raises it. Also recorded,
  not fixed.
- `$nin` does not exist as an aggregation expression in mongod. KryptonDB
  accepting it is a superset, not a divergence — but it means the `$lookup`
  substitution guard must not list `$nin`.

---

## P2 — `$$REMOVE` in a comparison operand

On `R = [{_id:1,k:null},{_id:2},{_id:3,k:5}]`.

| shape | mongod 8.3.9 | KryptonDB today |
|---|---|---|
| `$project {$eq:["$$REMOVE",null]}` | `false` | `false` ✓ |
| `$project {$eq:["$$REMOVE",MinKey()]}` | **`false`** | `true` ✗ |
| `$project {$type:"$$REMOVE"}` | **`"missing"`** | `"minKey"` ✗ |
| `$match {$expr:{$eq:["$$REMOVE",null]}}` | `[]` | `[]` ✓ |
| `$project {$cmp:["$$REMOVE",null]}` | `-1` | `-1` ✓ |
| `$project {$eq:["$$REMOVE","$$REMOVE"]}` | `true` | `true` ✓ |
| `$project {v:"$$REMOVE"}` | field omitted | field omitted ✓ |
| `$project {$eq:[MinKey(),null]}` | `false` | `false` ✓ |
| `$project {$type:MinKey()}` | `"minKey"` | `"minKey"` ✓ |

Two conclusions:

1. **`$$REMOVE` is missing, not `MinKey`, in every comparison.** KryptonDB
   resolves `$$REMOVE` to `Bson::MinKey` and hands that to `cmp_equal` /
   `cmp_ordering` / `apply_type`, which is wrong for `$eq` against a real
   `MinKey` and for `$type`.
2. **A real `MinKey()` literal must stay `minKey`.** `{$eq:[MinKey(),null]}` is
   `false` and `{$type:MinKey()}` is `"minKey"`. So the missing-ness must be
   detected at the **string** level — `eval_cmp_operand` must recognise the
   literal reference `"$$REMOVE"` / `"$$REMOVE.sub"` — and must **not** be
   inferred from the resolved `Bson::MinKey` value. That keeps a real `MinKey`
   literal correct and makes `$$REMOVE` correct at the same time.

This retires the concern recorded in
`results/2026-12-03/introspection-and-null-missing-probe.md` §D2 ("the only free
candidate is `Bson::MinKey`, which is already the in-band `$$REMOVE` marker —
conflating the two would change `$$REMOVE` comparison semantics, which are
unprobed"). They are not conflated: they are the *same thing* in mongod, and the
distinction that matters is `$$REMOVE`-the-reference vs `MinKey`-the-value.

---

## P4 — `maxLogSizeKB`

| call | mongod 8.3.9 |
|---|---|
| `getParameter:1, maxLogSizeKB:1` | `{"maxLogSizeKB": 10, "ok": 1}` — an integer |
| `getParameter:"*"` | ~900 parameters, `maxLogSizeKB` among them |
| `getParameter:"*"` → `maxLogSizeKB` | `10` |
| `setParameter:1, maxLogSizeKB:100` | `{"was": 10, "ok": 1}` |

KryptonDB refuses the parameter (`72 InvalidOptions`) because it has no log
files. **Refusing stays correct** — see `docs/mongodb-parity-research-9.0.md`.
This completes the record, which previously said only "succeeds on mongod".

---

## P5 — `buildInfo`

`storageEngines` verbatim: `["devnull","wiredTiger"]`.

`buildInfo` key set: `allocator`, `bits`, `buildEnvironment`, `debug`,
`gitVersion`, `javascriptEngine`, `maxBsonObjectSize`, `modules`, `ok`,
`openssl`, `storageEngines`, `sysinfo`, `version`, `versionArray`.

KryptonDB reports `["devnull"]`. `devnull` is one of mongod's own engine names,
so the current value is the minimum honest claim. **Not aligned** — claiming
`wiredTiger` would advertise journaling, checkpoints and durability that do not
exist.

---

## P6 / Q1 — `distinct` on a non-plain index

| index kind | mongod plan | mongod `distinct` | must KryptonDB fall back? |
|---|---|---|---|
| plain `{a:1}` | `PROJECTION_COVERED` → **`DISTINCT_SCAN`** | `[1,2]` | no — keep the lane |
| **sparse** `{a:1},{sparse:true}` | `PROJECTION_COVERED` → **`DISTINCT_SCAN`**, `isSparse:true` | `[1,2]` / `[null,1,2]` / `[]` (see below) | **no — keep the lane** |
| **partial** `{a:1},{partialFilterExpression:{b:1}}` | **`COLLSCAN`** | `[1,2,3,4]` (every value) | **yes** |
| **hashed** `{a:"hashed"}` | **`COLLSCAN`** | `[1,2]` (the real values) | **yes** |
| **text** `{a:"text"}` | **`COLLSCAN`** | `["alpha","beta"]` | **yes** |
| **2dsphere** `{g:"2dsphere"}` | **`COLLSCAN`** | the two geometries | **yes** |

### Sparse, sharpened (Q1)

The first probe's sparse collection had an explicit `a: null` document, so the
sparse index contained a null key and the answer could not distinguish "index
answer" from "scan answer". Q1 removes that ambiguity:

| data | index | mongod `distinct(a)` |
|---|---|---|
| `{a:1},{a:2},{}` | sparse | **`[1,2]`** — no `null` |
| `{a:1},{a:2},{}` | none (dropped) | **`[1,2]`** — no `null` |
| `{a:1},{a:2},{}` | non-sparse | **`[null,1,2]`** — `null` present |
| `{a:1},{a:2}` | sparse | `[1,2]` |
| `{}` | sparse | `[]` |

So a **non-sparse** index contributes a `null` key for a document that omits the
field, and an **unindexed** `distinct` omits it entirely. KryptonDB matches
both: `distinct_via_index` decodes `TAG_NULL` directly
(`crates/kryptondb-core/src/engine/mod.rs:1310-1314`), and
`distinct_scan_borrowed` pushes nothing when `doc.get(key)` is absent
(`crates/kryptondb-core/src/collection/queries.rs:1398-1405`).

**Therefore sparse needs no guard.** KryptonDB's sparse index already omits the
documents a sparse index omits, so its index-lane answer equals mongod's
`DISTINCT_SCAN` answer, and its scan answer equals mongod's unindexed answer.
Adding a bail-out would cost the fast path for nothing.

The four kinds that **do** need a bail-out are exactly the four where mongod
answers with a `COLLSCAN`: **partial, hashed, text, geo**. KryptonDB's
`single_field_index` (`crates/kryptondb-core/src/collection/indexes.rs:227-231`)
matches on `fields.len() == 1 && fields[0].0 == field` and nothing else, so it
accepts all four today. The hashed case is the worst: the keys are
`encoded_key(Int64(hash_value(v)))`
(`crates/kryptondb-core/src/collection/mod.rs:2311-2312`, `:2504`), so a
`distinct` on a hashed index returns **hash values**.

---

## Deliberately left alone

Recorded, not fixed — each is a separate divergence in an obscure shape:

1. **Plain (non-`$expr`) `$match` with a `$$var`.** mongod does not substitute
   at all and matches nothing; KryptonDB substitutes textually.
2. **`let` expression errors.** `aggregation.rs`'s `.unwrap_or(Bson::Null)` turns
   a `let`-expression error into `null` where mongod raises it (`14 TypeMismatch`
   for `{$add:["$k",0]}` on an array `k`).
3. **`$$v.sub` on an ARRAY `v`.** Fixed for a scalar or missing `v`; mongod still
   maps `.sub` over an array `v` and yields `[]`, where KryptonDB's
   `resolve_var_path` yields missing. Probe rows `P1.l` `empty` / `arrnull`.
4. **`$literal` is not guarded in `apply_let_variables`** — `{"$literal":"$$x"}`
   gets substituted where it should not.
5. **`$graphLookup` null/missing** — still unprobed.

---

## Found while verifying — three defects outside the plan's scope

### 1. `$arrayElemAt` arity was inverted, and a 1-argument call PANICKED

`$arrayElemAt` sat in the `UNARY` table (`expression.rs`) while its body reads
`args[0]` and `args[1]`. So the documented 2-argument form was rejected with
*"Expression $arrayElemAt takes exactly 1 arguments. 2 were passed in."*, and a
1-argument call passed the arity check and then panicked:

```
thread 'tokio-rt-worker' panicked at crates/kryptondb-core/src/expression.rs:1042:47:
index out of bounds: the len is 1 but the index is 1
```

A malformed expression from any client closed the connection. **Fixed** — moved
to `BINARY`. Verified against mongod: the 2-argument form now works and the
1-argument form answers mongod's exact message.

### 2. Five more operators panicked on a short argument list

Fuzzing all 162 operators × 9 argument shapes (1458 calls) against the built
server found `expression.rs:963`, `:972` and `:949` panicking too. Cause: the
arity model has `UNARY` (1), `BINARY` (2) and `VARIADIC` (≥1, **no upper
check**), and no ternary. `$split` and `$strcasecmp` need exactly 2 but sat in
`VARIADIC`; `$substr`, `$substrBytes` and `$substrCP` need exactly 3 and also
sat in `VARIADIC`.

**Fixed** — a `TERNARY` table was added, `$split`/`$strcasecmp` moved to
`BINARY`, and the `expected` computation now covers all four. Re-fuzzed: **0
crashes, 0 panics** across the same 1458 calls.

`$allElementsTrue`, `$anyElementTrue` and `$log` index `args` beyond their table
arity too, but each checks `args.len()` itself first, so they were already safe.

### 3. HIGH — the expression path resolver disagrees with mongod on array descent

`resolve_doc_path` (`expression.rs`) and `get_path_values` (`document.rs`) are
two different path resolvers with different array semantics, and the
**expression** one is wrong. On `c = [{j:[{v:1},{v:2}]}, {j:[{v:3}]}]`:

| expression | mongod 8.3.9 | KryptonDB |
|---|---|---|
| `{$project:{x:"$j.v"}}` | `[1,2]` / `[3]` | **`null`** |
| `{$project:{x:"$j.0"}}` | `[]` | **`{"v":1}`** |
| `{$project:{x:"$j.0.v"}}` | `[]` | **`1`** |
| `{$size:"$j.v"}` | `2` / `1` | **error 168** |
| `find({"j.v":1})` (query matcher) | `[1,3]` | `[1,3]` ✓ |

In aggregation expressions a path segment applied to an array **maps over every
element and collects into an array** — there is no numeric indexing, which is
why mongod answers `[]` for `$j.0`. `resolve_doc_path` instead does
`Some(Bson::Array(items)) => part.parse::<usize>().ok().and_then(|i| items.get(i))`
— numeric indexing, and no field descent.

This is a wrong answer on a very common shape (`$project:{x:"$items.price"}` over
an array of line items), and it is what makes probe row `P1.m` fail. It is
**not** caused by the `$lookup` change: the same shape fails on plain data with
no `let` and no `$$REMOVE` involved.

**Not fixed here.** The fix touches every expression path evaluation, so it
needs its own probe of mongod's semantics (map-over-arrays, missing propagation,
interaction with `$let`/`$map`/comparison operands) and its own plan. Recorded as
a HIGH open divergence.

## Reproduce

```sh
mongod --dbpath /tmp/kdb-mongo-1204/db --port 27099 --bind_ip 127.0.0.1 \
       --logpath /tmp/kdb-mongo-1204/log/mongod.log --fork
mongosh --quiet --port 27099 scripts/perf-campaign/probe_let_and_distinct.js
mongosh --quiet --port 27099 scripts/perf-campaign/probe_sparse_distinct.js
python3 scripts/perf-campaign/probe_hello_compression.py 127.0.0.1 27099
# differential, run against both servers and diff:
mongosh --quiet --port 27099 scripts/perf-campaign/diff_let_missing.js > /tmp/mongo.txt
mongosh --quiet --port 27199 scripts/perf-campaign/diff_let_missing.js > /tmp/kdb.txt
diff /tmp/mongo.txt /tmp/kdb.txt
```


## Reproduce

```sh
mongod --dbpath /tmp/kdb-mongo-1204/db --port 27099 --bind_ip 127.0.0.1 \
       --logpath /tmp/kdb-mongo-1204/log/mongod.log --fork
mongosh --quiet --port 27099 scripts/perf-campaign/probe_let_and_distinct.js
mongosh --quiet --port 27099 scripts/perf-campaign/probe_sparse_distinct.js
```
