//! Branch lifecycle: mint on connect, per-branch memory ceilings, pinning, and
//! activity-extended TTL, the behaviors that make a branch usable for a
//! disposable test, CI, or agent session.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn seed_template() -> (Arc<Engine>, Router) {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1, "name": "a" }])
        .unwrap();
    let router = Router::new(engine.clone());
    (engine, router)
}

#[test]
fn connecting_to_template_token_mints_a_branch() {
    let (engine, router) = seed_template();

    // First command aimed at app__tok123: the branch is minted from `app`.
    let resp = router.handle(op(doc! { "find": "users", "$db": "app__tok123" }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let batch = match resp.body.get_document("cursor").unwrap().get("firstBatch") {
        Some(Bson::Array(a)) => a.clone(),
        _ => vec![],
    };
    assert_eq!(
        batch.len(),
        1,
        "the branch must start as a copy of the template"
    );

    // The minted database exists with the template's data.
    assert_eq!(
        engine.count_documents("app__tok123", "users"),
        Some(1),
        "mint-on-connect must fork the template"
    );
    // The template itself is untouched.
    assert_eq!(engine.count_documents("app", "users"), Some(1));

    // Writing in the branch diverges only the branch.
    router.handle(op(
        doc! { "insert": "users", "documents": [{ "_id": 2 }], "$db": "app__tok123" },
    ));
    assert_eq!(engine.count_documents("app", "users"), Some(1));
    assert_eq!(engine.count_documents("app__tok123", "users"), Some(2));
}

#[test]
fn reconnecting_to_a_minted_branch_is_idempotent() {
    let (engine, router) = seed_template();
    router.handle(op(
        doc! { "insert": "users", "documents": [{ "_id": 9 }], "$db": "app__abc" },
    ));
    assert_eq!(engine.count_documents("app__abc", "users"), Some(2));

    // A second "connection" to the same name must NOT re-fork (which would
    // wipe the divergence).
    let resp = router.handle(op(doc! { "find": "users", "$db": "app__abc" }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    assert_eq!(engine.count_documents("app__abc", "users"), Some(2));
}

#[test]
fn names_without_a_live_template_do_not_mint() {
    let (engine, router) = seed_template();
    // No database called `nowhere` exists: nowhere__x is an ordinary db.
    router.handle(op(
        doc! { "insert": "c", "documents": [{ "_id": 1 }], "$db": "nowhere__x" },
    ));
    // It must exist as a plain database: created by the insert, no mint TTL.
    assert!(
        engine.ttl_deadline("nowhere__x").is_none(),
        "a database without a template must not carry a mint TTL"
    );
}

#[test]
fn pinning_protects_a_branch_from_ttl_reaping() {
    let engine = Engine::new();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    engine
        .fork_database_with_ttl(
            "app",
            "app__keep",
            Some(std::time::Duration::from_millis(50)),
        )
        .unwrap();
    engine
        .fork_database_with_ttl(
            "app",
            "app__gone",
            Some(std::time::Duration::from_millis(50)),
        )
        .unwrap();
    assert!(engine.pin_database("app__keep").unwrap());

    std::thread::sleep(std::time::Duration::from_millis(80));
    let dropped = engine.reap_expired_ttl();
    assert_eq!(
        dropped,
        vec!["app__gone".to_string()],
        "only the unpinned branch drops"
    );
    assert!(
        engine.list_databases().contains(&"app__keep".to_string()),
        "pinned branch survives"
    );
    assert!(engine.is_pinned("app__keep"));

    // Unpinning lets the next reap take it.
    assert!(engine.unpin_database("app__keep").unwrap());
    let dropped = engine.reap_expired_ttl();
    assert_eq!(dropped, vec!["app__keep".to_string()]);
}

#[test]
fn activity_extends_a_branch_ttl() {
    let engine = Engine::new();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    let ttl = std::time::Duration::from_millis(300);
    engine
        .fork_database_with_ttl("app", "app__live", Some(ttl))
        .unwrap();
    let before = engine.ttl_deadline("app__live").unwrap();

    std::thread::sleep(std::time::Duration::from_millis(40));
    // Any engine work on the branch extends its deadline.
    engine
        .insert_documents("app__live", "users", vec![doc! { "_id": 2 }])
        .unwrap();
    let after = engine.ttl_deadline("app__live").unwrap();
    assert!(after > before, "activity must extend the deadline");
}

#[test]
fn a_minted_branch_enforces_its_own_memory_ceiling() {
    let engine = Engine::with_all_limits(0, 0, 0);
    engine
        .insert_documents(
            "app",
            "blob",
            vec![doc! { "_id": 1, "pad": "z".repeat(1000) }],
        )
        .unwrap();
    // The session's allowance rides on the mint: 4 KB for the branch.
    let minted = engine
        .mint_from_template("app__small", std::time::Duration::from_secs(3600), 4_096)
        .unwrap();
    assert!(minted, "the branch mints");

    // Fitting write: fine.
    engine
        .insert_documents(
            "app__small",
            "blob",
            vec![doc! { "_id": 2, "pad": "z".repeat(500) }],
        )
        .unwrap();
    // Exceeding the branch ceiling fails while the engine stays healthy and
    // the template is unaffected.
    let err = engine
        .insert_documents(
            "app__small",
            "blob",
            vec![doc! { "_id": 3, "pad": "z".repeat(100_000) }],
        )
        .unwrap_err();
    assert!(
        matches!(err, kryptondb_core::EngineError::OutOfMemory(_)),
        "branch ceiling must reject the write, got {err:?}"
    );
    assert_eq!(engine.count_documents("app__small", "blob"), Some(2));
    assert_eq!(engine.count_documents("app", "blob"), Some(1));
}
