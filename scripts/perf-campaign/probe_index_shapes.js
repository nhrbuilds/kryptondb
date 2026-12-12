// Probe: what mongod's planner does with the shapes kryptondb scans.
//
// Run against a live mongod (the repo's probe-first rule):
//   mongosh --quiet --port 27099 scripts/perf-campaign/probe_index_shapes.js
//
// Three collections over the SAME logical corpus, so the only difference is
// the index:
//   clean  - {s:1} over a field that never holds an array or a document
//            (a CLEAN index: one entry per document)
//   multi  - {s:1} over a field that DOES hold arrays (a MULTIKEY index)
//   noidx  - no index on s at all
//
// For every shape it records the matched `_id`s AND the winning plan with its
// index bounds, because a plan alone does not say whether the answer is
// right, and an answer alone does not say which lane produced it.

const DB = "probe_idx_shapes";
const d = db.getSiblingDB(DB);
d.dropDatabase();

// ---- corpus -------------------------------------------------------------
//
// `s` covers the cases a complement / range path has to get right:
// scalars, missing, null, undefined, an empty array, arrays holding the
// probed value, an array holding null, a different type, an embedded
// document and a regex VALUE (a bare-regex query must not confuse a stored
// regex with a matching string).
//
// `clean` and `noidx` get the same documents MINUS the array and document
// cases, so `s` stays a clean index there.

const SCALAR_DOCS = [
  { _id: 1, s: "v0" },
  { _id: 2, s: "v1" },
  { _id: 3, s: "v10" },
  { _id: 4, s: "v.1" },
  { _id: 5, s: "\u00e9clair" }, // multi-byte prefix
  { _id: 6, s: "\u{10FFFF}x" }, // highest code point
  { _id: 7, s: "V1" }, // case: the `i` option must not match it
  { _id: 8, s: "xv1" }, // prefix is not anchored here
  { _id: 9, s: "v1\nv2" }, // multiline: `^v1` with `m` matches inside
  { _id: 10, s: 5 }, // different type
  { _id: 11, s: true },
  { _id: 12, s: null },
  { _id: 13, s: undefined },
  { _id: 14 }, // s missing
  { _id: 15, s: /^v1/ }, // a regex VALUE, not a matching string
  { _id: 16, s: /^v2/ },
  { _id: 17, s: new Date(0) },
  { _id: 18, s: NumberLong(7) },
];

const MULTIKEY_DOCS = [
  { _id: 1, s: "v0" },
  { _id: 2, s: "v1" },
  { _id: 3, s: [] },
  { _id: 4, s: ["v0"] },
  { _id: 5, s: ["v1", "v0"] },
  { _id: 6, s: [null] },
  { _id: 7, s: ["v2", null] },
  { _id: 8, s: [5] },
  { _id: 9, s: { a: 1 } },
  { _id: 10, s: [{ a: 1 }] },
  { _id: 11 }, // s missing
  { _id: 12, s: null },
];

d.clean.insertMany(SCALAR_DOCS);
d.multi.insertMany(MULTIKEY_DOCS);
d.noidx.insertMany(SCALAR_DOCS);

d.clean.createIndex({ s: 1 });
d.multi.createIndex({ s: 1 });
// `noidx` deliberately gets no index on s.

print("indexes:");
for (const c of ["clean", "multi", "noidx"]) {
  print(
    `  ${c}: ${JSON.stringify(
      d[c]
        .getIndexes()
        .map((i) => i.name)
    )}  multikey=${JSON.stringify(
      d[c].getIndexes().map((i) => i.multikey || false)
    )}`
  );
}

// ---- helpers ------------------------------------------------------------

// The matched `_id`s, ascending. An empty list is a real answer, not a
// failure, so it prints as `[]`.
//
// Two variants, because they are NOT the same question:
//   ids()        sorts by `_id`, which on some engines routes the query
//                through the `_id_` index lane (a full walk plus a re-check)
//                and so can hide a broken secondary-index plan.
//   idsUnsorted() asks the plain question, and is the one that matters.
function ids(coll, filter) {
  return d[coll]
    .find(filter, { _id: 1 })
    .sort({ _id: 1 })
    .toArray()
    .map((x) => x._id);
}

function idsUnsorted(coll, filter) {
  return d[coll]
    .find(filter, { _id: 1 })
    .toArray()
    .map((x) => x._id)
    .sort((a, b) => a - b);
}

