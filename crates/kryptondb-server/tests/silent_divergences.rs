//! Silent-divergence eliminations: every case here used to produce a wrong
//! answer or a silent no-op. MongoDB either answers these correctly or fails
//! with a shaped error, never both.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn first_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

/// Drain a find cursor fully (default firstBatch is 101 docs).
fn drain(router: &Router, mut resp: Document) -> Vec<Document> {
    let mut out = first_batch(&resp);
    while let Some(cursor) = resp.get("cursor").and_then(|v| v.as_document()).cloned() {
        let id = match cursor.get("id") {
            Some(Bson::Int64(0)) | None => break,
            Some(Bson::Int64(i)) => *i,
            Some(Bson::Int32(i)) => *i as i64,
            _ => break,
        };
        let ns = cursor.get_str("ns").unwrap_or_default().to_string();
        let (db, coll) = ns.split_once('.').unwrap_or(("", ""));
        resp = router
            .handle(op(
                doc! { "getMore": Bson::Int64(id), "collection": coll, "$db": db },
            ))
            .body;
        let Some(next) = resp
            .get("cursor")
            .and_then(|v| v.as_document())
            .and_then(|c| c.get("nextBatch"))
            .and_then(|v| v.as_array())
        else {
            break;
        };
        let got: Vec<Document> = next
            .iter()
            .filter_map(|v| v.as_document().cloned())
            .collect();
        if got.is_empty() {
            break;
        }
        out.extend(got);
    }
    out
}

fn ids(docs: &[Document]) -> Vec<i32> {
    let mut v: Vec<i32> = docs.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
    v.sort();
    v
}

/// A realistic mixed corpus: half the docs lack `referral`, some have null.
fn mixed_router() -> Router {
    let e = Arc::new(Engine::new());
    let mut docs = Vec::new();
    for i in 0..2000 {
        let mut d = doc! { "_id": i, "name": format!("u{}", i), "spent": (i * 7) };
        match i % 4 {
            0 => {} // no referral at all
            1 => {
                d.insert("referral", Bson::Null);
            }
            2 => {
                d.insert("referral", "google");
            }
            _ => {
                d.insert("referral", "twitter");
            }
        }
        docs.push(d);
    }
    e.insert_documents("app", "users", docs).unwrap();
    Router::new(e)
}

/// {a: {$in: [null]}} must match docs where a is null AND docs where a is
/// missing, the classic driver query `field in (null)` for "unset".
#[test]
fn in_null_matches_missing_fields() {
    let router = mixed_router();

    let resp = router.handle(op(doc! {
        "find": "users",
        "filter": { "referral": { "$in": [Bson::Null] } },
        "$db": "app",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let found = ids(&drain(&router, resp.body));
    let expected: Vec<i32> = (0..2000).filter(|i| i % 4 == 0 || i % 4 == 1).collect();
    assert_eq!(
        found.len(),
        expected.len(),
        "$in [null] must match missing and null alike"
    );
    assert_eq!(found, expected);

    // Mixed candidate list still matches null-bearing and missing docs.
    let resp = router.handle(op(doc! {
        "find": "users",
        "filter": { "referral": { "$in": ["google", Bson::Null] } },
        "$db": "app",
    }));
    let found = ids(&drain(&router, resp.body));
    let expected: Vec<i32> = (0..2000)
        .filter(|i| i % 4 == 0 || i % 4 == 1 || i % 4 == 2)
        .collect();
    assert_eq!(found, expected, "$in with null + value");

    // $nin [null] must NOT match missing fields (its complement).
    let resp = router.handle(op(doc! {
        "find": "users",
        "filter": { "referral": { "$nin": [Bson::Null] } },
        "$db": "app",
    }));
    let found = ids(&drain(&router, resp.body));
    let expected: Vec<i32> = (0..2000).filter(|i| i % 4 == 2 || i % 4 == 3).collect();
    assert_eq!(found, expected, "$nin [null] excludes missing fields");
}

/// $exists accepts any truthy operand, not just literal 1.
#[test]
fn exists_accepts_truthy_numbers() {
    let router = mixed_router();

    for truthy in [
        Bson::Int32(1),
        Bson::Int32(2),
        Bson::Double(1.5),
        Bson::Boolean(true),
    ] {
        let resp = router.handle(op(doc! {
            "find": "users",
            "filter": { "referral": { "$exists": truthy.clone() } },
            "$db": "app",
        }));
        let found = ids(&drain(&router, resp.body));
        let expected: Vec<i32> = (0..2000).filter(|i| i % 4 != 0).collect();
        assert_eq!(found, expected, "$exists {:?} must mean true", truthy);
    }

    for falsy in [Bson::Int32(0), Bson::Double(0.0), Bson::Boolean(false)] {
        let resp = router.handle(op(doc! {
            "find": "users",
            "filter": { "referral": { "$exists": falsy.clone() } },
            "$db": "app",
        }));
        let found = ids(&drain(&router, resp.body));
        let expected: Vec<i32> = (0..2000).filter(|i| i % 4 == 0).collect();
        assert_eq!(found, expected, "$exists {:?} must mean false", falsy);
    }
}

/// $mul overflowing an Int64 fails the write loudly with mongod's code-2
/// writeError, naming the current value and the document (probed 8.3.9);
/// the stored value is untouched.
#[test]
fn mul_overflow_fails_loudly() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![doc! { "_id": 1, "n": 4_611_686_018_427_387_904_i64 }],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$mul": { "n": 4 } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1, "{:?}", resp.body);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code"), Ok(2), "{:?}", err);
    assert_eq!(
        err.get_str("errmsg"),
        Ok("Plan executor error during update :: caused by :: Failed to apply $mul operations to current value ((NumberLong)4611686018427387904) for document {_id: 1}")
    );

    // The stored value is untouched, like mongod's failed write.
    let found = router.handle(op(doc! { "find": "c", "$db": "t" }));
    let batch = first_batch(&found.body);
    assert_eq!(
        batch[0].get("n"),
        Some(&Bson::Int64(4_611_686_018_427_387_904)),
        "{:?}",
        batch[0]
    );
}

