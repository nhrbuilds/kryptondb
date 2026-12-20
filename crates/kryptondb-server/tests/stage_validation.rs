//! Stage-spec validation: mongod parses every stage before the pipeline
//! runs, so a malformed stage is a loud error with mongod's own code,
//! never a silently skipped stage. Probed on 9.0.9.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("sv", "c", vec![doc! { "_id": 1, "a": 1, "arr": [1, 2] }])
        .unwrap();
    Router::new(e)
}

fn agg(r: &Router, pipeline: impl Into<Bson>) -> Document {
    r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": pipeline.into(),
        "cursor": {},
        "$db": "sv",
    }))
    .body
}

fn expect_error(r: &Router, pipeline: Bson, code: i32, errmsg: &str) {
    let body = agg(r, pipeline);
    assert_eq!(body.get("ok"), Some(&Bson::Double(0.0)), "{:?}", body);
    assert_eq!(body.get_i32("code"), Ok(code), "{:?}", body);
    assert_eq!(body.get_str("errmsg"), Ok(errmsg), "{:?}", body);
}

#[test]
fn the_pipeline_must_be_an_array_of_objects() {
    let r = router();
    for pipeline in [
        Bson::String("notanarray".into()),
        Bson::Int32(5),
        Bson::Array(vec![Bson::String("notadoc".into())]),
        Bson::Array(vec![Bson::Int32(5)]),
    ] {
        expect_error(
            &r,
            pipeline,
            14,
            "Each element of the 'pipeline' array must be an object",
        );
    }
}

#[test]
fn stage_specs_are_validated_like_mongod() {
    let r = router();

    // $match
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$match": "notadoc" }.into()]),
        15959,
        "the match filter must be an expression in an object",
    );

    // $sort
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$sort": "notadoc" }.into()]),
        15973,
        "the $sort key specification must be an object",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$sort": doc! {} }.into()]),
        15976,
        "$sort stage must have at least one sort key",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$sort": doc! { "a": "asc" } }.into()]),
        15974,
        "Illegal key in $sort specification: a: \"asc\"",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$sort": doc! { "a": 0 } }.into()]),
        15975,
        "$sort key ordering must be 1 (for ascending) or -1 (for descending)",
    );

    // $group
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$group": "notadoc" }.into()]),
        15947,
        "a group's fields must be specified in an object",
    );
    expect_error(
        &r,
        Bson::Array(vec![
            doc! { "$group": doc! { "n": doc! { "$sum": 1 } } }.into()
        ]),
        15955,
        "a group specification must include an _id",
    );

    // $project
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$project": "notadoc" }.into()]),
        15969,
        "$project specification must be an object",
    );

    // $set / $addFields
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$set": "x" }.into()]),
        40272,
        "$set specification stage must be an object, got string",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$addFields": "x" }.into()]),
        40272,
        "$addFields specification stage must be an object, got string",
    );

    // $limit / $skip
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$limit": "x" }.into()]),
        5107201,
        "invalid argument to $limit stage: Expected a number in: $limit: \"x\"",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$limit": -1 }.into()]),
        5107201,
        "invalid argument to $limit stage: Expected a non-negative number in: $limit: -1",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$skip": "x" }.into()]),
        5107200,
        "invalid argument to $skip stage: Expected a number in: $skip: \"x\"",
    );

    // $count
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$count": 5 }.into()]),
        40156,
        "the count field must be a non-empty string",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$count": "" }.into()]),
        40157,
        "the count field must be a non-empty string",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$count": "$x" }.into()]),
        40158,
        "the count field cannot be a $-prefixed path",
    );

    // $unwind
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$unwind": "arr" }.into()]),
        28818,
        "path option to $unwind stage should be prefixed with a '$': arr",
    );
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$unwind": 42 }.into()]),
        15981,
        "expected either a string or an object as specification for $unwind stage, got int",
    );

    // A stage object with two fields.
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$match": doc! {}, "$limit": 1 }.into()]),
        40323,
        "A pipeline stage specification object must contain exactly one field.",
    );
}

