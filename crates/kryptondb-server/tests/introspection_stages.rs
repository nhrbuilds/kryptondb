//! Metadata/introspection stages, pinned to mongod 8.3.9 probes.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![doc! { "_id": 1, "a": 1 }, doc! { "_id": 2, "a": 2 }],
    )
    .unwrap();
    e.create_index("t", "c", &doc! { "a": 1 }).unwrap();
    Router::new(e)
}

fn agg(r: &Router, db: &str, coll: Option<&str>, stage: Document) -> Document {
    let body = match coll {
        Some(c) => doc! { "aggregate": c, "pipeline": [stage], "cursor": {}, "$db": db },
        None => doc! { "aggregate": 1_i32, "pipeline": [stage], "cursor": {}, "$db": db },
    };
    r.handle(op(body)).body
}

fn code(body: &Document) -> i32 {
    body.get("code")
        .and_then(|c| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
        .unwrap_or(0) as i32
}

#[test]
fn coll_stats_reports_honest_in_memory_values() {
    let r = router();
    let resp = agg(
        &r,
        "t",
        Some("c"),
        doc! { "$collStats": { "storageStats": {}, "count": {}, "latencyStats": {}, "queryExecStats": {} } },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let d = batch(&resp).remove(0);
    assert_eq!(d.get("ns").and_then(|v| v.as_str()), Some("t.c"));
    assert_eq!(d.get("count").and_then(|v| v.as_i64()), Some(2));
    let stats = d.get_document("storageStats").unwrap();
    assert_eq!(stats.get("count").and_then(|v| v.as_i64()), Some(2));
    assert_eq!(stats.get("nindexes").and_then(|v| v.as_i32()), Some(2));
    assert!(
        stats.get("size").and_then(|v| v.as_i64()).unwrap_or(0) > 0,
        "documents have a BSON size"
    );
    assert!(d.contains_key("latencyStats"));
    assert!(d.contains_key("queryExecStats"));
    // Empty spec: only the envelope fields, like mongod.
    let resp = agg(&r, "t", Some("c"), doc! { "$collStats": {} });
    let d = batch(&resp).remove(0);
    for k in ["ns", "host", "localTime"] {
        assert!(d.contains_key(k), "missing {k}");
    }
    assert!(!d.contains_key("storageStats"));
    assert!(!d.contains_key("count"));
    // A missing collection is mongod's NamespaceNotFound.
    let resp = agg(
        &r,
        "t",
        Some("nope"),
        doc! { "$collStats": { "count": {} } },
    );
    assert_eq!(code(&resp), 26);
}

#[test]
fn index_stats_and_plan_cache_stats() {
    let r = router();
    let resp = agg(&r, "t", Some("c"), doc! { "$indexStats": {} });
    let docs = batch(&resp);
    assert_eq!(docs.len(), 2);
    let a = docs
        .iter()
        .find(|d| d.get_str("name") == Ok("a_1"))
        .unwrap();
    assert_eq!(
        a.get_document("key")
            .unwrap()
            .get("a")
            .and_then(|v| v.as_i32()),
        Some(1)
    );
    let spec = a.get_document("spec").unwrap();
    assert_eq!(spec.get("name").and_then(|v| v.as_str()), Some("a_1"));
    assert_eq!(spec.get("v").and_then(|v| v.as_i32()), Some(2));
    // A database-level aggregate has no collection to describe.
    let resp = agg(&r, "t", None, doc! { "$indexStats": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "t", Some("c"), doc! { "$planCacheStats": {} });
    assert!(batch(&resp).is_empty());
}

#[test]
fn catalog_stages_emit_namespace_documents() {
    let r = router();
    let resp = agg(&r, "t", Some("c"), doc! { "$listCatalog": {} });
    let d = batch(&resp).remove(0);
    assert_eq!(d.get("db").and_then(|v| v.as_str()), Some("t"));
    assert_eq!(d.get("name").and_then(|v| v.as_str()), Some("c"));
    assert_eq!(d.get("type").and_then(|v| v.as_str()), Some("collection"));
    assert!(d.contains_key("md"));
    assert!(
        matches!(
            d.get_document("md")
                .unwrap()
                .get_document("options")
                .unwrap()
                .get("uuid"),
            Some(Bson::Binary(b)) if b.subtype == bson::spec::BinarySubtype::Uuid
        ),
        "{d:?}"
    );
    // Cluster catalog is database-level only.
    let resp = agg(&r, "t", Some("c"), doc! { "$listClusterCatalog": {} });
    assert_eq!(code(&resp), 9621301);
    let resp = agg(&r, "t", None, doc! { "$listClusterCatalog": {} });
    let docs = batch(&resp);
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].get("ns").and_then(|v| v.as_str()), Some("t.c"));
    assert_eq!(
        docs[0].get("sharded").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert!(
        matches!(
            docs[0].get_document("info").unwrap().get("uuid"),
            Some(Bson::Binary(b)) if b.subtype == bson::spec::BinarySubtype::Uuid
        ),
        "{:?}",
        docs[0]
    );
    // `$listCatalog` at database level is admin-only.
    let resp = agg(&r, "t", None, doc! { "$listCatalog": {} });
    assert_eq!(code(&resp), 73);
}

#[test]
fn session_and_op_stages_enforce_their_namespaces() {
    let r = router();
    let resp = agg(&r, "t", Some("c"), doc! { "$listSessions": {} });
    assert_eq!(code(&resp), 73);
    assert!(batch(&resp).is_empty());
    let resp = agg(
        &r,
        "config",
        Some("system.sessions"),
        doc! { "$listSessions": {} },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");

    let resp = agg(&r, "t", Some("c"), doc! { "$listLocalSessions": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "t", None, doc! { "$listLocalSessions": {} });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");

    let resp = agg(&r, "t", Some("c"), doc! { "$currentOp": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "admin", None, doc! { "$currentOp": {} });
    assert!(batch(&resp).is_empty());

    let resp = agg(&r, "t", Some("c"), doc! { "$queryStats": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "t", Some("c"), doc! { "$querySettings": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "t", None, doc! { "$querySettings": {} });
    assert!(batch(&resp).is_empty());
    let resp = agg(&r, "t", Some("c"), doc! { "$listSampledQueries": {} });
    assert_eq!(code(&resp), 20);
}