/// mongod's `$inc`/`$mul` update semantics (probed 8.3.9):
///  - a missing field takes the delta's own type and value,
///  - Int32 + Int32 becomes a Long when it leaves the int range,
///  - an overflowing Long fails the write with mongod's code-2 writeError,
///  - a non-numeric field or argument fails with mongod's code-14
///    writeError.
#[test]
fn inc_and_mul_update_semantics_match_mongod() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e.clone());

    // A missing field takes the delta's type: int, long and double.
    for (delta, expected) in [
        (Bson::Int32(5), Bson::Int32(5)),
        (Bson::Int64(7), Bson::Int64(7)),
        (Bson::Double(1.5), Bson::Double(1.5)),
    ] {
        let _ = e.delete_documents("t", "c", &doc! {}, None);
        e.insert_documents("t", "c", vec![doc! { "_id": 1 }])
            .unwrap();
        let resp = router.handle(op(doc! {
            "update": "c",
            "updates": [{ "q": { "_id": 1 }, "u": { "$inc": { "v": delta } } }],
            "$db": "t",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
        let found = router.handle(op(doc! { "find": "c", "$db": "t" }));
        let batch = first_batch(&found.body);
        assert_eq!(batch[0].get("v"), Some(&expected), "{:?}", batch[0]);
    }

    // Int32 + Int32 that leaves the int range becomes a Long.
    let _ = e.delete_documents("t", "c", &doc! {}, None);
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 2147483647_i32 }])
        .unwrap();
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$inc": { "v": 1_i32 } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let found = router.handle(op(doc! { "find": "c", "$db": "t" }));
    let batch = first_batch(&found.body);
    assert_eq!(
        batch[0].get("v"),
        Some(&Bson::Int64(2147483648)),
        "{:?}",
        batch[0]
    );

    // An overflowing Long $inc fails the write with mongod's code 2 and
    // leaves the document untouched.
    let _ = e.delete_documents("t", "c", &doc! {}, None);
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": i64::MAX }])
        .unwrap();
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$inc": { "v": 1_i32 } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1, "{:?}", resp.body);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code"), Ok(2), "{:?}", err);
    assert_eq!(
        err.get_str("errmsg"),
        Ok("Plan executor error during update :: caused by :: Failed to apply $inc operations to current value ((NumberLong)9223372036854775807) for document {_id: 1}")
    );

    // A non-numeric field fails with mongod's code 14 and its message.
    let _ = e.delete_documents("t", "c", &doc! {}, None);
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": "x" }])
        .unwrap();
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$inc": { "v": 1_i32 } } }],
        "$db": "t",
    }));
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code"), Ok(14), "{:?}", err);
    assert_eq!(
        err.get_str("errmsg"),
        Ok("Plan executor error during update :: caused by :: Cannot apply $inc to a value of non-numeric type. {_id: 1} has the field 'v' of non-numeric type string")
    );

    // A non-numeric argument fails with mongod's code 14 too.
    let _ = e.delete_documents("t", "c", &doc! {}, None);
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 5_i32 }])
        .unwrap();
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$inc": { "v": "x" } } }],
        "$db": "t",
    }));
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code"), Ok(14), "{:?}", err);
    assert_eq!(
        err.get_str("errmsg"),
        Ok("Plan executor error during update :: caused by :: Cannot increment with non-numeric argument: {v: \"x\"}")
    );
}

