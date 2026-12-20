//! The 8.x command surface beyond CRUD: bulkWrite, mapReduce, and the
//! diagnostics/admin commands an agent or driver may probe.
//!
//! Every shape here was pinned against a live mongod 9.0.9 (probe_cmds.js /
//! probe_bulk3.js). Where kryptondb has no equivalent internal (no WiredTiger, no
//! profiler, no connection pool), the reply says so with honest zero values
//! rather than inventing counters.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Instant;

use bson::{doc, Bson, Document};
use md5::{Digest, Md5};

use kryptondb_core::document::encoded_key;
use kryptondb_core::watch::uuid_to_bson;
use kryptondb_core::Engine;

use crate::router::{map_engine_error, map_engine_error_executor};

fn db_name(body: &Document) -> String {
    body.get_str("$db").unwrap_or("test").to_string()
}

fn numeric(body: &Document, field: &str) -> Option<i64> {
    match body.get(field) {
        Some(Bson::Int32(v)) => Some(*v as i64),
        Some(Bson::Int64(v)) => Some(*v),
        Some(Bson::Double(v)) => Some(*v as i64),
        _ => None,
    }
}

fn command_string(body: &Document, field: &str) -> Option<String> {
    match body.get(field) {
        Some(Bson::String(s)) => Some(s.clone()),
        Some(Bson::JavaScriptCode(s)) => Some(s.clone()),
        _ => None,
    }
}

fn first_batch(docs: Vec<Document>) -> Bson {
    Bson::Array(docs.into_iter().map(Bson::Document).collect())
}

/// The documents of a document sequence, as the values a handler reads.
fn sequence_documents(
    seqs: &[(String, Vec<kryptondb_core::raw::StoredDoc>)],
    name: &str,
) -> Vec<Bson> {
    for (identifier, docs) in seqs {
        if identifier == name {
            return docs
                .iter()
                .map(|doc| Bson::Document(doc.parse().clone()))
                .collect();
        }
    }
    Vec::new()
}

/// `bulkWrite` (8.0): numeric namespace indices in `ops`, namespaces in
/// `nsInfo`, an admin-only database command.
///
/// The `ops` and the `nsInfo` ride a **document sequence** when a driver
/// sends them that way -- the client-level bulk write API always does -- and
/// mongod takes them **inline in the body** as well (probed 9.0.9). Both
/// forms are read here.
pub fn handle_bulk_write(
    engine: &Engine,
    body: &Document,
    seqs: Vec<(String, Vec<kryptondb_core::raw::StoredDoc>)>,
) -> Document {
    if db_name(body) != "admin" {
        return doc! {
            "ok": 0.0,
            "errmsg": "bulkWrite may only be run against the admin database.",
            "code": 13_i32,
            "codeName": "Unauthorized",
        };
    }
    let mut ns_info: Vec<String> = body
        .get_array("nsInfo")
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document())
                .filter_map(|d| d.get_str("ns").ok().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if ns_info.is_empty() {
        ns_info = sequence_documents(&seqs, "nsInfo")
            .iter()
            .filter_map(|v| v.as_document())
            .filter_map(|d| d.get_str("ns").ok().map(|s| s.to_string()))
            .collect();
    }
    let mut ops: Vec<Bson> = body.get_array("ops").cloned().unwrap_or_default();
    if ops.is_empty() {
        ops = sequence_documents(&seqs, "ops");
    }
    if ops.is_empty() {
        return doc! {
            "ok": 0.0,
            "errmsg": format!("Write batch sizes must be between 1 and 100000. Got {} operations.", ops.len()),
            "code": 9_i32,
            "codeName": "FailedToParse",
        };
    }
    let ordered = !matches!(body.get("ordered"), Some(Bson::Boolean(false)));
    let mut results: Vec<Document> = Vec::new();
    let mut n_errors = 0i32;
    let mut n_inserted = 0i32;
    let mut n_matched = 0i32;
    let mut n_modified = 0i32;
    let mut n_upserted = 0i32;
    let mut n_deleted = 0i32;

    for (idx, op) in ops.iter().enumerate() {
        let Some(op) = op.as_document() else {
            return doc! { "ok": 0.0, "errmsg": "bulkWrite ops must be documents", "code": 2_i32, "codeName": "BadValue" };
        };
        let result = execute_bulk_op(engine, op, &ns_info);
        match result {
            Ok(stat) => {
                n_inserted += stat.inserted;
                n_matched += stat.matched;
                n_modified += stat.modified;
                n_upserted += stat.upserted;
                n_deleted += stat.deleted;
                let mut entry = doc! { "ok": 1.0, "idx": idx as i32, "n": stat.n };
                if stat.modified > 0 || stat.op_kind == "update" {
                    entry.insert("nModified", stat.modified);
                }
                if let Some(id) = stat.upserted_id {
                    entry.insert("upserted", doc! { "index": idx as i32, "_id": id });
                }
                results.push(entry);
            }
            Err(mut e) => {
                n_errors += 1;
                // mongod's bulkWrite answer puts the fields of a failed op
                // in this order (probed 9.0.9): ok, idx, code,
                // errmsg, n.
                let mut entry = doc! { "ok": 0.0, "idx": idx as i32 };
                for key in ["code", "errmsg"] {
                    if let Some(v) = e.get(key) {
                        entry.insert(key, v.clone());
                    }
                }
                // A bulkWrite op entry never carries a codeName (probed
                // 9.0.9), not even when the refusal is a
                // duplicate key.
                e.remove("codeName");
                for (k, v) in e.iter() {
                    if k != "ok" && k != "code" && k != "errmsg" && !entry.contains_key(k.as_str())
                    {
                        entry.insert(k.clone(), v.clone());
                    }
                }
                entry.insert("n", 0_i32);
                // A failed update op reports nModified: 0, the insert op
                // does not report it at all (probed 9.0.9).
                if op.get("update").is_some() {
                    entry.insert("nModified", 0_i32);
                }
                results.push(entry);
                if ordered {
                    break;
                }
            }
        }
    }
    doc! {
        "cursor": {
            "id": 0_i64,
            "firstBatch": first_batch(results),
            "ns": "admin.$cmd.bulkWrite",
        },
        "nErrors": n_errors,
        "nInserted": n_inserted,
        "nMatched": n_matched,
        "nModified": n_modified,
        "nUpserted": n_upserted,
        "nDeleted": n_deleted,
        "ok": 1.0,
    }
}

