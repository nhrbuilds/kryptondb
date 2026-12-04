// Differential for the 2026-12-04 `$lookup` `let` / `$$REMOVE` work.
//
// Runs the same P1 + P2 cases against whichever server it is pointed at, so the
// two outputs can be diffed. Every expectation below is pinned to a live
// mongod 8.3.9 probe — see
// `scripts/perf-campaign/results/2026-12-04/let-and-distinct-probe.md`.
//
//   mongosh --quiet --port 27099 scripts/perf-campaign/diff_let_missing.js > /tmp/mongo.txt
//   mongosh --quiet --port 27199 scripts/perf-campaign/diff_let_missing.js > /tmp/kdb.txt
//   diff /tmp/mongo.txt /tmp/kdb.txt

const db_ = db.getSiblingDB("diff1204");
db_.dropDatabase();

function show(label, fn) {
  let out;
  try {
    out = fn();
  } catch (e) {
    out = { ERROR: e.codeName || e.name, code: e.code };
  }
  print(label + " :: " + JSON.stringify(out));
}

db_.L.insertMany([
  { _id: "miss" },
  { _id: "null", k: null },
  { _id: "undef", k: undefined },
  { _id: "empty", k: [] },
  { _id: "arrnull", k: [null] },
  { _id: "val", k: "a" },
  { _id: "num", k: 5 },
]);
db_.F.insertMany([
  { _id: 1, k: null },
  { _id: 2 },
  { _id: 3, k: undefined },
  { _id: 4, k: [] },
  { _id: 5, k: "a" },
  { _id: 6, k: 5 },
]);

function lookupWith(pipeline) {
  return db_.L.aggregate([
    { $lookup: { from: "F", let: { v: "$k" }, pipeline: pipeline, as: "j" } },
  ])
    .toArray()
    .map((r) => ({ _id: r._id, j: r.j.map((x) => x._id).sort() }));
}

print("=== P1 $lookup let BINDS MISSING AS MISSING ===");
show("P1.a $expr $eq", () => lookupWith([{ $match: { $expr: { $eq: ["$k", "$$v"] } } }]));
show("P1.b $expr $ne", () => lookupWith([{ $match: { $expr: { $ne: ["$k", "$$v"] } } }]));
show("P1.c $expr $in (needle=$k, hay=[$$v])", () =>
  lookupWith([{ $match: { $expr: { $in: ["$k", ["$$v"]] } } }]));
show("P1.c2 $expr $in (needle=$$v, hay=[$k])", () =>
  lookupWith([{ $match: { $expr: { $in: ["$$v", ["$k"]] } } }]));
show("P1.d $expr $cmp==0", () =>
  lookupWith([{ $match: { $expr: { $eq: [{ $cmp: ["$k", "$$v"] }, 0] } } }]));
show("P1.e $expr $type($$v)==missing", () =>
  lookupWith([{ $match: { $expr: { $eq: [{ $type: "$$v" }, "missing"] } } }]));
show("P1.f $expr $eq, $$v on the LEFT", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$$v", "$k"] } } }]));
show("P1.g $expr $gt, $$v on the LEFT", () =>
  lookupWith([{ $match: { $expr: { $gt: ["$$v", "$k"] } } }]));
show("P1.h $expr $lte, $$v on the LEFT", () =>
  lookupWith([{ $match: { $expr: { $lte: ["$$v", "$k"] } } }]));
show("P1.i $expr $eq inside $and", () =>
  lookupWith([
    { $match: { $expr: { $and: [{ $eq: ["$k", "$$v"] }, { $ne: ["$_id", 99] }] } } },
  ]));
show("P1.j $expr $not wrapping $eq", () =>
  lookupWith([{ $match: { $expr: { $not: [{ $eq: ["$k", "$$v"] }] } } }]));
show("P1.k $expr $eq inside $or", () =>
  lookupWith([
    { $match: { $expr: { $or: [{ $eq: ["$k", "$$v"] }, { $eq: ["$_id", 3] }] } } },
  ]));
show("P1.l $$v.sub on a MISSING v", () =>
  lookupWith([{ $match: { $expr: { $eq: ["$k", "$$v.sub"] } } }]));

print("=== P1 positions that are NOT comparison operands ===");
show("P1.m $project emits $$v", () =>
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
show("P1.n {$toString:$$v}", () =>
  lookupWith([{ $match: { $expr: { $eq: [{ $toString: "$$v" }, "x"] } } }]));
show("P1.o {$ifNull:[$$v,'dflt']}", () =>
  lookupWith([{ $match: { $expr: { $eq: [{ $ifNull: ["$$v", "dflt"] }, "dflt"] } } }]));

print("=== P2 $$REMOVE IN A COMPARISON OPERAND ===");
db_.R.insertMany([{ _id: 1, k: null }, { _id: 2 }, { _id: 3, k: 5 }]);

show("P2.a {$eq:[$$REMOVE,null]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: ["$$REMOVE", null] } } }]).toArray());
show("P2.b {$eq:[$$REMOVE,MinKey()]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: ["$$REMOVE", MinKey()] } } }]).toArray());
show("P2.c {$type:$$REMOVE}", () =>
  db_.R.aggregate([{ $project: { _id: 1, t: { $type: "$$REMOVE" } } }]).toArray());
show("P2.d $match {$expr:{$eq:[$$REMOVE,null]}}", () =>
  db_.R.aggregate([{ $match: { $expr: { $eq: ["$$REMOVE", null] } } }]).toArray());
show("P2.e {$cmp:[$$REMOVE,null]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, c: { $cmp: ["$$REMOVE", null] } } }]).toArray());
show("P2.f {$eq:[$$REMOVE,$$REMOVE]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: ["$$REMOVE", "$$REMOVE"] } } }]).toArray());
show("P2.g bare $$REMOVE in $project", () =>
  db_.R.aggregate([{ $project: { _id: 1, v: "$$REMOVE" } }]).toArray());
show("P2.h {$eq:[MinKey(),null]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: [MinKey(), null] } } }]).toArray());
show("P2.i {$type:MinKey()}", () =>
  db_.R.aggregate([{ $project: { _id: 1, t: { $type: MinKey() } } }]).toArray());
show("P2.j {$eq:[$$REMOVE, missing field]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: ["$$REMOVE", "$nope"] } } }]).toArray());
show("P2.k {$in:[$$REMOVE, [null]]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, r: { $in: ["$$REMOVE", [null]] } } }]).toArray());
show("P2.l {$in:[null, [$$REMOVE]]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, r: { $in: [null, ["$$REMOVE"]] } } }]).toArray());
show("P2.m {$ifNull:[$$REMOVE,'dflt']}", () =>
  db_.R.aggregate([{ $project: { _id: 1, v: { $ifNull: ["$$REMOVE", "dflt"] } } }]).toArray());
show("P2.n {$eq:[$$REMOVE.sub, null]}", () =>
  db_.R.aggregate([{ $project: { _id: 1, eq: { $eq: ["$$REMOVE.sub", null] } } }]).toArray());

print("=== DONE ===");
