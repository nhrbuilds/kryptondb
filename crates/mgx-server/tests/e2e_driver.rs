//! E2E with official Rust mongodb driver over TCP.

use std::sync::Arc;

use bson::doc;
use futures::StreamExt;
use mongodb::change_stream::event::OperationType;

#[tokio::test]
async fn e2e_official_driver() {
    let engine = Arc::new(mgx_core::Engine::new());

    // Pick ephemeral port
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let eng2 = engine.clone();
    let srv = tokio::spawn(async move {
        mgx_server::run_server(eng2, Some(addr), None).await;
    });

    // Tiny sleep for bind
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let uri = format!("mongodb://127.0.0.1:{}/", addr.port());
    let client = mongodb::Client::with_uri_str(&uri).await.expect("client");
    let db = client.database("test");

    let docs: Vec<_> = (0..5)
        .map(|i| doc! { "i": i, "name": format!("u{}", i) })
        .collect();
    db.collection::<bson::Document>("users")
        .insert_many(docs, None)
        .await
        .expect("insert_many");

    let found = db
        .collection::<bson::Document>("users")
        .find_one(doc! { "i": 2 }, None)
        .await
        .expect("find_one")
        .expect("found");
    assert_eq!(found.get_str("name").unwrap(), "u2");

    // forkDatabase via run_command must succeed
    let res = db
        .run_command(doc! { "forkDatabase": "test", "as": "agent_run_42" }, None)
        .await
        .expect("fork");
    assert_eq!(res.get_f64("ok").unwrap(), 1.0);
    assert!(res.get_bool("forked").unwrap());

    // branch is readable
    let branch_db = client.database("agent_run_42");
    let c = branch_db
        .collection::<bson::Document>("users")
        .count_documents(doc! {}, None)
        .await
        .expect("count");
    assert_eq!(c, 5);

    // findAndModify round-trip through the driver.
    let fam = db
        .run_command(
            doc! {
                "findAndModify": "users",
                "query": { "i": 3 },
                "update": { "$set": { "name": "updated" }, "$inc": { "i": 0 } },
                "new": true,
            },
            None,
        )
        .await
        .expect("findAndModify");
    assert_eq!(fam.get_f64("ok").unwrap(), 1.0);
    assert_eq!(
        fam.get_document("value").unwrap().get_str("name").unwrap(),
        "updated"
    );
    assert_eq!(
        fam.get_document("lastErrorObject")
            .unwrap()
            .get_i32("n")
            .unwrap(),
        1
    );

    // Cursor pagination: >101 docs must all come back through getMore, which
    // exercises the server-wide cursor store across pooled connections.
    let bulk: Vec<_> = (0..250).map(|i| doc! { "bulk": i }).collect();
    let bulk_coll = db.collection::<bson::Document>("bulk");
    bulk_coll
        .insert_many(bulk, None)
        .await
        .expect("bulk insert");
    let all: Vec<_> = bulk_coll
        .find(doc! {}, None)
        .await
        .expect("bulk find")
        .collect()
        .await;
    assert_eq!(all.len(), 250, "find must paginate through getMore");

    // Change stream: events after the cursor opens arrive over getMore.
    let mut stream = db
        .collection::<bson::Document>("users")
        .watch(None, None)
        .await
        .expect("watch");
    db.collection::<bson::Document>("users")
        .insert_one(doc! { "i": 99, "name": "watched" }, None)
        .await
        .expect("insert watched");
    let event = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .expect("change stream timed out")
        .expect("stream ended")
        .expect("change stream error");
    assert_eq!(event.operation_type, OperationType::Insert);
    assert_eq!(
        event
            .full_document
            .as_ref()
            .unwrap()
            .get_str("name")
            .unwrap(),
        "watched"
    );

    srv.abort();
}
