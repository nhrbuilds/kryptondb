//! The process/admin command surface added last, pinned to mongod 8.3.9
//! probes: `fsync`/`fsyncUnlock` (including the blocking write lock),
//! `planCache*`, `setQuerySettings`/`removeQuerySettings`, the cluster
//! parameter commands and the remaining one-shot admin commands.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;
use std::time::Duration;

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

fn msg(body: &Document) -> String {
    body.get_str("errmsg").unwrap_or("").to_string()
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1 }])
        .unwrap();
    Router::new(e)
}

#[test]
fn list_commands_lists_the_new_surface() {
    let r = router();
    let commands = call(&r, doc! { "listCommands": 1, "$db": "admin" });
    let commands = commands.get_document("commands").unwrap();
    for name in [
        "fsync",
        "fsyncUnlock",
        "dropConnections",
        "logRotate",
        "rotateCertificates",
        "autoCompact",
        "setUserWriteBlockMode",
        "getClusterParameter",
        "setClusterParameter",
        "planCacheClear",
        "planCacheClearFilters",
        "planCacheListFilters",
        "planCacheSetFilter",
        "setQuerySettings",
        "removeQuerySettings",
        "features",
        "dbCheck",
        "getDatabaseVersion",
        "configureQueryAnalyzer",
    ] {
        assert!(commands.contains_key(name), "missing {name}");
    }
}

// --------------------------------------------------------------- fsync ----

