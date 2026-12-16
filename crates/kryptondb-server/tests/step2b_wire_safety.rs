//! Wire-level safety nets added in v1.2.0 step 2B: the cursor store refuses
//! at its cap instead of evicting a live cursor, and the session table has a
//! bound too.
//!
//! The store's old policy evicted its OLDEST cursor to make room, so a client
//! paginating a collection could have its iterator closed by an unrelated
//! client opening a cursor. The failure was silent: the victim's next
//! `getMore` answered CursorNotFound, halfway through its results.

use std::sync::Arc;
use std::time::Duration;

use bson::{doc, Bson};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: bson::Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_capped(max_cursors: usize) -> Router {
    let engine = Engine::new();
    engine
        .insert_documents(
            "t",
            "c",
            (1..=5).map(|i| doc! { "_id": i, "n": i }).collect(),
        )
        .unwrap();
    Router::with_limits(Arc::new(engine), Duration::from_secs(600), max_cursors)
}

fn cursor_id(body: &bson::Document) -> i64 {
    body.get_document("cursor")
        .ok()
        .and_then(|c| c.get_i64("id").ok())
        .unwrap_or(i64::MIN)
}

/// A find that needs a cursor is refused (10600) once the store is full, and
/// the cursors already open keep serving.
#[test]
fn cursor_cap_refuses_and_leaves_open_cursors_alone() {
    let router = router_capped(2);
    let find = doc! { "find": "c", "batchSize": 1_i32, "$db": "t" };

    let first = router.handle(op(find.clone())).body;
    assert_eq!(first.get_f64("ok").unwrap(), 1.0, "{first:?}");
    let first_id = cursor_id(&first);
    assert_ne!(
        first_id, 0,
        "the first batch must leave a cursor: {first:?}"
    );

    let second = router.handle(op(find.clone())).body;
    let second_id = cursor_id(&second);
    assert_ne!(second_id, 0, "{second:?}");

    let third = router.handle(op(find)).body;
    assert_eq!(third.get_f64("ok").unwrap(), 0.0, "{third:?}");
    assert_eq!(third.get_i32("code").unwrap(), 10600, "{third:?}");
    assert_eq!(third.get_str("codeName").unwrap(), "CursorLimitExceeded");

    // The refusal changed nothing: both cursors still drain in full.
    let more = doc! { "getMore": Bson::Int64(first_id), "collection": "c", "$db": "t" };
    let page = router.handle(op(more)).body;
    assert_eq!(page.get_f64("ok").unwrap(), 1.0, "{page:?}");
    assert_eq!(
        page.get_document("cursor")
            .unwrap()
            .get_array("nextBatch")
            .unwrap()
            .len(),
        4,
        "the surviving cursor must still hold the rest of its find: {page:?}"
    );

    let total: i64 = 5 * 2; // two open cursors over a five-document collection
    let mut seen = 0i64;
    let mut replies = vec![first, page, second];
    loop {
        let body = replies.remove(0);
        if let Ok(cursor) = body.get_document("cursor") {
            let batch = cursor
                .get_array("firstBatch")
                .or_else(|_| cursor.get_array("nextBatch"));
            if let Ok(batch) = batch {
                seen += batch.len() as i64;
            }
            let id = cursor.get_i64("id").unwrap_or(0);
            if id != 0 {
                replies.push(
                    router
                        .handle(op(
                            doc! { "getMore": Bson::Int64(id), "collection": "c", "$db": "t" },
                        ))
                        .body,
                );
            }
        }
        if replies.is_empty() {
            break;
        }
    }
    assert_eq!(
        seen, total,
        "the refused find must not have cost any results"
    );
}

/// The aggregate lane refuses the same way: one refusal path, every command.
#[test]
fn aggregate_cursor_cap_refuses_too() {
    let router = router_capped(1);
    let agg = doc! {
        "aggregate": "c",
        "pipeline": [{ "$match": {} }],
        "cursor": { "batchSize": 1_i32 },
        "$db": "t",
    };
    let first = router.handle(op(agg.clone())).body;
    assert_ne!(cursor_id(&first), 0, "{first:?}");

    let second = router.handle(op(agg)).body;
    assert_eq!(second.get_i32("code").unwrap(), 10600, "{second:?}");
    assert_eq!(second.get_f64("ok").unwrap(), 0.0, "{second:?}");
}

