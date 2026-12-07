//! Aggregation expression operators must evaluate or fail loudly.
//!
//! Silently storing `{"$toUpper": "alice"}` as the value of a field is data
//! corruption: the agent believes it computed a string and got a document
//! instead. Real mongod evaluates the operator, or rejects the pipeline.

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

fn router_with_docs() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "name": "alice", "n": 10, "flag": true },
            doc! { "_id": 2, "name": "bob", "n": 20, "flag": false },
        ],
    )
    .unwrap();
    Router::new(e)
}

/// A real expression operator must be evaluated, not stored as a literal.
#[test]
fn known_expression_operators_are_evaluated() {
    let router = router_with_docs();

    // $toUpper
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "upper": { "$toUpper": "$name" } } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 2);
    assert_eq!(
        batch[0].get_str("upper").ok(),
        Some("ALICE"),
        "$toUpper must evaluate to a string, got {:?}",
        batch[0]
    );

    // $toLower
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "lower": { "$toLower": "$name" } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch[0].get_str("lower").ok(), Some("alice"));

    // $concat, real mongod requires string arguments, so a numeric field
    // must be converted with $toString first.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "label": { "$concat": ["$name", "-", { "$toString": "$n" }] } } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch[0].get_str("label").ok(),
        Some("alice-10"),
        "$concat must evaluate, got {:?}",
        batch[0]
    );

    // $concat with a non-string argument must fail, exactly like mongod.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "label": { "$concat": ["$name", "$n"] } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "$concat with a numeric argument must fail like mongod: {:?}",
        resp.body
    );

    // $add (arithmetic)
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "double": { "$add": ["$n", 5] } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch[0].get_i32("double").ok(),
        Some(15),
        "$add must evaluate, got {:?}",
        batch[0]
    );

    // $multiply
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "x2": { "$multiply": ["$n", 2] } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch[0].get_i32("x2").ok(), Some(20));
}

/// $cond / $ifNull / $switch must produce real values.
#[test]
fn conditional_operators_are_evaluated() {
    let router = router_with_docs();

    // $cond
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "size": { "$cond": { "if": { "$gt": ["$n", 15] }, "then": "big", "else": "small" } } } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let batch = first_batch(&resp.body);
    assert_eq!(batch[0].get_str("size").ok(), Some("small"));
    assert_eq!(batch[1].get_str("size").ok(), Some("big"));

    // $ifNull
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "safe": { "$ifNull": ["$missing", "fallback"] } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch[0].get_str("safe").ok(), Some("fallback"));

    // $switch
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": {
            "tier": { "$switch": {
                "branches": [{ "case": { "$gt": ["$n", 15] }, "then": "high" }],
                "default": "low"
            } }
        } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let batch = first_batch(&resp.body);
    assert_eq!(batch[0].get_str("tier").ok(), Some("low"));
    assert_eq!(batch[1].get_str("tier").ok(), Some("high"));
}

/// An unknown operator must FAIL LOUDLY, never be stored as data.
#[test]
fn unknown_expression_operator_fails_loudly() {
    let router = router_with_docs();

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$addFields": { "x": { "$totallyUnknownOp": "$name" } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "an unknown operator must fail, not silently mangle: {:?}",
        resp.body
    );
    // mongod reports unrecognized expression operators with code 168
    // ("Unrecognized expression"), never a silent stored value.
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(168)),
        "unknown operator must use mongod's expression error code: {:?}",
        resp.body
    );
    // The document must NOT have been polluted with the operator literal.
    let found = router.handle(op(doc! {"find": "c", "$db": "t"}));
    let batch = first_batch(&found.body);
    for d in &batch {
        assert!(
            d.get("x").is_none(),
            "a rejected pipeline must not write anything: {:?}",
            d
        );
    }
}

/// The same rule must hold inside $project, which shares the evaluator.
#[test]
fn unknown_operator_in_project_fails_loudly() {
    let router = router_with_docs();
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "x": { "$totallyUnknownOp": "$name" } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "unknown operator in $project must fail: {:?}",
        resp.body
    );
}

/// $group with an expression _id must evaluate it.
#[test]
fn group_by_expression_evaluates() {
    let router = router_with_docs();
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": { "_id": { "$toUpper": "$name" }, "total": { "$sum": "$n" } } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 2);
    let ids: Vec<String> = batch
        .iter()
        .map(|d| d.get_str("_id").unwrap_or_default().to_string())
        .collect();
    assert!(
        ids.contains(&"ALICE".to_string()),
        "group key must be the evaluated expression: {:?}",
        ids
    );
}

/// The trim family refuses a `chars` set over 4096 BYTES, the way mongod
/// does (probed 8.3.9 and 9.0.8). Accepting it and trimming anyway answers
/// with a wrong VALUE, which is worse than a refusal.
#[test]
fn trim_refuses_chars_over_4096_bytes() {
    let router = router_with_docs();
    for name in ["$trim", "$ltrim", "$rtrim"] {
        // 4096 bytes is accepted.
        let resp = router.handle(op(trim_pipeline(name, 4096)));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "4096 bytes must be accepted: {:?}",
            resp.body
        );

        // 4097 bytes is refused, with mongod's code and message.
        let resp = router.handle(op(trim_pipeline(name, 4097)));
        assert_eq!(
            resp.body.get("code"),
            Some(&Bson::Int32(12066800)),
            "{name}: {:?}",
            resp.body
        );
        assert_eq!(
            resp.body.get("codeName"),
            Some(&Bson::String("Location12066800".into())),
            "{name}: {:?}",
            resp.body
        );
        let expected = format!(
            "Executor error during aggregate command on namespace: t.c :: caused by :: {name} requires 'chars' to be not greater than 4096 bytes, got 4097 bytes instead."
        );
        assert_eq!(
            resp.body.get_str("errmsg"),
            Ok(expected.as_str()),
            "{name}: {:?}",
            resp.body
        );
    }
}

/// The limit is on BYTES, not on characters: 2048 two-byte characters are
/// 4096 bytes and are accepted.
#[test]
fn trim_counts_bytes_not_characters() {
    let router = router_with_docs();
    let resp = router.handle(op(trim_pipeline("$trim", 4096)));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "2048 two-byte characters are 4096 bytes: {:?}",
        resp.body
    );
    let resp = router.handle(op(trim_pipeline("$trim", 4098)));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(12066800)),
        "2049 two-byte characters are 4098 bytes: {:?}",
        resp.body
    );
}

/// An aggregate that trims with a `chars` set of `bytes` bytes.
fn trim_pipeline(op_name: &str, bytes: usize) -> Document {
    let mut trim = Document::new();
    trim.insert("input", "$name");
    trim.insert("chars", "z".repeat(bytes));
    let mut expr = Document::new();
    expr.insert(op_name, trim);
    let mut project = Document::new();
    project.insert("_id", 0);
    project.insert("x", expr);
    let mut stage = Document::new();
    stage.insert("$project", project);
    doc! {
        "aggregate": "c",
        "pipeline": [stage],
        "$db": "t",
    }
}
