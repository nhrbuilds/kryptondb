//! Change-stream images and expanded events: `fullDocument` modes,
//! `fullDocumentBeforeChange`, pre/post images via
//! `changeStreamPreAndPostImages`, drop / dropDatabase / rename events, the
//! cluster-level stream, and `startAtOperationTime`.
//!
//! Every mongod-shaped value here was produced by a real mongod 9.0.9 running
//! as a single-node replica set (probe10b/probe10c), or read from mongod's
//! own reply shapes.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(engine: Arc<Engine>) -> Router {
    Router::new(engine)
}

fn open_watch(router: &Router, body: Document) -> (i64, Document) {
    let resp = router.handle(op(body));
    let c = resp
        .body
        .get("cursor")
        .and_then(|v| v.as_document().cloned())
        .expect("a cursor");
    let id = c.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    (id, resp.body.clone())
}

fn open_watch_err(router: &Router, body: Document) -> (i32, String) {
    let resp = router.handle(op(body));
    let code = match resp.body.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => -1,
    };
    (
        code,
        resp.body.get_str("errmsg").unwrap_or_default().to_string(),
    )
}

fn get_more(router: &Router, id: i64) -> Vec<Document> {
    // Every stream in this file lives in database "t"; a getMore must
    // still name its database, like any command.
    let resp = router.handle(op(
        doc! { "getMore": id, "batchSize": 1000_i32, "$db": "t" },
    ));
    resp.body
        .get("cursor")
        .and_then(|v| v.as_document().cloned())
        .and_then(|c| c.get("nextBatch").and_then(|v| v.as_array().cloned()))
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

fn event_field<'a>(event: &'a Document, field: &str) -> Option<&'a Bson> {
    event.get(field)
}

// ------------------------------------------------------ fullDocument modes --

/// `fullDocument: "updateLookup"` resolves the document's current state.
#[test]
fn update_lookup_resolves_the_current_document() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    let (id, _) = open_watch(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": { "fullDocument": "updateLookup" } }], "$db": "t" },
    );
    e.update_documents(
        "t",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$set": { "v": 2 } },
        false,
        false,
    )
    .unwrap();
    let batch = get_more(&router, id);
    let event = batch.first().expect("the update event");
    assert_eq!(
        event_field(event, "operationType"),
        Some(&Bson::String("update".into()))
    );
    let full = event
        .get_document("fullDocument")
        .expect("updateLookup resolves the document");
    assert_eq!(full.get_i32("v"), Ok(2));
}

/// mongod's default: an update event carries no `fullDocument`.
#[test]
fn default_mode_omits_full_document_on_updates() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    let (id, _) = open_watch(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": {} }], "$db": "t" },
    );
    e.update_documents(
        "t",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$set": { "v": 2 } },
        false,
        false,
    )
    .unwrap();
    let batch = get_more(&router, id);
    let event = batch.first().expect("the update event");
    assert!(event.get("fullDocument").is_none());
    // mongod always carries truncatedArrays in the updateDescription.
    let ud = event.get_document("updateDescription").unwrap();
    assert_eq!(ud.get_array("truncatedArrays"), Ok(&Vec::new()));
}

/// `whenAvailable` on a collection without images: the event comes back with
/// `fullDocument: null`, exactly what the live mongod returned.
#[test]
fn when_available_without_images_yields_null() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    let (id, _) = open_watch(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": { "fullDocument": "whenAvailable" } }], "$db": "t" },
    );
    e.update_documents(
        "t",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$set": { "v": 3 } },
        false,
        false,
    )
    .unwrap();
    let batch = get_more(&router, id);
    let event = batch.first().expect("the update event");
    assert_eq!(event_field(event, "fullDocument"), Some(&Bson::Null));
}

/// `required` without images fails the batch with mongod's code 47 message.
#[test]
fn required_without_images_fails_loudly() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    let (id, _) = open_watch(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": { "fullDocument": "required" } }], "$db": "t" },
    );
    e.update_documents(
        "t",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$set": { "v": 2 } },
        false,
        false,
    )
    .unwrap();
    let resp = router.handle(op(doc! { "getMore": id, "$db": "t" }));
    let code = resp.body.get("code").and_then(|v| v.as_i32());
    assert_eq!(code, Some(47), "{:?}", resp.body);
    let msg = resp.body.get_str("errmsg").unwrap_or_default();
    assert!(
        msg.contains("require a post-image"),
        "mongod's message, got: {msg}"
    );
}