#[test]
fn sort_keys_and_meta_shapes_match_mongod() {
    let r = router();

    // A `$`-prefixed sort key is mongod's FieldPath error (probed 9.0.9).
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$sort": doc! { "$natural": 1 } }.into()]),
        16410,
        "Consider using $getField or $setField for a field path with '.' or '$'. :: caused by :: FieldPath field names may not start with '$', given '$natural'.",
    );

    // An unknown $meta sort is 31138.
    expect_error(
        &r,
        Bson::Array(vec![
            doc! { "$sort": doc! { "a": doc! { "$meta": "x" } } }.into()
        ]),
        31138,
        "Illegal $meta sort: $meta: \"x\"",
    );

    // The metadata-backed sorts need their query (probed 9.0.9).
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$sort": doc! { "s": doc! { "$meta": "textScore" } } }.into()]),
        40218,
        "Failed to determine whether query system can provide a DISTINCT_SCAN grouping :: caused by :: query requires text score metadata, but it is not available",
    );

    // More than 32 sort keys is 13103.
    let mut many = Document::new();
    for i in 0..33 {
        many.insert(format!("f{i}"), 1_i32);
    }
    expect_error(
        &r,
        Bson::Array(vec![doc! { "$sort": many }.into()]),
        13103,
        "too many compound keys",
    );
}

#[test]
fn text_metadata_rules_match_mongod() {
    let r = router();

    // `$match` with `$text` is only legal as the first stage (probed
    // 9.0.9: 17313).
    expect_error(
        &r,
        Bson::Array(vec![
            doc! { "$limit": 5 }.into(),
            doc! { "$match": doc! { "$text": doc! { "$search": "x" } } }.into(),
        ]),
        17313,
        "$match with $text is only allowed as the first pipeline stage",
    );

    // A `$meta: "textScore"` expression without the text query is 40218
    // with the bare message (the `$sort` stage gets the planner prefix).
    expect_error(
        &r,
        Bson::Array(vec![
            doc! { "$project": doc! { "s": doc! { "$meta": "textScore" } } }.into(),
        ]),
        40218,
        "query requires text score metadata, but it is not available",
    );
    expect_error(
        &r,
        Bson::Array(vec![
            doc! { "$set": doc! { "s": doc! { "$meta": "textScore" } } }.into(),
        ]),
        40218,
        "query requires text score metadata, but it is not available",
    );
}

#[test]
fn valid_stages_still_run() {
    let r = router();
    for pipeline in [
        doc! { "$match": doc! { "a": 1 } },
        doc! { "$sort": doc! { "a": 1, "_id": -1 } },
        doc! { "$group": doc! { "_id": "$a", "n": doc! { "$sum": 1 } } },
        doc! { "$project": doc! { "a": 1 } },
        doc! { "$set": doc! { "b": 1 } },
        doc! { "$limit": 1 },
        doc! { "$skip": 0 },
        doc! { "$count": "n" },
        doc! { "$unwind": "$arr" },
    ] {
        let body = agg(&r, Bson::Array(vec![Bson::Document(pipeline.clone())]));
        assert_eq!(
            body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{pipeline:?} must run: {body:?}"
        );
    }
}

/// An unknown stage is refused while the pipeline is parsed, so inline
/// `explain: true` (which never runs a stage) refuses it too, instead of
/// answering ok with zero documents.
#[test]
fn unknown_stage_is_refused_under_inline_explain() {
    let r = router();
    let body = r
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$definitelyUnknownStage": { "x": 1 } }],
            "cursor": {},
            "explain": true,
            "$db": "sv",
        }))
        .body;
    assert_eq!(body.get("ok"), Some(&Bson::Double(0.0)), "{body:?}");
    assert_eq!(body.get_i32("code"), Ok(40324), "{body:?}");
    assert_eq!(body.get_str("codeName"), Ok("Location40324"), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Unrecognized pipeline stage name: '$definitelyUnknownStage'"),
        "{body:?}"
    );
    // Without explain the executor already refused it; keep both paths pinned.
    let body = agg(
        &r,
        Bson::Array(vec![doc! { "$definitelyUnknownStage": { "x": 1 } }.into()]),
    );
    assert_eq!(body.get_i32("code"), Ok(40324), "{body:?}");
}