/// An unknown $regex flag must fail the query, not silently match nothing.
#[test]
fn regex_unknown_flag_fails_loudly() {
    let router = mixed_router();

    for body in [
        doc! {
            "find": "users",
            "filter": { "name": { "$regex": "u1", "$options": "zz" } },
            "$db": "app",
        },
        doc! {
            "find": "users",
            "filter": { "name": { "$regex": "u1", "$options": "uq" } },
            "$db": "app",
        },
        doc! {
            "aggregate": "users",
            "pipeline": [{ "$match": { "name": { "$regex": "u1", "$options": "zz" } } }],
            "$db": "app",
        },
    ] {
        let resp = router.handle(op(body));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "unknown regex flag must fail loudly: {:?}",
            resp.body
        );
        assert!(
            resp.body
                .get_str("errmsg")
                .map(|e| e.contains("invalid flag"))
                .unwrap_or(false),
            "error must name the invalid flag: {:?}",
            resp.body
        );
    }

    // The valid flags still work.
    let resp = router.handle(op(doc! {
        "find": "users",
        "filter": { "name": { "$regex": "^U10", "$options": "i" } },
        "$db": "app",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let found = first_batch(&resp.body);
    assert!(
        !found.is_empty(),
        "case-insensitive regex must match: {:?}",
        found.len()
    );
}

/// Non-numeric $skip/$limit must fail with mongod's codes (probed 8.3.9:
/// 5107200 for $skip, 5107201 for $limit), not silently pass.
#[test]
fn skip_limit_reject_non_numeric() {
    let router = mixed_router();

    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$skip": "ten" }],
        "$db": "app",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(5107200)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get_str("errmsg"),
        Ok("invalid argument to $skip stage: Expected a number in: $skip: \"ten\""),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));

    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$limit": [10] }],
        "$db": "app",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(5107201)),
        "{:?}",
        resp.body
    );

    // Numeric stages still work.
    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$skip": 1990 }, { "$limit": 100 }],
        "$db": "app",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 10, "skip 1990 of 2000");
}

/// $replaceRoot: full expression form, 40228 on non-document results,
/// 40231 when newRoot is missing.
#[test]
fn replace_root_expression_form_and_errors() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "shop",
        "c",
        vec![
            doc! { "_id": 1, "item": { "name": "pen", "price": 3 } },
            doc! { "_id": 2, "item": { "name": "ink", "price": 8 } },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    // Document-form newRoot (the documented manual example).
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$replaceRoot": { "newRoot": { "full": { "$mergeObjects": ["$item"] } } } }],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 2);
    assert_eq!(
        batch[0].get_document("full").unwrap().get_str("name").ok(),
        Some("pen"),
        "mergeObjects newRoot must evaluate"
    );

    // Non-document result → 40228, not a silent drop.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$replaceRoot": { "newRoot": "$name" } }],
        "$db": "shop",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(40228)),
        "{:?}",
        resp.body
    );

    // newRoot resolving to a missing field → 40228 too (was a silent no-op).
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$replaceRoot": { "newRoot": "$nope" } }],
        "$db": "shop",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(40228)),
        "{:?}",
        resp.body
    );

    // Missing newRoot → 40231.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$replaceRoot": {} }],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(40231)),
        "{:?}",
        resp.body
    );
}