function count(coll, filter) {
  return d[coll].countDocuments(filter);
}

// Flatten a winning plan into "STAGE > STAGE > ..." with the index bounds
// printed beside any IXSCAN / COUNT_SCAN / DISTINCT_SCAN stage.
function planChain(explain) {
  const parts = [];
  let node = explain.queryPlanner ? explain.queryPlanner.winningPlan : null;
  while (node) {
    let label = node.stage;
    if (node.indexName) label += `[${node.indexName}]`;
    if (node.direction) label += `{${node.direction}}`;
    if (node.indexBounds) label += ` bounds=${JSON.stringify(node.indexBounds)}`;
    if (node.filter) label += ` residual=${JSON.stringify(node.filter)}`;
    parts.push(label);
    node = node.inputStage || (node.inputStages ? node.inputStages[0] : null);
  }
  // An aggregate explain wraps the pipeline instead of a winningPlan.
  if (!parts.length && explain.stages) {
    for (const st of explain.stages) {
      const names = Object.keys(st).filter((k) => k !== "$_internalUnwrap");
      parts.push(names.join("+"));
      if (st.$cursor) {
        const inner = st.$cursor.queryPlanner
          ? planChain(st.$cursor)
          : "(no queryPlanner)";
        parts.push(inner);
      }
    }
  }
  if (!parts.length && explain.queryPlanner && explain.queryPlanner.parsedQuery) {
    parts.push(`(no winningPlan; parsed=${JSON.stringify(explain.queryPlanner.parsedQuery)})`);
  }
  return parts.join(" > ") || "(no plan)";
}

// `coll.explain(v).find(f)` hands back a CURSOR WRAPPER, not the explain
// document; `coll.find(f).explain(v)` hands back the document.
function explainFind(coll, filter) {
  try {
    return d[coll].find(filter).explain("executionStats");
  } catch (e) {
    return { error: `${e.code || ""} ${e.message || e}` };
  }
}

function explainCount(coll, filter) {
  try {
    return d[coll].explain("executionStats").count(filter);
  } catch (e) {
    return { error: `${e.code || ""} ${e.message || e}` };
  }
}

function explainAggregate(coll, pipeline) {
  try {
    return d[coll].aggregate(pipeline).explain("executionStats");
  } catch (e) {
    return { error: `${e.code || ""} ${e.message || e}` };
  }
}

// ---- shapes -------------------------------------------------------------

const SHAPES = [
  // $ne / $nin: the complement paths.
  ["ne-v0", { s: { $ne: "v0" } }],
  ["ne-null", { s: { $ne: null } }],
  ["ne-5", { s: { $ne: 5 } }],
  ["ne-doc", { s: { $ne: { a: 1 } } }],
  ["ne-regex", { s: { $ne: /^v1/ } }],
  ["ne-array", { s: { $ne: ["v0"] } }],
  ["nin-v0-v1", { s: { $nin: ["v0", "v1"] } }],
  ["nin-null", { s: { $nin: [null] } }],
  ["nin-empty", { s: { $nin: [] } }],

  // $exists.
  ["exists-true", { s: { $exists: true } }],
  ["exists-false", { s: { $exists: false } }],

  // $regex, operator form.
  ["rx-prefix", { s: { $regex: /^v1/ } }],
  ["rx-prefix-exact", { s: { $regex: /^v1$/ } }],
  ["rx-prefix-i", { s: { $regex: /^v1/, $options: "i" } }],
  ["rx-prefix-m", { s: { $regex: /^v1/, $options: "m" } }],
  ["rx-prefix-s", { s: { $regex: /^v1/, $options: "s" } }],
  ["rx-prefix-x", { s: { $regex: /^v1/, $options: "x" } }],
  ["rx-unanchored", { s: { $regex: /v1/ } }],
  ["rx-escaped-dot", { s: { $regex: /^v\.1/ } }],
  // Built from strings: a JS regex LITERAL containing `\u` is re-escaped by
  // the shell into a PCRE2 `\u` escape, which mongod rejects (51091).
  ["rx-multibyte", { s: { $regex: "^" + "\u00e9" } }],
  ["rx-max-codepoint", { s: { $regex: "^" + "\u{10FFFF}" } }],
  ["rx-multibyte-bare", { s: new RegExp("^" + "\u00e9") }],
  ["rx-max-codepoint-bare", { s: new RegExp("^" + "\u{10FFFF}") }],
  ["rx-trailing-ff", { s: { $regex: "^" + "\u00ff" } }],
  ["rx-string-pattern", { s: { $regex: "^v1" } }],
  ["rx-empty-prefix", { s: { $regex: /^/ } }],
  ["rx-class-prefix", { s: { $regex: /^v[01]/ } }],
  ["rx-alt-prefix", { s: { $regex: /^(v1|v2)/ } }],

  // Bare regex in VALUE position: the matcher calls it a match expression,
  // the planner used to call it an equality.
  ["bare-prefix", { s: /^v1/ }],
  ["bare-prefix-exact", { s: /^v1$/ }],
  ["bare-unanchored", { s: /v1/ }],
  ["bare-with-options", { s: /^v1/i }],
];

