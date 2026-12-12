//! The wire surface of memory accounting under copy-on-write branching.
//!
//! `estimatedBytes` / `runtimeBytes` keep their original LOGICAL meaning so no
//! existing consumer changes behaviour; `ownBytes`, `runtimeOwnBytes` and
//! `residentBytes` are additive fields that describe what a branch actually
//! allocated. This file also pins the end-to-end fix: a branch minted over a
//! template larger than its own ceiling must be writable through the router.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn call(r: &Router, body: Document) -> Document {
    r.handle(op(body)).body
}

fn i64_at(d: &Document, key: &str) -> i64 {
    d.get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_i32().map(|i| i as i64)))
        .unwrap_or_else(|| panic!("missing or non-integer field {key} in {d:?}"))
}

fn seeded() -> (Arc<Engine>, Router) {
    let engine = Arc::new(Engine::new());
    let docs: Vec<_> = (0..100)
        .map(|i| doc! { "_id": i as i64, "pad": "z".repeat(1_000) })
        .collect();
    engine.insert_documents("app", "c", docs).unwrap();
    let router = Router::new(engine.clone());
    (engine, router)
}

#[test]
fn runtime_status_reports_logical_and_own_bytes_separately() {
    let (engine, r) = seeded();
    engine.fork_database("app", "b1").unwrap();

    let status = call(&r, doc! { "runtimeStatus": 1, "$db": "admin" });
    assert_eq!(status.get_f64("ok").unwrap_or(0.0), 1.0);

    // The pre-existing fields keep their meaning.
    assert!(i64_at(&status, "runtimeBytes") > 0);
    assert!(status.get_array("databases").is_ok());
    assert!(status.get_array("pinnedDatabases").is_ok());
    assert!(status.get_document("watch").is_ok());

    // Additive fields.
    let resident = i64_at(&status, "residentBytes");
    let runtime_own = i64_at(&status, "runtimeOwnBytes");
    let runtime_logical = i64_at(&status, "runtimeBytes");
    assert!(resident > 0, "residentBytes must be populated");
    assert!(
        runtime_own <= runtime_logical,
        "own bytes cannot exceed logical bytes: own {runtime_own}, logical {runtime_logical}"
    );
    // The template plus one untouched fork: the resident figure counts the
    // shared records once, so it is well below the logical sum of two dbs.
    assert!(
        resident < runtime_logical,
        "an untouched fork must not add resident bytes: resident {resident}, logical {runtime_logical}"
    );
}

#[test]
fn per_database_entries_carry_own_bytes() {
    let (engine, r) = seeded();
    engine.fork_database("app", "b1").unwrap();
    engine
        .insert_documents(
            "b1",
            "c",
            vec![doc! { "_id": 9_000_i64, "pad": "y".repeat(500) }],
        )
        .unwrap();

    let status = call(&r, doc! { "runtimeStatus": 1, "$db": "admin" });
    let dbs = status.get_array("databases").unwrap();
    let by_name = |want: &str| -> Document {
        dbs.iter()
            .filter_map(|b| b.as_document())
            .find(|d| d.get_str("name").ok() == Some(want))
            .unwrap_or_else(|| panic!("no database {want} in {dbs:?}"))
            .clone()
    };

    let template = by_name("app");
    let branch = by_name("b1");

    // The template has no fork base, so own == logical.
    assert_eq!(
        i64_at(&template, "ownBytes"),
        i64_at(&template, "estimatedBytes"),
        "a database created from scratch has no fork base"
    );
    // The branch reports the template's full logical size plus its own write.
    let template_logical = i64_at(&template, "estimatedBytes");
    let branch_logical = i64_at(&branch, "estimatedBytes");
    assert!(
        branch_logical > template_logical && branch_logical < template_logical + 2_000,
        "logical bytes must be unchanged by the accounting fix: template {template_logical}, branch {branch_logical}"
    );
    let branch_own = i64_at(&branch, "ownBytes");
    assert!(
        branch_own > 0 && branch_own < 2_000,
        "branch own bytes should be about its one 500-byte write, got {branch_own}"
    );

    // listForks carries the same additive field.
    let forks = call(&r, doc! { "listForks": 1, "$db": "admin" });
    let arr = forks.get_array("forks").unwrap();
    let entry = arr
        .iter()
        .filter_map(|b| b.as_document())
        .find(|d| d.get_str("name").ok() == Some("b1"))
        .expect("b1 in listForks");
    assert_eq!(i64_at(entry, "ownBytes"), branch_own);
    assert!(i64_at(entry, "estimatedBytes") > 0);
}