#[derive(Default)]
struct BulkStat {
    inserted: i32,
    matched: i32,
    modified: i32,
    upserted: i32,
    deleted: i32,
    n: i32,
    upserted_id: Option<Bson>,
    op_kind: &'static str,
}

fn execute_bulk_op(
    engine: &Engine,
    op: &Document,
    ns_info: &[String],
) -> Result<BulkStat, Document> {
    let (kind, ns_index) = match (op.get("insert"), op.get("update"), op.get("delete")) {
        (Some(Bson::Int32(i)), _, _) => ("insert", *i),
        (Some(Bson::Int64(i)), _, _) => ("insert", *i as i32),
        (_, Some(Bson::Int32(i)), _) => ("update", *i),
        (_, Some(Bson::Int64(i)), _) => ("update", *i as i32),
        (_, _, Some(Bson::Int32(i))) => ("delete", *i),
        (_, _, Some(Bson::Int64(i))) => ("delete", *i as i32),
        _ => {
            return Err(
                doc! { "code": 2_i32, "codeName": "BadValue", "errmsg": "BulkWrite ops entry must contain exactly one of insert, update or delete" },
            )
        }
    };
    let Some(ns) = ns_info.get(ns_index as usize) else {
        return Err(
            doc! { "code": 2_i32, "codeName": "BadValue", "errmsg": format!("BulkWrite ops entry {{ {kind}: {ns_index}, ... }} has an invalid nsInfo index.") },
        );
    };
    let Some((db, coll)) = ns.split_once('.') else {
        return Err(
            doc! { "code": 2_i32, "codeName": "BadValue", "errmsg": format!("invalid namespace: {ns}") },
        );
    };
    match kind {
        "insert" => {
            let Some(doc) = op.get_document("document").ok() else {
                return Err(
                    doc! { "code": 2_i32, "codeName": "BadValue", "errmsg": "insert op requires a document" },
                );
            };
            engine
                .insert_documents(db, coll, vec![doc.clone()])
                .map_err(|e| strip_ok(map_engine_error(e)))?;
            Ok(BulkStat {
                inserted: 1,
                n: 1,
                op_kind: "insert",
                ..Default::default()
            })
        }
        "update" => {
            let filter = op.get_document("filter").cloned().unwrap_or_default();
            let Some(update) = op.get_document("updateMods").ok().cloned() else {
                return Err(
                    doc! { "code": 2_i32, "codeName": "BadValue", "errmsg": "update op requires updateMods" },
                );
            };
            let multi = matches!(op.get("multi"), Some(Bson::Boolean(true)));
            let upsert = matches!(op.get("upsert"), Some(Bson::Boolean(true)));
            let (matched, modified, upserted) = engine
                .update_documents_reporting_upsert(
                    db,
                    coll,
                    &filter,
                    &update,
                    multi,
                    upsert,
                    &Document::new(),
                    None,
                )
                // The bulkWrite update op runs the update executor, and
                // the executor names itself in front of the error (probed
                // on 9.0.9).
                .map_err(|e| strip_ok(map_engine_error_executor(e, "update")))?;
            Ok(BulkStat {
                matched: matched as i32,
                modified: modified as i32,
                upserted: upserted.is_some() as i32,
                n: (matched + upserted.is_some() as usize) as i32,
                upserted_id: upserted,
                op_kind: "update",
                ..Default::default()
            })
        }
        _ => {
            let filter = op.get_document("filter").cloned().unwrap_or_default();
            let limit = match op.get("limit") {
                Some(Bson::Int32(0)) | Some(Bson::Int64(0)) => None,
                _ => Some(1),
            };
            let deleted = engine
                .delete_documents(db, coll, &filter, limit)
                .map_err(|e| strip_ok(map_engine_error(e)))?;
            Ok(BulkStat {
                deleted: deleted as i32,
                n: deleted as i32,
                op_kind: "delete",
                ..Default::default()
            })
        }
    }
}

