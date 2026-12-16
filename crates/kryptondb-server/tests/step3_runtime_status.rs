//! `runtimeStatus` reports what the runtime holds beyond document bytes: the
//! index and text-posting footprints, and the per-resource counters an
//! operator watches (cursors, sessions, connections, the open operations and
//! the stage memory budget). Every figure is a real counter, and the command
//! is advertised by `listCommands`.

use std::sync::Arc;

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn call(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

#[test]
fn runtime_status_reports_the_index_and_resource_footprints() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "t",
            "c",
            (0..50)
                .map(|i| doc! { "_id": i, "a": i % 5, "s": "text about rusty databases" })
                .collect(),
        )
        .unwrap();
    engine.create_index("t", "c", &doc! { "a": 1_i32 }).unwrap();
    engine
        .create_index("t", "c", &doc! { "s": "text" })
        .unwrap();
    let router = Router::new(engine);

    let status = call(&router, doc! { "runtimeStatus": 1, "$db": "admin" });
    // The `_id` index plus the `a` index, and the text postings: both
    // footprints are non-zero once the structures exist.
    let index_bytes = status
        .get("indexBytes")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    assert!(index_bytes > 0, "index bytes: {status:?}");
    let text_bytes = status
        .get("textPostingsBytes")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    assert!(text_bytes > 0, "text posting bytes: {status:?}");

    let resources = status
        .get("resources")
        .and_then(|v| v.as_document())
        .unwrap_or_else(|| panic!("resources block: {status:?}"));
    for key in [
        "connections",
        "activeOps",
        "cursors",
        "sessions",
        "stageMemoryLimitBytes",
    ] {
        assert!(resources.contains_key(key), "missing {key}: {resources:?}");
    }
    let cursors = resources
        .get("cursors")
        .and_then(|v| v.as_document())
        .unwrap();
    assert_eq!(cursors.get("open").and_then(|v| v.as_i64()), Some(0));
    assert!(cursors.get("max").and_then(|v| v.as_i64()).unwrap_or(0) > 0);
    assert!(
        resources
            .get("stageMemoryLimitBytes")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            > 0
    );
}

/// An open cursor shows up in the count, and killing it takes the count back
/// down: the counter tracks the store, it is not a fabrication.
#[test]
fn runtime_status_counts_open_cursors() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("t", "c", (0..20).map(|i| doc! { "_id": i }).collect())
        .unwrap();
    let router = Router::new(engine);

    let resp = call(
        &router,
        doc! { "find": "c", "batchSize": 5_i32, "$db": "t" },
    );
    let cursor = resp
        .get("cursor")
        .and_then(|v| v.as_document())
        .unwrap_or_else(|| panic!("find reply: {resp:?}"));
    let id = cursor
        .get("id")
        .and_then(|v| v.as_i64())
        .expect("cursor id");
    assert_ne!(id, 0);
    assert_eq!(router.cursor_count(), 1);

    let status = call(&router, doc! { "runtimeStatus": 1, "$db": "admin" });
    let open = status
        .get("resources")
        .and_then(|v| v.as_document())
        .and_then(|r| r.get("cursors"))
        .and_then(|v| v.as_document())
        .and_then(|c| c.get("open"))
        .and_then(|v| v.as_i64());
    assert_eq!(open, Some(1));

    let _ = call(
        &router,
        doc! { "killCursors": "c", "cursors": [Bson::Int64(id)], "$db": "t" },
    );
    assert_eq!(router.cursor_count(), 0);
}

/// `listCommands` is the advertised surface: a command it lists is dispatched,
/// and `runtimeStatus` is one of them.
#[test]
fn list_commands_advertises_runtime_status() {
    let router = Router::new(Arc::new(Engine::new()));
    let resp = call(&router, doc! { "listCommands": 1, "$db": "admin" });
    let commands = resp
        .get("commands")
        .and_then(|v| v.as_document())
        .expect("commands");
    assert!(
        commands.contains_key("runtimeStatus"),
        "runtimeStatus missing from listCommands"
    );
    // The advertised name really answers.
    let status = call(&router, doc! { "runtimeStatus": 1, "$db": "admin" });
    assert_eq!(status.get("ok"), Some(&Bson::Double(1.0)));
}
