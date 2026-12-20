//! Transactions over the real wire protocol with the official Rust driver.

use std::sync::Arc;

use bson::{doc, Document};
use futures::StreamExt;
use kryptondb_core::Engine;
use kryptondb_server::{Server, ServerOptions};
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
    let mut session = h.client.start_session().await.unwrap();

    session.start_transaction().await.unwrap();
    a.insert_one(doc! { "_id": 1, "v": 1 })
        .session(&mut session)
        .await
        .unwrap();
    b.insert_one(doc! { "_id": 1, "v": 2 })
        .session(&mut session)
        .await
        .unwrap();

    assert_eq!(
        a.count_documents(doc! {}).await.unwrap(),
        0,
        "uncommitted insert must not be visible outside the transaction"
    );
    assert_eq!(
        a.count_documents(doc! {})
            .session(&mut session)
            .await
            .unwrap(),
        1,
        "transaction must read its own writes"
    );

    session.commit_transaction().await.unwrap();
    assert_eq!(a.count_documents(doc! {}).await.unwrap(), 1);
    assert_eq!(b.count_documents(doc! {}).await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abort_discards_writes() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    let mut session = h.client.start_session().await.unwrap();

    session.start_transaction().await.unwrap();
    c.insert_one(doc! { "_id": 1 })
        .session(&mut session)
        .await
        .unwrap();
    session.abort_transaction().await.unwrap();

    assert_eq!(c.count_documents(doc! {}).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflicting_commit_reports_transient_transaction_error() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    c.insert_one(doc! { "_id": 1, "v": 0 }).await.unwrap();

    let mut s1 = h.client.start_session().await.unwrap();
    let mut s2 = h.client.start_session().await.unwrap();
    s1.start_transaction().await.unwrap();
    s2.start_transaction().await.unwrap();
    c.update_one(doc! { "_id": 1 }, doc! { "$set": { "v": 1 } })
        .session(&mut s1)
        .await
        .unwrap();
    c.update_one(doc! { "_id": 1 }, doc! { "$set": { "v": 2 } })
        .session(&mut s2)
        .await
        .unwrap();

    s1.commit_transaction().await.unwrap();
    let error = s2.commit_transaction().await.unwrap_err();
    assert!(
        error.contains_label("TransientTransactionError"),
        "conflict must be retryable, got: {:?}",
        error
    );

    let winner = c.find_one(doc! { "_id": 1 }).await.unwrap().unwrap();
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
        .insert_one(doc! { "_id": 1, "balance": 100 })
        .await
        .unwrap();

    let mut session = h.client.start_session().await.unwrap();
    session.start_transaction().await.unwrap();
    let inside = accounts
        .find_one(doc! { "_id": 1 })
        .session(&mut session)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(inside.get_i32("balance").unwrap(), 100);

    // Concurrent write to the collection the transaction only read.
    accounts
        .update_one(doc! { "_id": 1 }, doc! { "$set": { "balance": 999 } })
        .await
        .unwrap();

    ledger
        .insert_one(doc! { "_id": 1, "amount": 1 })
        .session(&mut session)
        .await
        .unwrap();
    session.commit_transaction().await.unwrap();

    let after = accounts.find_one(doc! { "_id": 1 }).await.unwrap().unwrap();
    assert_eq!(
        after.get_i32("balance").unwrap(),
        999,
        "a concurrent write to an untouched collection must survive"
    );
    assert_eq!(ledger.count_documents(doc! {}).await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upsert_inside_transaction_reports_upserted_id() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    let mut session = h.client.start_session().await.unwrap();

    session.start_transaction().await.unwrap();
    let result = c
        .update_one(doc! { "_id": 42 }, doc! { "$set": { "v": 1 } })
        .with_options(
            mongodb::options::UpdateOptions::builder()
                .upsert(true)
                .build(),
        )
        .session(&mut session)
        .await
        .unwrap();
    assert_eq!(result.matched_count, 0);
    assert_eq!(result.modified_count, 0);
    assert_eq!(result.upserted_id, Some(bson::Bson::Int32(42)));
    assert_eq!(c.count_documents(doc! {}).await.unwrap(), 0);
    session.commit_transaction().await.unwrap();
    assert_eq!(c.count_documents(doc! {}).await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_and_replacing_inside_transaction() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    c.insert_many(vec![doc! { "_id": 1, "v": 1 }, doc! { "_id": 2, "v": 2 }])
        .await
        .unwrap();
    let mut session = h.client.start_session().await.unwrap();

    session.start_transaction().await.unwrap();
    c.delete_one(doc! { "_id": 1 })
        .session(&mut session)
        .await
        .unwrap();
    c.update_one(doc! { "_id": 2 }, doc! { "$set": { "v": 20 } })
        .session(&mut session)
        .await
        .unwrap();
    assert_eq!(
        c.count_documents(doc! {}).await.unwrap(),
        2,
        "delete must not be visible outside the transaction"
    );
    session.commit_transaction().await.unwrap();

    assert_eq!(c.count_documents(doc! {}).await.unwrap(), 1);
    assert_eq!(
        c.find_one(doc! { "_id": 2 })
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
    let mut stream = c.watch().await.unwrap();
    let mut session = h.client.start_session().await.unwrap();

    session.start_transaction().await.unwrap();
    c.insert_one(doc! { "_id": 1, "v": 7 })
        .session(&mut session)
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
    let mut session = h.client.start_session().await.unwrap();
    session.start_transaction().await.unwrap();
    session.commit_transaction().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_and_wire_share_committed_state() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    let mut session = h.client.start_session().await.unwrap();
    session.start_transaction().await.unwrap();
    c.insert_one(doc! { "_id": 1 })
        .session(&mut session)
        .await
        .unwrap();
    assert_eq!(h.engine.count_documents("tx", "c"), None);
    session.commit_transaction().await.unwrap();
    assert_eq!(h.engine.count_documents("tx", "c"), Some(1));
}

// The remaining two cases exercise protocol edges a retryable driver would not
// normally send, so they go through the router directly.

use bson::Bson;
use kryptondb_protocol::op_msg::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 1)
}

#[test]
fn commit_without_a_transaction_is_command_failed() {
    // No txnNumber means the command is not a transaction command at all:
    // the reference answers 125, not a parse error (probed 9.0.9).
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let response = router.handle(op(doc! { "commitTransaction": 1, "$db": "tx" }));
    assert_eq!(response.body.get_i32("code"), Ok(125));
    assert_eq!(response.body.get_str("codeName"), Ok("CommandFailed"));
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
fn operation_after_commit_is_transaction_committed() {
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
    // The number committed, so a statement that names it is 256, not the
    // aborted 251 (probed 9.0.9).
    assert_eq!(late.body.get_i32("code"), Ok(256));
    assert_eq!(late.body.get_str("codeName"), Ok("TransactionCommitted"));
    assert!(late.body.get("errorLabels").is_none(), "{:?}", late.body);
}
/// A statement error aborts the transaction: later statements and the commit
/// fail, and nothing the transaction wrote is applied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn statement_error_aborts_transaction() {
    let h = harness().await;
    let db = h.client.database("tx");
    let c = db.collection::<Document>("c");
    c.insert_one(doc! { "_id": 0 }).await.unwrap();

    let mut session = h.client.start_session().await.unwrap();
    session.start_transaction().await.unwrap();
    c.insert_one(doc! { "_id": 1 })
        .session(&mut session)
        .await
        .unwrap();
    // The duplicate key is a write error, not a command error.
    assert!(c
        .insert_one(doc! { "_id": 1 })
        .session(&mut session)
        .await
        .is_err());
    // The transaction is aborted, so the next statement fails ...
    assert!(c
        .insert_one(doc! { "_id": 2 })
        .session(&mut session)
        .await
        .is_err());
    // ... and the commit fails without applying anything.
    assert!(session.commit_transaction().await.is_err());

    let mut ids: Vec<i32> = c
        .find(doc! {})
        .await
        .unwrap()
        .map(|d| d.unwrap().get_i32("_id").unwrap())
        .collect::<Vec<_>>()
        .await;
    ids.sort();
    assert_eq!(ids, vec![0], "only the pre-error state may survive");

    // A driver retry starts the next transaction after the aborted one.
    session.start_transaction().await.unwrap();
    c.insert_one(doc! { "_id": 3 })
        .session(&mut session)
        .await
        .unwrap();
    session.commit_transaction().await.unwrap();
    assert_eq!(c.count_documents(doc! {}).await.unwrap(), 2);
}

/// DDL and administrative commands, and $out/$merge, cannot run inside a
/// transaction: mongod answers 263 (OperationNotSupportedInTransaction) and
/// aborts the transaction. Creating a collection IS allowed; creating an index
/// is allowed only where a transaction may build one (see the test below).
#[test]
fn ddl_and_admin_commands_are_refused_in_a_transaction() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let lsid = doc! { "id": Bson::String("s1".into()) };
    let seed = router.handle(op(doc! {
        "insert": "c", "documents": [{ "_id": 1 }], "$db": "tx",
    }));
    assert_eq!(seed.body.get_f64("ok"), Ok(1.0));
    let commands = [
        doc! { "dropDatabase": 1, "$db": "tx" },
        doc! { "drop": "c", "$db": "tx" },
        doc! { "collMod": "c", "validator": {}, "$db": "tx" },
        doc! { "aggregate": "c", "pipeline": [{ "$merge": { "into": "m" } }], "cursor": {}, "$db": "tx" },
        doc! { "aggregate": "c", "pipeline": [{ "$out": "o" }], "cursor": {}, "$db": "tx" },
    ];
    for (i, command) in commands.into_iter().enumerate() {
        let n = i as i64 + 1;
        let start = router.handle(op(doc! {
            "insert": "c", "documents": [{ "_id": 100 + i as i32 }],
            "lsid": lsid.clone(), "txnNumber": n,
            "startTransaction": true, "autocommit": false, "$db": "tx",
        }));
        assert_eq!(start.body.get_f64("ok"), Ok(1.0), "{:?}", start.body);
        // A second statement so the transaction exists when the DDL runs.
        let second = router.handle(op(doc! {
            "insert": "c", "documents": [{ "_id": 200 + i as i32 }],
            "lsid": lsid.clone(), "txnNumber": n, "autocommit": false, "$db": "tx",
        }));
        assert_eq!(second.body.get_f64("ok"), Ok(1.0), "{:?}", second.body);
        let mut body = command;
        body.insert("lsid", lsid.clone());
        body.insert("txnNumber", n);
        body.insert("autocommit", false);
        let resp = router.handle(op(body));
        assert_eq!(resp.body.get_i32("code"), Ok(263), "{:?}", resp.body);
        assert_eq!(
            resp.body.get_str("codeName"),
            Ok("OperationNotSupportedInTransaction"),
            "{:?}",
            resp.body
        );
        // The error aborted the transaction: the commit cannot apply it.
        let commit = router.handle(op(doc! {
            "commitTransaction": 1, "lsid": lsid.clone(), "txnNumber": n,
            "autocommit": false, "$db": "tx",
        }));
        assert_eq!(commit.body.get_i32("code"), Ok(251), "{:?}", commit.body);
    }
    // Nothing the refused commands targeted was created or dropped.
    let left = router.handle(op(doc! { "find": "c", "$db": "tx", "filter": {} }));
    assert_eq!(
        left.body
            .get_document("cursor")
            .unwrap()
            .get_array("firstBatch")
            .unwrap()
            .len(),
        1
    );

    // Creating a collection inside a transaction is allowed, and so is an
    // index on the collection the transaction just created (it is still
    // empty). See the index-build test below for the other half of the rule.
    let start = router.handle(op(doc! {
        "insert": "c", "documents": [{ "_id": 300 }],
        "lsid": lsid.clone(), "txnNumber": 99, "startTransaction": true,
        "autocommit": false, "$db": "tx",
    }));
    assert_eq!(start.body.get_f64("ok"), Ok(1.0));
    let created = router.handle(op(doc! {
        "create": "newc", "lsid": lsid.clone(), "txnNumber": 99,
        "autocommit": false, "$db": "tx",
    }));
    assert_eq!(created.body.get_f64("ok"), Ok(1.0), "{:?}", created.body);
    let indexed = router.handle(op(doc! {
        "createIndexes": "newc", "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
        "lsid": lsid.clone(), "txnNumber": 99, "autocommit": false, "$db": "tx",
    }));
    assert_eq!(indexed.body.get_f64("ok"), Ok(1.0), "{:?}", indexed.body);
    let commit = router.handle(op(doc! {
        "commitTransaction": 1, "lsid": lsid, "txnNumber": 99,
        "autocommit": false, "$db": "tx",
    }));
    assert_eq!(commit.body.get_f64("ok"), Ok(1.0), "{:?}", commit.body);
    let indexes = router.handle(op(doc! { "listIndexes": "newc", "$db": "tx" }));
    assert!(
        indexes
            .body
            .get_document("cursor")
            .unwrap()
            .get_array("firstBatch")
            .unwrap()
            .iter()
            .any(|i| i.as_document().and_then(|d| d.get_str("name").ok()) == Some("a_1")),
        "{:?}",
        indexes.body
    );
}

/// `createIndexes` inside a transaction is allowed only on a collection the
/// transaction itself created, and only while that collection is empty
/// (probed 9.0.9). An index build on a pre-existing collection answers 263 and
/// aborts the transaction, so the commit applies nothing.
#[test]
fn create_index_in_transaction_needs_a_collection_the_transaction_created() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let lsid = doc! { "id": Bson::String("s1".into()) };

    // A pre-existing collection with documents, and a pre-existing EMPTY one:
    // both refuse, so the distinction is the collection's existence, not its
    // contents.
    let seed = router.handle(op(doc! {
        "insert": "pre", "documents": [{ "_id": 1, "a": 1 }, { "_id": 2, "a": 2 }],
        "$db": "tx",
    }));
    assert_eq!(seed.body.get_f64("ok"), Ok(1.0));
    let seed = router.handle(op(doc! { "create": "preempty", "$db": "tx" }));
    assert_eq!(seed.body.get_f64("ok"), Ok(1.0));

    for (number, target) in [(1_i64, "pre"), (2_i64, "preempty")] {
        let start = router.handle(op(doc! {
            "createIndexes": target, "indexes": [{ "key": { "a": 1 }, "name": "txn_i" }],
            "lsid": lsid.clone(), "txnNumber": number,
            "startTransaction": true, "autocommit": false, "$db": "tx",
        }));
        assert_eq!(resp_code(&start), 263, "{:?}", start.body);
        assert_eq!(
            start.body.get_str("codeName"),
            Ok("OperationNotSupportedInTransaction"),
            "{:?}",
            start.body
        );
        let commit = router.handle(op(doc! {
            "commitTransaction": 1, "lsid": lsid.clone(), "txnNumber": number,
            "autocommit": false, "$db": "tx",
        }));
        assert_eq!(commit.body.get_i32("code"), Ok(251), "{:?}", commit.body);
    }
    // The refused builds left no index behind on either collection.
    let listed = router.handle(op(doc! { "listIndexes": "pre", "$db": "tx" }));
    let names = index_names(&listed.body);
    assert_eq!(names, vec!["_id_".to_string()], "{:?}", listed.body);
    let listed = router.handle(op(doc! { "listIndexes": "preempty", "$db": "tx" }));
    assert_eq!(index_names(&listed.body), vec!["_id_".to_string()]);

    // A collection the transaction creates may take an index while it is
    // empty; the commit publishes both.
    let start = router.handle(op(doc! {
        "create": "fresh", "lsid": lsid.clone(), "txnNumber": 3_i64,
        "startTransaction": true, "autocommit": false, "$db": "tx",
    }));
    assert_eq!(start.body.get_f64("ok"), Ok(1.0), "{:?}", start.body);
    let built = router.handle(op(doc! {
        "createIndexes": "fresh", "indexes": [{ "key": { "a": 1 }, "name": "fresh_i" }],
        "lsid": lsid.clone(), "txnNumber": 3_i64, "autocommit": false, "$db": "tx",
    }));
    assert_eq!(built.body.get_f64("ok"), Ok(1.0), "{:?}", built.body);
    assert_eq!(
        built.body.get_bool("createdCollectionAutomatically"),
        Ok(true)
    );
    let commit = router.handle(op(doc! {
        "commitTransaction": 1, "lsid": lsid.clone(), "txnNumber": 3_i64,
        "autocommit": false, "$db": "tx",
    }));
    assert_eq!(commit.body.get_f64("ok"), Ok(1.0), "{:?}", commit.body);
    let listed = router.handle(op(doc! { "listIndexes": "fresh", "$db": "tx" }));
    assert_eq!(
        index_names(&listed.body),
        vec!["_id_".to_string(), "fresh_i".to_string()],
        "{:?}",
        listed.body
    );

    // A collection the transaction created and then filled refuses, and the
    // document the transaction wrote does not survive the abort.
    let start = router.handle(op(doc! {
        "create": "filled", "lsid": lsid.clone(), "txnNumber": 4_i64,
        "startTransaction": true, "autocommit": false, "$db": "tx",
    }));
    assert_eq!(start.body.get_f64("ok"), Ok(1.0));
    let inserted = router.handle(op(doc! {
        "insert": "filled", "documents": [{ "_id": 1 }],
        "lsid": lsid.clone(), "txnNumber": 4_i64, "autocommit": false, "$db": "tx",
    }));
    assert_eq!(inserted.body.get_f64("ok"), Ok(1.0), "{:?}", inserted.body);
    let refused = router.handle(op(doc! {
        "createIndexes": "filled", "indexes": [{ "key": { "a": 1 }, "name": "filled_i" }],
        "lsid": lsid.clone(), "txnNumber": 4_i64, "autocommit": false, "$db": "tx",
    }));
    assert_eq!(resp_code(&refused), 263, "{:?}", refused.body);
    let commit = router.handle(op(doc! {
        "commitTransaction": 1, "lsid": lsid.clone(), "txnNumber": 4_i64,
        "autocommit": false, "$db": "tx",
    }));
    assert_eq!(commit.body.get_i32("code"), Ok(251), "{:?}", commit.body);
    let listed = router.handle(op(doc! { "listCollections": 1, "$db": "tx" }));
    assert!(
        !collections_named(&listed.body).contains(&"filled".to_string()),
        "an aborted transaction publishes no collection: {:?}",
        listed.body
    );

    // The commands a real client retries stay no-ops: a createIndexes naming
    // indexes that already exist creates nothing, so it is allowed.
    let seed = router.handle(op(doc! {
        "createIndexes": "pre", "indexes": [{ "key": { "b": 1 }, "name": "b_1" }],
        "$db": "tx",
    }));
    assert_eq!(seed.body.get_f64("ok"), Ok(1.0), "{:?}", seed.body);
    let noop = router.handle(op(doc! {
        "createIndexes": "pre", "indexes": [{ "key": { "b": 1 }, "name": "b_1" }],
        "lsid": lsid.clone(), "txnNumber": 5_i64,
        "startTransaction": true, "autocommit": false, "$db": "tx",
    }));
    assert_eq!(noop.body.get_f64("ok"), Ok(1.0), "{:?}", noop.body);
    assert_eq!(noop.body.get_str("note"), Ok("all indexes already exist"));
}

fn resp_code(resp: &kryptondb_protocol::op_msg::OpMsg) -> i32 {
    resp.body.get_i32("code").unwrap_or_default()
}

fn index_names(body: &Document) -> Vec<String> {
    body.get_document("cursor")
        .and_then(|c| c.get_array("firstBatch"))
        .map(|batch| {
            batch
                .iter()
                .filter_map(|v| v.as_document())
                .filter_map(|d| d.get_str("name").ok())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn collections_named(body: &Document) -> Vec<String> {
    body.get_document("cursor")
        .and_then(|c| c.get_array("firstBatch"))
        .map(|batch| {
            batch
                .iter()
                .filter_map(|v| v.as_document())
                .filter_map(|d| d.get_str("name").ok())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}