/// $count requires a non-empty, non-$ string field name.
#[test]
fn count_stage_rejects_bad_names() {
    let router = mixed_router();

    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$count": 42 }],
        "$db": "app",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(40156)),
        "{:?}",
        resp.body
    );

    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$count": "" }],
        "$db": "app",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(40157)),
        "{:?}",
        resp.body
    );

    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$count": "$total" }],
        "$db": "app",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );

    // The good case still works.
    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$match": { "referral": "twitter" } }, { "$count": "n" }],
        "$db": "app",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1);
    let n = match batch[0].get("n") {
        Some(Bson::Int32(i)) => *i as i64,
        Some(Bson::Int64(i)) => *i,
        other => panic!("expected n, got {:?}", other),
    };
    assert_eq!(n, 500, "one quarter of 2000");
}

/// A `$match` in front of a `$count` is a count: the answer is the number
/// of matching documents under the field the `$count` names, and nothing
/// else, mongod writes no `_id` beside it, and an empty match answers
/// with NO document at all.
#[test]
fn a_match_in_front_of_a_count_answers_as_a_count() {
    let router = mixed_router();

    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$match": { "referral": "twitter" } }, { "$count": "n" }],
        "$db": "app",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].len(), 1, "the count writes no _id: {:?}", batch[0]);
    let n = match batch[0].get("n") {
        Some(Bson::Int32(i)) => *i as i64,
        Some(Bson::Int64(i)) => *i,
        other => panic!("expected n, got {:?}", other),
    };
    assert_eq!(n, 500, "one quarter of 2000");

    // The field the stage names is the field the count lands in.
    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$match": { "referral": "twitter" } }, { "$count": "total" }],
        "$db": "app",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1);
    assert!(batch[0].contains_key("total"), "{:?}", batch[0]);

    // Nothing matches: mongod answers with no document, not {n: 0}.
    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$match": { "referral": "bing" } }, { "$count": "n" }],
        "$db": "app",
    }));
    let batch = first_batch(&resp.body);
    assert!(
        batch.is_empty(),
        "an empty match answers no document: {:?}",
        batch
    );

    // A collation decides what a string matches, so the count follows it.
    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$match": { "referral": "TWITTER" } }, { "$count": "n" }],
        "collation": { "locale": "en", "strength": 2 },
        "$db": "app",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1, "{:?}", batch);
    let n = match batch[0].get("n") {
        Some(Bson::Int32(i)) => *i as i64,
        Some(Bson::Int64(i)) => *i,
        other => panic!("expected n, got {:?}", other),
    };
    assert_eq!(n, 500, "the collation matches the lowercase spelling too");
}

/// killCursors reports per-bucket id lists; drivers depend on
/// cursorsNotFound to distinguish closed from never-existed.
#[test]
fn kill_cursors_reports_buckets() {
    let router = mixed_router();

    // Open two cursors.
    let r1 = router
        .handle(op(doc! { "find": "users", "batchSize": 10, "$db": "app" }))
        .body;
    let r2 = router
        .handle(op(doc! { "find": "users", "batchSize": 10, "$db": "app" }))
        .body;
    let cursor_id = |r: &Document| -> Bson {
        r.get_document("cursor")
            .unwrap()
            .get("id")
            .cloned()
            .unwrap()
    };
    let id1 = cursor_id(&r1);
    let id2 = cursor_id(&r2);

    let resp = router.handle(op(doc! {
        "killCursors": "users",
        "cursors": [id1.clone(), id2.clone(), Bson::Int64(987654)],
        "$db": "app",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let killed = resp.body.get_array("cursorsKilled").unwrap();
    assert_eq!(killed.len(), 2, "both live cursors killed: {:?}", killed);
    assert!(
        killed.contains(&id1.clone()) && killed.contains(&id2.clone()),
        "cursorsKilled lists the ids: {:?}",
        killed
    );
    let not_found = resp.body.get_array("cursorsNotFound").unwrap();
    assert_eq!(
        not_found,
        &vec![Bson::Int64(987654)],
        "unknown id lands in cursorsNotFound: {:?}",
        not_found
    );

    // Missing cursors field → mongod-shaped 40414.
    let resp = router.handle(op(doc! { "killCursors": "users", "$db": "app" }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(40414)),
        "{:?}",
        resp.body
    );
}

/// T1a sanity at the wire: $ifNull is variadic and $trim accepts the
/// {input, chars} document form.
#[test]
fn ifnull_variadic_and_trim_doc_form() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "name": "  zed  " }])
        .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": {
            "a": { "$ifNull": ["$missing1", "$missing2", "final"] },
            "b": { "$trim": { "input": "$name", "chars": " " } },
        } }],
        "$db": "t",
    }));
    // (find projections are 0/1-only by mongod rules; $project carries
    // expressions, so this goes through aggregate.)
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch[0].get_str("a").ok(),
        Some("final"),
        "variadic $ifNull"
    );
    assert_eq!(batch[0].get_str("b").ok(), Some("zed"), "doc-form $trim");
}

