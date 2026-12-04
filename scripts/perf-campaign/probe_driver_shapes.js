// Probe: the command shapes a driver or ORM reads on connect and during a
// session — `hello`/`isMaster`, `buildInfo`, `getParameter`/`setParameter`,
// and `explain` for the commands an ORM actually explains.
//
// Run against a live mongod (the repo's probe-first rule):
//   mongod --port 28499 --dbpath /tmp/kdb-probe2/db --bind_ip 127.0.0.1 --noauth &
//   mongosh --quiet --port 28499 scripts/perf-campaign/probe_driver_shapes.js
//
// Results and reasoning: `scripts/perf-campaign/results/2026-12-03/driver-shape-probe.md`

const d = db.getSiblingDB("probe");
const a = db.getSiblingDB("admin");

function show(label, fn) {
  try {
    print(label + " => OK " + JSON.stringify(fn()));
  } catch (e) {
    print(label + " => ERR code=" + e.code + " codeName=" + (e.codeName || "") + " msg=" + JSON.stringify(e.message));
  }
}

// Only the KEYS of a reply, so hostnames/uuids/timestamps do not make the
// differential run noisy.
function keys(r) {
  return Object.keys(r).sort();
}

d.c.drop();
d.c.insertMany([{ _id: 1, a: 1, s: "x" }, { _id: 2, a: 2, s: "y" }]);
d.c.createIndex({ a: 1 });

print("=== 1. hello / isMaster (the two fields must be mutually exclusive) ===");
show("hello keys", () => keys(a.runCommand({ hello: 1 })));
show("hello isWritablePrimary", () => a.runCommand({ hello: 1 }).isWritablePrimary);
show("hello ismaster", () => a.runCommand({ hello: 1 }).ismaster);
show("isMaster keys", () => keys(a.runCommand({ isMaster: 1 })));
show("isMaster ismaster", () => a.runCommand({ isMaster: 1 }).ismaster);
show("isMaster isWritablePrimary", () => a.runCommand({ isMaster: 1 }).isWritablePrimary);
show("ismaster (lowercase) ismaster", () => a.runCommand({ ismaster: 1 }).ismaster);

print("=== 2. buildInfo ===");
show("buildInfo keys", () => keys(a.runCommand({ buildInfo: 1 })));
show("buildInfo sysinfo", () => a.runCommand({ buildInfo: 1 }).sysinfo);
show("buildInfo bits", () => a.runCommand({ buildInfo: 1 }).bits);
show("buildInfo debug", () => a.runCommand({ buildInfo: 1 }).debug);
show("buildInfo storageEngines", () => a.runCommand({ buildInfo: 1 }).storageEngines);
show("buildInfo maxBsonObjectSize type", () => {
  const v = a.runCommand({ buildInfo: 1 }).maxBsonObjectSize;
  return typeof v === "object" ? "int64" : typeof v;
});

print("=== 3. getParameter ===");
show("unknown name", () => a.runCommand({ getParameter: 1, bogusParam: 1 }));
show("known name", () => a.runCommand({ getParameter: 1, maxLogSizeKB: 1 }));
show("no args", () => a.runCommand({ getParameter: 1 }));
show("document form", () => a.runCommand({ getParameter: { maxLogSizeKB: 1 } }));
show("non-admin db", () => d.runCommand({ getParameter: 1, maxLogSizeKB: 1 }));
show("star is ok", () => a.runCommand({ getParameter: "*" }).ok);

print("=== 4. setParameter ===");
show("unknown name", () => a.runCommand({ setParameter: 1, bogusParam: 1 }));
show("known name", () => a.runCommand({ setParameter: 1, maxLogSizeKB: 100 }));
show("no args", () => a.runCommand({ setParameter: 1 }));
show("document form", () => a.runCommand({ setParameter: { maxLogSizeKB: 100 } }));
show("non-admin db", () => d.runCommand({ setParameter: 1, maxLogSizeKB: 100 }));

print("=== 5. explain: which commands are explainable ===");
for (const [label, inner] of [
  ["find", { find: "c", filter: { a: 1 } }],
  ["count", { count: "c", query: { a: 1 } }],
  ["distinct", { distinct: "c", key: "s", query: { a: 1 } }],
  ["aggregate", { aggregate: "c", pipeline: [{ $match: { a: 1 } }], cursor: {} }],
  ["update", { update: "c", updates: [{ q: { a: 1 }, u: { $set: { s: "z" } } }] }],
  ["delete", { delete: "c", deletes: [{ q: { a: 1 }, limit: 0 }] }],
  ["insert", { insert: "c", documents: [{ a: 1 }] }],
  ["bogusCmd", { bogusCmd: 1 }],
]) {
  show("explain " + label, () => {
    const r = d.runCommand({ explain: inner, verbosity: "queryPlanner" });
    const qp = r.queryPlanner || {};
    const win = qp.winningPlan || {};
    return {
      ok: r.ok,
      explainVersion: r.explainVersion,
      namespace: qp.namespace,
      parsedQuery: qp.parsedQuery,
      optimizedPipeline: qp.optimizedPipeline,
      winningStage: win.stage,
      inputStage: win.inputStage ? win.inputStage.stage : undefined,
      hasCommand: !!r.command,
      hasServerInfo: !!r.serverInfo,
      hasQueryShapeHash: !!r.queryShapeHash,
    };
  });
}
show("explain non-document", () => d.runCommand({ explain: 1 }));
show("explain multi-statement update", () =>
  d.runCommand({
    explain: {
      update: "c",
      updates: [
        { q: { a: 1 }, u: { $set: { s: "z" } } },
        { q: { a: 2 }, u: { $set: { s: "y" } } },
      ],
    },
    verbosity: "queryPlanner",
  }));
