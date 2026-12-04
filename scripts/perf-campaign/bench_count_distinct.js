// Performance measurement for the 2026-12-04 count / distinct work.
//
// Three shapes at 500k documents:
//   1. `count` with a NON-indexable filter ($ne) — the byte lane
//   2. `distinct` on a high-cardinality indexed string field — the raw read path
//   3. `distinct` on a HASHED index — must return field values, not hashes
//
// Run against both servers and compare:
//   mongosh --quiet --port 27099 scripts/perf-campaign/bench_count_distinct.js
//   mongosh --quiet --port 27199 scripts/perf-campaign/bench_count_distinct.js

const N = 500_000;
const CARD = 100_000; // distinct string values

const db_ = db.getSiblingDB("bench1204");
db_.dropDatabase();

print(`seeding ${N} docs, ${CARD} distinct string values ...`);
const t0 = Date.now();
const bulk = db_.c.initializeUnorderedBulkOp();
for (let i = 0; i < N; i++) {
  bulk.insert({
    _id: i,
    i: i,
    s: "v" + (i % CARD),
    pad: "x".repeat(40),
  });
  if (i % 50_000 === 49_999) {
    bulk.execute();
    bulk = db_.c.initializeUnorderedBulkOp();
  }
}
try {
  bulk.execute();
} catch (e) {
  /* the last partial batch may already be flushed */
}
print(`seeded in ${Date.now() - t0} ms`);

db_.c.createIndex({ s: 1 });
db_.c.createIndex({ i: 1 });
print("indexes built");

function time(label, fn, reps) {
  reps = reps || 5;
  fn(); // warm
  const samples = [];
  for (let r = 0; r < reps; r++) {
    const t = Date.now();
    fn();
    samples.push(Date.now() - t);
  }
  samples.sort((a, b) => a - b);
  const p50 = samples[Math.floor(samples.length / 2)];
  print(`${label} :: p50=${p50}ms min=${samples[0]}ms max=${samples[samples.length - 1]}ms`);
  return p50;
}

print("");
print("=== 1. count with a NON-indexable filter (the byte lane) ===");
time("count {$ne:{i:0}}", () => db_.c.countDocuments({ i: { $ne: 0 } }));
time("count {$ne:{s:'v0'}}", () => db_.c.countDocuments({ s: { $ne: "v0" } }));
time("count {$regex:/^v1/}", () => db_.c.countDocuments({ s: { $regex: /^v1/ } }));
time("count {$exists:true} on pad", () => db_.c.countDocuments({ pad: { $exists: true } }));

print("");
print("=== 2. distinct on a HIGH-CARDINALITY indexed field ===");
time("distinct s (indexed, 100k values)", () => db_.c.distinct("s"));
time("distinct i (indexed, 500k values)", () => db_.c.distinct("i"));

print("");
print("=== 3. correctness spot-check ===");
print("countDocuments({}) = " + db_.c.countDocuments({}));
print("distinct s length  = " + db_.c.distinct("s").length);
print("=== DONE ===");