#[test]
fn update_sort_selects_the_first_document_and_rejects_bad_shapes() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": 1, "n": 3 },
                doc! { "_id": 2, "n": 1 },
                doc! { "_id": 3, "n": 2 },
            ],
        )
        .unwrap();
    let router = Router::new(engine);

    // sort {n: -1} picks _id 1 (n = 3), not the insertion-order first match.
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{
            "q": {},
            "u": { "$set": { "hit": true } },
            "sort": { "n": -1 },
        }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get_f64("ok"), Ok(1.0), "{:?}", resp.body);
    assert_eq!(resp.body.get_i32("n"), Ok(1), "{:?}", resp.body);
    let docs = drain(
        &router,
        router
            .handle(op(doc! { "find": "c", "sort": { "_id": 1 }, "$db": "t" }))
            .body,
    );
    assert_eq!(docs[0].get("hit"), Some(&Bson::Boolean(true)), "{docs:?}");
    assert!(docs[1].get("hit").is_none());
    assert!(docs[2].get("hit").is_none());

    // sort + multi is code 9, like mongod.
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{
            "q": {},
            "u": { "$set": { "hit2": true } },
            "sort": { "n": -1 },
            "multi": true,
        }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get_i32("code"), Ok(9), "{:?}", resp.body);
    assert!(resp
        .body
        .get_str("errmsg")
        .unwrap_or_default()
        .contains("Cannot specify sort with multi=true"));

    // A non-object sort is TypeMismatch (14).
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": {}, "u": { "$set": { "hit3": true } }, "sort": 5 }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get_i32("code"), Ok(14), "{:?}", resp.body);
    assert!(resp
        .body
        .get_str("errmsg")
        .unwrap_or_default()
        .contains("expected type 'object'"));
}

/// Expression failures carry mongod's own codes, not the generic pipeline
/// `Location168`: divide by zero is `BadValue` (2), a failed numeric
/// conversion is `ConversionFailure` (241), and an EJSON operator whose
/// argument is not a document is `FailedToParse` (9) with mongod's wording.
#[test]
fn expression_failures_use_mongod_error_codes() {
    let router = Router::new(Arc::new(Engine::new()));
    let resp = router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1, "y": 0, "s": "abc" }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "v": { "$divide": [10, "$y"] } } }],
        "cursor": {},
        "$db": "t",
    }));
    assert_eq!(resp.body.get_i32("code"), Ok(2), "{:?}", resp.body);
    assert_eq!(resp.body.get_str("codeName"), Ok("BadValue"));
    assert_eq!(
        resp.body.get_str("errmsg"),
        Ok("Executor error during aggregate command on namespace: t.c :: caused by :: can't $divide by zero")
    );

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "v": { "$toDecimal": "$s" } } }],
        "cursor": {},
        "$db": "t",
    }));
    assert_eq!(resp.body.get_i32("code"), Ok(241), "{:?}", resp.body);
    assert_eq!(resp.body.get_str("codeName"), Ok("ConversionFailure"));
    assert_eq!(
        resp.body.get_str("errmsg"),
        Ok("Executor error during aggregate command on namespace: t.c :: caused by :: Failed to parse number 'abc' in $convert with no onError value: Failed to parse string to decimal"),
    );

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "v": { "$serializeEJSON": "$y" } } }],
        "cursor": {},
        "$db": "t",
    }));
    assert_eq!(resp.body.get_i32("code"), Ok(9), "{:?}", resp.body);
    assert_eq!(resp.body.get_str("codeName"), Ok("FailedToParse"));
    assert_eq!(
        resp.body.get_str("errmsg"),
        Ok("Invalid $project :: caused by :: $serializeEJSON expects an object of named arguments but found: string"),
    );
}

