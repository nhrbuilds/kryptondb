// Performance measurement for a COVERED / index-only find: a projection
// whose every field is in the index, so a server can answer from index keys
// and never read the record.
//
// The roadmap lists this as an unmeasured gap: KryptonDB has no such path
// today, every lane fetches and re-checks. This measures where it stands.
//
// Run against both servers and compare:
//   mongosh --quiet --port 27099 scripts/perf-campaign/bench_covered_find.js
//   mongosh --quiet --port 27199 scripts/perf-campaign/bench_covered_find.js

const N = 500_000;
const CARD = 100_000;

const db_ = db.getSiblingDB("bench_covered");
db_.dropDatabase();

print(`seeding ${N} docs, ${CARD} distinct string values ...`);
const t0 = Date.now();
let bulk = db_.c.initializeUnorderedBulkOp();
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
print("=== 1. covered range, 100k documents out ===");
time("covered range i>=0 limit 100k", () =>
  db_.c.find({ i: { $gte: 0 } }, { i: 1, _id: 0 }).limit(100000).toArray());

print("");
print("=== 2. covered equality, 5 documents out ===");
time("covered equality s=v0", () =>
  db_.c.find({ s: "v0" }, { s: 1, _id: 0 }).toArray());

print("");
print("=== 3. covered range, 1000 documents out ===");
time("covered range i>=499000", () =>
  db_.c.find({ i: { $gte: 499000 } }, { i: 1, _id: 0 }).toArray());

print("");
print("=== 4. covered equality on a string range, 100k documents out ===");
time("covered range s>=v1 limit 100k", () =>
  db_.c.find({ s: { $gte: "v1" } }, { s: 1, _id: 0 }).limit(100000).toArray());

print("");
print("=== 5. correctness spot-check ===");
print("covered range i>=499000 length = " +
  db_.c.find({ i: { $gte: 499000 } }, { i: 1, _id: 0 }).toArray().length);
print("covered equality s=v0 length   = " +
  db_.c.find({ s: "v0" }, { s: 1, _id: 0 }).toArray().length);
print("=== DONE ===");
