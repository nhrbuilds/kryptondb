//! Step 1 CRUD contract regressions at the wire boundary: single-document
//! update targeting, covered-find type bracketing, collation defaults and
//! statement-level collation, the delete-limit rule, large `$in` lists, the
//! `$db` requirement, `batchSize: 0`, non-object statements, conflicting
//! update paths, `bypassDocumentValidation` and `$out`'s stage-then-swap.
//!
//! Every test here failed before the fix it names.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

/// The reply body: the byte lanes hand it out as composed bytes, the parsed
/// lanes as a document.
fn reply(msg: &OpMsg) -> Document {
    match &msg.raw_body {
        Some(bytes) => bson::from_slice(bytes).expect("composed reply decodes"),
        None => msg.body.clone(),
    }
}

fn batch(resp: &Document, which: &str) -> Vec<Document> {
    resp.get("cursor")
        .and_then(|v| v.as_document())
        .and_then(|c| c.get(which))
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

fn first_batch(resp: &Document) -> Vec<Document> {
    batch(resp, "firstBatch")
}

fn cursor_id(resp: &Document) -> i64 {
    resp.get("cursor")
        .and_then(|v| v.as_document())
        .and_then(|c| c.get("id"))
        .and_then(|v| v.as_i64())
        .unwrap_or(i64::MIN)
}

fn ok(resp: &Document) {
    assert_eq!(
        resp.get("ok"),
        Some(&Bson::Double(1.0)),
        "expected ok:1, got {resp:?}"
    );
}

fn code(resp: &Document) -> i32 {
    resp.get("code").and_then(|v| v.as_i32()).unwrap_or(0)
}

fn router_with(engine: Engine) -> Router {
    Router::new(Arc::new(engine))
}

// ---------------------------------------------------------------- K1 ------

/// `updateOne` through a multi-match filter answers n:1, nModified:1 and
/// rewrites one document -- once unindexed, once through a multi-candidate
/// index.
#[test]
fn update_one_writes_one_document() {
    let engine = Engine::new();
    engine
        .insert_documents(
            "app",
            "jobs",
            vec![
                doc! { "_id": 1, "status": "new" },
                doc! { "_id": 2, "status": "new" },
                doc! { "_id": 3, "status": "new" },
            ],
        )
        .unwrap();
    engine
        .create_index_with_options("app", "jobs", &doc! { "status": 1_i32 }, None, None)
        .unwrap();
    let r = router_with(engine);
    let resp = r
        .handle(op(doc! {
            "update": "jobs", "$db": "app",
            "updates": [{ "q": { "status": "new" }, "u": { "$set": { "seen": true } } }],
        }))
        .body;
    ok(&resp);
    assert_eq!(resp.get("n"), Some(&Bson::Int32(1)), "{resp:?}");
    assert_eq!(resp.get("nModified"), Some(&Bson::Int32(1)), "{resp:?}");
    let seen = r
        .handle(op(doc! {
            "find": "jobs", "$db": "app", "filter": { "seen": true }
        }))
        .body;
    assert_eq!(first_batch(&seen).len(), 1);
}

// ---------------------------------------------------------------- K4 ------

/// A covered find (projection = the filtered field, `_id` out) answers only
/// the documents the range predicate matches: the index walk is bracketed by
/// the operand's BSON type, so a missing field's null key stays out.
#[test]
fn covered_find_range_excludes_other_types() {
    let engine = Engine::new();
    engine
        .insert_documents(
            "app",
            "c",
            vec![
                doc! { "_id": 1, "a": 1_i32 },
                doc! { "_id": 2, "a": 2_i32 },
                doc! { "_id": 3, "b": 3_i32 },
            ],
        )
        .unwrap();
    engine
        .create_index_with_options("app", "c", &doc! { "a": 1_i32 }, None, None)
        .unwrap();
    let r = router_with(engine);
    for (filter, want) in [
        (doc! { "a": { "$lte": 1_i32 } }, vec![1_i32]),
        (doc! { "a": { "$lt": 2_i32 } }, vec![1_i32]),
        (doc! { "a": { "$lt": 1_i32 } }, vec![]),
        (doc! { "a": { "$lte": 2_i32 } }, vec![1_i32, 2_i32]),
    ] {
        let resp = reply(&r.handle(op(doc! {
            "find": "c", "$db": "app",
            "filter": filter.clone(),
            "projection": { "_id": 0, "a": 1 },
        })));
        ok(&resp);
        let got: Vec<i32> = first_batch(&resp)
            .iter()
            .map(|d| d.get_i32("a").unwrap())
            .collect();
        assert_eq!(got, want, "filter {filter:?}");
    }
}

// ---------------------------------------------------------------- K9 ------

/// The collation default is `alternate: non-ignorable`: under
/// `{locale: "en"}` punctuation and whitespace are part of the comparison,
/// so `"a-b"` and `"ab"` are different values in equality, sort, `$group`
/// keys and a unique index.
#[test]
fn default_collation_keeps_punctuation_distinct() {
    let engine = Engine::new();
    let r = router_with(engine);
    let created = r
        .handle(op(doc! {
            "create": "people", "$db": "app", "collation": { "locale": "en" }
        }))
        .body;
    ok(&created);
    for s in ["a-b", "ab", "a b"] {
        let resp = r
            .handle(op(doc! {
                "insert": "people", "$db": "app", "documents": [{ "_id": s, "name": s }]
            }))
            .body;
        ok(&resp);
    }
    // A unique index inherits the collection's collation; all three values
    // are distinct under non-ignorable.
    let idx = r
        .handle(op(doc! {
            "createIndexes": "people", "$db": "app",
            "indexes": [{ "key": { "name": 1 }, "name": "name_1", "unique": true }],
        }))
        .body;
    ok(&idx);
    // Equality: only the exact value.
    let found = r
        .handle(op(doc! {
            "find": "people", "$db": "app", "filter": { "name": "a-b" }
        }))
        .body;
    let names: Vec<String> = first_batch(&found)
        .iter()
        .map(|d| d.get_str("name").unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["a-b".to_string()]);
    // $group keys stay distinct too.
    let grouped = r
        .handle(op(doc! {
            "aggregate": "people", "$db": "app", "cursor": {},
            "pipeline": [{ "$group": { "_id": "$name", "n": { "$sum": 1 } } }],
        }))
        .body;
    ok(&grouped);
    assert_eq!(
        first_batch(&grouped).len(),
        3,
        "$group merged distinct values"
    );
}

// ------------------------------------------------------------- H2/H3 ------

/// A collection created with a default collation applies it to find, update
/// AND delete: the collection's collator used to reach the read path only.
#[test]
fn collection_default_collation_applies_to_reads_and_writes() {
    let engine = Engine::new();
    let r = router_with(engine);
    ok(&r
        .handle(op(doc! {
            "create": "people", "$db": "app",
            "collation": { "locale": "en", "strength": 2 },
        }))
        .body);
    ok(&r
        .handle(op(doc! {
            "insert": "people", "$db": "app",
            "documents": [{ "_id": 1, "name": "elodie" }, { "_id": 2, "name": "sam" }],
        }))
        .body);
    // find: case-insensitive under strength 2.
    let found = r
        .handle(op(doc! {
            "find": "people", "$db": "app", "filter": { "name": "ELODIE" }
        }))
        .body;
    assert_eq!(first_batch(&found).len(), 1, "find must match collated");

    // update: the same filter must hit the document.
    let updated = r
        .handle(op(doc! {
            "update": "people", "$db": "app",
            "updates": [{ "q": { "name": "ELODIE" }, "u": { "$set": { "seen": true } } }],
        }))
        .body;
    ok(&updated);
    assert_eq!(updated.get("n"), Some(&Bson::Int32(1)), "{updated:?}");

    // delete: the same filter must match the remaining document.
    let deleted = r
        .handle(op(doc! {
            "delete": "people", "$db": "app",
            "deletes": [{ "q": { "name": "SAM" }, "limit": 1_i32 }],
        }))
        .body;
    ok(&deleted);
    assert_eq!(deleted.get("n"), Some(&Bson::Int32(1)), "{deleted:?}");
}

/// A statement-level collation (`updates[].collation`, `deletes[].collation`)
/// is the place drivers put it, and it must be honoured.
#[test]
fn statement_collation_is_honoured() {
    let engine = Engine::new();
    engine
        .insert_documents(
            "app",
            "people",
            vec![
                doc! { "_id": 1, "name": "Elodie" },
                doc! { "_id": 2, "name": "Sam" },
            ],
        )
        .unwrap();
    let r = router_with(engine);
    let updated = r
        .handle(op(doc! {
            "update": "people", "$db": "app",
            "updates": [{
                "q": { "name": "elodie" },
                "u": { "$set": { "seen": true } },
                "collation": { "locale": "en", "strength": 2 },
            }],
        }))
        .body;
    ok(&updated);
    assert_eq!(updated.get("n"), Some(&Bson::Int32(1)), "{updated:?}");

    let deleted = r
        .handle(op(doc! {
            "delete": "people", "$db": "app",
            "deletes": [{
                "q": { "name": "sam" },
                "limit": 1_i32,
                "collation": { "locale": "en", "strength": 2 },
            }],
        }))
        .body;
    ok(&deleted);
    assert_eq!(deleted.get("n"), Some(&Bson::Int32(1)), "{deleted:?}");
}

// ---------------------------------------------------------------- H5 ------

/// `delete` with a limit outside {0, 1} fails at command level with
/// `ok: 0`, code 9 (`FailedToParse`); nothing is deleted.
#[test]
fn delete_limit_two_is_refused() {
    let engine = Engine::new();
    engine
        .insert_documents(
            "app",
            "c",
            vec![doc! { "_id": 1 }, doc! { "_id": 2 }, doc! { "_id": 3 }],
        )
        .unwrap();
    let r = router_with(engine);
    let resp = r
        .handle(op(doc! {
            "delete": "c", "$db": "app",
            "deletes": [{ "q": {}, "limit": 2_i32 }],
        }))
        .body;
    assert_eq!(resp.get("ok"), Some(&Bson::Double(0.0)), "{resp:?}");
    assert_eq!(resp.get_i32("code").ok(), Some(9), "{resp:?}");
    assert_eq!(resp.get_str("codeName").ok(), Some("FailedToParse"));
    assert!(resp.get_str("errmsg").unwrap().contains("0 or 1"));
    let left = r
        .handle(op(doc! { "find": "c", "$db": "app", "filter": {} }))
        .body;
    assert_eq!(first_batch(&left).len(), 3, "nothing may be deleted");
}

// ---------------------------------------------------------------- H8 ------

/// A 1,500-value `$in` is an ordinary query.
#[test]
fn large_in_list_is_answered() {
    let engine = Engine::new();
    engine
        .insert_documents(
            "app",
            "c",
            (0..1500).map(|i| doc! { "_id": i, "n": i }).collect(),
        )
        .unwrap();
    let r = router_with(engine);
    let values: Vec<Bson> = (0..1500).map(Bson::Int32).collect();
    let resp = r
        .handle(op(doc! {
            "find": "c", "$db": "app", "filter": { "n": { "$in": values } },
            "batchSize": 2000_i32,
        }))
        .body;
    ok(&resp);
    assert_eq!(first_batch(&resp).len(), 1500);
}

// --------------------------------------------------------------- H10 ------

/// A command with no `$db` is an IDL parse error, never a command run
/// against an implied database.
#[test]
fn command_without_db_is_refused() {
    let r = router_with(Engine::new());
    let resp = r.handle(op(doc! { "ping": 1 })).body;
    assert_eq!(code(&resp), 40414, "{resp:?}");
    assert_eq!(resp.get_str("codeName").unwrap(), "IDLFailedToParse");
    // With `$db` the same command succeeds.
    ok(&r.handle(op(doc! { "ping": 1, "$db": "admin" })).body);
}

// ---------------------------------------------------------- batchSize 0 ---

/// `batchSize: 0` opens the cursor and returns no documents.
#[test]
fn find_batch_size_zero_returns_an_empty_first_batch() {
    let engine = Engine::new();
    engine
        .insert_documents("app", "c", (0..5).map(|i| doc! { "_id": i }).collect())
        .unwrap();
    let r = router_with(engine);
    let resp = r
        .handle(op(doc! {
            "find": "c", "$db": "app", "filter": {}, "batchSize": 0_i32
        }))
        .body;
    ok(&resp);
    assert!(first_batch(&resp).is_empty(), "{resp:?}");
    let id = cursor_id(&resp);
    assert!(id > 0, "the cursor must stay open, got {resp:?}");
    let next = r
        .handle(op(doc! { "getMore": id, "collection": "c", "$db": "app" }))
        .body;
    assert_eq!(batch(&next, "nextBatch").len(), 5);

    // aggregate: the same rule on its cursor.
    let agg = r
        .handle(op(doc! {
            "aggregate": "c", "$db": "app",
            "cursor": { "batchSize": 0_i32 },
            "pipeline": [],
        }))
        .body;
    ok(&agg);
    assert!(first_batch(&agg).is_empty(), "{agg:?}");
    assert!(cursor_id(&agg) > 0, "{agg:?}");
}

// ------------------------------------------------- non-object statements --

/// A non-object entry in `updates`/`deletes` is a command error, not a
/// silently skipped statement.
#[test]
fn non_object_statements_are_refused() {
    let r = router_with(Engine::new());
    let upd = r
        .handle(op(doc! {
            "update": "c", "$db": "app", "updates": [5_i32]
        }))
        .body;
    assert_eq!(code(&upd), 14, "{upd:?}");
    assert_eq!(upd.get_str("codeName").unwrap(), "TypeMismatch");
    let del = r
        .handle(op(doc! {
            "delete": "c", "$db": "app", "deletes": ["nope"]
        }))
        .body;
    assert_eq!(code(&del), 14, "{del:?}");
}

// ------------------------------------------------------------ code 40 -----

/// Conflicting update paths answer code 40 with its codeName.
#[test]
fn conflicting_update_operators_report_code_40() {
    let engine = Engine::new();
    engine
        .insert_documents("app", "c", vec![doc! { "_id": 1, "a": 1_i32 }])
        .unwrap();
    let r = router_with(engine);
    let resp = r
        .handle(op(doc! {
            "update": "c", "$db": "app",
            "updates": [{ "q": { "_id": 1 }, "u": { "$set": { "a": 1_i32 }, "$inc": { "a": 1_i32 } } }],
        }))
        .body;
    ok(&resp);
    let first = resp
        .get("writeErrors")
        .and_then(|v| v.as_array())
        .and_then(|a| a[0].as_document())
        .cloned()
        .expect("a statement-level writeError");
    assert_eq!(first.get_i32("code").unwrap(), 40, "{resp:?}");
    // findAndModify answers with a COMMAND error, which carries the
    // codeName drivers see.
    let fam = r
        .handle(op(doc! {
            "findAndModify": "c", "$db": "app",
            "query": { "_id": 1 },
            "update": { "$set": { "a": 1_i32 }, "$inc": { "a": 1_i32 } },
        }))
        .body;
    assert_eq!(code(&fam), 40, "{fam:?}");
    assert_eq!(
        fam.get_str("codeName").unwrap(),
        "ConflictingUpdateOperators"
    );
}

// -------------------------------------------------- bypassDocumentValidation --

/// `bypassDocumentValidation: true` lets a document past the collection's
/// validator on insert, update and findAndModify; the same write without it
/// fails with 121.
#[test]
fn bypass_document_validation_is_honoured() {
    let engine = Engine::new();
    let r = router_with(engine);
    ok(&r
        .handle(op(doc! {
            "create": "strict", "$db": "app",
            "validator": { "n": { "$gt": 0_i32 } },
        }))
        .body);
    let rejected = r
        .handle(op(doc! {
            "insert": "strict", "$db": "app", "documents": [{ "_id": 1, "n": -1_i32 }]
        }))
        .body;
    assert_eq!(
        rejected
            .get("writeErrors")
            .and_then(|v| v.as_array())
            .and_then(|a| a[0].as_document())
            .map(|d| d.get_i32("code").unwrap()),
        Some(121),
        "{rejected:?}"
    );
    let bypassed = r
        .handle(op(doc! {
            "insert": "strict", "$db": "app",
            "bypassDocumentValidation": true,
            "documents": [{ "_id": 1, "n": -1_i32 }],
        }))
        .body;
    ok(&bypassed);
    assert_eq!(bypassed.get("n"), Some(&Bson::Int32(1)), "{bypassed:?}");

    // update: a validator-violating result is refused, then bypassed.
    ok(&r
        .handle(op(doc! {
            "insert": "strict", "$db": "app", "documents": [{ "_id": 2, "n": 5_i32 }]
        }))
        .body);
    let refused = r
        .handle(op(doc! {
            "update": "strict", "$db": "app",
            "updates": [{ "q": { "_id": 2 }, "u": { "$set": { "n": -5_i32 } } }],
        }))
        .body;
    assert_eq!(
        refused
            .get("writeErrors")
            .and_then(|v| v.as_array())
            .and_then(|a| a[0].as_document())
            .map(|d| d.get_i32("code").unwrap()),
        Some(121),
        "{refused:?}"
    );
    let accepted = r
        .handle(op(doc! {
            "update": "strict", "$db": "app", "bypassDocumentValidation": true,
            "updates": [{ "q": { "_id": 2 }, "u": { "$set": { "n": -5_i32 } } }],
        }))
        .body;
    ok(&accepted);
    assert_eq!(
        accepted.get("nModified"),
        Some(&Bson::Int32(1)),
        "{accepted:?}"
    );

    // findAndModify: same switch, same outcome.
    let fam = r
        .handle(op(doc! {
            "findAndModify": "strict", "$db": "app", "bypassDocumentValidation": true,
            "query": { "_id": 2 }, "update": { "$set": { "n": -7_i32 } },
        }))
        .body;
    ok(&fam);
}

// ---------------------------------------------------------------- K10 -----

/// `$out` stages its output: a write the target cannot take (here the
/// database's memory ceiling) leaves the target exactly as it was, instead
/// of dropped with the output nowhere.
#[test]
fn out_leaves_the_target_intact_on_failure() {
    let engine = Engine::with_limits(3_000, 0);
    engine
        .insert_documents("app", "target", vec![doc! { "_id": 1, "keep": true }])
        .unwrap();
    let pad = "x".repeat(180);
    engine
        .insert_documents(
            "app",
            "seed",
            (0..10)
                .map(|i| doc! { "_id": i, "pad": pad.clone() })
                .collect(),
        )
        .unwrap();
    let r = router_with(engine);
    let resp = r
        .handle(op(doc! {
            "aggregate": "seed", "$db": "app", "cursor": {},
            "pipeline": [{ "$out": "target" }],
        }))
        .body;
    assert_eq!(
        resp.get("ok"),
        Some(&Bson::Double(0.0)),
        "the $out must fail on the ceiling, got {resp:?}"
    );
    let kept = r
        .handle(op(doc! { "find": "target", "$db": "app", "filter": {} }))
        .body;
    let docs = first_batch(&kept);
    assert_eq!(docs.len(), 1, "the target must keep its document");
    assert!(docs[0].get_bool("keep").unwrap());
}

/// A successful `$out` still replaces the target's contents.
#[test]
fn out_replaces_the_target_contents() {
    let engine = Engine::new();
    engine
        .insert_documents("app", "target", vec![doc! { "_id": 1, "old": true }])
        .unwrap();
    engine
        .insert_documents(
            "app",
            "seed",
            vec![
                doc! { "_id": 10, "v": 1_i32 },
                doc! { "_id": 11, "v": 2_i32 },
            ],
        )
        .unwrap();
    let r = router_with(engine);
    ok(&r
        .handle(op(doc! {
            "aggregate": "seed", "$db": "app", "cursor": {},
            "pipeline": [{ "$out": "target" }],
        }))
        .body);
    let docs = first_batch(
        &r.handle(op(doc! { "find": "target", "$db": "app", "filter": {} }))
            .body,
    );
    assert_eq!(docs.len(), 2);
    assert!(docs.iter().all(|d| d.get_i32("_id").is_ok()));
}

// ---------------------------------------------------------------- D-001 ---

/// `update_one/update_many/delete_one/delete_many` against a collection (or a
/// database) that was never created answer a zero-count success, exactly like
/// mongod, and create nothing as a side effect. Upserts keep creating.
#[test]
fn plain_writes_to_a_missing_namespace_answer_zero() {
    let engine = Arc::new(Engine::new());
    let r = Router::new(engine.clone());
    let update_stmt = |multi: bool| {
        doc! { "q": { "_id": 1 }, "u": { "$set": { "x": 1 } }, "multi": multi }
    };
    let check_update = |resp: &Document| {
        ok(resp);
        assert!(resp.get("writeErrors").is_none(), "{resp:?}");
        assert_eq!(resp.get("n"), Some(&Bson::Int32(0)), "{resp:?}");
        assert_eq!(resp.get("nModified"), Some(&Bson::Int32(0)), "{resp:?}");
    };
    let check_delete = |resp: &Document| {
        ok(resp);
        assert!(resp.get("writeErrors").is_none(), "{resp:?}");
        assert_eq!(resp.get("n"), Some(&Bson::Int32(0)), "{resp:?}");
    };
    // A database that does not exist at all.
    for multi in [false, true] {
        let resp = r
            .handle(op(doc! {
                "update": "c", "$db": "ghost",
                "updates": [update_stmt(multi)],
            }))
            .body;
        check_update(&resp);
    }
    for limit in [1_i32, 0_i32] {
        let resp = r
            .handle(op(doc! {
                "delete": "c", "$db": "ghost",
                "deletes": [{ "q": { "_id": 1 }, "limit": limit }],
            }))
            .body;
        check_delete(&resp);
    }
    assert!(
        engine.get_handle("ghost").is_none(),
        "a write must not create the database"
    );
    // An existing database, a collection that was never created in it.
    engine
        .insert_documents("app", "other", vec![doc! { "_id": 1 }])
        .unwrap();
    for multi in [false, true] {
        let resp = r
            .handle(op(doc! {
                "update": "c", "$db": "app",
                "updates": [update_stmt(multi)],
            }))
            .body;
        check_update(&resp);
    }
    for limit in [1_i32, 0_i32] {
        let resp = r
            .handle(op(doc! {
                "delete": "c", "$db": "app",
                "deletes": [{ "q": { "_id": 1 }, "limit": limit }],
            }))
            .body;
        check_delete(&resp);
    }
    let db = engine.get_handle("app").expect("app exists").clone();
    assert!(
        db.read().get_collection("c").is_none(),
        "a write must not create the collection"
    );
    // The upsert carve-out still creates the document.
    let resp = r
        .handle(op(doc! {
            "update": "c", "$db": "app",
            "updates": [{ "q": { "_id": 7 }, "u": { "$set": { "x": 1 } }, "upsert": true }],
        }))
        .body;
    ok(&resp);
    assert_eq!(resp.get("n"), Some(&Bson::Int32(1)), "{resp:?}");
}

/// An EMPTY replacement document replaces the document with one that keeps
/// only `_id`; refusing it was over-strict, and a multi-statement replacement
/// stays refused.
#[test]
fn an_empty_replacement_keeps_only_the_id() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("app", "c", vec![doc! {"_id": 1, "a": 1}])
        .unwrap();
    let r = Router::new(engine.clone());

    // Probed 9.0.9: `n: 1, nModified: 1`, no writeErrors, document `{_id: 1}`.
    let resp = r
        .handle(op(doc! {
            "update": "c", "$db": "app",
            "updates": [{ "q": { "_id": 1 }, "u": {} }],
        }))
        .body;
    ok(&resp);
    assert!(resp.get("writeErrors").is_none(), "{resp:?}");
    assert_eq!(resp.get("n"), Some(&Bson::Int32(1)), "{resp:?}");
    assert_eq!(resp.get("nModified"), Some(&Bson::Int32(1)), "{resp:?}");
    let stored = engine
        .find_documents("app", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(stored, vec![doc! {"_id": 1}]);

    // A replacement applied to several documents is not a replacement at
    // all: code 9, the document untouched.
    engine
        .insert_documents("app", "c", vec![doc! {"_id": 2, "a": 2}])
        .unwrap();
    let resp = r
        .handle(op(doc! {
            "update": "c", "$db": "app",
            "updates": [{ "q": {}, "u": {}, "multi": true }],
        }))
        .body;
    ok(&resp);
    let errors = resp.get_array("writeErrors").expect("writeErrors");
    assert_eq!(
        errors[0].as_document().unwrap().get_i32("code"),
        Ok(9),
        "{resp:?}"
    );
    assert_eq!(resp.get("nModified"), Some(&Bson::Int32(0)), "{resp:?}");
    let stored = engine
        .find_documents("app", "c", Some(&doc! {"_id": 2}), None, None)
        .unwrap();
    assert_eq!(stored, vec![doc! {"_id": 2, "a": 2}]);

    // findAndModify answers the OLD document and stores the replacement.
    let resp = r
        .handle(op(doc! {
            "findAndModify": "c", "$db": "app",
            "query": { "_id": 2 }, "update": {},
        }))
        .body;
    ok(&resp);
    assert_eq!(
        resp.get_document("value").ok(),
        Some(&doc! {"_id": 2, "a": 2}),
        "{resp:?}"
    );
    let stored = engine
        .find_documents("app", "c", Some(&doc! {"_id": 2}), None, None)
        .unwrap();
    assert_eq!(stored, vec![doc! {"_id": 2}]);
}

/// A numeric write concern above one cannot be satisfied by a single node, so
/// the whole command is refused before anything is written.
#[test]
fn a_write_concern_one_node_cannot_satisfy_is_refused() {
    let engine = Arc::new(Engine::new());
    let r = Router::new(engine.clone());
    engine
        .insert_documents("app", "c", vec![doc! {"_id": 1, "a": 1}])
        .unwrap();

    // Probed 9.0.9: insert, update, delete and findAndModify all answer
    // `ok: 0`, code 2 `BadValue` and this sentence.
    let statements = vec![
        doc! {"insert": "c", "$db": "app", "documents": [{"_id": 2}],
        "writeConcern": {"w": 2}},
        doc! {"update": "c", "$db": "app",
        "updates": [{"q": {"_id": 1}, "u": {"$set": {"x": 1}}}],
        "writeConcern": {"w": 2}},
        doc! {"delete": "c", "$db": "app",
        "deletes": [{"q": {"_id": 1}, "limit": 1}],
        "writeConcern": {"w": 2}},
        doc! {"findAndModify": "c", "$db": "app", "query": {"_id": 1},
        "update": {"$set": {"y": 1}}, "writeConcern": {"w": 2}},
    ];
    for statement in statements {
        let resp = r.handle(op(statement.clone())).body;
        assert_eq!(
            resp.get("ok"),
            Some(&Bson::Double(0.0)),
            "{statement:?}: {resp:?}"
        );
        assert_eq!(resp.get_i32("code"), Ok(2), "{statement:?}: {resp:?}");
        assert_eq!(
            resp.get_str("errmsg"),
            Ok("cannot use 'w' > 1 when a host is not replicated"),
            "{statement:?}: {resp:?}"
        );
        assert!(
            resp.get("writeConcernError").is_none(),
            "the refusal is the command's, not a per-write one: {resp:?}"
        );
    }
    // Nothing was written.
    let stored = engine.find_documents("app", "c", None, None, None).unwrap();
    assert_eq!(stored, vec![doc! {"_id": 1, "a": 1}]);

    // The concerns a single node CAN satisfy still run.
    for w in [1_i32, 0] {
        let id = 10 + w;
        let resp = r
            .handle(op(doc! {
                "insert": "c", "$db": "app",
                "documents": [{"_id": id}],
                "writeConcern": {"w": w},
            }))
            .body;
        ok(&resp);
        let present = engine
            .find_documents("app", "c", Some(&doc! {"_id": id}), None, None)
            .unwrap();
        assert!(!present.is_empty(), "w: {w} must write {resp:?}");
    }
    let resp = r
        .handle(op(doc! {
            "insert": "c", "$db": "app", "documents": [{"_id": 20}],
            "writeConcern": {"w": "majority"},
        }))
        .body;
    ok(&resp);
}