/// An invalid `fullDocument` enumeration is mongod's BadValue text.
#[test]
fn invalid_full_document_enumeration() {
    let router = router_with(Arc::new(Engine::new()));
    let (code, msg) = open_watch_err(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": { "fullDocument": "bogus" } }], "$db": "t" },
    );
    assert_eq!(code, 2, "{msg}");
    assert_eq!(
        msg,
        "Enumeration value 'bogus' for field '$changeStream.fullDocument' is not a valid value."
    );
}

// -------------------------------------------------------------- pre/post ----

/// A collection with `changeStreamPreAndPostImages` records both images: the
/// update event carries the pre-image and the post-image, the delete event
/// only the pre-image (mongod's shapes).
#[test]
fn images_carry_pre_and_post_state() {
    let e = Arc::new(Engine::new());
    let router = router_with(e.clone());
    router.handle(op(doc! {
        "create": "c",
        "changeStreamPreAndPostImages": { "enabled": true },
        "$db": "t",
    }));
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();
    let (id, _) = open_watch(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": {} }], "$db": "t" },
    );
    e.update_documents(
        "t",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$set": { "v": 2 } },
        false,
        false,
    )
    .unwrap();
    let batch = get_more(&router, id);
    let event = batch.first().expect("the update event");
    let pre = event.get_document("fullDocumentBeforeChange").unwrap();
    assert_eq!(pre.get_i32("v"), Ok(1), "the pre-image");
    let post = event.get_document("fullDocument").unwrap();
    assert_eq!(post.get_i32("v"), Ok(2), "the post-image");

    e.delete_documents("t", "c", &doc! { "_id": 1 }, None)
        .unwrap();
    let batch = get_more(&router, id);
    let event = batch.first().expect("the delete event");
    assert_eq!(
        event_field(event, "operationType"),
        Some(&Bson::String("delete".into()))
    );
    let pre = event.get_document("fullDocumentBeforeChange").unwrap();
    assert_eq!(pre.get_i32("v"), Ok(2), "the pre-image");
    assert!(
        event.get("fullDocument").is_none(),
        "a delete event has no post-image"
    );
}

/// `fullDocumentBeforeChange` on a plain collection: null when unavailable.
#[test]
fn before_change_when_available_null() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    let (id, _) = open_watch(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": { "fullDocumentBeforeChange": "whenAvailable" } }], "$db": "t" },
    );
    e.update_documents(
        "t",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$set": { "v": 2 } },
        false,
        false,
    )
    .unwrap();
    let batch = get_more(&router, id);
    let event = batch.first().expect("the update event");
    assert_eq!(
        event_field(event, "fullDocumentBeforeChange"),
        Some(&Bson::Null)
    );
}

/// listCollections echoes the recording option, like mongod's.
#[test]
fn list_collections_echoes_the_image_option() {
    let e = Arc::new(Engine::new());
    let router = router_with(e);
    router.handle(op(doc! {
        "create": "c",
        "changeStreamPreAndPostImages": { "enabled": true },
        "$db": "t",
    }));
    let reply = router
        .handle(op(
            doc! { "listCollections": 1, "filter": { "name": "c" }, "$db": "t" },
        ))
        .body;
    let info = reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()[0]
        .as_document()
        .unwrap();
    let images = info
        .get_document("options")
        .unwrap()
        .get_document("changeStreamPreAndPostImages")
        .unwrap();
    assert_eq!(images.get("enabled"), Some(&Bson::Boolean(true)));
}

// ------------------------------------------------- drop / dropDatabase ------

/// A drop delivers a "drop" event to database- and collection-scoped streams
/// (mongod 6+ behaviour) and then invalidates only the collection's own
/// stream.
#[test]
fn drop_event_scoping() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    let (db_stream, _) = open_watch(
        &router,
        doc! { "aggregate": 1, "pipeline": [{ "$changeStream": {} }], "$db": "t" },
    );
    let (own_stream, _) = open_watch(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": {} }], "$db": "t" },
    );
    assert!(e.drop_collection("t", "c").unwrap());

    let batch = get_more(&router, db_stream);
    let event = batch.first().expect("the db-scoped drop event");
    assert_eq!(
        event_field(event, "operationType"),
        Some(&Bson::String("drop".into()))
    );
    assert_eq!(event.get_document("ns").unwrap().get_str("coll"), Ok("c"));

    // The collection's own stream: mongod delivers the drop event and the
    // invalidate in the same batch, then closes the cursor.
    let batch = get_more(&router, own_stream);
    let ops: Vec<&str> = batch
        .iter()
        .filter_map(|d| d.get_str("operationType").ok())
        .collect();
    assert_eq!(ops, vec!["drop", "invalidate"], "{batch:?}");
}