fn strip_ok(mut d: Document) -> Document {
    d.remove("ok");
    d
}

/// `mapReduce`: map/reduce/finalize run through the sandboxed boa engine.
pub fn handle_map_reduce(engine: &Engine, body: &Document) -> Document {
    let Some(coll) =
        command_string(body, "mapReduce").or_else(|| command_string(body, "mapreduce"))
    else {
        return doc! { "ok": 0.0, "errmsg": "mapReduce requires a collection", "code": 2_i32, "codeName": "BadValue" };
    };
    let db = db_name(body);
    let Some(map_src) = command_string(body, "map") else {
        return doc! { "ok": 0.0, "errmsg": "mapReduce requires a map function", "code": 9_i32, "codeName": "FailedToParse" };
    };
    let Some(reduce_src) = command_string(body, "reduce") else {
        return doc! { "ok": 0.0, "errmsg": "mapReduce requires a reduce function", "code": 9_i32, "codeName": "FailedToParse" };
    };
    let finalize = command_string(body, "finalize");
    let filter = body.get_document("query").ok().cloned();
    let mut docs = match engine.find_all_documents(&db, &coll, filter.as_ref()) {
        Ok(d) => d,
        Err(kryptondb_core::EngineError::DatabaseNotFound(_))
        | Err(kryptondb_core::EngineError::CollectionNotFound(_, _)) => Vec::new(),
        Err(e) => return map_engine_error(e),
    };
    if let Some(limit) = numeric(body, "limit") {
        if limit > 0 {
            docs.truncate(limit as usize);
        }
    }
    let mut groups: Vec<(Bson, Vec<Bson>)> = Vec::new();
    let mut index: HashMap<Vec<u8>, usize> = HashMap::new();
    for d in docs {
        let pairs = match kryptondb_core::js::map_emitted(&map_src, &d) {
            Ok(p) => p,
            Err(e) => {
                return doc! { "ok": 0.0, "errmsg": e, "code": 139_i32, "codeName": "JSInterpreterFailure" };
            }
        };
        for (k, v) in pairs {
            let key = encoded_key(&k);
            let slot = match index.get(&key) {
                Some(i) => *i,
                None => {
                    groups.push((k, Vec::new()));
                    let i = groups.len() - 1;
                    index.insert(key, i);
                    i
                }
            };
            groups[slot].1.push(v);
        }
    }
    let mut results: Vec<(Bson, Bson)> = Vec::with_capacity(groups.len());
    for (k, values) in groups {
        let mut v = match kryptondb_core::js::reduce_values(&reduce_src, &k, &values) {
            Ok(v) => v,
            Err(e) => {
                return doc! { "ok": 0.0, "errmsg": e, "code": 139_i32, "codeName": "JSInterpreterFailure" };
            }
        };
        if let Some(f) = &finalize {
            v = match kryptondb_core::js::finalize_value(f, &k, &v) {
                Ok(v) => v,
                Err(e) => {
                    return doc! { "ok": 0.0, "errmsg": e, "code": 139_i32, "codeName": "JSInterpreterFailure" };
                }
            };
        }
        results.push((k, v));
    }
    let out = body.get("out").cloned().unwrap_or(Bson::Int32(0));
    let out_coll = match &out {
        Bson::String(s) => Some(s.clone()),
        Bson::Document(d) => d
            .get("replace")
            .or_else(|| d.get("merge"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        _ => None,
    };
    match out_coll {
        Some(target) => {
            let _ = engine.drop_collection(&db, &target);
            match engine.create_collection(&db, &target, None, None) {
                Ok(()) => {}
                Err(kryptondb_core::EngineError::DatabaseNotFound(_)) => {}
                Err(e) => return map_engine_error(e),
            }
            let docs: Vec<Document> = results
                .into_iter()
                .map(|(k, v)| doc! { "_id": k, "value": v })
                .collect();
            if let Err(e) = engine.insert_documents(&db, &target, docs) {
                return map_engine_error(e);
            }
            doc! { "result": target, "ok": 1.0 }
        }
        None => {
            if !matches!(out, Bson::Document(_))
                || out.as_document().is_some_and(|d| d.contains_key("inline"))
            {
                let rows: Vec<Document> = results
                    .into_iter()
                    .map(|(k, v)| doc! { "_id": k, "value": v })
                    .collect();
                return doc! { "results": first_batch(rows), "ok": 1.0 };
            }
            doc! { "ok": 0.0, "errmsg": "mapReduce requires out to be inline or a collection name", "code": 2_i32, "codeName": "BadValue" }
        }
    }
}

/// `listCommands`: kryptondb's real dispatch surface, not mongod's full catalog.
pub fn handle_list_commands() -> Document {
    const COMMANDS: &[&str] = &[
        "aggregate",
        "abortTransaction",
        "autoCompact",
        "buildInfo",
        "bulkWrite",
        "cloneCollectionAsCapped",
        "collMod",
        "collStats",
        "commitTransaction",
        "compact",
        "configureQueryAnalyzer",
        "connPoolStats",
        "connPoolSync",
        "connectionStatus",
        "convertToCapped",
        "count",
        "create",
        "createIndex",
        "createIndexes",
        "currentOp",
        "dataSize",
        "dbCheck",
        "dbHash",
        "dbStats",
        "delete",
        "distinct",
        "drop",
        "dropConnections",
        "dropDatabase",
        "dropIndexes",
        "endSessions",
        "endSessionsForDatabase",
        "explain",
        "features",
        "filemd5",
        "flushRouterConfig",
        "find",
        "findAndModify",
        "forkDatabase",
        "fsync",
        "fsyncUnlock",
        "getClusterParameter",
        "getCmdLineOpts",
        "getDatabaseVersion",
        "getDefaultRWConcern",
        "getDiagnosticData",
        "getLog",
        "getMore",
        "getParameter",
        "getTrafficRecordingStatus",
        "hello",
        "hostInfo",
        "insert",
        "isMaster",
        "killAllSessions",
        "killAllSessionsByPattern",
        "killCursors",
        "killOp",
        "killSessions",
        "listCollections",
        "listCommands",
        "listDatabases",
        "listForks",
        "listIndexes",
        "lockInfo",
        "logRotate",
        "mapReduce",
        "ping",
        "planCacheClear",
        "planCacheClearFilters",
        "planCacheListFilters",
        "planCacheSetFilter",
        "profile",
        "reIndex",
        "releaseMemory",
        "removeQuerySettings",
        "rotateCertificates",
        "rotateFTDC",
        "runtimeStatus",
        "saslContinue",
        "saslStart",
        "refreshSessions",
        "renameCollection",
        "serverStatus",
        "setClusterParameter",
        "setDefaultRWConcern",
        "setFeatureCompatibilityVersion",
        "setIndexCommitQuorum",
        "setParameter",
        "setProfilingFilterGlobally",
        "setQuerySettings",
        "setUserWriteBlockMode",
        "startTrafficRecording",
        "stopTrafficRecording",
        "shutdown",
        "startSession",
        "top",
        "unpinDatabase",
        "update",
        "usersInfo",
        "rolesInfo",
        "validate",
        "validateDBMetadata",
        "whatsmyuri",
        "pingDatabase",
        "pinDatabase",
        "sealDatabase",
        "unsealDatabase",
    ];
    let mut commands = Document::new();
    for name in COMMANDS {
        commands.insert(
            *name,
            Bson::Document(doc! {
                "help": format!("kryptondb: {name}"),
                "requiresAuth": false,
                "secondaryOk": true,
                "adminOnly": false,
                "apiVersions": Bson::Array(vec![]),
                "deprecatedApiVersions": Bson::Array(vec![]),
            }),
        );
    }
    doc! { "commands": commands, "ok": 1.0 }
}

/// The process start, for mongod's `uptime` fields. mongod reports seconds
/// since the process started, not the time of day: a test that starts kryptondb in
/// the afternoon must not read an uptime of half a day.
fn process_start() -> &'static Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now)
}

/// `serverStatus`: honest in-memory values, no fabricated WiredTiger counters.
pub fn handle_server_status(engine: &Engine, runtime_bytes: usize) -> Document {
    let elapsed = process_start().elapsed();
    let uptime = elapsed.as_secs() as i64;
    let uptime_millis = elapsed.as_millis() as i64;
    // mongod reports the memory sizes in MiB.
    let resident_mb = (runtime_bytes / (1024 * 1024)) as i64;
    let virtual_mb = (engine.estimate_runtime_bytes() / (1024 * 1024)) as i64;
    doc! {
        "host": hostname(),
        "version": env!("CARGO_PKG_VERSION"),
        "process": "kryptondb",
        "pid": std::process::id() as i64,
        "uptime": uptime,
        "uptimeMillis": uptime_millis,
        "uptimeEstimate": uptime,
        "localTime": Bson::DateTime(bson::DateTime::now()),
        "connections": {
            "current": 0_i32,
            "available": 1_000_000_i32,
            "totalCreated": 0_i32,
            "rejected": 0_i32,
            "active": 0_i32,
        },
        "mem": {
            "bits": usize::BITS as i32,
            "resident": resident_mb,
            "virtual": virtual_mb,
            "supported": true,
        },
        "ok": 1.0,
    }
}

/// `connectionStatus`, mongod's reply names the auth info block, and
/// clients (Compass among them) destructure `authInfo.authenticatedUsers`
/// straight out of it. kryptondb has no users, so the lists are empty; the shape is
/// what matters. Probed on mongod 9.0.9.
pub fn handle_connection_status(body: &Document) -> Document {
    let mut auth_info = doc! {
        "authenticatedUsers": Bson::Array(Vec::new()),
        "authenticatedUserRoles": Bson::Array(Vec::new()),
    };
    // mongod adds the privilege list only when the client asks for it.
    if matches!(body.get("showPrivileges"), Some(Bson::Boolean(true))) {
        auth_info.insert("authenticatedUserPrivileges", Bson::Array(Vec::new()));
    }
    doc! {
        "authInfo": auth_info,
        "uuid": kryptondb_protocol::handshake::instance_uuid(),
        "ok": 1.0,
    }
}

/// `getParameter`, kryptondb answers the parameters it can speak truthfully about.
/// A driver reading `featureCompatibilityVersion` destructures it without a
/// guard, so an answer that omits the field breaks the connect (probed on
/// mongod 9.0.9: `{"featureCompatibilityVersion":{"version":"8.3"},"ok":1}`).
pub fn handle_get_parameter(body: &Document, engine: &Engine) -> Document {
    // mongod refuses the command outside the admin database (probed 9.0.9).
    if !is_admin_db(body) {
        return admin_only_error("getParameter");
    }
    // The `getParameter: {name: 1}` document form is NOT a way to ask for
    // several parameters: mongod rejects it as an unknown field, naming the
    // first key (probed 9.0.9: 40415 IDLUnknownField).
    if let Some(Bson::Document(spec)) = body.get("getParameter") {
        let first = spec.keys().next().map(|k| k.as_str()).unwrap_or("");
        return doc! {
            "ok": 0.0,
            "errmsg": format!("BSON field 'getParameter.{first}' is an unknown field."),
            "code": 40415_i32,
            "codeName": "IDLUnknownField",
        };
    }
    // `getParameter: "*"` asks for everything (probed 9.0.9).
    let wants_all = matches!(body.get("getParameter"), Some(Bson::String(s)) if s == "*");
    let mut reply = Document::new();
    let mut asked = 0usize;
    let mut any_unknown = false;
    for name in body.keys() {
        // The command's own field and every driver metadata key (`comment`,
        // `maxTimeMS`, `readConcern`, `writeConcern`, `apiVersion`, any
        // `$`-prefixed key, …) are not parameter names. The router owns that
        // list; using it here is what keeps a driver that attaches `comment`
        // from being told its parameter does not exist. mongod reads the NAME
        // and ignores the value's shape.
        if name == "getParameter" || crate::router::is_metadata_key(name) {
            continue;
        }
        asked += 1;
        match parameter_value(engine, name) {
            Some(v) => {
                reply.insert(name.clone(), v);
            }
            // mongod refuses the whole command when any name is unknown.
            None => any_unknown = true,
        }
    }
    if wants_all {
        for name in KNOWN_PARAMETERS {
            if let Some(v) = parameter_value(engine, name) {
                reply.insert(name.to_string(), v);
            }
        }
    } else if any_unknown || asked == 0 {
        // An unknown name and `{getParameter: 1}` with no names at all are the
        // same refusal (probed 9.0.9: 72 InvalidOptions).
        return doc! {
            "ok": 0.0,
            "errmsg": "no option found to get",
            "code": 72_i32,
            "codeName": "InvalidOptions",
        };
    }
    reply.insert("ok", 1.0);
    reply
}

/// Every parameter `getParameter` can answer. `parameter_value` is the single
/// source of truth; this list only drives `getParameter: "*"`.
pub(crate) const KNOWN_PARAMETERS: [&str; 4] = [
    "featureCompatibilityVersion",
    "trafficRecordingDirectory",
    "logComponentVerbosity",
    "logLevel",
];

/// The value of one parameter, or `None` when kryptondb does not have it.
fn parameter_value(engine: &Engine, name: &str) -> Option<Bson> {
    Some(match name {
        "featureCompatibilityVersion" => doc! { "version": "8.3" }.into(),
        "trafficRecordingDirectory" => engine.traffic_recording_directory().into(),
        // mongosh reads this to tell whether a component is set (probed on
        // mongod 9.0.9: the root verbosity plus one entry per component, each
        // at -1 when it is not set). kryptondb names the subsystems it logs from.
        "logComponentVerbosity" => doc! {
            "verbosity": engine.log_level(),
            "command": { "verbosity": -1_i32 },
            "query": { "verbosity": -1_i32 },
            "network": { "verbosity": -1_i32 },
            "storage": { "verbosity": -1_i32 },
        }
        .into(),
        "logLevel" => engine.log_level().into(),
        _ => return None,
    })
}

/// mongod's refusal for `getParameter` / `setParameter` outside the admin
/// database (probed 9.0.9: 13 Unauthorized).
pub(crate) fn admin_only_error(command: &str) -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": format!("{command} may only be run against the admin database."),
        "code": 13_i32,
        "codeName": "Unauthorized",
    }
}

