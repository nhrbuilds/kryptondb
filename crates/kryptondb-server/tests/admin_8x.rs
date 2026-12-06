//! The 8.x command surface, pinned to mongod 8.3.9 probes.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn call(r: &Router, body: Document) -> Document {
    r.handle(op(body)).body
}

fn code(body: &Document) -> i32 {
    body.get("code")
        .and_then(|c| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
        .unwrap_or(0) as i32
}

fn router(docs: Vec<Document>) -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", docs).unwrap();
    Router::new(e)
}

fn two() -> Vec<Document> {
    vec![doc! { "_id": 1, "a": 1 }, doc! { "_id": 2, "a": 2 }]
}

#[test]
fn list_commands_and_server_status() {
    let r = router(two());
    let resp = call(&r, doc! { "listCommands": 1, "$db": "admin" });
    let commands = resp.get_document("commands").unwrap();
    for c in [
        "bulkWrite",
        "mapReduce",
        "serverStatus",
        "find",
        "aggregate",
    ] {
        assert!(commands.contains_key(c), "missing command {c}");
    }
    let resp = call(&r, doc! { "serverStatus": 1, "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    assert!(resp.contains_key("host"));
    assert!(resp.contains_key("version"));
    assert!(resp.contains_key("pid"));
    assert!(resp.get_document("connections").is_ok());
    assert!(resp.get_document("mem").is_ok());
    let resp = call(&r, doc! { "hostInfo": 1, "$db": "admin" });
    assert!(resp.get_document("system").is_ok());
    assert!(resp.get_document("os").is_ok());
}

#[test]
fn diagnostics_have_honest_shapes() {
    let r = router(two());
    let resp = call(&r, doc! { "dataSize": "t.c", "$db": "admin" });
    assert!(resp.get("size").and_then(|v| v.as_i64()).unwrap_or(0) > 0);
    assert_eq!(resp.get("numObjects").and_then(|v| v.as_i64()), Some(2));
    let resp = call(&r, doc! { "dbHash": 1, "$db": "t" });
    let collections = resp.get_document("collections").unwrap();
    assert!(collections.get_str("c").is_ok());
    assert!(resp.get_str("md5").is_ok());
    assert!(matches!(
        resp.get_document("uuids").unwrap().get("c"),
        Some(Bson::Binary(b)) if b.subtype == bson::spec::BinarySubtype::Uuid
    ));
    let resp = call(&r, doc! { "profile": 0, "$db": "t" });
    assert_eq!(resp.get("was").and_then(|v| v.as_i32()), Some(0));
    assert_eq!(resp.get("slowms").and_then(|v| v.as_i32()), Some(100));
    let resp = call(&r, doc! { "lockInfo": 1, "$db": "admin" });
    assert!(resp.get_array("lockInfo").is_ok());
    let resp = call(&r, doc! { "connPoolStats": 1, "$db": "admin" });
    assert_eq!(
        resp.get("numClientConnections").and_then(|v| v.as_i32()),
        Some(0)
    );
    let resp = call(&r, doc! { "currentOp": 1, "$db": "admin" });
    assert!(resp.get_array("inprog").is_ok());
    let resp = call(&r, doc! { "killOp": 1, "op": 1, "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    let resp = call(
        &r,
        doc! { "setParameter": 1, "logLevel": 1, "$db": "admin" },
    );
    assert_eq!(resp.get("was").and_then(|v| v.as_i32()), Some(0));
    let resp = call(&r, doc! { "getLog": "startupWarnings", "$db": "admin" });
    assert!(resp.get_array("log").is_ok());
}

#[test]
fn admin_gates_and_fcv() {
    let r = router(two());
    let resp = call(&r, doc! { "getDefaultRWConcern": 1, "$db": "admin" });
    assert_eq!(code(&resp), 51300);
    let resp = call(
        &r,
        doc! { "setFeatureCompatibilityVersion": "7.0", "$db": "admin" },
    );
    assert_eq!(code(&resp), 7369100);
    let resp = call(
        &r,
        doc! { "setFeatureCompatibilityVersion": "7.0", "confirm": true, "$db": "admin" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    let resp = call(&r, doc! { "setIndexCommitQuorum": "a_1", "$db": "t" });
    assert_eq!(code(&resp), 40414);
    let resp = call(&r, doc! { "validateDBMetadata": 1, "$db": "admin" });
    assert_eq!(code(&resp), 40414);
    let resp = call(
        &r,
        doc! { "validateDBMetadata": 1, "apiParameters": { "version": "8.0" }, "$db": "admin" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
}

#[test]
fn capped_collection_commands() {
    let r = router(two());
    let resp = call(
        &r,
        doc! { "convertToCapped": "c", "size": 4096, "$db": "t" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    assert!(r.engine().is_capped("t", "c"));
    let resp = call(
        &r,
        doc! { "cloneCollectionAsCapped": "c", "to": "c2", "size": 4096, "$db": "t" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    assert!(r.engine().is_capped("t", "c2"));
    assert_eq!(r.engine().count_documents("t", "c2"), Some(2));
}

#[test]
fn file_md5_for_missing_and_empty_files() {
    let r = router(two());
    let resp = call(
        &r,
        doc! { "filemd5": bson::oid::ObjectId::new(), "$db": "t" },
    );
    assert_eq!(resp.get("numChunks").and_then(|v| v.as_i32()), Some(0));
    assert_eq!(
        resp.get_str("md5").unwrap(),
        "d41d8cd98f00b204e9800998ecf8427e"
    );
}

#[test]
fn bulk_write_runs_all_three_operation_kinds() {
    let r = router(two());
    let resp = call(
        &r,
        doc! {
            "bulkWrite": 1_i32,
            "ops": [
                { "insert": 0_i32, "document": { "_id": 3, "a": 3 } },
                { "update": 0_i32, "filter": { "_id": 1 }, "updateMods": { "$set": { "a": 9 } } },
                { "delete": 0_i32, "filter": { "_id": 3 } },
            ],
            "nsInfo": [{ "ns": "t.c" }],
            "$db": "admin",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    assert_eq!(resp.get("nInserted").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(resp.get("nMatched").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(resp.get("nModified").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(resp.get("nDeleted").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(resp.get("nErrors").and_then(|v| v.as_i32()), Some(0));
    let batch = resp
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap();
    assert_eq!(batch.len(), 3);
    assert_eq!(r.engine().count_documents("t", "c"), Some(2));
    // Non-admin is mongod's Unauthorized.
    let resp = call(
        &r,
        doc! { "bulkWrite": 1_i32, "ops": [], "nsInfo": [], "$db": "t" },
    );
    assert_eq!(code(&resp), 13);
}

#[test]
fn bulk_write_reports_duplicate_keys_per_op() {
    let r = router(two());
    let resp = call(
        &r,
        doc! {
            "bulkWrite": 1_i32,
            "ops": [
                { "insert": 0_i32, "document": { "_id": 1 } },
                { "insert": 0_i32, "document": { "_id": 3 } },
            ],
            "nsInfo": [{ "ns": "t.c" }],
            "$db": "admin",
        },
    );
    assert_eq!(resp.get("nErrors").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(resp.get("nInserted").and_then(|v| v.as_i32()), Some(0));
    let batch = resp
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap();
    assert_eq!(batch.len(), 1);
    let first = batch[0].as_document().unwrap();
    assert_eq!(first.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(first.get("code").and_then(|v| v.as_i32()), Some(11000));
}

#[test]
fn map_reduce_inline_and_collection_output() {
    let r = router(vec![
        doc! { "_id": 1, "a": 1 },
        doc! { "_id": 2, "a": 2 },
        doc! { "_id": 3, "a": 1 },
    ]);
    let resp = call(
        &r,
        doc! {
            "mapReduce": "c",
            "map": Bson::JavaScriptCode("function() { emit(this.a, 1); }".into()),
            "reduce": Bson::JavaScriptCode("function(k, v) { return Array.sum(v); }".into()),
            "out": { "inline": 1 },
            "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let results = resp.get_array("results").unwrap();
    assert_eq!(results.len(), 2);
    let mut pairs: Vec<(i32, f64)> = results
        .iter()
        .filter_map(|v| v.as_document())
        .map(|d| {
            let k = d.get("_id").and_then(|v| v.as_i32()).unwrap_or(0);
            let val = match d.get("value") {
                Some(Bson::Int32(v)) => *v as f64,
                Some(Bson::Int64(v)) => *v as f64,
                Some(Bson::Double(v)) => *v,
                _ => 0.0,
            };
            (k, val)
        })
        .collect();
    pairs.sort_by_key(|(k, _)| *k);
    assert_eq!(pairs, vec![(1, 2.0), (2, 1.0)]);

    let resp = call(
        &r,
        doc! {
            "mapReduce": "c",
            "map": Bson::JavaScriptCode("function() { emit(this.a, this._id); }".into()),
            "reduce": Bson::JavaScriptCode("function(k, v) { return v.length; }".into()),
            "out": "mr_out",
            "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    assert_eq!(resp.get_str("result"), Ok("mr_out"));
    assert_eq!(r.engine().count_documents("t", "mr_out"), Some(2));
}

#[test]
fn standalone_diagnostics_and_traffic_recording() {
    let r = router(two());

    // getDiagnosticData is admin-only and bundles the honest status subset.
    let resp = call(&r, doc! { "getDiagnosticData": 1, "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let data = resp.get_document("data").unwrap();
    for key in [
        "start",
        "serverStatus",
        "connPoolStats",
        "networkInterfaceStats",
        "transportLayerStats",
        "systemMetrics",
        "end",
    ] {
        assert!(data.contains_key(key), "getDiagnosticData missing {key}");
    }
    let resp = call(&r, doc! { "getDiagnosticData": 1, "$db": "t" });
    assert_eq!(code(&resp), 13);

    // releaseMemory: a live cursor id is released; an unknown id is reported.
    let find = call(&r, doc! { "find": "c", "batchSize": 1_i32, "$db": "t" });
    let cursor_id = find.get_document("cursor").unwrap().get_i64("id").unwrap();
    assert_ne!(cursor_id, 0);
    let resp = call(
        &r,
        doc! { "releaseMemory": [cursor_id, 999_999_i64], "$db": "admin" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    assert_eq!(
        resp.get_array("cursorsReleased").unwrap(),
        &[Bson::Int64(cursor_id)]
    );
    assert_eq!(
        resp.get_array("cursorsNotFound").unwrap(),
        &[Bson::Int64(999_999)]
    );
    let resp = call(
        &r,
        doc! { "getMore": cursor_id, "collection": "c", "$db": "t" },
    );
    assert_eq!(code(&resp), 43, "{resp:?}");

    // Wrong types and missing fields keep mongod's codes. Elements must be
    // `long`, so an int32 array is TypeMismatch too.
    let resp = call(&r, doc! { "releaseMemory": "x", "$db": "admin" });
    assert_eq!(code(&resp), 14);
    let resp = call(&r, doc! { "releaseMemory": 1, "$db": "admin" });
    assert_eq!(code(&resp), 14);
    let resp = call(&r, doc! { "releaseMemory": [1_i32], "$db": "admin" });
    assert_eq!(code(&resp), 14);
    let resp = call(
        &r,
        doc! { "releaseMemory": Bson::Array(vec![]), "$db": "admin" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");

    // rotateFTDC and the query-knob gate.
    let resp = call(&r, doc! { "rotateFTDC": 1, "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    let resp = call(
        &r,
        doc! { "setProfilingFilterGlobally": { "filter": {} }, "$db": "admin" },
    );
    assert_eq!(code(&resp), 7_283_301);

    // Traffic recording: needs a destination and a configured directory.
    let resp = call(&r, doc! { "getTrafficRecordingStatus": 1, "$db": "admin" });
    assert_eq!(resp.get_str("status").ok(), Some("none"));
    let resp = call(&r, doc! { "startTrafficRecording": 1, "$db": "admin" });
    assert_eq!(code(&resp), 40414, "{resp:?}");

    let dir = std::env::temp_dir().join(format!("kryptondb-traffic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir_str = dir.to_str().unwrap().to_string();
    let resp = call(
        &r,
        doc! { "setParameter": 1, "trafficRecordingDirectory": dir_str.clone(), "$db": "admin" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let resp = call(
        &r,
        doc! { "getParameter": 1, "trafficRecordingDirectory": 1, "$db": "admin" },
    );
    assert_eq!(
        resp.get_str("trafficRecordingDirectory").ok(),
        Some(dir_str.as_str())
    );

    let resp = call(
        &r,
        doc! { "startTrafficRecording": 1, "destination": "rec1", "$db": "admin" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    assert_eq!(resp.get_str("status").ok(), Some("running"));
    assert_eq!(resp.get_bool("created").ok(), Some(true));
    assert!(resp.get_str("recordingID").is_ok());
    assert!(dir.join("rec1").is_dir());

    let resp = call(
        &r,
        doc! { "startTrafficRecording": 1, "destination": "rec2", "$db": "admin" },
    );
    assert_eq!(code(&resp), 2, "second start while running: {resp:?}");
    let resp = call(&r, doc! { "stopTrafficRecording": 1, "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let resp = call(&r, doc! { "stopTrafficRecording": 1, "$db": "admin" });
    assert_eq!(code(&resp), 2);

    // A missing directory is rejected, like mongod's setParameter validation.
    let missing = dir.join("nope");
    let resp = call(
        &r,
        doc! { "setParameter": 1, "trafficRecordingDirectory": missing.to_str().unwrap(), "$db": "admin" },
    );
    assert_eq!(code(&resp), 38, "{resp:?}");

    std::fs::remove_dir_all(&dir).unwrap();
}

/// Compass destructures the auth block out of `connectionStatus` without a
/// guard (`const {authenticatedUsers, ...} = e.authInfo`), so a reply without
/// `authInfo` breaks the connect outright. The shape is pinned to mongod
/// 8.3.9: `{authInfo:{authenticatedUsers:[],authenticatedUserRoles:[]},ok:1}`,
/// with the privilege list only when the client asks for it.
#[test]
fn connection_status_carries_the_auth_info_block() {
    let r = router(two());

    let resp = call(&r, doc! { "connectionStatus": 1, "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let auth = resp.get_document("authInfo").expect("authInfo");
    assert_eq!(auth.get("authenticatedUsers"), Some(&Bson::Array(vec![])));
    assert_eq!(
        auth.get("authenticatedUserRoles"),
        Some(&Bson::Array(vec![]))
    );
    // mongod only names the privilege list when it was asked for.
    assert!(auth.get("authenticatedUserPrivileges").is_none());
    // mongod names the instance uuid alongside the auth block.
    assert!(resp.get_str("uuid").is_ok(), "{resp:?}");

    let resp = call(
        &r,
        doc! { "connectionStatus": 1, "showPrivileges": true, "$db": "admin" },
    );
    let auth = resp.get_document("authInfo").expect("authInfo");
    assert_eq!(
        auth.get("authenticatedUserPrivileges"),
        Some(&Bson::Array(vec![]))
    );
}

/// A driver reads `featureCompatibilityVersion` without a guard either
/// (`r?.featureCompatibilityVersion.version`), so `getParameter` must answer
/// it. Probed on mongod 8.3.9: `{"featureCompatibilityVersion":{"version":"8.3"}}`.
#[test]
fn get_parameter_answers_feature_compatibility_version() {
    let r = router(two());
    let resp = call(
        &r,
        doc! { "getParameter": 1, "featureCompatibilityVersion": 1, "$db": "admin" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let fcv = resp
        .get_document("featureCompatibilityVersion")
        .expect("fcv");
    assert_eq!(fcv.get_str("version").ok(), Some("8.3"), "{resp:?}");

    // mongosh asks for the log components and throws when they are missing.
    let resp = call(
        &r,
        doc! { "getParameter": 1, "logComponentVerbosity": 1, "$db": "admin" },
    );
    let comps = resp
        .get_document("logComponentVerbosity")
        .expect("components");
    assert!(comps.get("verbosity").is_some(), "{resp:?}");
}

/// The `bulkWrite` command's ops and nsInfo ride a **document sequence**
/// when a driver sends them that way -- the client-level bulk write API
/// always does -- and mongod reads them there (probed 9.0.8). The inline
/// form in the body is mongod's other shape.
#[test]
fn bulk_write_reads_its_ops_from_a_document_sequence() {
    let r = router(two());
    let stored = |docs: Vec<Document>| -> Vec<kryptondb_core::raw::StoredDoc> {
        docs.iter()
            .filter_map(|d| kryptondb_core::raw::StoredDoc::from_document(d.clone()))
            .collect()
    };
    let msg = OpMsg {
        request_id: 1,
        response_to: 0,
        flag_bits: 0,
        body: doc! { "bulkWrite": 1_i32, "$db": "admin" },
        sequences: vec![
            (
                "ops".to_string(),
                stored(vec![
                    doc! { "insert": 0_i32, "document": { "_id": 3, "a": 3 } },
                    doc! { "update": 0_i32, "filter": { "_id": 1 },
                    "updateMods": { "$set": { "a": 9 } } },
                ]),
            ),
            ("nsInfo".to_string(), stored(vec![doc! { "ns": "t.c" }])),
        ],
        raw_body: None,
    };
    let resp = r.handle(msg).body;
    assert_eq!(
        resp.get("nErrors").and_then(|v| v.as_i32()),
        Some(0),
        "{resp:?}"
    );
    assert_eq!(resp.get("nInserted").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(resp.get("nModified").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(r.engine().count_documents("t", "c"), Some(3));
}