// ── $lookup null / missing ──────────────────────────────────────────────────
//
// Every row below used to produce a wrong answer. mongod treats `null`,
// `undefined` and a MISSING path as one nullish join key on both sides of an
// equality `$lookup`, and treats an EMPTY ARRAY as nullish on the local side
// only. KryptonDB produced no candidate for a missing local field and no key
// for a missing foreign field, so a join silently returned fewer documents.
//
// Probe record (mongod 8.3.9, with the exact fixture below):
// `scripts/perf-campaign/results/2026-12-03/introspection-and-null-missing-probe.md`
// Script: `scripts/perf-campaign/probe_introspection_and_null_missing.js`

fn null_missing_router() -> Router {
    let e = Arc::new(Engine::new());
    // Local side: the shapes a `localField` can take.
    e.insert_documents(
        "t",
        "L",
        vec![
            doc! { "_id": "miss" },                            // field missing
            doc! { "_id": "null", "k": Bson::Null },           // explicit null
            doc! { "_id": "undef", "k": Bson::Undefined },     // explicit undefined
            doc! { "_id": "empty", "k": Bson::Array(vec![]) }, // empty array
            doc! { "_id": "arrnull", "k": [Bson::Null] },      // array containing null
            doc! { "_id": "mixarr", "k": ["a", Bson::Null] },  // value AND null
            doc! { "_id": "arr", "k": ["a", "b"] },
            doc! { "_id": "val", "k": "a" },
        ],
    )
    .unwrap();
    // Foreign side: the shapes a `foreignField` can take.
    e.insert_documents(
        "t",
        "F",
        vec![
            doc! { "_id": 1, "k": Bson::Null },          // explicit null
            doc! { "_id": 2 },                           // field missing
            doc! { "_id": 3, "k": Bson::Undefined },     // explicit undefined
            doc! { "_id": 4, "k": Bson::Array(vec![]) }, // empty array: unreachable
            doc! { "_id": 5, "k": "a" },
            doc! { "_id": 6, "k": ["a", "c"] },
        ],
    )
    .unwrap();
    Router::new(e)
}

/// Run the equality `$lookup` and map each local `_id` to the sorted foreign
/// `_id`s it joined.
fn lookup_join_map(r: &Router) -> std::collections::BTreeMap<String, Vec<i32>> {
    let resp = r.handle(op(doc! {
        "aggregate": "L",
        "pipeline": [doc! { "$lookup": { "from": "F", "localField": "k", "foreignField": "k", "as": "j" } }],
        "cursor": {},
        "$db": "t",
    })).body;
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    let mut out = std::collections::BTreeMap::new();
    for d in drain(r, resp) {
        let id = d.get_str("_id").unwrap().to_string();
        let mut joined: Vec<i32> = d
            .get_array("j")
            .unwrap()
            .iter()
            .filter_map(|v| v.as_document())
            .filter_map(|x| x.get_i32("_id").ok())
            .collect();
        joined.sort_unstable();
        out.insert(id, joined);
    }
    out
}

#[test]
fn lookup_equality_treats_null_undefined_and_missing_as_one_key() {
    let r = null_missing_router();
    let got = lookup_join_map(&r);

    // Foreign 1 = null, 2 = missing, 3 = undefined. All three are nullish.
    // Foreign 4 = [] is NOT: it is unreachable from any probe.
    let nullish = vec![1, 2, 3];
    for local in ["miss", "null", "undef", "empty", "arrnull"] {
        assert_eq!(
            got.get(local).cloned().unwrap_or_default(),
            nullish,
            "local {local:?} must join the nullish foreign keys, got {:?}",
            got.get(local)
        );
    }

    // An array holding both a value and null joins both.
    assert_eq!(
        got.get("mixarr").cloned().unwrap_or_default(),
        vec![1, 2, 3, 5, 6],
        "mixarr joins the nullish keys AND \"a\""
    );

    // Plain values are unaffected.
    assert_eq!(got.get("arr").cloned().unwrap_or_default(), vec![5, 6]);
    assert_eq!(got.get("val").cloned().unwrap_or_default(), vec![5, 6]);

    // The foreign empty array is never reachable.
    for (local, joined) in &got {
        assert!(
            !joined.contains(&4),
            "local {local:?} must not reach the foreign empty array: {joined:?}"
        );
    }
}