pub(crate) fn is_admin_db(body: &Document) -> bool {
    // A missing or non-string `$db` is NOT admin. This is a privilege check, so
    // the safe direction is to refuse: the router always supplies `$db` for
    // OP_MSG and `connection.rs` injects one for OP_QUERY, so a command
    // without it is hand-built and should not be granted the admin database.
    matches!(body.get("$db"), Some(Bson::String(db)) if db == "admin")
}

pub fn handle_host_info() -> Document {
    doc! {
        "system": {
            "currentTime": Bson::DateTime(bson::DateTime::now()),
            "hostname": hostname(),
            "cpuAddrSize": usize::BITS as i32,
            "memSizeMB": 0_i64,
            "numCores": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as i32,
            "cpuArch": std::env::consts::ARCH,
        },
        "os": {
            "type": std::env::consts::OS,
            "name": std::env::consts::OS,
            "version": "",
        },
        "extra": { "versionString": format!("kryptondb {}", env!("CARGO_PKG_VERSION")) },
        "ok": 1.0,
    }
}

pub fn handle_get_log(_body: &Document) -> Document {
    doc! { "totalLinesWritten": 0_i32, "log": Bson::Array(vec![]), "ok": 1.0 }
}

pub fn handle_get_cmd_line_opts() -> Document {
    doc! { "argv": ["kryptondb"], "parsed": {}, "ok": 1.0 }
}