#[test]
fn fsync_lock_and_unlock_match_mongod() {
    let r = router();
    let resp = call(&r, doc! { "fsync": 1, "lock": true, "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    assert_eq!(resp.get_i64("lockCount").unwrap(), 1);
    assert_eq!(
        resp.get_str("info").unwrap(),
        "now locked against writes, use db.fsyncUnlock() to unlock"
    );
    assert_eq!(
        resp.get_str("seeAlso").unwrap(),
        "http://dochub.mongodb.org/core/fsynccommand"
    );

    // A numeric lock is accepted too (probed).
    let resp = call(&r, doc! { "fsync": 1, "lock": 1, "$db": "admin" });
    assert_eq!(resp.get_i64("lockCount").unwrap(), 2);

    let resp = call(&r, doc! { "fsyncUnlock": 1, "$db": "admin" });
    assert_eq!(resp.get_i64("lockCount").unwrap(), 1);
    assert_eq!(resp.get_str("info").unwrap(), "fsyncUnlock completed");
    let resp = call(&r, doc! { "fsyncUnlock": 1, "$db": "admin" });
    assert_eq!(resp.get_i64("lockCount").unwrap(), 0);

    let resp = call(&r, doc! { "fsyncUnlock": 1, "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(code(&resp), 20);
    assert_eq!(msg(&resp), "fsyncUnlock called when not locked");

    // No lock: a flush reply, not a lock reply.
    let resp = call(&r, doc! { "fsync": 1, "$db": "admin" });
    assert_eq!(resp.get_i64("numFiles").unwrap(), 1);
    assert!(resp.get("lockCount").is_none(), "{resp:?}");

    let resp = call(&r, doc! { "fsync": 1, "lock": "yes", "$db": "admin" });
    assert_eq!(code(&resp), 14);
    assert_eq!(
        msg(&resp),
        "BSON field 'fsync.lock' is the wrong type 'string', expected types '[bool, double, int, long, decimal]'"
    );
}

#[test]
fn fsync_lock_blocks_writes_but_not_reads() {
    let r = Arc::new(router());
    assert_eq!(
        call(&r, doc! { "fsync": 1, "lock": true, "$db": "admin" }).get_i64("lockCount"),
        Ok(1)
    );

    // A read returns while locked.
    let read = call(&r, doc! { "find": "c", "filter": {}, "$db": "t" });
    assert_eq!(read.get("ok"), Some(&Bson::Double(1.0)), "{read:?}");

    let (tx, rx) = std::sync::mpsc::channel();
    let writer = {
        let r = r.clone();
        std::thread::spawn(move || {
            let resp = r.handle(op(
                doc! { "insert": "c", "documents": [{ "_id": 2 }], "$db": "t" },
            ));
            let _ = tx.send(resp.body);
        })
    };
    let early = rx.recv_timeout(Duration::from_millis(250));
    assert!(
        early.is_err(),
        "an insert must wait while fsync-locked, got {early:?}"
    );

    let unlock = call(&r, doc! { "fsyncUnlock": 1, "$db": "admin" });
    assert_eq!(unlock.get_i64("lockCount").unwrap(), 0);
    let written = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the waiting insert must complete after unlock");
    assert_eq!(written.get("ok"), Some(&Bson::Double(1.0)), "{written:?}");
    let n = written
        .get_i64("n")
        .or_else(|_| written.get_i32("n").map(|n| n as i64))
        .unwrap();
    assert_eq!(n, 1);
    writer.join().unwrap();
    let count = call(&r, doc! { "count": "c", "$db": "t" });
    let n = count
        .get_i64("n")
        .or_else(|_| count.get_i32("n").map(|n| n as i64))
        .unwrap();
    assert_eq!(n, 2);
}

/// A write waiting on `fsync` must yield, not park the thread: on the live
/// server a blocked insert used to starve the listener (mongod keeps
/// accepting, answering `hello` and serving reads while a write waits). A
/// single-threaded runtime makes that starvation deterministic here.
#[tokio::test]
async fn fsync_locked_write_does_not_starve_the_runtime() {
    let r = Arc::new(Router::new(Arc::new(Engine::new())));
    let locked = r
        .handle_async(op(doc! { "fsync": 1, "lock": true, "$db": "admin" }))
        .await
        .body;
    assert_eq!(locked.get_i64("lockCount"), Ok(1), "{locked:?}");

    let writer = {
        let r = r.clone();
        tokio::spawn(async move {
            r.handle_async(op(
                doc! { "insert": "c", "documents": [{ "_id": 1 }], "$db": "t" },
            ))
            .await
            .body
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!writer.is_finished(), "the insert must wait while locked");

    // The runtime is still able to run other work while the write waits.
    let hello = r
        .handle_async(op(doc! { "hello": 1, "$db": "admin" }))
        .await
        .body;
    assert_eq!(hello.get("ok"), Some(&Bson::Double(1.0)), "{hello:?}");

    let read = r
        .handle_async(op(doc! { "count": "c", "$db": "t" }))
        .await
        .body;
    assert_eq!(read.get("ok"), Some(&Bson::Double(1.0)), "{read:?}");

    let unlock = r
        .handle_async(op(doc! { "fsyncUnlock": 1, "$db": "admin" }))
        .await
        .body;
    assert_eq!(unlock.get_i64("lockCount"), Ok(0), "{unlock:?}");

    let written = writer
        .await
        .expect("the waiting insert must complete after unlock");
    assert_eq!(written.get("ok"), Some(&Bson::Double(1.0)), "{written:?}");
    let n = written
        .get_i64("n")
        .or_else(|_| written.get_i32("n").map(|n| n as i64))
        .unwrap();
    assert_eq!(n, 1, "{written:?}");
}

// ---------------------------------------------------------- plan cache ----

#[test]
fn plan_cache_filters_round_trip_and_errors() {
    let r = router();
    let resp = call(
        &r,
        doc! {
            "planCacheSetFilter": "c", "query": { "a": 1 },
            "indexes": [{ "a": 1 }], "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");

    let resp = call(&r, doc! { "planCacheListFilters": "c", "$db": "t" });
    let filters = resp.get_array("filters").unwrap();
    assert_eq!(filters.len(), 1, "{resp:?}");
    let filter = filters[0].as_document().unwrap();
    assert_eq!(
        filter.get_document("query").unwrap().get_i32("a").unwrap(),
        1
    );
    assert!(filter.get_document("sort").unwrap().is_empty());
    assert!(filter.get_document("projection").unwrap().is_empty());
    assert_eq!(filter.get_array("indexes").unwrap().len(), 1);

    // Clearing one entry by query empties the list.
    let resp = call(
        &r,
        doc! { "planCacheClearFilters": "c", "query": { "a": 1 }, "$db": "t" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    let resp = call(&r, doc! { "planCacheListFilters": "c", "$db": "t" });
    assert!(resp.get_array("filters").unwrap().is_empty());

    // Errors, in mongod's exact text.
    let resp = call(
        &r,
        doc! {
            "planCacheSetFilter": "nope", "query": { "a": 1 },
            "indexes": [{ "a": 1 }], "$db": "t",
        },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "no such collection")
    );

    let resp = call(
        &r,
        doc! { "planCacheSetFilter": "c", "indexes": [{ "a": 1 }], "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "required field query missing")
    );

    let resp = call(
        &r,
        doc! { "planCacheSetFilter": "c", "query": 1, "indexes": [{ "a": 1 }], "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "required field query must be an object")
    );

    let resp = call(
        &r,
        doc! { "planCacheSetFilter": "c", "query": { "a": 1 }, "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "required field indexes missing")
    );

    let resp = call(
        &r,
        doc! { "planCacheSetFilter": "c", "query": { "a": 1 }, "indexes": 1, "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "required field indexes must be an array")
    );

    let resp = call(
        &r,
        doc! { "planCacheSetFilter": "c", "query": { "a": 1 }, "indexes": [], "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "required field indexes must contain at least one index")
    );

    let resp = call(
        &r,
        doc! { "planCacheSetFilter": "c", "query": { "a": 1 }, "indexes": [1], "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "each item in indexes must be an object or string")
    );

    // Unknown namespaces are fine for list/clear and for planCacheClear.
    for cmd in [
        "planCacheListFilters",
        "planCacheClearFilters",
        "planCacheClear",
    ] {
        let resp = call(&r, doc! { cmd: "zzz", "$db": "t" });
        assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{cmd}: {resp:?}");
    }
}

// ------------------------------------------------------- query settings ----

#[test]
fn query_settings_commands_match_the_probed_832_replies() {
    let r = router();
    let resp = call(
        &r,
        doc! { "setQuerySettings": "c", "settings": [{ "query": { "a": 1 } }], "$db": "t" },
    );
    assert_eq!(code(&resp), 14);
    assert_eq!(
        msg(&resp),
        "BSON field 'setQuerySettings.settings' is the wrong type 'array', expected type 'object'"
    );

    let resp = call(&r, doc! { "setQuerySettings": "c", "$db": "t" });
    assert_eq!(code(&resp), 40414);
    assert_eq!(
        msg(&resp),
        "BSON field 'setQuerySettings.settings' is missing but a required field"
    );

    // The hash is parsed the way mongod parses it (probed 8.3.9 and
    // 9.0.8): the LENGTH first -- a hash that is not 32 bytes is the
    // code 16 -- and only then the hex-ness.
    let resp = call(
        &r,
        doc! { "setQuerySettings": "c", "settings": { "query": "ab".repeat(32) }, "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "Hash input is not a hex string")
    );
    let resp = call(
        &r,
        doc! { "setQuerySettings": "z".repeat(64), "settings": { "query": "ab".repeat(32) }, "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "Hash input is not a hex string")
    );

    let resp = call(
        &r,
        doc! { "removeQuerySettings": "c", "settings": {}, "$db": "t" },
    );
    assert_eq!(code(&resp), 40415);
    assert_eq!(
        msg(&resp),
        "BSON field 'removeQuerySettings.settings' is an unknown field."
    );
    let resp = call(
        &r,
        doc! { "removeQuerySettings": "c", "query": {}, "$db": "t" },
    );
    assert_eq!(code(&resp), 40415);
    assert_eq!(
        msg(&resp),
        "BSON field 'removeQuerySettings.query' is an unknown field."
    );
    let resp = call(&r, doc! { "removeQuerySettings": "c", "$db": "t" });
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (2, "Hash input is not a hex string")
    );
    let resp = call(&r, doc! { "removeQuerySettings": "aabbccdd", "$db": "t" });
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (16, "Unsupported SHA256Block hash length: 4")
    );
    // And the command refuses a standalone, the way mongod refuses it.
    let resp = call(
        &r,
        doc! { "removeQuerySettings": "a".repeat(64), "$db": "t" },
    );
    assert_eq!(
        (code(&resp), msg(&resp).as_str()),
        (
            20,
            "removeQuerySettings can only run on replica sets or sharded clusters"
        )
    );
}

// ------------------------------------------------ cluster parameters ------

#[test]
fn cluster_parameter_commands_report_unknown_parameters() {
    let r = router();
    let resp = call(
        &r,
        doc! { "getClusterParameter": "featureFlagX", "$db": "admin" },
    );
    assert_eq!(code(&resp), 4);
    assert_eq!(msg(&resp), "Unknown server parameter: featureFlagX");

    let resp = call(&r, doc! { "getClusterParameter": [], "$db": "admin" });
    assert_eq!(code(&resp), 2);
    assert_eq!(
        msg(&resp),
        "Must supply at least one cluster server parameter name to getClusterParameter"
    );

    let resp = call(&r, doc! { "getClusterParameter": 1, "$db": "admin" });
    assert_eq!(code(&resp), 14);
    assert_eq!(
        msg(&resp),
        "BSON field 'getClusterParameter.getClusterParameter' is the wrong type 'int', expected types '[string]'"
    );

    let resp = call(
        &r,
        doc! { "setClusterParameter": { "a": 1 }, "$db": "admin" },
    );
    assert_eq!(code(&resp), 4);
    assert_eq!(msg(&resp), "Unknown server parameter: a");

    let resp = call(&r, doc! { "setClusterParameter": 1, "$db": "admin" });
    assert_eq!(code(&resp), 14);
    assert_eq!(
        msg(&resp),
        "BSON field 'setClusterParameter.setClusterParameter' is the wrong type 'int', expected type 'object'"
    );
}

// ------------------------------------------------- one-shot admin --------

#[test]
fn remaining_admin_commands_match_probed_replies() {
    let r = router();
    for cmd in ["logRotate", "rotateCertificates"] {
        let resp = call(&r, doc! { cmd: 1, "$db": "admin" });
        assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{cmd}: {resp:?}");
    }
    let resp = call(&r, doc! { "logRotate": "server", "$db": "admin" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    let resp = call(&r, doc! { "logRotate": "bogus", "$db": "admin" });
    assert_eq!(code(&resp), 4);
    assert_eq!(msg(&resp), "Log rotation failed due to one or more errors");

    let resp = call(
        &r,
        doc! { "dropConnections": 1, "hostAndPort": [], "$db": "admin" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    let resp = call(&r, doc! { "dropConnections": 1, "$db": "admin" });
    assert_eq!(code(&resp), 40414);
    assert_eq!(
        msg(&resp),
        "BSON field 'dropConnections.hostAndPort' is missing but a required field"
    );
    let resp = call(
        &r,
        doc! { "dropConnections": 1, "hostAndPort": "x", "$db": "admin" },
    );
    assert_eq!(code(&resp), 14);
    assert_eq!(
        msg(&resp),
        "BSON field 'dropConnections.hostAndPort' is the wrong type 'string', expected type 'array'"
    );
    let resp = call(
        &r,
        doc! { "dropConnections": 1, "hostAndPort": [1], "$db": "admin" },
    );
    assert_eq!(code(&resp), 14);
    assert_eq!(
        msg(&resp),
        "BSON field 'dropConnections.hostAndPort.0' is the wrong type 'int', expected type 'string'"
    );

    for value in [Bson::Boolean(true), Bson::Boolean(false)] {
        let resp = call(&r, doc! { "autoCompact": value, "$db": "admin" });
        assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    }
    let resp = call(&r, doc! { "autoCompact": "yes", "$db": "admin" });
    assert_eq!(code(&resp), 14);
    assert_eq!(
        msg(&resp),
        "BSON field 'autoCompact.autoCompact' is the wrong type 'string', expected type 'bool'"
    );

    let resp = call(
        &r,
        doc! { "setUserWriteBlockMode": 1, "global": true, "$db": "admin" },
    );
    assert_eq!(code(&resp), 20);
    assert_eq!(
        msg(&resp),
        "setUserWriteBlockMode cannot be run on standalones"
    );
    let resp = call(&r, doc! { "setUserWriteBlockMode": 1, "$db": "admin" });
    assert_eq!(code(&resp), 40414);
    assert_eq!(
        msg(&resp),
        "BSON field 'setUserWriteBlockMode.global' is missing but a required field"
    );
    let resp = call(
        &r,
        doc! { "setUserWriteBlockMode": 1, "global": "yes", "$db": "admin" },
    );
    assert_eq!(code(&resp), 14);
    assert_eq!(
        msg(&resp),
        "BSON field 'setUserWriteBlockMode.global' is the wrong type 'string', expected type 'bool'"
    );
}
