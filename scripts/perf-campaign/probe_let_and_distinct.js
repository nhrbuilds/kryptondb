// Probe against live mongod 8.3.9 for the 2026-12-04 parity work.
//
// P1  $lookup pipeline-form `let` with a MISSING local field, across
//     sub-pipeline shapes (does mongod bind missing as missing, or as null?)
// P2  $$REMOVE in a comparison operand (is Bson::MinKey free to reuse as a
//     "missing" marker, or is it genuinely $$REMOVE's?)
// P4  maxLogSizeKB: getParameter value+type, getParameter:"*" key list,
//     setParameter `was`
// P5  buildInfo.storageEngines verbatim
// P6  distinct on a sparse / partial / text / geo / hashed index
//
// P3 (the hello reply when compression IS negotiated) needs a raw socket and
// lives in probe_hello_compression.py.
//
// Run: mongosh --quiet --port <port> scripts/perf-campaign/probe_let_and_distinct.js

const db_ = db.getSiblingDB("probe1204");
db_.dropDatabase();

function show(label, fn) {
  let out;
  try {
    out = fn();
  } catch (e) {
    out = { ERROR: e.codeName || e.name, code: e.code, errmsg: e.message };
  }
  print(label + " :: " + JSON.stringify(out));
}

// ---------------------------------------------------------------- fixtures
// Local: one document per local-field shape, including the MISSING one.
db_.L.insertMany([
  { _id: "miss" },
  { _id: "null", k: null },
  { _id: "undef", k: undefined },
  { _id: "empty", k: [] },
  { _id: "arrnull", k: [null] },
  { _id: "val", k: "a" },
  { _id: "num", k: 5 },
]);
// Foreign: one document per foreign-field shape.
db_.F.insertMany([
  { _id: 1, k: null },
  { _id: 2 },
  { _id: 3, k: undefined },
  { _id: 4, k: [] },
  { _id: 5, k: "a" },
  { _id: 6, k: 5 },
]);

// The $lookup pipeline-form shape under test: `let` binds $k, and the
// sub-pipeline compares the foreign $k against $$v.
function lookupWith(pipeline, letDoc) {
  return db_.L.aggregate([
    {
      $lookup: {
        from: "F",
        let: letDoc || { v: "$k" },
        pipeline: pipeline,
        as: "j",
      },
    },
  ])
    .toArray()
    .map((r) => ({ _id: r._id, j: r.j.map((x) => x._id).sort() }));
}

// =========================================================================
// P1 — $lookup `let` binding a MISSING local field
// =========================================================================
print("=== P1. $lookup PIPELINE FORM: let BINDS MISSING AS MISSING ===");