pub fn handle_data_size(engine: &Engine, body: &Document) -> Document {
    let ns = command_string(body, "dataSize")
        .or_else(|| command_string(body, "datasize"))
        .unwrap_or_default();
    let (db, coll) = ns
        .split_once('.')
        .map(|(d, c)| (d.to_string(), c.to_string()))
        .unwrap_or_else(|| (db_name(body), ns.clone()));
    let docs = match engine.find_all_documents(&db, &coll, None) {
        Ok(d) => d,
        Err(kryptondb_core::EngineError::DatabaseNotFound(_))
        | Err(kryptondb_core::EngineError::CollectionNotFound(_, _)) => {
            return doc! { "ok": 1.0, "size": 0_i64, "numObjects": 0_i64 }
        }
        Err(e) => return map_engine_error(e),
    };
    let size: usize = docs
        .iter()
        .map(|d| bson::to_vec(d).map(|v| v.len()).unwrap_or(0))
        .sum();
    doc! { "ok": 1.0, "size": size as i64, "numObjects": docs.len() as i64 }
}

pub fn handle_db_hash(engine: &Engine, body: &Document) -> Document {
    let db = db_name(body);
    let mut collections = Document::new();
    let mut uuids = Document::new();
    let mut overall = Md5::new();
    for coll in engine.list_collections(&db).unwrap_or_default() {
        let docs = engine
            .find_all_documents(&db, &coll, None)
            .unwrap_or_default();
        let mut h = Md5::new();
        for d in &docs {
            if let Ok(bytes) = bson::to_vec(d) {
                h.update(&bytes);
            }
        }
        let digest = hex(&h.finalize());
        collections.insert(coll.clone(), digest.clone());
        overall.update(coll.as_bytes());
        overall.update(digest.as_bytes());
        if let Some(uuid) = engine.collection_uuid(&db, &coll) {
            let uuid = uuid_to_bson(&uuid).unwrap_or(Bson::String(uuid));
            uuids.insert(coll, uuid);
        }
    }
    doc! {
        "host": hostname(),
        "collections": collections,
        "capped": Bson::Array(vec![]),
        "uuids": uuids,
        "md5": hex(&overall.finalize()),
        "timeMillis": 0_i32,
        "ok": 1.0,
    }
}