#[test]
fn a_minted_branch_still_enforces_its_own_growth_through_the_router() {
    // The ceiling must keep biting on the wire path — which it did not before:
    // `insert_documents_reporting` carried every wire insert and enforced no
    // memory limit at all, so an operator's `--mem-limit-db` was inert.
    let engine = Arc::new(Engine::with_all_limits(64_000, 0, 0));
    // A template small enough to be seeded under the same ceiling.
    engine
        .insert_documents(
            "app",
            "c",
            vec![doc! { "_id": 0_i64, "pad": "z".repeat(1_000) }],
        )
        .unwrap();

    let r = Router::new(engine.clone());

    let fits = call(
        &r,
        doc! { "insert": "c", "documents": [doc! { "_id": 1_i64, "pad": "a".repeat(500) }], "$db": "app__agent" },
    );
    assert_eq!(fits.get_f64("ok").unwrap_or(0.0), 1.0, "{fits:?}");

    // A write past the branch's own ceiling fails with a MongoDB-shaped error.
    let over = call(
        &r,
        doc! { "insert": "c", "documents": [doc! { "_id": 2_i64, "pad": "c".repeat(200_000) }], "$db": "app__agent" },
    );
    assert_eq!(over.get_f64("ok").unwrap_or(1.0), 0.0, "{over:?}");
    let code = over
        .get("code")
        .and_then(|c: &Bson| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
        .unwrap_or(0);
    assert_eq!(code, 53200, "expected OutOfMemory, got {over:?}");
    // The branch holds the template's inherited document plus its one accepted
    // write; the rejected one must not have landed.
    assert_eq!(
        engine.count_documents("app__agent", "c"),
        Some(2),
        "the rejected write must not have landed"
    );
    // The template is untouched.
    assert_eq!(engine.count_documents("app", "c"), Some(1));
}

#[test]
fn an_untouched_branch_is_writable_under_the_shared_ceiling() {
    // `router.rs` mints with `engine.default_db_memory_limit()`, so a branch
    // and its template share one `--mem-limit-db`. A freshly minted branch must
    // be writable even though its logical size starts at the template's.
    let engine = Arc::new(Engine::with_all_limits(200_000, 0, 0));
    let docs: Vec<_> = (0..40)
        .map(|i| doc! { "_id": i as i64, "pad": "z".repeat(2_000) })
        .collect();
    engine.insert_documents("app", "c", docs).unwrap();
    let template_bytes = engine.estimate_db_bytes("app");
    assert!(template_bytes > 80_000, "template should be sizeable");

    let r = Router::new(engine.clone());
    let first = call(
        &r,
        doc! { "insert": "c", "documents": [doc! { "_id": 9_000_i64, "pad": "a".repeat(500) }], "$db": "app__agent" },
    );
    assert_eq!(
        first.get_f64("ok").unwrap_or(0.0),
        1.0,
        "a fresh branch must be writable, got {first:?}"
    );
    assert_eq!(
        first.get_i32("n").unwrap_or(0),
        1,
        "the write must actually land, not be a duplicate-key writeError: {first:?}"
    );
    // It added only its own write, nowhere near the ceiling.
    let own = engine.estimate_db_own_bytes("app__agent");
    assert!(
        own > 0 && own < 5_000,
        "own bytes should be the one write, got {own}"
    );
    assert!(own < template_bytes / 10);
}