show("P1.a $expr $eq", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$k", "$$v"] } } }]));
show("P1.b $expr $ne", () =>
  lookupWith([{ $match: { $expr: { $ne: ["$k", "$$v"] } } }]));
show("P1.c $expr $in (foreign $k in [$$v])", () =>
  lookupWith([{ $match: { $expr: { $in: ["$k", ["$$v"]] } } }]));
show("P1.d $expr $cmp == 0", () =>
  lookupWith([{ $match: { $expr: { $eq: [{ $cmp: ["$k", "$$v"] }, 0] } } }]));
show("P1.e $expr $type of $$v", () =>
  lookupWith([{ $match: { $expr: { $eq: [{ $type: "$$v" }, "missing"] } } }]));
show("P1.f plain $match equality (NOT $expr)", () =>
  lookupWith([{ $match: { k: "$$v" } }]));
show("P1.g plain $match $in", () =>
  lookupWith([{ $match: { k: { $in: ["$$v"] } } }]));
show("P1.h $project emits $$v", () =>
  db_.L.aggregate([
    {
      $lookup: {
        from: "F",
        let: { v: "$k" },
        pipeline: [{ $project: { v: "$$v", _id: 1 } }],
        as: "j",
      },
    },
    { $project: { _id: 1, v: { $arrayElemAt: ["$j.v", 0] }, n: { $size: "$j" } } },
  ]).toArray());
show("P1.i $$v.sub on a MISSING v", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$k", "$$v.sub"] } } }]));
show("P1.j $$v.sub on a PRESENT v", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$k", "$$v.sub"] } } }], { v: "$k" }));
show("P1.k let with a computed expr (missing operand)", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$k", "$$v"] } } }], { v: { $add: ["$k", 0] } }));
show("P1.l let with $ifNull on a missing field", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$k", "$$v"] } } }], { v: { $ifNull: ["$k", "dflt"] } }));

// =========================================================================
// P2 — $$REMOVE in a comparison operand
// =========================================================================
print("=== P2. $$REMOVE IN A COMPARISON OPERAND ===");

db_.R.insertMany([{ _id: 1, k: null }, { _id: 2 }, { _id: 3, k: 5 }]);

show("P2.a $project {$eq:[$$REMOVE,null]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: ["$$REMOVE", null] } } }]).toArray());
show("P2.b $project {$eq:[$$REMOVE,MinKey]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: ["$$REMOVE", MinKey()] } } }]).toArray());
show("P2.c $project {$type:$$REMOVE}", () =>
  db_.R.aggregate([{ $project: { _id: 1, t: { $type: "$$REMOVE" } } }]).toArray());
show("P2.d $match {$expr:{$eq:[$$REMOVE,null]}}", () =>
  db_.R.aggregate([{ $match: { $expr: { $eq: ["$$REMOVE", null] } } }]).toArray());
show("P2.e $project {$cmp:[$$REMOVE,null]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, c: { $cmp: ["$$REMOVE", null] } } }]).toArray());
show("P2.f $project {$eq:[$$REMOVE,$$REMOVE]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: ["$$REMOVE", "$$REMOVE"] } } }]).toArray());
show("P2.g $project bare $$REMOVE outside a literal", () =>
  db_.R.aggregate([{ $project: { _id: 1, v: "$$REMOVE" } }]).toArray());
show("P2.h $project {$eq:[MinKey(),null]} (a real MinKey value)", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: [MinKey(), null] } } }]).toArray());
show("P2.i $project {$type:MinKey()}", () =>
  db_.R.aggregate([{ $project: { _id: 1, t: { $type: MinKey() } } }]).toArray());

// =========================================================================
// P4 — maxLogSizeKB
// =========================================================================
print("=== P4. maxLogSizeKB ===");

const a = db.getSiblingDB("admin");
show("P4.a getParameter maxLogSizeKB value", () =>
  a.runCommand({ getParameter: 1, maxLogSizeKB: 1 }));
show("P4.b getParameter maxLogSizeKB type", () => {
  const v = a.runCommand({ getParameter: 1, maxLogSizeKB: 1 }).maxLogSizeKB;
  return typeof v === "number" && Number.isInteger(v) ? "int32-or-int64" : typeof v;
});
show("P4.c getParameter '*' keys", () => {
  const r = a.runCommand({ getParameter: "*" });
  return Object.keys(r).sort();
});
show("P4.d getParameter '*' maxLogSizeKB", () =>
  a.runCommand({ getParameter: "*" }).maxLogSizeKB);
show("P4.e setParameter maxLogSizeKB 100", () =>
  a.runCommand({ setParameter: 1, maxLogSizeKB: 100 }));
show("P4.f setParameter maxLogSizeKB back to 10", () =>
  a.runCommand({ setParameter: 1, maxLogSizeKB: 10 }));

// =========================================================================
// P5 — buildInfo.storageEngines verbatim
// =========================================================================
print("=== P5. buildInfo ===");
show("P5.a buildInfo.storageEngines raw", () =>
  a.runCommand({ buildInfo: 1 }).storageEngines);
show("P5.b buildInfo full keys", () =>
  Object.keys(a.runCommand({ buildInfo: 1 })).sort());

// =========================================================================
// P6 — distinct on sparse / partial / text / geo / hashed indexes
// =========================================================================
print("=== P6. distinct ON A NON-PLAIN INDEX ===");

// sparse: a document missing the field is not indexed.
db_.S.drop();
db_.S.insertMany([{ _id: 1, a: 1 }, { _id: 2, a: 2 }, { _id: 3 }, { _id: 4, a: null }]);
db_.S.createIndex({ a: 1 }, { sparse: true });
show("P6.a sparse index: distinct(a)", () => db_.S.distinct("a"));
show("P6.a2 sparse index: distinct(a) explain", () =>
  db_.S.explain().distinct("a").queryPlanner.winningPlan);
show("P6.a3 sparse: countDocuments({})", () => db_.S.countDocuments({}));

// partial: only documents matching the filter are indexed.
db_.P.drop();
db_.P.insertMany([
  { _id: 1, a: 1, b: 1 },
  { _id: 2, a: 2, b: 1 },
  { _id: 3, a: 3, b: 2 },
  { _id: 4, a: 4, b: 2 },
]);
db_.P.createIndex({ a: 1 }, { partialFilterExpression: { b: 1 } });
show("P6.b partial index: distinct(a)", () => db_.P.distinct("a"));
show("P6.b2 partial index: distinct(a) explain", () =>
  db_.P.explain().distinct("a").queryPlanner.winningPlan);

// hashed: the index key is a hash, so distinct cannot come from the keys.
db_.H.drop();
db_.H.insertMany([{ _id: 1, a: 1 }, { _id: 2, a: 2 }, { _id: 3, a: 1 }]);
db_.H.createIndex({ a: "hashed" });
show("P6.c hashed index: distinct(a)", () => db_.H.distinct("a"));
show("P6.c2 hashed index: distinct(a) explain", () =>
  db_.H.explain().distinct("a").queryPlanner.winningPlan);

// text: the key is the raw field value, postings live elsewhere.
db_.T.drop();
db_.T.insertMany([{ _id: 1, a: "alpha" }, { _id: 2, a: "beta" }, { _id: 3, a: "alpha" }]);
db_.T.createIndex({ a: "text" });
show("P6.d text index: distinct(a)", () => db_.T.distinct("a"));
show("P6.d2 text index: distinct(a) explain", () =>
  db_.T.explain().distinct("a").queryPlanner.winningPlan);

// 2dsphere: the key is the geometry.
db_.G.drop();
db_.G.insertMany([
  { _id: 1, g: { type: "Point", coordinates: [0, 0] } },
  { _id: 2, g: { type: "Point", coordinates: [1, 1] } },
]);
db_.G.createIndex({ g: "2dsphere" });
show("P6.e 2dsphere index: distinct(g)", () => db_.G.distinct("g"));
show("P6.e2 2dsphere index: distinct(g) explain", () =>
  db_.G.explain().distinct("g").queryPlanner.winningPlan);

// plain single-field, for the control.
db_.C.drop();
db_.C.insertMany([{ _id: 1, a: 1 }, { _id: 2, a: 2 }, { _id: 3, a: 1 }]);
db_.C.createIndex({ a: 1 });
show("P6.f plain index: distinct(a)", () => db_.C.distinct("a"));
show("P6.f2 plain index: distinct(a) explain", () =>
  db_.C.explain().distinct("a").queryPlanner.winningPlan);

print("=== DONE ===");
