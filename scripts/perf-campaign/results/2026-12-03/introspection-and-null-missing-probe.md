# Introspection-stage tails, and `$lookup` / `$expr` null-vs-missing — probe 2026-12-03

Re-probed against **mongod 8.3.9** on this host (8 cores, 31 GiB, Manjaro 6.18.55).

Script: `scripts/perf-campaign/probe_introspection_and_null_missing.js`
Raw output: captured from `mongosh --quiet --port 28499 <script>`.

**Why this exists.** `docs/mongodb-parity-nf-audit.md:220-227` reports two
"silent wrong answer" divergences and cites probe29/30/34/43 and probe40/36. Those
probe artifacts are **not in the repository** (`nf-audit.md:8` says they lived in an
external `<probe-workspace>`), so the recorded behaviour could not be reproduced or
extended. This re-establishes it and **extends it in five places the recorded tables
do not cover** — three of which contradict assumptions a fix would otherwise have made.

---

## Part 1 — Introspection stages and the rest of the pipeline

### 1.1 mongod APPLIES the tail

| Pipeline | mongod 8.3.9 |
|---|---|
| `[{$indexStats:{}}, {$project:{name:1}}]` | `[{"name":"_id_"},{"name":"a_1"}]` — projected |
| `[{$indexStats:{}}, {$limit:1}]` | 1 document |
| `[{$indexStats:{}}, {$match:{name:"_id_"}}]` | 1 document |
| `[{$indexStats:{}}, {$count:"n"}]` | `[{"n":2}]` |
| `[{$indexStats:{}}, {$sort:{name:1}}]` | sorted by name |
| `[{$indexStats:{}}, {$skip:1}]` | 1 document |
| `[{$indexStats:{}}, {$addFields:{z:1}}]` | every doc gains `z` |
| `[{$indexStats:{}}, {$group:{_id:null,n:{$sum:1}}}]` | `[{"_id":null,"n":2}]` |
| `[{$collStats:{}}, {$project:{ns:1}}]` | `[{"ns":"probe.c"}]` |

KryptonDB returns the **unprojected** document in every one of these cases
(`aggregation.rs:1058-1062` hands only `pipeline.first()` to `introspection_stage`
and returns immediately).

### 1.2 `batchSize` is IGNORED — do not "fix" this

| Pipeline | `cursor:{batchSize:1}` |
|---|---|
| `[{$indexStats:{}}]` | `{len: 2, hasMore: false}` |
| `[{$indexStats:{}}, {$project:{name:1}}]` | `{len: 2, hasMore: false}` |

mongod returns the **entire** result in `firstBatch` with cursor id `0`, ignoring
`batchSize`, with or without a trailing stage. KryptonDB's `stage_reply`
(`aggregation.rs:22-25`) already matches this. **Routing an introspection result
through the normal batching tail would be a divergence, not a fix.**

### 1.3 Trailing `$out` really writes

`[{$indexStats:{}}, {$out:"sink"}]` → `sink` contains 2 documents. KryptonDB
silently drops the `$out` and writes nothing.

### 1.4 Position and unknown-stage errors

| Pipeline | mongod |
|---|---|
| `[{$match:{}}, {$indexStats:{}}]` | `40602` `"$indexStats is only valid as the first stage in a pipeline"` |
| `[{$limit:1}, {$collStats:{}}]` | `40602` `"$collStats is only valid as the first stage in a pipeline"` |
| `[{$indexStats:{}}, {$indexStats:{}}]` | `40602` — a *second* introspection stage is also rejected |
| `[{$indexStats:{}}, {$documents:[…]}]` | `40602` `"$documents is only valid as the first stage in a pipeline"` |
| `[{$indexStats:{}}, {$geoNear:{…}}]` | `40603` `"$geoNear was not the first stage in the pipeline after optimization. Is optimization disabled or inhibited?"` |
| `[{$indexStats:{}}, {$bogus:1}]` | `40324` `"Unrecognized pipeline stage name: '$bogus'"` |

KryptonDB today answers `40324 "Unrecognized pipeline stage name: '$indexStats'"`
for a non-first introspection stage — a wrong code **and** a wrong message — and
silently drops an unknown trailing stage instead of erroring.

### 1.5 Admin-scope stages accept a tail, including `$match`