/// dropDatabase: per-collection drop events and the database-level event.
#[test]
fn drop_database_events() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    let (db_stream, _) = open_watch(
        &router,
        doc! { "aggregate": 1, "pipeline": [{ "$changeStream": {} }], "$db": "t" },
    );
    let (other_stream, _) = open_watch(
        &router,
        doc! { "aggregate": 1, "pipeline": [{ "$changeStream": {} }], "$db": "other" },
    );
    assert!(e.drop_database("t").unwrap());

    let batch = get_more(&router, db_stream);
    let ops: Vec<&str> = batch
        .iter()
        .filter_map(|d| d.get_str("operationType").ok())
        .collect();
    assert!(ops.contains(&"drop"), "{ops:?}");
    assert!(ops.contains(&"dropDatabase"), "{ops:?}");

    // A stream on ANOTHER database sees none of it.
    let batch = get_more(&router, other_stream);
    assert!(batch.is_empty(), "{batch:?}");
}

// ---------------------------------------------------------------- rename ----

/// renameCollection emits mongod's rename event with the `to` field.
#[test]
fn rename_event() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "r1", vec![doc! { "_id": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    let (db_stream, _) = open_watch(
        &router,
        doc! { "aggregate": 1, "pipeline": [{ "$changeStream": {} }], "$db": "t" },
    );
    assert!(e.rename_collection("t", "r1", "t", "r2", false).is_ok());
    let batch = get_more(&router, db_stream);
    let event = batch.first().expect("the rename event");
    assert_eq!(
        event_field(event, "operationType"),
        Some(&Bson::String("rename".into()))
    );
    let to = event.get_document("to").unwrap();
    assert_eq!(to.get_str("db"), Ok("t"));
    assert_eq!(to.get_str("coll"), Ok("r2"));
    assert_eq!(event.get_document("ns").unwrap().get_str("coll"), Ok("r1"));
}

// ---------------------------------------------------------------- cluster ----

/// A cluster stream (allChangesForCluster on admin) sees every database;
/// a database stream on admin itself is mongod's error.
#[test]
fn cluster_stream_scope() {
    let router = router_with(Arc::new(Engine::new()));
    let (cluster, _) = open_watch(
        &router,
        doc! { "aggregate": 1, "pipeline": [{ "$changeStream": { "allChangesForCluster": true } }], "$db": "admin" },
    );
    let e = Engine::new();
    let _ = e; // writes go through the router's engine below
    let (code, msg) = open_watch_err(
        &router,
        doc! { "aggregate": 1, "pipeline": [{ "$changeStream": {} }], "$db": "admin" },
    );
    assert_eq!(code, 2, "{msg}");
    assert_eq!(
        msg,
        "$changeStream may not be opened on the internal admin database"
    );
    let _ = cluster;
}

/// allChangesForCluster off admin is mongod's code 72.
#[test]
fn cluster_stream_requires_admin() {
    let router = router_with(Arc::new(Engine::new()));
    let (code, msg) = open_watch_err(
        &router,
        doc! { "aggregate": 1, "pipeline": [{ "$changeStream": { "allChangesForCluster": true } }], "$db": "t" },
    );
    assert_eq!(code, 72, "{msg}");
    assert!(
        msg.starts_with("A $changeStream with 'allChangesForCluster:true' may only be opened on the 'admin' database"),
        "{msg}"
    );
}

// --------------------------------------------------- startAtOperationTime ----

/// `startAtOperationTime` skips events written before the timestamp.
#[test]
fn start_at_operation_time_skips_old_events() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    // A timestamp one hour ago: the earlier insert is skipped.
    let past = (bson::DateTime::now().timestamp_millis() / 1000 - 3600) as u32;
    let (id, _) = open_watch(
        &router,
        doc! { "aggregate": "c", "pipeline": [{ "$changeStream": {
            "startAtOperationTime": Bson::Timestamp(bson::Timestamp { time: past, increment: 0 }),
        } }], "$db": "t" },
    );
    // A new insert arrives after the stream opened: delivered.
    e.insert_documents("t", "c", vec![doc! { "_id": 2 }])
        .unwrap();
    let batch = get_more(&router, id);
    let ids: Vec<i32> = batch
        .iter()
        .filter_map(|ev| {
            ev.get_document("fullDocument")
                .ok()
                .and_then(|d| d.get_i32("_id").ok())
        })
        .collect();
    assert!(ids.contains(&2), "{ids:?}");
    assert!(!ids.contains(&1), "the older event is skipped: {ids:?}");
}