// ---- run ----------------------------------------------------------------

print("");
print("=== find (UNSORTED): matched _ids and the winning plan ===");
for (const [label, filter] of SHAPES) {
  for (const coll of ["clean", "multi", "noidx"]) {
    let got, plan;
    try {
      got = idsUnsorted(coll, filter);
    } catch (e) {
      got = `ERROR ${e.code || ""} ${e.message || e}`;
    }
    try {
      plan = planChain(explainFind(coll, filter));
    } catch (e) {
      plan = `ERROR ${e.code || ""} ${e.message || e}`;
    }
    print(`${label}\t${coll}\tids=${JSON.stringify(got)}\t${plan}`);
  }
}

print("");
print("=== find (SORTED by _id): matched _ids ===");
for (const [label, filter] of SHAPES) {
  for (const coll of ["clean", "multi", "noidx"]) {
    let got;
    try {
      got = ids(coll, filter);
    } catch (e) {
      got = `ERROR ${e.code || ""} ${e.message || e}`;
    }
    print(`${label}\t${coll}\tids=${JSON.stringify(got)}`);
  }
}

print("");
print("=== count: the value and the winning plan ===");
for (const [label, filter] of SHAPES) {
  for (const coll of ["clean", "multi", "noidx"]) {
    let n, plan;
    try {
      n = count(coll, filter);
    } catch (e) {
      n = `ERROR ${e.code || ""} ${e.message || e}`;
    }
    try {
      plan = planChain(explainCount(coll, filter));
    } catch (e) {
      plan = `ERROR ${e.code || ""} ${e.message || e}`;
    }
    print(`${label}\t${coll}\tn=${JSON.stringify(n)}\t${plan}`);
  }
}

print("");
print("=== countDocuments (aggregate): the value and the plan ===");
for (const [label, filter] of SHAPES) {
  for (const coll of ["clean", "multi"]) {
    let n, plan;
    try {
      n = count(coll, filter);
      plan = planChain(
        explainAggregate(coll, [
          { $match: filter },
          { $group: { _id: 1, n: { $sum: 1 } } },
        ])
      );
    } catch (e) {
      n = `ERROR ${e.code || ""} ${e.message || e}`;
      plan = "ERROR";
    }
    print(`${label}\t${coll}\tn=${JSON.stringify(n)}\t${plan}`);
  }
}

print("");
print("=== updateMany / deleteMany candidate sets ===");
for (const [label, filter] of SHAPES) {
  for (const coll of ["clean", "multi"]) {
    let before, reported;
    try {
      before = ids(coll, filter);
    } catch (e) {
      before = `ERROR ${e.code || ""} ${e.message || e}`;
    }
    try {
      const res = d[coll].updateMany(filter, { $set: { __probe: 1 } });
      reported = res.matchedCount;
    } catch (e) {
      reported = `ERROR ${e.code || ""} ${e.message || e}`;
    }
    let deleted;
    try {
      // Roll the probe write back by deleting the marked documents, then
      // restore them, so the next shape sees the original corpus.
      const marked = d[coll].find({ __probe: 1 }).sort({ _id: 1 }).toArray();
      deleted = marked.length;
      d[coll].deleteMany({ __probe: 1 });
      if (marked.length) {
        d[coll].insertMany(marked.map((x) => ({ ...x, __probe: undefined })));
      }
    } catch (e) {
      deleted = `ERROR ${e.code || ""} ${e.message || e}`;
    }
    print(
      `${label}\t${coll}\tids=${JSON.stringify(before)}\tmatchedCount=${JSON.stringify(reported)}\tmarkedDocs=${JSON.stringify(deleted)}`
    );
  }
}

print("");
print("=== DONE ===");