/// A `$changeStream` is a cursor too, so a full store refuses the open rather
/// than silently killing somebody's watch.
#[test]
fn change_stream_cap_refuses() {
    let router = router_capped(1);
    let find = doc! { "find": "c", "batchSize": 1_i32, "$db": "t" };
    let first = router.handle(op(find)).body;
    assert_ne!(cursor_id(&first), 0, "{first:?}");

    let watch = doc! {
        "aggregate": "c",
        "pipeline": [{ "$changeStream": {} }],
        "cursor": { "batchSize": 1_i32 },
        "$db": "t",
    };
    let refused = router.handle(op(watch)).body;
    assert_eq!(refused.get_i32("code").unwrap(), 10600, "{refused:?}");
}

/// The session table is bounded too: a client that invents thousands of
/// logical sessions must not grow it without limit. The oldest idle sessions
/// are forgotten first, and forgetting one is safe (its cursors and retry
/// cache were already reaped by the janitor path).
#[test]
fn session_table_is_bounded() {
    let engine = Engine::new();
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1_i32 }])
        .unwrap();
    let router = Router::new(Arc::new(engine)).with_session_cap(16);

    for i in 0..64 {
        let sid = format!("{i:08x}");
        let lsid = doc! { "id": Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Uuid,
            bytes: {
                let mut b = [0u8; 16];
                b[..8].copy_from_slice(sid.as_bytes());
                b.to_vec()
            },
        }) };
        let reply = router
            .handle(op(doc! {
                "find": "c", "lsid": lsid, "batchSize": 0_i32, "$db": "t",
            }))
            .body;
        assert_eq!(reply.get_f64("ok").unwrap(), 1.0, "{reply:?}");
    }
    assert!(
        router.session_count() <= router.session_activity_cap(),
        "session table grew past its cap: {} > {}",
        router.session_count(),
        router.session_activity_cap()
    );
}

/// The admin-only commands refuse a non-admin `$db` with code 13, and a
/// refused `shutdown` does NOT stop the process.
#[test]
fn admin_only_commands_refuse_other_databases() {
    let router = router_capped(16);
    // A served `fsync` takes the write lock, so keep lock:true: the
    // fsyncUnlock right after it is then a normal, successful unlock.
    for (command, body) in [
        ("listDatabases", doc! { "listDatabases": 1_i32 }),
        ("fsync", doc! { "fsync": 1_i32, "lock": true }),
        ("fsyncUnlock", doc! { "fsyncUnlock": 1_i32 }),
        ("currentOp", doc! { "currentOp": 1_i32 }),
        ("killOp", doc! { "killOp": 1_i32, "op": 1_i32 }),
    ] {
        let mut wrong = body.clone();
        wrong.insert("$db", "t");
        let refused = router.handle(op(wrong)).body;
        assert_eq!(
            refused.get_f64("ok").unwrap(),
            0.0,
            "{command} must refuse a non-admin $db: {refused:?}"
        );
        assert_eq!(
            refused.get_i32("code").unwrap(),
            13,
            "{command}: {refused:?}"
        );
        assert_eq!(refused.get_str("codeName").unwrap(), "Unauthorized");
        assert_eq!(
            refused.get_str("errmsg").unwrap(),
            format!("{command} may only be run against the admin database."),
            "the refusal must name the command"
        );

        let mut right = body;
        right.insert("$db", "admin");
        let served = router.handle(op(right)).body;
        assert_eq!(
            served.get_f64("ok").unwrap(),
            1.0,
            "{command} must run against admin: {served:?}"
        );
    }

    // `shutdown` is the sharpest case: the refusal must not stop the
    // process. Its SERVED path cannot be driven from a test at all (it
    // replies and then exits the process, which would take the test binary
    // with it), so only the refusal is asserted here.
    let refused = router
        .handle(op(doc! { "shutdown": 1_i32, "$db": "t" }))
        .body;
    assert_eq!(refused.get_i32("code").unwrap(), 13, "{refused:?}");
    assert_eq!(
        refused.get_str("errmsg").unwrap(),
        "shutdown may only be run against the admin database."
    );
}