pub fn handle_file_md5(engine: &Engine, body: &Document) -> Document {
    let root = body.get_str("root").unwrap_or("fs");
    let id = body.get("filemd5").cloned().unwrap_or(Bson::Null);
    let db = db_name(body);
    let files = format!("{root}.files");
    let chunks = format!("{root}.chunks");
    let has_file = engine
        .find_all_documents(&db, &files, Some(&doc! { "_id": id.clone() }))
        .map(|d| !d.is_empty())
        .unwrap_or(false);
    if !has_file {
        return doc! { "numChunks": 0_i32, "md5": "d41d8cd98f00b204e9800998ecf8427e", "ok": 1.0 };
    }
    let chunk_docs = engine
        .find_all_documents(&db, &chunks, Some(&doc! { "files_id": id }))
        .unwrap_or_default();
    let n = chunk_docs.len() as i32;
    let joined = kryptondb_core::gridfs::join_chunks(chunk_docs);
    doc! { "numChunks": n, "md5": hex(&Md5::digest(&joined)), "ok": 1.0 }
}

pub fn handle_profile(body: &Document) -> Document {
    let was = match body.get("profile") {
        Some(Bson::Int32(v)) => *v,
        Some(Bson::Int64(v)) => *v as i32,
        _ => 0,
    };
    doc! { "was": was, "slowms": 100_i32, "sampleRate": 1.0, "ok": 1.0 }
}