#[test]
fn lookup_equality_keeps_foreign_collection_order() {
    // Probed: the joined array is in foreign collection order, not `_id` order.
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "L", vec![doc! { "_id": "x", "k": "a" }])
        .unwrap();
    e.insert_documents(
        "t",
        "F",
        vec![
            doc! { "_id": 9, "k": "a" },
            doc! { "_id": 1, "k": "a" },
            doc! { "_id": 5, "k": "a" },
        ],
    )
    .unwrap();
    let r = Router::new(e);
    let resp = r.handle(op(doc! {
        "aggregate": "L",
        "pipeline": [doc! { "$lookup": { "from": "F", "localField": "k", "foreignField": "k", "as": "j" } }],
        "cursor": {},
        "$db": "t",
    })).body;
    let docs = drain(&r, resp);
    let order: Vec<i32> = docs[0]
        .get_array("j")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|x| x.get_i32("_id").ok())
        .collect();
    assert_eq!(order, vec![9, 1, 5], "foreign collection order");
}

#[test]
fn expr_eq_null_does_not_match_a_missing_field() {
    // Probed 8.3.9 with a raw OP_MSG client — mongosh serialises JavaScript
    // `undefined` as BSON null, so no shell probe reaches the undefined
    // operand. On `F` (1 = null, 2 = missing, 3 = undefined):
    //
    // * the QUERY `{k: null}` matches null and missing, and NOT undefined;
    // * `$expr` `$eq: ["$k", null]` matches null ONLY — not missing, and not
    //   undefined either.
    let r = null_missing_router();
    let find = |filter: Document| -> Vec<i32> {
        let resp = r
            .handle(op(doc! { "find": "F", "filter": filter, "$db": "t" }))
            .body;
        let mut v: Vec<i32> = drain(&r, resp)
            .iter()
            .filter_map(|d| d.get_i32("_id").ok())
            .collect();
        v.sort_unstable();
        v
    };

    // Query semantics: null and missing.
    assert_eq!(
        find(doc! { "k": Bson::Null }),
        vec![1, 2],
        "query null matches null and missing, not undefined"
    );
    // `$expr` semantics: null only.
    assert_eq!(
        find(doc! { "$expr": { "$eq": ["$k", Bson::Null] } }),
        vec![1],
        "$expr $eq null must match neither a missing field nor undefined"
    );
    // A missing path compares as `undefined`, so `$eq` against undefined
    // matches BOTH the undefined document and the missing one.
    assert_eq!(
        find(doc! { "$expr": { "$eq": ["$k", Bson::Undefined] } }),
        vec![2, 3],
        "a missing path equals undefined"
    );
}