`[{$currentOp:{}}, {$project:{type:1}}]`, `[{$currentOp:{}}, {$match:{type:"op"}}]`,
`[{$currentOp:{}}, {$count:"n"}]`, `[{$listClusterCatalog:{}}, {$match:{ns:"probe.c"}}]`,
`[{$listCatalog:{}}, {$project:{ns:1}}]`, `[{$planCacheStats:{}}, {$project:{a:1}}]`
— all work. **A namespace error takes precedence over applying the tail**:
`[{$listSessions:{}}, {$project:{_id:1}}]` → `73`.

### 1.6 `$documents` position on a collection

| Pipeline | mongod |
|---|---|
| `[{$documents:[…]}]` on a collection | `73` `"'$documents' can only be run with database or cluster-level aggregation {aggregate: 1}"` |
| `[{$match:{}}, {$documents:[…]}]` on a collection | `40602` `"$documents is only valid as the first stage in a pipeline"` |
| `[{$documents:[…]}]` on a database | works |

KryptonDB only guards `pipeline.first()` (`aggregation.rs:1040-1052`), so the second
row slips through on an empty collection.

---

## Part 2 — `$lookup` equality form, null and missing

Fixture — local `L`:

| `_id` | `k` |
|---|---|
| `miss` | *(absent)* |
| `null` | `null` |
| `undef` | `undefined` |
| `empty` | `[]` |
| `arrnull` | `[null]` |
| `mixarr` | `["a", null]` |
| `nested` | `[["a"]]` |
| `arr` | `["a","b"]` |
| `val` | `"a"` |
| `num` | `5` |

Fixture — foreign `F`:

| `_id` | `k` |
|---|---|
| 1 | `null` |
| 2 | *(absent)* |
| 3 | `undefined` |
| 4 | `[]` |
| 5 | `"a"` |
| 6 | `5` |
| 7 | `["a","c"]` |

### 2.1 Result — foreign `_id`s matched

| local | matched | reading |
|---|---|---|
| `miss` | `[1,2,3]` | **missing local matches null, missing AND undefined foreign** |
| `null` | `[1,2,3]` | same |
| `undef` | `[1,2,3]` | same |
| `empty` | `[1,2,3]` | **an EMPTY ARRAY local field is nullish too** |
| `arrnull` | `[1,2,3]` | array element `null` is nullish |
| `mixarr` | `[1,2,3,5,7]` | nullish **plus** element `"a"` |
| `nested` | `[]` | `[["a"]]` is a whole-array value; `["a","c"]` ≠ `["a"]` |
| `arr` | `[5,7]` | per-element |
| `val` | `[5,7]` | |
| `num` | `[6]` | |

**Foreign `_id` 4 (`k: []`) is never matched by anything.**

### 2.2 The rules

- **Local side — nullish probe** for: path missing, value `null`, value `undefined`,
  **empty array**, and any array element that is `null`/`undefined`.
- **Foreign side — nullish key** for: path missing, value `null`, value `undefined`.
  **NOT for an empty array**, which is unreachable.
- **Arrays** expand one level on both sides; a nested array is a whole-array value.
- **Result order is foreign collection order**, not `_id` order — verified
  `[9,1,5]` for an inserted-in-that-order collection.

### 2.3 Three corrections to what the recorded tables imply

`docs/mongodb-parity-research-9.0.md:191-195` records three rows, all three of
which this probe confirms. It does **not** cover these, and two of them would have
made a fix wrong:

1. **An empty-array local field IS nullish.** The natural assumption — that mongod
   behaves like `{k: {$in: []}}` and matches nothing — is **false**. It matches
   null, missing and undefined.
2. **Local `undefined` IS nullish**, so it joins foreign null/missing/undefined.
   KryptonDB's `encoded_key` keys `Undefined` and `Null` apart
   (`document.rs:1975-1984`), so this needs mapping at the call site.
3. **Foreign `undefined` IS nullish** and reachable, while **foreign empty array is
   not**. The asymmetry is real and is not derivable from the recorded rows.

---

## Part 3 — `$expr` `$eq` against null

| Query on `F` | mongod |
|---|---|
| `{$expr: {$eq: ["$k", null]}}` | `[{_id:1}, {_id:3}]` — foreign `null` and `undefined`, **not** missing |
| `{k: null}` | `[{_id:1}, {_id:2}, {_id:3}]` — `null`, **missing**, and `undefined` |

So **query null semantics are `null ≡ undefined ≡ missing`, but `$expr` `$eq`
against null is `null ≡ undefined`, with missing distinct.**

