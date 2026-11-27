//! Transactions over the real wire protocol with the official Rust driver.

use std::sync::Arc;

use bson::{doc, Document};
use futures::StreamExt;
use mgx_core::Engine;
use mgx_server::{Server, ServerOptions};
use mongodb::Client;

struct Harness {
    engine: Arc<Engine>,
    client: Client,
    task: tokio::task::JoinHandle<()>,
}

async fn harness() -> Harness {
    let engine = Arc::new(Engine::new());
    let server = Server::bind(
        engine.clone(),
        Some("127.0.0.1:0".parse().unwrap()),
        None,
        ServerOptions::default(),
    )
    .expect("bind");
    let addr = server.tcp_addr().expect("bound address");
    let task = tokio::spawn(async move {
        server.serve(std::future::pending::<()>()).await;
    });
    let client = Client::with_uri_str(format!("mongodb://{}/", addr))
        .await
        .expect("client");
    Harness {
        engine,
        client,
        task,
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commit_publishes_all_collections_at_once() {
    let h = harness().await;
    let db = h.client.database("tx");
    let a = db.collection::<Document>("a");
    let b = db.collection::<Document>("b");
    let mut session = h.client.start_session(None).await.unwrap();

    session.start_transaction(None).await.unwrap();
    a.insert_one_with_session(doc! { "_id": 1, "v": 1 }, None, &mut session)
        .await
        .unwrap();
    b.insert_one_with_session(doc! { "_id": 1, "v": 2 }, None, &mut session)
        .await
        .unwrap();

    assert_eq!(
        a.count_documents(doc! {}, None).await.unwrap(),
        0,
        "uncommitted insert must not be visible outside the transaction"
    );
    assert_eq!(
        a.count_documents_with_session(doc! {}, None, &mut session)
            .await
            .unwrap(),
        1,
        "transaction must read its own writes"
    );

    session.commit_transaction().await.unwrap();
    assert_eq!(a.count_documents(doc! {}, None).await.unwrap(), 1);
    assert_eq!(b.count_documents(doc! {}, None).await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abort_discards_writes() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    let mut session = h.client.start_session(None).await.unwrap();

    session.start_transaction(None).await.unwrap();
    c.insert_one_with_session(doc! { "_id": 1 }, None, &mut session)
        .await
        .unwrap();
    session.abort_transaction().await.unwrap();

    assert_eq!(c.count_documents(doc! {}, None).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflicting_commit_reports_transient_transaction_error() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    c.insert_one(doc! { "_id": 1, "v": 0 }, None).await.unwrap();

    let mut s1 = h.client.start_session(None).await.unwrap();
    let mut s2 = h.client.start_session(None).await.unwrap();
    s1.start_transaction(None).await.unwrap();
    s2.start_transaction(None).await.unwrap();
    c.update_one_with_session(
        doc! { "_id": 1 },
        doc! { "$set": { "v": 1 } },
        None,
        &mut s1,
    )
    .await
    .unwrap();
    c.update_one_with_session(
        doc! { "_id": 1 },
        doc! { "$set": { "v": 2 } },
        None,
        &mut s2,
    )
    .await
    .unwrap();

    s1.commit_transaction().await.unwrap();
    let error = s2.commit_transaction().await.unwrap_err();
    assert!(
        error.contains_label("TransientTransactionError"),
        "conflict must be retryable, got: {:?}",
        error
    );

    let winner = c.find_one(doc! { "_id": 1 }, None).await.unwrap().unwrap();
    assert_eq!(
        winner.get_i32("v").unwrap(),
        1,
        "the losing transaction must not overwrite the winner"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_writes_do_not_clobber_untouched_collections() {
    let h = harness().await;
    let db = h.client.database("tx");
    let accounts = db.collection::<Document>("accounts");
    let ledger = db.collection::<Document>("ledger");
    accounts
        .insert_one(doc! { "_id": 1, "balance": 100 }, None)
        .await
        .unwrap();

    let mut session = h.client.start_session(None).await.unwrap();
    session.start_transaction(None).await.unwrap();
    let inside = accounts
        .find_one_with_session(doc! { "_id": 1 }, None, &mut session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(inside.get_i32("balance").unwrap(), 100);

    // Concurrent write to the collection the transaction only read.
    accounts
        .update_one(doc! { "_id": 1 }, doc! { "$set": { "balance": 999 } }, None)
        .await
        .unwrap();

    ledger
        .insert_one_with_session(doc! { "_id": 1, "amount": 1 }, None, &mut session)
        .await
        .unwrap();
    session.commit_transaction().await.unwrap();

    let after = accounts
        .find_one(doc! { "_id": 1 }, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        after.get_i32("balance").unwrap(),
        999,
        "a concurrent write to an untouched collection must survive"
    );
    assert_eq!(ledger.count_documents(doc! {}, None).await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upsert_inside_transaction_reports_upserted_id() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    let mut session = h.client.start_session(None).await.unwrap();

    session.start_transaction(None).await.unwrap();
    let result = c
        .update_one_with_session(
            doc! { "_id": 42 },
            doc! { "$set": { "v": 1 } },
            mongodb::options::UpdateOptions::builder()
                .upsert(true)
                .build(),
            &mut session,
        )
        .await
        .unwrap();
    assert_eq!(result.matched_count, 0);
    assert_eq!(result.modified_count, 0);
    assert_eq!(result.upserted_id, Some(bson::Bson::Int32(42)));
    assert_eq!(c.count_documents(doc! {}, None).await.unwrap(), 0);
    session.commit_transaction().await.unwrap();
    assert_eq!(c.count_documents(doc! {}, None).await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_and_replacing_inside_transaction() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    c.insert_many(
        vec![doc! { "_id": 1, "v": 1 }, doc! { "_id": 2, "v": 2 }],
        None,
    )
    .await
    .unwrap();
    let mut session = h.client.start_session(None).await.unwrap();

    session.start_transaction(None).await.unwrap();
    c.delete_one_with_session(doc! { "_id": 1 }, None, &mut session)
        .await
        .unwrap();
    c.update_one_with_session(
        doc! { "_id": 2 },
        doc! { "$set": { "v": 20 } },
        None,
        &mut session,
    )
    .await
    .unwrap();
    assert_eq!(
        c.count_documents(doc! {}, None).await.unwrap(),
        2,
        "delete must not be visible outside the transaction"
    );
    session.commit_transaction().await.unwrap();

    assert_eq!(c.count_documents(doc! {}, None).await.unwrap(), 1);
    assert_eq!(
        c.find_one(doc! { "_id": 2 }, None)
            .await
            .unwrap()
            .unwrap()
            .get_i32("v")
            .unwrap(),
        20
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn committed_transaction_publishes_change_events() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("events");
    let mut stream = c.watch(None, None).await.unwrap();
    let mut session = h.client.start_session(None).await.unwrap();

    session.start_transaction(None).await.unwrap();
    c.insert_one_with_session(doc! { "_id": 1, "v": 7 }, None, &mut session)
        .await
        .unwrap();
    session.commit_transaction().await.unwrap();

    let event = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .expect("change event timed out")
        .expect("stream ended")
        .expect("change stream error");
    assert_eq!(
        event.operation_type,
        mongodb::change_stream::event::OperationType::Insert
    );
    assert_eq!(
        event.full_document.as_ref().unwrap().get_i32("v").unwrap(),
        7
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_transaction_commits() {
    let h = harness().await;
    let mut session = h.client.start_session(None).await.unwrap();
    session.start_transaction(None).await.unwrap();
    session.commit_transaction().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_and_wire_share_committed_state() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    let mut session = h.client.start_session(None).await.unwrap();
    session.start_transaction(None).await.unwrap();
    c.insert_one_with_session(doc! { "_id": 1 }, None, &mut session)
        .await
        .unwrap();
    assert_eq!(h.engine.count_documents("tx", "c"), None);
    session.commit_transaction().await.unwrap();
    assert_eq!(h.engine.count_documents("tx", "c"), Some(1));
}

// The remaining two cases exercise protocol edges a retryable driver would not
// normally send, so they go through the router directly.

use bson::Bson;
use mgx_protocol::op_msg::OpMsg;
use mgx_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 1)
}

#[test]
fn commit_without_session_is_failed_to_parse() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let response = router.handle(op(doc! { "commitTransaction": 1, "$db": "tx" }));
    assert_eq!(response.body.get_i32("code"), Ok(9));
}

#[test]
fn transaction_cursors_do_not_outlive_the_transaction() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let lsid = doc! { "id": Bson::String("s1".into()) };
    let seed = router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1 }, { "_id": 2 }, { "_id": 3 }],
        "$db": "tx",
    }));
    assert_eq!(seed.body.get_f64("ok"), Ok(1.0));

    // Opening the cursor establishes the transaction snapshot; the cursor
    // keeps the rest of that snapshot server-side.
    let found = router.handle(op(doc! {
        "find": "c",
        "batchSize": 1_i32,
        "lsid": lsid.clone(),
        "txnNumber": 1_i64,
        "startTransaction": true,
        "autocommit": false,
        "$db": "tx",
    }));
    let id = found
        .body
        .get_document("cursor")
        .unwrap()
        .get_i64("id")
        .unwrap();
    assert_ne!(id, 0);

    // While the transaction is open the cursor still drains its snapshot.
    let more = router.handle(op(doc! {
        "getMore": id,
        "collection": "c",
        "batchSize": 1_i32,
        "lsid": lsid.clone(),
        "txnNumber": 1_i64,
        "autocommit": false,
        "$db": "tx",
    }));
    assert_eq!(
        more.body
            .get_document("cursor")
            .unwrap()
            .get_i64("id")
            .unwrap(),
        id
    );

    let abort = router.handle(op(doc! {
        "abortTransaction": 1,
        "lsid": lsid.clone(),
        "txnNumber": 1_i64,
        "autocommit": false,
        "$db": "tx",
    }));
    assert_eq!(abort.body.get_f64("ok"), Ok(1.0));

    // The aborted snapshot must not be readable through the leftover cursor.
    let late = router.handle(op(doc! {
        "getMore": id,
        "collection": "c",
        "batchSize": 1_i32,
        "lsid": lsid,
        "txnNumber": 1_i64,
        "autocommit": false,
        "$db": "tx",
    }));
    assert_eq!(late.body.get_i32("code"), Ok(43));
}

#[test]
fn operation_after_commit_is_no_such_transaction() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let lsid = doc! { "id": Bson::String("s1".into()) };
    let start = router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1 }],
        "lsid": lsid.clone(),
        "txnNumber": 1_i64,
        "startTransaction": true,
        "autocommit": false,
        "$db": "tx",
    }));
    assert_eq!(start.body.get_f64("ok"), Ok(1.0));
    let commit = router.handle(op(doc! {
        "commitTransaction": 1,
        "lsid": lsid.clone(),
        "txnNumber": 1_i64,
        "autocommit": false,
        "$db": "tx",
    }));
    assert_eq!(commit.body.get_f64("ok"), Ok(1.0));
    let late = router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 2 }],
        "lsid": lsid,
        "txnNumber": 1_i64,
        "autocommit": false,
        "$db": "tx",
    }));
    assert_eq!(late.body.get_i32("code"), Ok(251));
}