pub fn handle_lock_info() -> Document {
    doc! { "lockInfo": Bson::Array(vec![]), "ok": 1.0 }
}

pub fn handle_conn_pool_stats() -> Document {
    doc! {
        "numClientConnections": 0_i32,
        "numAScopedConnections": 0_i32,
        "totalInUse": 0_i32,
        "totalAvailable": 0_i32,
        "totalLeased": 0_i32,
        "totalCreated": 0_i32,
        "totalRefreshing": 0_i32,
        "totalRefreshed": 0_i32,
        "totalWasNeverUsed": 0_i32,
        "totalWasUsedOnce": 0_i32,
        "ok": 1.0,
    }
}

/// `currentOp` is an admin-database command: run against any other database
/// it is refused (code 13), like every other admin-only command here.
pub fn handle_current_op(body: &Document) -> Document {
    if !is_admin_db(body) {
        return admin_only_error("currentOp");
    }
    doc! { "inprog": Bson::Array(vec![]), "ok": 1.0 }
}

/// `killOp`, admin-database only, same contract as `currentOp`.
pub fn handle_kill_op(body: &Document) -> Document {
    if !is_admin_db(body) {
        return admin_only_error("killOp");
    }
    doc! { "info": "attempting to kill op", "ok": 1.0 }
}

pub fn handle_top() -> Document {
    doc! { "totals": { "note": "all times in microseconds" }, "ok": 1.0 }
}

/// The parameters `setParameter` accepts.
pub(crate) const KNOWN_SETTABLE_PARAMETERS: [&str; 2] = ["logLevel", "trafficRecordingDirectory"];

pub fn handle_set_parameter(engine: &Engine, body: &Document) -> Document {
    if !is_admin_db(body) {
        return admin_only_error("setParameter");
    }
    // mongod's refusal when nothing recognisable was named, including the
    // `{setParameter: {...}}` document form (probed 9.0.9: 72 InvalidOptions).
    let nothing_to_set = || {
        doc! {
            "ok": 0.0,
            "errmsg": "no option found to set, use help:true to see options ",
            "code": 72_i32,
            "codeName": "InvalidOptions",
        }
    };
    if matches!(body.get("setParameter"), Some(Bson::Document(_))) {
        return nothing_to_set();
    }
    // `help: true` is what the unrecognised-parameter message points at, so it
    // must answer rather than be treated as a parameter name.
    if body.get_bool("help").unwrap_or(false) {
        return doc! {
            "help": {
                "setParameter": Bson::Array(
                    KNOWN_SETTABLE_PARAMETERS
                        .iter()
                        .map(|p| Bson::String(p.to_string()))
                        .collect()
                ),
            },
            "ok": 1.0,
        };
    }
    // Every named field that is not the command itself or driver metadata.
    // The router owns the metadata list; using it here is what keeps a driver
    // that attaches `comment`/`maxTimeMS`/`readConcern` from being told its
    // parameter does not exist.
    let names: Vec<&String> = body
        .keys()
        .filter(|k| {
            k.as_str() != "setParameter"
                && k.as_str() != "help"
                && !crate::router::is_metadata_key(k)
        })
        .collect();
    if names.is_empty() {
        return nothing_to_set();
    }
    // Validate EVERY name before applying any. Returning from inside the loop
    // made the outcome depend on BSON field order: a driver that serialised
    // `comment` before the real parameter had its set silently refused.
    for name in &names {
        if name.as_str() == "featureCompatibilityVersion" {
            return doc! {
                "ok": 0.0,
                "errmsg": "featureCompatibilityVersion cannot be changed at runtime",
                "code": 20_i32,
                "codeName": "IllegalOperation",
            };
        }
        if !KNOWN_SETTABLE_PARAMETERS.contains(&name.as_str()) {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "attempted to set unrecognized parameter [{name}], use help:true to see options "
                ),
                "code": 72_i32,
                "codeName": "InvalidOptions",
            };
        }
    }
    if let Some(dir) = body.get("trafficRecordingDirectory") {
        let Bson::String(dir) = dir else {
            return doc! {
                "ok": 0.0,
                "errmsg": "Failed validating trafficRecordingDirectory: Unable to coerce value to correct type",
                "code": 2_i32,
                "codeName": "BadValue",
            };
        };
        if !std::path::Path::new(dir).is_dir() {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("traffic recording directory \"{dir}\" is not a directory."),
                "code": 38_i32,
                "codeName": "CommandNotSupported",
            };
        }
        let was = engine.set_traffic_recording_directory(dir);
        return doc! { "was": was, "ok": 1.0 };
    }
    if let Some(value) = body.get("logLevel") {
        let Some(level) = coerce_log_level(value) else {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("logLevel must be an integer from 0 to 5, not {value}"),
                "code": 2_i32,
                "codeName": "BadValue",
            };
        };
        let was = engine.set_log_level(level);
        crate::logging::apply(level);
        return doc! { "was": was, "ok": 1.0 };
    }
    doc! { "was": 0_i32, "ok": 1.0 }
}

