//! `showExpandedEvents` DDL events, pinned to a live mongod 8.3.9 replica set.
//!
//! Probed shapes: `create` carries `operationDescription.idIndex` and
//! `nsType`; `createIndexes`/`dropIndexes` carry `operationDescription.indexes`;
//! `modify` carries the changed options and `stateBeforeChange.collectionOptions.uuid`.
//! All four carry `collectionUUID` and no `documentKey`, and none are delivered
//! to a stream that did not opt in.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn open_db(router: &Router, spec: Document) -> (i64, Vec<Document>) {
    open_agg(router, Bson::Int32(1), spec)
}

fn open_agg(router: &Router, agg: Bson, spec: Document) -> (i64, Vec<Document>) {
    let resp = router.handle(op(doc! {
        "aggregate": agg,
        "pipeline": [{ "$changeStream": spec }],
        "$db": "cs",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let c = resp.body.get_document("cursor").unwrap();
    let batch = c
        .get("firstBatch")
        .and_then(|v| v.as_array())
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect();
    (c.get("id").unwrap().as_i64().unwrap(), batch)
}

fn get_more(router: &Router, id: i64) -> Vec<Document> {
    let resp = router.handle(op(doc! {
        "getMore": id, "collection": 1, "$db": "cs",
    }));
    resp.body
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get("nextBatch"))
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

#[test]
fn expanded_ddl_events_match_probed_shapes() {
    let r = router();
    // Database-level stream so the create of the collection itself is in scope.
    let (id, _) = open_db(&r, doc! { "showExpandedEvents": true });

    let resp = r.handle(op(doc! { "create": "c", "$db": "cs" }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let evs = get_more(&r, id);
    assert_eq!(evs.len(), 1, "{evs:?}");
    let create = &evs[0];
    assert_eq!(create.get_str("operationType").ok(), Some("create"));
    assert_eq!(create.get_str("nsType").ok(), Some("collection"));
    assert!(
        matches!(
            create.get("collectionUUID"),
            Some(Bson::Binary(b)) if b.subtype == bson::spec::BinarySubtype::Uuid
        ),
        "{create:?}"
    );
    assert!(create.get("documentKey").is_none(), "{create:?}");
    assert_eq!(
        create
            .get_document("operationDescription")
            .unwrap()
            .get_document("idIndex")
            .unwrap()
            .get_str("name")
            .ok(),
        Some("_id_")
    );

    r.handle(op(doc! {
        "createIndexes": "c", "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
        "$db": "cs",
    }));
    let evs = get_more(&r, id);
    assert_eq!(evs.len(), 1, "{evs:?}");
    let ci = &evs[0];
    assert_eq!(ci.get_str("operationType").ok(), Some("createIndexes"));
    let desc = ci.get_document("operationDescription").unwrap();
    let idx = &desc.get_array("indexes").unwrap()[0];
    assert_eq!(idx.as_document().unwrap().get_str("name").ok(), Some("a_1"));
    assert_eq!(
        idx.as_document().unwrap().get_i32("v").ok(),
        Some(2),
        "{idx:?}"
    );

    r.handle(op(doc! {
        "collMod": "c", "validator": { "x": { "$exists": true } }, "$db": "cs",
    }));
    let evs = get_more(&r, id);
    assert_eq!(evs.len(), 1, "{evs:?}");
    let modify = &evs[0];
    assert_eq!(modify.get_str("operationType").ok(), Some("modify"));
    assert_eq!(
        modify
            .get_document("operationDescription")
            .unwrap()
            .get_document("validator")
            .unwrap()
            .get_document("x")
            .unwrap()
            .get_bool("$exists")
            .ok(),
        Some(true)
    );
    assert!(matches!(
        modify
            .get_document("stateBeforeChange")
            .unwrap()
            .get_document("collectionOptions")
            .unwrap()
            .get("uuid"),
        Some(Bson::Binary(b)) if b.subtype == bson::spec::BinarySubtype::Uuid
    ));

    r.handle(op(doc! {
        "dropIndexes": "c", "index": "a_1", "$db": "cs",
    }));
    let evs = get_more(&r, id);
    assert_eq!(evs.len(), 1, "{evs:?}");
    let di = &evs[0];
    assert_eq!(di.get_str("operationType").ok(), Some("dropIndexes"));
    let idx = &di
        .get_document("operationDescription")
        .unwrap()
        .get_array("indexes")
        .unwrap()[0];
    assert_eq!(idx.as_document().unwrap().get_str("name").ok(), Some("a_1"));
}

/// `dropIndexes: "*"` removes every secondary index and names all of them in
/// the one DDL event (mongod's shape).
#[test]
fn drop_all_indexes_event_lists_every_index() {
    let r = router();
    let (id, _) = open_db(&r, doc! { "showExpandedEvents": true });
    r.handle(op(doc! { "create": "d", "$db": "cs" }));
    r.handle(op(doc! {
        "createIndexes": "d",
        "indexes": [
            { "key": { "a": 1 }, "name": "a_1" },
            { "key": { "b": 1 }, "name": "b_1" },
        ],
        "$db": "cs",
    }));
    // Drain create + createIndexes.
    let _ = get_more(&r, id);
    r.handle(op(doc! { "dropIndexes": "d", "index": "*", "$db": "cs" }));
    let evs = get_more(&r, id);
    assert_eq!(evs.len(), 1, "{evs:?}");
    let indexes = evs[0]
        .get_document("operationDescription")
        .unwrap()
        .get_array("indexes")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .map(|d| d.get_str("name").unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(indexes.len(), 2, "{indexes:?}");
    assert!(indexes.contains(&"a_1".to_string()));
    assert!(indexes.contains(&"b_1".to_string()));
}

#[test]
fn expanded_events_are_hidden_without_the_option() {
    let r = router();
    let (id, _) = open_db(&r, doc! {});
    r.handle(op(doc! { "create": "quiet", "$db": "cs" }));
    r.handle(op(doc! {
        "createIndexes": "quiet", "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
        "$db": "cs",
    }));
    assert!(
        get_more(&r, id).is_empty(),
        "plain streams must not see create/createIndexes"
    );
}

#[test]
fn show_expanded_events_requires_a_boolean() {
    let r = router();
    let resp = r.handle(op(doc! {
        "aggregate": 1,
        "pipeline": [{ "$changeStream": { "showExpandedEvents": "yes" } }],
        "$db": "cs",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(14)),
        "{:?}",
        resp.body
    );
}

#[test]
fn write_events_carry_cluster_time_uuid_and_full_update_description() {
    let r = router();
    let (id, _) = open_db(&r, doc! { "showExpandedEvents": true });
    r.handle(op(
        doc! { "insert": "c", "documents": [{ "_id": 1, "a": 1, "b": [{ "x": 1 }] }], "$db": "cs" },
    ));
    r.handle(op(doc! { "update": "c", "updates": [{ "q": { "_id": 1 }, "u": { "$set": { "a": 2 } } }], "$db": "cs" }));
    r.handle(op(
        doc! { "delete": "c", "deletes": [{ "q": { "_id": 1 }, "limit": 1 }], "$db": "cs" },
    ));

    let evs = get_more(&r, id);
    let by_op = |name: &str| {
        evs.iter()
            .find(|e| e.get_str("operationType").ok() == Some(name))
            .unwrap_or_else(|| panic!("missing {name}: {evs:?}"))
            .clone()
    };
    for name in ["insert", "update", "delete"] {
        let ev = by_op(name);
        assert!(
            matches!(ev.get("clusterTime"), Some(Bson::Timestamp(_))),
            "{name} clusterTime: {ev:?}"
        );
        assert!(
            matches!(
                ev.get("collectionUUID"),
                Some(Bson::Binary(b)) if b.subtype == bson::spec::BinarySubtype::Uuid
            ),
            "{name} collectionUUID: {ev:?}"
        );
        assert!(ev.get("ns").is_some(), "{name} ns: {ev:?}");
    }
    let update = by_op("update");
    let ud = update.get_document("updateDescription").unwrap();
    assert!(ud.get_array("truncatedArrays").is_ok(), "{ud:?}");
    assert!(ud.get_document("disambiguatedPaths").is_ok(), "{ud:?}");
}

#[test]
fn non_expanded_streams_hide_uuid_and_operation_description() {
    let r = router();
    let (id, _) = open_db(&r, doc! {});
    r.handle(op(
        doc! { "insert": "c", "documents": [{ "_id": 1 }], "$db": "cs" },
    ));
    r.handle(op(
        doc! { "renameCollection": "cs.c", "to": "cs.d", "$db": "admin" },
    ));

    let evs = get_more(&r, id);
    let insert = evs
        .iter()
        .find(|e| e.get_str("operationType").ok() == Some("insert"))
        .expect("insert event");
    assert!(insert.get("collectionUUID").is_none(), "{insert:?}");
    let rename = evs
        .iter()
        .find(|e| e.get_str("operationType").ok() == Some("rename"))
        .expect("rename event");
    assert_eq!(
        rename.get_document("to").unwrap().get_str("coll").ok(),
        Some("d")
    );
    assert!(rename.get("operationDescription").is_none(), "{rename:?}");
    assert!(rename.get("collectionUUID").is_none(), "{rename:?}");
}

#[test]
fn raw_update_description_and_full_document_default() {
    let r = router();
    let (id, _) = open_db(
        &r,
        doc! { "showRawUpdateDescription": true, "fullDocument": "default" },
    );
    r.handle(op(
        doc! { "insert": "c", "documents": [{ "_id": 1, "a": 1 }], "$db": "cs" },
    ));
    r.handle(op(doc! { "update": "c", "updates": [{ "q": { "_id": 1 }, "u": { "$set": { "a": 2 } } }], "$db": "cs" }));
    r.handle(op(doc! { "update": "c", "updates": [{ "q": { "_id": 1 }, "u": { "$unset": { "a": "" } } }], "$db": "cs" }));

    let evs = get_more(&r, id);
    let updates: Vec<&Document> = evs
        .iter()
        .filter(|e| e.get_str("operationType").ok() == Some("update"))
        .collect();
    assert_eq!(updates.len(), 2, "{evs:?}");
    let raw = updates[0].get_document("rawUpdateDescription").unwrap();
    assert_eq!(raw.get_i32("$v"), Ok(2), "{raw:?}");
    assert_eq!(
        raw.get_document("diff")
            .unwrap()
            .get_document("u")
            .unwrap()
            .get_i32("a"),
        Ok(2)
    );
    assert!(updates[0].get("updateDescription").is_none());
    let raw = updates[1].get_document("rawUpdateDescription").unwrap();
    assert_eq!(
        raw.get_document("diff")
            .unwrap()
            .get_document("d")
            .unwrap()
            .get_bool("a"),
        Ok(false)
    );
}

#[test]
fn transaction_events_carry_lsid_and_txn_number() {
    let r = router();
    r.handle(op(
        doc! { "insert": "c", "documents": [{ "_id": 1 }], "$db": "cs" },
    ));
    let (id, _) = open_db(&r, doc! {});
    let lsid = doc! {
        "id": Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Uuid,
            bytes: (0u8..16).collect(),
        })
    };
    let resp = r.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 2 }],
        "lsid": lsid.clone(),
        "txnNumber": 1_i64,
        "startTransaction": true,
        "autocommit": false,
        "$db": "cs",
    }));
    assert_eq!(resp.body.get_f64("ok"), Ok(1.0), "{:?}", resp.body);
    let resp = r.handle(op(doc! {
        "commitTransaction": 1,
        "lsid": lsid.clone(),
        "txnNumber": 1_i64,
        "autocommit": false,
        "$db": "cs",
    }));
    assert_eq!(resp.body.get_f64("ok"), Ok(1.0), "{:?}", resp.body);

    let evs = get_more(&r, id);
    let insert = evs
        .iter()
        .find(|e| e.get_str("operationType").ok() == Some("insert"))
        .unwrap_or_else(|| panic!("missing transaction insert: {evs:?}"));
    assert_eq!(insert.get_i64("txnNumber"), Ok(1), "{insert:?}");
    let ev_lsid = insert.get_document("lsid").unwrap();
    assert_eq!(ev_lsid.get("id"), lsid.get("id"), "{ev_lsid:?}");
    assert!(ev_lsid.get("uid").is_some(), "{ev_lsid:?}");
}