#[test]
fn the_comparison_family_sees_missing_as_distinct_from_null_everywhere() {
    // Probed: mongod's missing-vs-null distinction is not `$expr`-only. The
    // same `$eq` behaves identically in `$project`, `$cond`, `$group` and an
    // update pipeline, so the fix belongs in the comparison operators rather
    // than in the `$expr` arm.
    let r = null_missing_router();

    let resp = r
        .handle(op(doc! {
            "aggregate": "F",
            "pipeline": [doc! { "$project": {
                "_id": 1,
                "eq": { "$eq": ["$k", Bson::Null] },
                "ne": { "$ne": ["$k", Bson::Null] },
                "cmp": { "$cmp": ["$k", Bson::Null] },
                "gt": { "$gt": ["$k", Bson::Null] },
                "lt": { "$lt": ["$k", Bson::Null] },
                "in": { "$in": ["$k", [Bson::Null]] },
                "type": { "$type": "$k" },
            } }],
            "cursor": {},
            "$db": "t",
        }))
        .body;
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    let by_id = |want: i32| -> Document {
        drain(&r, resp.clone())
            .into_iter()
            .find(|d| d.get_i32("_id").ok() == Some(want))
            .unwrap_or_else(|| panic!("no _id {want}"))
    };

    // _id 1 = null, 2 = missing, 3 = undefined, 4 = [], 5 = "a"
    let null_doc = by_id(1);
    assert!(null_doc.get_bool("eq").unwrap(), "{null_doc:?}");
    assert!(!null_doc.get_bool("ne").unwrap(), "{null_doc:?}");
    assert_eq!(null_doc.get_i32("cmp").unwrap(), 0, "{null_doc:?}");
    assert!(null_doc.get_bool("in").unwrap(), "{null_doc:?}");
    assert_eq!(null_doc.get_str("type").unwrap(), "null", "{null_doc:?}");

    let missing = by_id(2);
    assert!(
        !missing.get_bool("eq").unwrap(),
        "missing must not equal null: {missing:?}"
    );
    assert!(missing.get_bool("ne").unwrap(), "{missing:?}");
    assert_eq!(
        missing.get_i32("cmp").unwrap(),
        -1,
        "missing sorts below null: {missing:?}"
    );
    assert!(!missing.get_bool("gt").unwrap(), "{missing:?}");
    assert!(missing.get_bool("lt").unwrap(), "{missing:?}");
    assert!(
        !missing.get_bool("in").unwrap(),
        "a missing needle is in nothing: {missing:?}"
    );
    assert_eq!(missing.get_str("type").unwrap(), "missing", "{missing:?}");

    // `undefined` is NOT the same value as null to mongod: it sorts strictly
    // below null and does not equal it. Probed 8.3.9 with a raw OP_MSG client
    // (mongosh serialises JavaScript `undefined` as BSON null, so no shell
    // probe reaches this).
    let undef = by_id(3);
    assert!(
        !undef.get_bool("eq").unwrap(),
        "undefined must not equal null: {undef:?}"
    );
    assert!(undef.get_bool("ne").unwrap(), "{undef:?}");
    assert_eq!(
        undef.get_i32("cmp").unwrap(),
        -1,
        "undefined sorts below null: {undef:?}"
    );
    assert!(undef.get_bool("lt").unwrap(), "{undef:?}");
    assert!(!undef.get_bool("gt").unwrap(), "{undef:?}");
    assert!(
        !undef.get_bool("in").unwrap(),
        "undefined is not in [null]: {undef:?}"
    );
    assert_eq!(undef.get_str("type").unwrap(), "undefined", "{undef:?}");

    // An empty array is neither null nor missing.
    let empty = by_id(4);
    assert!(!empty.get_bool("eq").unwrap(), "{empty:?}");
    assert_eq!(empty.get_i32("cmp").unwrap(), 1, "{empty:?}");
    assert_eq!(empty.get_str("type").unwrap(), "array", "{empty:?}");

    // Two missing paths equal each other.
    let resp = r
        .handle(op(doc! {
            "aggregate": "F",
            "pipeline": [doc! { "$project": { "_id": 1, "e": { "$eq": ["$nope", "$alsonope"] } } }],
            "cursor": {}, "$db": "t",
        }))
        .body;
    for d in drain(&r, resp) {
        assert!(d.get_bool("e").unwrap(), "missing == missing: {d:?}");
    }
}

#[test]
fn a_missing_path_is_still_omitted_falsy_and_null_to_other_operators() {
    // The comparison fix is scoped: everything else keeps collapsing a missing
    // path to `null`, which several pinned behaviours depend on.
    let r = null_missing_router();
    let resp = r
        .handle(op(doc! {
            "aggregate": "F",
            "pipeline": [doc! { "$project": {
                "_id": 1,
                "m": "$nope",
                "d": { "$toString": "$nope" },
                "c": { "$cond": ["$nope", "yes", "no"] },
                "i": { "$ifNull": ["$nope", "dflt"] },
            } }],
            "cursor": {}, "$db": "t",
        }))
        .body;
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    for d in drain(&r, resp) {
        assert!(
            !d.contains_key("m"),
            "a bare missing path is omitted: {d:?}"
        );
        assert_eq!(
            d.get_str("d").unwrap_or(""),
            "",
            "toString of missing: {d:?}"
        );
        assert_eq!(d.get_str("c").unwrap(), "no", "missing is falsy: {d:?}");
        assert_eq!(d.get_str("i").unwrap(), "dflt", "$ifNull: {d:?}");
    }
}