/// mongod's coercion for `setParameter: logLevel`: numbers are truncated
/// toward zero and clamped to 0..=5, booleans become 0/1, everything else is
/// refused. A double that truncates to a negative value is still refused.
fn coerce_log_level(value: &Bson) -> Option<i32> {
    let number = match value {
        Bson::Int32(v) => *v as f64,
        Bson::Int64(v) => *v as f64,
        Bson::Double(v) => *v,
        Bson::Boolean(v) => {
            return Some(i32::from(*v));
        }
        _ => return None,
    };
    if !number.is_finite() {
        return None;
    }
    // Truncation comes first: mongod accepts -0.5 (it truncates to 0) but
    // refuses -1.
    let truncated = number.trunc();
    if truncated < 0.0 {
        return None;
    }
    Some((truncated as i32).min(5))
}

pub fn handle_get_default_rw_concern() -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": "'getDefaultRWConcern' is not supported on standalone nodes.",
        "code": 51300_i32,
        "codeName": "Location51300",
    }
}

pub fn handle_set_default_rw_concern() -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": "'setDefaultRWConcern' is not supported on standalone nodes.",
        "code": 51300_i32,
        "codeName": "Location51300",
    }
}

pub fn handle_set_fcv(body: &Document) -> Document {
    let Some(target) = body.get_str("setFeatureCompatibilityVersion").ok() else {
        return doc! { "ok": 0.0, "errmsg": "setFeatureCompatibilityVersion requires a version string", "code": 2_i32, "codeName": "BadValue" };
    };
    let confirm = matches!(body.get("confirm"), Some(Bson::Boolean(true)));
    if target < "8.0" && !confirm {
        return doc! {
            "ok": 0.0,
            "errmsg": "Once you have downgraded the FCV, if you choose to downgrade the binary version, it will require support assistance. Please re-run this command with 'confirm: true' to acknowledge this and continue with the FCV downgrade.",
            "code": 7369100_i32,
            "codeName": "Location7369100",
        };
    }
    doc! { "ok": 1.0 }
}

pub fn handle_set_index_commit_quorum(body: &Document) -> Document {
    if !matches!(body.get("indexNames"), Some(Bson::Array(_))) {
        return doc! {
            "ok": 0.0,
            "errmsg": "BSON field 'setIndexCommitQuorum.indexNames' is missing but a required field",
            "code": 40414_i32,
            "codeName": "IDLFailedToParse",
        };
    }
    doc! { "ok": 1.0 }
}

pub fn handle_validate_db_metadata(body: &Document) -> Document {
    if body.get_document("apiParameters").is_err() {
        return doc! {
            "ok": 0.0,
            "errmsg": "BSON field 'validateDBMetadata.apiParameters' is missing but a required field",
            "code": 40414_i32,
            "codeName": "IDLFailedToParse",
        };
    }
    doc! { "ok": 1.0 }
}

pub fn handle_convert_to_capped(engine: &Engine, body: &Document) -> Document {
    let db = db_name(body);
    let coll = command_string(body, "convertToCapped").unwrap_or_default();
    let size = numeric(body, "size").unwrap_or(0);
    // A cap of zero or less is no cap (probed 9.0.9: convertToCapped with
    // `max: 0` keeps every document and reports no `max` at all). Reading it
    // as a count discarded every document of the collection.
    let max = numeric(body, "max").filter(|v| *v > 0).map(|v| v as usize);
    match engine.convert_to_capped(&db, &coll, size.max(0) as usize, max) {
        Ok(()) => doc! { "ok": 1.0 },
        Err(e) => map_engine_error(e),
    }
}

pub fn handle_clone_collection_as_capped(engine: &Engine, body: &Document) -> Document {
    let db = db_name(body);
    let from = command_string(body, "cloneCollectionAsCapped").unwrap_or_default();
    let Some(to) = body.get_str("to").ok() else {
        return doc! { "ok": 0.0, "errmsg": "cloneCollectionAsCapped requires 'to'", "code": 2_i32, "codeName": "BadValue" };
    };
    let size = numeric(body, "size").unwrap_or(0);
    // A cap of zero or less is no cap, the convertToCapped rule above.
    let max = numeric(body, "max").filter(|v| *v > 0).map(|v| v as usize);
    match engine.clone_collection_as_capped(&db, &from, to, size.max(0) as usize, max) {
        Ok(()) => doc! { "ok": 1.0 },
        Err(e) => map_engine_error(e),
    }
}

/// `shutdown`: admin-database only. A refused shutdown must NOT stop the
/// process, so the gate comes before anything else.
pub fn handle_shutdown(body: &Document) -> Document {
    if !is_admin_db(body) {
        return admin_only_error("shutdown");
    }
    // mongod's shutdown replies and then terminates. Give the reply time to
    // reach the socket, then exit the process.
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::process::exit(0);
    });
    doc! { "ok": 1.0 }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

pub(crate) fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "localhost".into())
}
