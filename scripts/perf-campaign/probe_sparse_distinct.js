// Follow-up probe, 2026-12-04: the two questions P6 and P1 left open.
//
// Q1  sparse index + distinct, when the ONLY nullish document is one that
//     OMITS the field. The first probe had an explicit `a: null` doc, so the
//     sparse index contained a null key and the answer could not distinguish
//     "index answer" from "scan answer".
// Q2  the plain-$match shape (P1.f) — is it really "no substitution at all",
//     or does it depend on the shape? Also: what does a missing let variable
//     do in $group._id, $addFields, $sort, and $unwind?
//
// Run: mongosh --quiet --port <port> scripts/perf-campaign/probe_sparse_distinct.js

const db_ = db.getSiblingDB("probe1204b");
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

// =========================================================================
// Q1 — sparse index, distinct, where the only nullish doc OMITS the field
// =========================================================================
print("=== Q1. SPARSE INDEX: distinct WITH ONLY A MISSING-FIELD DOC ===");

db_.S1.drop();
db_.S1.insertMany([{ _id: 1, a: 1 }, { _id: 2, a: 2 }, { _id: 3 }]);
db_.S1.createIndex({ a: 1 }, { sparse: true });
show("Q1.a sparse, one missing doc: distinct(a)", () => db_.S1.distinct("a"));
show("Q1.b sparse, one missing doc: explain", () =>
  db_.S1.explain().distinct("a").queryPlanner.winningPlan);
show("Q1.c sparse, one missing doc: no index at all", () => {
  db_.S1.dropIndex("a_1");
  return db_.S1.distinct("a");
});

// The same shape with a NON-sparse index, for contrast.
db_.S2.drop();
db_.S2.insertMany([{ _id: 1, a: 1 }, { _id: 2, a: 2 }, { _id: 3 }]);
db_.S2.createIndex({ a: 1 });
show("Q1.d non-sparse, one missing doc: distinct(a)", () => db_.S2.distinct("a"));
show("Q1.e non-sparse, one missing doc: explain", () =>
  db_.S2.explain().distinct("a").queryPlanner.winningPlan);

// Sparse with NO nullish doc at all.
db_.S3.drop();
db_.S3.insertMany([{ _id: 1, a: 1 }, { _id: 2, a: 2 }]);
db_.S3.createIndex({ a: 1 }, { sparse: true });
show("Q1.f sparse, no nullish doc: distinct(a)", () => db_.S3.distinct("a"));

// Sparse where the missing doc is the ONLY one.
db_.S4.drop();
db_.S4.insertMany([{ _id: 1 }]);
db_.S4.createIndex({ a: 1 }, { sparse: true });
show("Q1.g sparse, only a missing doc: distinct(a)", () => db_.S4.distinct("a"));
show("Q1.h sparse, only a missing doc: explain", () =>
  db_.S4.explain().distinct("a").queryPlanner.winningPlan);

// =========================================================================
// Q2 — where else does a MISSING let variable land?
// =========================================================================
print("=== Q2. MISSING let VARIABLE IN OTHER STAGE POSITIONS ===");

db_.L.drop();
db_.L.insertMany([
  { _id: "miss" },
  { _id: "null", k: null },
  { _id: "val", k: "a" },
]);
db_.F.drop();
db_.F.insertMany([{ _id: 1, k: null }, { _id: 2 }, { _id: 3, k: "a" }]);

function lookupWith(pipeline) {
  return db_.L.aggregate([
    { $lookup: { from: "F", let: { v: "$k" }, pipeline: pipeline, as: "j" } },
  ])
    .toArray()
    .map((r) => ({ _id: r._id, j: r.j.map((x) => x._id).sort() }));
}

show("Q2.a $addFields emits $$v", () =>
  db_.L.aggregate([
    { $lookup: { from: "F", let: { v: "$k" }, pipeline: [{ $limit: 1 }], as: "j" } },
    { $addFields: { v: "$$v" } },
    { $project: { _id: 1, v: 1 } },
  ]).toArray());

show("Q2.b $group _id: $$v", () =>
  db_.L.aggregate([
    { $lookup: { from: "F", let: { v: "$k" }, pipeline: [{ $limit: 1 }], as: "j" } },
    { $group: { _id: "$$v", n: { $sum: 1 } } },
  ]).toArray());

show("Q2.c $sort by $$v", () =>
  db_.L.aggregate([
    { $lookup: { from: "F", let: { v: "$k" }, pipeline: [{ $limit: 1 }], as: "j" } },
    { $sort: { v: 1 } },
    { $project: { _id: 1 } },
  ]).toArray());

show("Q2.d $expr $eq with $$v on the LEFT", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$$v", "$k"] } } }]));

show("Q2.e $expr $ne with $$v on the LEFT", () =>
  lookupWith([{ $match: { $expr: { $ne: ["$$v", "$k"] } } }]));

show("Q2.f $expr $gt with $$v on the LEFT", () =>
  lookupWith([{ $match: { $expr: { $gt: ["$$v", "$k"] } } }]));

show("Q2.g $expr $lte with $$v on the LEFT", () =>
  lookupWith([{ $match: { $expr: { $lte: ["$$v", "$k"] } } }]));

show("Q2.h $expr $in with $$v as the NEEDLE", () =>
  lookupWith([{ $match: { $expr: { $in: ["$$v", ["$k"]] } } }]));

show("Q2.i $expr $nin with $$v as the NEEDLE", () =>
  lookupWith([{ $match: { $expr: { $nin: ["$$v", ["$k"]] } } }]));

show("Q2.j $expr $eq with $$v in an $and", () =>
  lookupWith([
    { $match: { $expr: { $and: [{ $eq: ["$k", "$$v"] }, { $ne: ["$_id", 99] }] } } },
  ]));

show("Q2.k $expr $not wrapping $eq", () =>
  lookupWith([{ $match: { $expr: { $not: [{ $eq: ["$k", "$$v"] }] } } }]));

show("Q2.l $expr $eq with $$v in $or", () =>
  lookupWith([
    { $match: { $expr: { $or: [{ $eq: ["$k", "$$v"] }, { $eq: ["$_id", 3] }] } } },
  ]));

// $$v inside a nested expression operand, not a bare comparison operand.
show("Q2.m $expr $eq with {$toString: $$v}", () =>
  lookupWith([{ $match: { $expr: { $eq: [{ $toString: "$$v" }, "x"] } } }]));

show("Q2.n $expr $eq with {$ifNull: [$$v, 'dflt']}", () =>
  lookupWith([{ $match: { $expr: { $eq: [{ $ifNull: ["$$v", "dflt"] }, "dflt"] } } }]));

// The plain-$match shape, probed more carefully.
show("Q2.o plain $match {k: $$v} on a PRESENT v", () =>
  db_.L.aggregate([
    { $lookup: { from: "F", let: { v: "$k" }, pipeline: [{ $match: { k: "$$v" } }], as: "j" } },
  ])
    .toArray()
    .map((r) => ({ _id: r._id, j: r.j.map((x) => x._id).sort() })));

show("Q2.p $expr $eq control", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$k", "$$v"] } } }]));

show("Q2.q let var used in a $match $expr on the OUTER side", () =>
  db_.L.aggregate([
    { $match: { $expr: { $eq: ["$k", "$$v"] } } },
  ]).toArray());

print("=== DONE ===");
