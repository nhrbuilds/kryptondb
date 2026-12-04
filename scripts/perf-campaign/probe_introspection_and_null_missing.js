// Probe: introspection-stage pipeline tails, and $lookup / $expr null-vs-missing.
//
// Run against a live mongod (the repo's probe-first rule):
//   mongod --port 28499 --dbpath /tmp/kdb-probe/db --bind_ip 127.0.0.1 --noauth &
//   mongosh --quiet --port 28499 scripts/perf-campaign/probe_introspection_and_null_missing.js
//
// Results and the reasoning are recorded in
//   scripts/perf-campaign/results/2026-12-03/introspection-and-null-missing-probe.md
//
// This exists because the probe artifacts the audits cite (probe29/30/34/43 and
// probe40/36) are not in the repository, so the recorded behaviour could not be
// reproduced or extended without re-probing.

const d = db.getSiblingDB("probe");

function show(label, fn) {
  try {
    print(label + " => OK " + JSON.stringify(fn()));
  } catch (e) {
    print(label + " => ERR code=" + e.code + " msg=" + JSON.stringify(e.message));
  }
}

// ── Part 1: introspection stages and the rest of the pipeline ───────────────
print("=== 1. SETUP ===");
d.c.drop();
d.c.insertMany([{ _id: 1, a: 1, s: "x" }, { _id: 2, a: 2, s: "y" }]);
d.c.createIndex({ a: 1 });

print("=== 2. TRAILING STAGES AFTER $indexStats ===");
show("[indexStats, project]", () => d.c.aggregate([{ $indexStats: {} }, { $project: { name: 1 } }]).toArray());
show("[indexStats, limit:1]", () => d.c.aggregate([{ $indexStats: {} }, { $limit: 1 }]).toArray().length);
show("[indexStats, match]", () => d.c.aggregate([{ $indexStats: {} }, { $match: { name: "_id_" } }]).toArray().length);
show("[indexStats, count]", () => d.c.aggregate([{ $indexStats: {} }, { $count: "n" }]).toArray());
show("[indexStats, sort]", () => d.c.aggregate([{ $indexStats: {} }, { $sort: { name: 1 } }]).toArray().map((x) => x.name));
show("[indexStats, skip:1]", () => d.c.aggregate([{ $indexStats: {} }, { $skip: 1 }]).toArray().length);
show("[indexStats, addFields]", () => d.c.aggregate([{ $indexStats: {} }, { $addFields: { z: 1 } }]).toArray().map((x) => x.z));
show("[indexStats, group]", () => d.c.aggregate([{ $indexStats: {} }, { $group: { _id: null, n: { $sum: 1 } } }]).toArray());
show("[indexStats, bogus]", () => d.c.aggregate([{ $indexStats: {} }, { $bogus: 1 }]).toArray());

print("=== 3. TRAILING STAGES AFTER $collStats ===");
show("[collStats, project]", () => d.c.aggregate([{ $collStats: {} }, { $project: { ns: 1 } }]).toArray());

print("=== 4. TRAILING $out REALLY WRITES ===");
d.sink.drop();
show("[indexStats, out:sink]", () => {
  d.c.aggregate([{ $indexStats: {} }, { $out: "sink" }]).toArray();
  return { sinkCount: d.sink.countDocuments({}) };
});

print("=== 5. INTROSPECTION STAGE NOT FIRST ===");
show("[match, indexStats]", () => d.c.aggregate([{ $match: {} }, { $indexStats: {} }]).toArray());
show("[limit:1, collStats]", () => d.c.aggregate([{ $limit: 1 }, { $collStats: {} }]).toArray());
show("[indexStats, indexStats]", () => d.c.aggregate([{ $indexStats: {} }, { $indexStats: {} }]).toArray());

print("=== 6. batchSize IS IGNORED ===");
show("[indexStats] batchSize:1", () => {
  const c = d.c.aggregate([{ $indexStats: {} }], { cursor: { batchSize: 1 } });
  const a = c.toArray();
  return { len: a.length, hasMore: c.hasNext() };
});
show("[indexStats,project] batchSize:1", () => {
  const c = d.c.aggregate([{ $indexStats: {} }, { $project: { name: 1 } }], { cursor: { batchSize: 1 } });
  const a = c.toArray();
  return { len: a.length, hasMore: c.hasNext() };
});

print("=== 7. TRAILING $documents / $geoNear ===");
show("[indexStats, documents]", () => d.c.aggregate([{ $indexStats: {} }, { $documents: [{ x: 1 }] }]).toArray());
show("[indexStats, geoNear]", () =>
  d.c.aggregate([{ $indexStats: {} }, { $geoNear: { near: [0, 0], distanceField: "d", spherical: true } }]).toArray());