KryptonDB collapses a missing path to `Bson::Null` in
`crates/kryptondb-core/src/expression.rs:129-131` (`unwrap_or(Bson::Null)`), so
`{$expr: {$eq: ["$k", null]}}` matches missing too — the inversion
`research-9.0.md:195` records.

### 3.1 `$lookup` pipeline form: `let` binds missing as missing

| local | `$$v` | matched |
|---|---|---|
| `miss` | *missing* | `[2]` — foreign missing only |
| `null` | `null` | `[1,3]` |
| `undef` | `undefined` | `[1,3]` |
| `empty` | `[]` | `[4]` — foreign `[]` |
| `arrnull` | `[null]` | `[]` |
| `val` | `"a"` | `[5]` |
| `num` | `5` | `[6]` |

`let: {v: "$k"}` binds a missing field to **missing**, not to `null` — which is why
`miss` matches only foreign-missing and not foreign-null.

---

## Summary of divergences to fix

| # | Divergence | KryptonDB | mongod |
|---|---|---|---|
| 1 | Trailing stages after an introspection stage | silently dropped | applied |
| 2 | Trailing `$out` / `$merge` | no write | writes |
| 3 | Unknown trailing stage | silently dropped | `40324` |
| 4 | Trailing `$documents` | dropped | `40602` |
| 5 | Trailing `$geoNear` | dropped | `40603` |
| 6 | Introspection stage not first | `40324` "Unrecognized pipeline stage name" | `40602` "$X is only valid as the first stage in a pipeline" |
| 7 | `$documents` not first, on a collection | accepted on an empty collection | `40602` |
| 8 | `$lookup` equality: missing / `null` / `undefined` / `[]` local field | no candidate | nullish probe |
| 9 | `$lookup` equality: foreign missing / `undefined` | no key | nullish key |
| 10 | `$lookup` equality: local `undefined` vs foreign `null` | distinct keys | same nullish key |
| 11 | `$expr` `$eq` against null, foreign field missing | matches | does not match |
| 12 | `$lookup` pipeline form: `let` binding a missing field | `null` | missing |

`batchSize` on an introspection pipeline is **not** a divergence — both ignore it.

---

## Differential result — the same script run against both servers

After the fixes, `probe_introspection_and_null_missing.js` was run against a live
mongod 8.3.9 and a live KryptonDB (same host, same script) and the outputs diffed
after normalising hostnames, timestamps and UUIDs.

**Everything matches except two lines:**

### D1. `$currentOp` returns no documents — expected, not a divergence

```
[currentOp, project] => OK 4      (mongod)
[currentOp, project] => OK 0      (kryptondb)
```

KryptonDB keeps no live-operation table, so `$currentOp` is an honest empty shape —
a documented deliberate deviation (`CHANGELOG.md:41`, "honest empty shapes where
KryptonDB keeps no such state"). The point of the probe row is that the trailing
stage **runs**: before the fix the tail was dropped, and a naive fix would have
turned it into a bogus `code 73 InvalidNamespace` because `$match` planned against
an empty collection name.

### D2. `$lookup` pipeline form: `let` still binds a missing field to `null` — **still open**

```
mongod:     {"_id":"miss","j":[2]}
kryptondb:  {"_id":"miss","j":[1,3]}
```

Divergence 12 above is **not fixed**. `let: {v: "$k"}` evaluates through
`eval_agg_expr` (`aggregation.rs:2884`), which collapses a missing path to
`Bson::Null` before `apply_let_variables` (`document.rs:2232-2262`) substitutes it
as a BSON literal. By the time the sub-pipeline's `$expr` sees `$$v` it is already
`null`, so a missing local field matches foreign `null` and `undefined` instead of
foreign missing.

**Why it was left.** Carrying "missing" through the variable substitution needs a
marker `Bson` value that `eval_cmp_operand` can recognise. The only free candidate
is `Bson::MinKey`, which is already the in-band `$$REMOVE` marker
(`expression.rs:147`, `:164`, `:197`) — conflating the two would change
`$$REMOVE` comparison semantics, which are unprobed. The variable-substitution
path is also shared with command-level `let`, `$unionWith` and views, so a
sentinel change there has a wider blast radius than the defect is worth.

**Everything else in the script matches mongod byte-for-byte** after
normalisation, including every introspection tail case, every `$lookup` equality
case, `$expr` vs query null semantics, `batchSize`, the position errors, and
`$type`'s `"missing"`.