print("=== 8. ADMIN-SCOPE STAGES ACCEPT A TAIL ===");
show("[currentOp, project]", () => d.getSiblingDB("admin").aggregate([{ $currentOp: {} }, { $project: { type: 1 } }]).toArray().length);
show("[currentOp, match]", () => d.getSiblingDB("admin").aggregate([{ $currentOp: {} }, { $match: { type: "op" } }]).toArray().length);
show("[currentOp, count]", () => d.getSiblingDB("admin").aggregate([{ $currentOp: {} }, { $count: "n" }]).toArray());
show("[listClusterCatalog, match]", () => d.aggregate([{ $listClusterCatalog: {} }, { $match: { ns: "probe.c" } }]).toArray().length);
show("[listCatalog(coll), project]", () => d.c.aggregate([{ $listCatalog: {} }, { $project: { ns: 1 } }]).toArray());
show("[planCacheStats, project]", () => d.c.aggregate([{ $planCacheStats: {} }, { $project: { a: 1 } }]).toArray());
// A namespace error takes precedence over applying the tail.
show("[listSessions, project]", () => d.getSiblingDB("admin").aggregate([{ $listSessions: {} }, { $project: { _id: 1 } }]).toArray());

print("=== 9. $documents POSITION ON A COLLECTION ===");
show("[documents] on coll", () => d.c.aggregate([{ $documents: [{ x: 1 }] }]).toArray());
show("[match, documents] on coll", () => d.c.aggregate([{ $match: {} }, { $documents: [{ x: 1 }] }]).toArray());
show("[documents] on db", () => d.aggregate([{ $documents: [{ x: 1 }] }]).toArray());

// ── Part 2: $lookup null / missing ───────────────────────────────────────────
print("=== 10. $lookup EQUALITY FORM ===");
d.L.drop();
d.F.drop();
d.L.insertMany([
  { _id: "miss" },              // local field missing
  { _id: "null", k: null },     // local explicit null
  { _id: "undef", k: undefined }, // local undefined
  { _id: "empty", k: [] },      // local empty array
  { _id: "arrnull", k: [null] }, // local array containing null
  { _id: "mixarr", k: ["a", null] }, // local array with a value AND null
  { _id: "nested", k: [["a"]] }, // local nested array
  { _id: "arr", k: ["a", "b"] },
  { _id: "val", k: "a" },
  { _id: "num", k: 5 },
]);
d.F.insertMany([
  { _id: 1, k: null },          // foreign explicit null
  { _id: 2 },                   // foreign missing
  { _id: 3, k: undefined },     // foreign undefined
  { _id: 4, k: [] },            // foreign empty array
  { _id: 5, k: "a" },
  { _id: 6, k: 5 },
  { _id: 7, k: ["a", "c"] },
]);
const got = {};
d.L.aggregate([{ $lookup: { from: "F", localField: "k", foreignField: "k", as: "j" } }]).forEach((r) => {
  got[r._id] = r.j.map((x) => x._id).sort();
});
print("local -> foreign _ids matched: " + JSON.stringify(got));
print("NOTE: foreign _id 4 (k: []) is never matched by anything.");

print("=== 11. $lookup RESULT ORDER (foreign collection order, not _id order) ===");
d.ORD.drop();
d.ORDF.drop();
d.ORD.insertOne({ _id: "x", k: "a" });
d.ORDF.insertMany([{ _id: 9, k: "a" }, { _id: 1, k: "a" }, { _id: 5, k: "a" }]);
print("order: " + JSON.stringify(d.ORD.aggregate([{ $lookup: { from: "ORDF", localField: "k", foreignField: "k", as: "j" } }]).toArray().map((x) => x.j.map((y) => y._id))));

print("=== 12. $expr $eq null VS QUERY null ===");
show("F find {$expr:{$eq:['$k',null]}}", () => d.F.find({ $expr: { $eq: ["$k", null] } }, { _id: 1 }).toArray());
show("F find {k:null}", () => d.F.find({ k: null }, { _id: 1 }).toArray());

print("=== 13. $lookup PIPELINE FORM: let BINDS MISSING AS MISSING ===");
print("pipeline results: " + JSON.stringify(
  d.L.aggregate([{ $lookup: { from: "F", let: { v: "$k" }, pipeline: [{ $match: { $expr: { $eq: ["$k", "$$v"] } } }], as: "j" } }])
    .toArray()
    .map((r) => ({ _id: r._id, j: r.j.map((x) => x._id).sort() }))
));
