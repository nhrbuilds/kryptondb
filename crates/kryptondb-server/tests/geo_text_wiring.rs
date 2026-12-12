//! The server-level wiring of `$text` and the geospatial operators.
//!
//! Every expected value here was produced by a real `mongod` 9.0.9 (the
//! reference server the project probes), not by this implementation.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn insert(router: &Router, coll: &str, docs: Vec<Document>) -> Document {
    router
        .handle(op(doc! { "insert": coll, "documents": docs, "$db": "t" }))
        .body
}

fn find(router: &Router, coll: &str, filter: Document) -> Document {
    router
        .handle(op(doc! { "find": coll, "filter": filter, "$db": "t" }))
        .body
}

fn find_with(router: &Router, coll: &str, filter: Document, extra: Document) -> Document {
    let mut body = doc! { "find": coll, "filter": filter, "$db": "t" };
    for (k, v) in extra {
        body.insert(k, v);
    }
    router.handle(op(body)).body
}

fn first_batch(reply: &Document) -> Vec<Document> {
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document().cloned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn error_of(reply: &Document) -> (i32, String) {
    let code = match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => -1,
    };
    let msg = reply.get_str("errmsg").unwrap_or_default().to_string();
    (code, msg)
}

fn scores(reply: &Document) -> Vec<(i32, f64)> {
    first_batch(reply)
        .iter()
        .map(|d| {
            let id = d.get_i32("_id").unwrap_or(-1);
            let score = d.get("score").and_then(|v| v.as_f64()).unwrap_or(-1.0);
            (id, score)
        })
        .collect()
}

// ---------------------------------------------------------------- $text ----

/// A `$text` query without a text index fails with mongod's error.
#[test]
fn text_requires_a_text_index() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "body": "the quick brown fox" }],
    );
    let reply = find(&router, "t", doc! { "$text": { "$search": "fox" } });
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 27, "{:?}", reply);
    assert_eq!(msg, "text index required for $text query");
}

/// The text score is mongod's: the term frequency decays geometrically and
/// the field length normalizes it.
#[test]
fn text_score_matches_mongod() {
    let router = router();
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "body": "the quick brown fox jumps over the lazy dog" },
            doc! { "_id": 2, "body": "a slow green turtle sleeps" },
        ],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "body": "text" },  "name": "body_text" }],
        "$db": "t",
    }));
    let reply = find_with(
        &router,
        "t",
        doc! { "$text": { "$search": "fox" } },
        doc! { "projection": { "score": { "$meta": "textScore" } } },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let got = scores(&reply);
    assert_eq!(got.len(), 1, "{:?}", reply);
    assert_eq!(got[0].0, 1);
    assert!(
        (got[0].1 - 0.5833333333333334).abs() < 1e-12,
        "score was {}",
        got[0].1
    );

    // Two terms: the score is the sum of the terms' scores.
    let reply = find_with(
        &router,
        "t",
        doc! { "$text": { "$search": "fox dog" } },
        doc! { "projection": { "score": { "$meta": "textScore" } } },
    );
    let got = scores(&reply);
    assert!(
        (got[0].1 - 1.1666666666666667).abs() < 1e-12,
        "score was {}",
        got[0].1
    );
}

/// A negated term excludes the documents that contain it.
#[test]
fn text_negation_and_phrase() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "body": "the quick brown fox jumps over the lazy dog" }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "body": "text" },  "name": "body_text" }],
        "$db": "t",
    }));
    let reply = find(&router, "t", doc! { "$text": { "$search": "fox -dog" } });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert!(first_batch(&reply).is_empty(), "{:?}", reply);

    let reply = find_with(
        &router,
        "t",
        doc! { "$text": { "$search": "\"quick brown\"" } },
        doc! { "projection": { "score": { "$meta": "textScore" } } },
    );
    let got = scores(&reply);
    assert_eq!(got.len(), 1, "{:?}", reply);
    assert!(
        (got[0].1 - 1.1666666666666667).abs() < 1e-12,
        "score was {}",
        got[0].1
    );
}

/// Stemming: "jumping" finds "jumps", "dogs" finds "dog".
#[test]
fn text_stems_the_query() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "body": "a green turtle sleeps" }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "body": "text" },  "name": "body_text" }],
        "$db": "t",
    }));
    let reply = find(&router, "t", doc! { "$text": { "$search": "sleeping" } });
    assert_eq!(first_batch(&reply).len(), 1, "{:?}", reply);
}

/// A case-sensitive query does not match a differently cased document.
#[test]
fn text_case_sensitivity() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "body": "the quick brown fox" }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "body": "text" },  "name": "body_text" }],
        "$db": "t",
    }));
    // A query is lowercased unless it asks for case sensitivity.
    let reply = find(&router, "t", doc! { "$text": { "$search": "Fox" } });
    assert_eq!(first_batch(&reply).len(), 1, "{:?}", reply);
    let reply = find(
        &router,
        "t",
        doc! { "$text": { "$search": "Fox", "$caseSensitive": true } },
    );
    assert!(first_batch(&reply).is_empty(), "{:?}", reply);
}

/// A `$text` clause without a search string is mongod's error.
#[test]
fn text_requires_a_search_string() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "body": "fox" }]);
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "body": "text" },  "name": "body_text" }],
        "$db": "t",
    }));
    let reply = find(&router, "t", doc! { "$text": {} });
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 4, "{:?}", reply);
    assert!(msg.contains("$search"), "{msg}");
}

/// An unsupported language is mongod's error.
#[test]
fn text_rejects_an_unknown_language() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "body": "fox" }]);
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "body": "text" },  "name": "body_text" }],
        "$db": "t",
    }));
    let reply = find(
        &router,
        "t",
        doc! { "$text": { "$search": "fox", "$language": "klingon" } },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{:?}", reply);
    assert!(msg.contains("unsupported language"), "{msg}");
}

/// A `$meta` projection without a text query cannot produce a value.
#[test]
fn meta_needs_a_text_query() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "body": "fox" }]);
    let reply = find_with(
        &router,
        "t",
        doc! {},
        doc! { "projection": { "score": { "$meta": "textScore" } } },
    );
    let (code, _) = error_of(&reply);
    assert_eq!(code, 40218, "{:?}", reply);
}

/// Sorting by the text score orders by descending score.
#[test]
fn text_sort_by_score() {
    let router = router();
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "body": "alpha alpha alpha" },
            doc! { "_id": 2, "body": "alpha beta gamma delta" },
        ],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "body": "text" },  "name": "body_text" }],
        "$db": "t",
    }));
    let reply = find_with(
        &router,
        "t",
        doc! { "$text": { "$search": "alpha" } },
        doc! {
            "projection": { "score": { "$meta": "textScore" } },
            "sort": { "score": { "$meta": "textScore" } },
        },
    );
    let got = scores(&reply);
    assert_eq!(got.len(), 2, "{:?}", reply);
    assert_eq!(got[0].0, 1, "the higher score comes first: {:?}", got);
    assert!((got[0].1 - 1.75).abs() < 1e-12, "score was {}", got[0].1);
    assert!((got[1].1 - 0.625).abs() < 1e-12, "score was {}", got[1].1);
}

/// A weighted text index weighs the fields, like mongod.
#[test]
fn text_index_weights() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "a": "alpha", "b": "beta" }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{
            "key": { "a": "text", "b": "text" },
            "weights": { "b": 5.0 },
            "name": "a_text_b_text",
        }],
        "$db": "t",
    }));
    let reply = find_with(
        &router,
        "t",
        doc! { "$text": { "$search": "alpha beta" } },
        doc! { "projection": { "score": { "$meta": "textScore" } } },
    );
    let got = scores(&reply);
    assert_eq!(got.len(), 1, "{:?}", reply);
    assert!((got[0].1 - 6.6).abs() < 1e-12, "score was {}", got[0].1);
}

/// A text index over an array field indexes every element.
#[test]
fn text_index_over_an_array() {
    let router = router();
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "a": ["alpha", "beta"] },
            doc! { "_id": 2, "a": "gamma" },
        ],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "a": "text" },  "name": "a_text" }],
        "$db": "t",
    }));
    let reply = find_with(
        &router,
        "t",
        doc! { "$text": { "$search": "beta" } },
        doc! { "projection": { "score": { "$meta": "textScore" } } },
    );
    let got = scores(&reply);
    assert_eq!(got.len(), 1, "{:?}", reply);
    assert!((got[0].1 - 1.1).abs() < 1e-12, "score was {}", got[0].1);
}

/// A nested text index scores the nested field's own value.
#[test]
fn text_index_over_a_nested_field() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "o": { "t": "alpha beta" } }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "o.t": "text" },  "name": "o.t_text" }],
        "$db": "t",
    }));
    let reply = find_with(
        &router,
        "t",
        doc! { "$text": { "$search": "beta" } },
        doc! { "projection": { "score": { "$meta": "textScore" } } },
    );
    let got = scores(&reply);
    assert_eq!(got.len(), 1, "{:?}", reply);
    assert!((got[0].1 - 0.75).abs() < 1e-12, "score was {}", got[0].1);
}

/// `listIndexes` echoes the text index's configuration.
#[test]
fn text_index_is_echoed() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "a": "x" }]);
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{
            "key": { "a": "text" },
            "weights": { "a": 3.0 },
            "name": "a_text",
            "default_language": "english",
            "language_override": "lang",
        }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! { "listIndexes": "t", "$db": "t" }))
        .body;
    let batch = first_batch(&reply);
    let text = batch
        .iter()
        .find(|d| d.get_str("name").unwrap_or_default().starts_with("a_text"))
        .expect("the text index");
    assert_eq!(
        text.get("weights")
            .and_then(|w| w.as_document())
            .and_then(|w| w.get_i32("a").ok()),
        Some(3),
        "mongod echoes the weight as an int32"
    );
    assert_eq!(text.get_str("default_language"), Ok("english"));
    assert_eq!(text.get_str("language_override"), Ok("lang"));
}

/// One text index per collection, like mongod.
#[test]
fn only_one_text_index_per_collection() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "a": "x", "b": "y" }]);
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "a": "text" },  "name": "a_text" }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "createIndexes": "t",
            "indexes": [{ "key": { "b": "text" },  "name": "b_text" }],
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 67, "{:?}", reply);
    assert!(msg.contains("only one text index per collection"), "{msg}");
}

// ----------------------------------------------------------------- geo ----

/// A `$near` query without a geospatial index is mongod's error.
#[test]
fn near_requires_a_geo_index() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [-73.9667, 40.78] } }],
    );
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": { "$geometry": { "type": "Point", "coordinates": [-73.9667, 40.78] } } } },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 291, "{:?}", reply);
    // mongod 9.0.9's plan enumerator describes the query it could not plan
    // before the planner's sentence (`probe_geo_near.py` records the same text
    // from the server).
    assert_eq!(
        msg,
        "error enumerating plans for query: ns=t.tTree: GEONEAR  field=loc maxdist=1.79769e+308 isNearSphere=0\nSort: {}\nProj: {}\n planner returned error :: caused by :: unable to find index for $geoNear query"
    );
}

/// A 2dsphere index serves `$near`, and the results come back nearest
/// first with mongod's distances.
#[test]
fn near_on_a_2dsphere_index() {
    let router = router();
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [-73.9667, 40.78] } },
            doc! { "_id": 2, "loc": { "type": "Point", "coordinates": [-73.9833, 40.75] } },
        ],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "loc": "2dsphere" },  "name": "loc_2dsphere" }],
        "$db": "t",
    }));
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": { "$geometry": { "type": "Point", "coordinates": [-73.9667, 40.78] } } } },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let ids: Vec<i32> = first_batch(&reply)
        .iter()
        .map(|d| d.get_i32("_id").unwrap_or(-1))
        .collect();
    assert_eq!(ids, vec![1, 2], "{:?}", reply);
}

/// A 2dsphere index does not serve legacy coordinates.
#[test]
fn near_with_legacy_coordinates_needs_a_2d_index() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [-73.9667, 40.78] } }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "loc": "2dsphere" },  "name": "loc_2dsphere" }],
        "$db": "t",
    }));
    let reply = find(&router, "t", doc! { "loc": { "$near": [-73.9667, 40.78] } });
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 291, "{:?}", reply);
    assert_eq!(
        msg,
        "error enumerating plans for query: ns=t.tTree: GEONEAR  field=loc maxdist=1.79769e+308 isNearSphere=0\nSort: {}\nProj: {}\n planner returned error :: caused by :: unable to find index for $geoNear query"
    );
}

/// A 2d index serves `$near` with legacy coordinates, in coordinate units.
#[test]
fn near_on_a_2d_index() {
    let router = router();
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "p": [0, 0] },
            doc! { "_id": 2, "p": [3, 4] },
            doc! { "_id": 3, "p": [10, 10] },
        ],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "p": "2d" },  "name": "p_2d" }],
        "$db": "t",
    }));
    let reply = find(&router, "t", doc! { "p": { "$near": [0, 0] } });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let ids: Vec<i32> = first_batch(&reply)
        .iter()
        .map(|d| d.get_i32("_id").unwrap_or(-1))
        .collect();
    assert_eq!(ids, vec![1, 2, 3], "{:?}", reply);

    // `$maxDistance` is in coordinate units.
    let reply = find(
        &router,
        "t",
        doc! { "p": { "$near": [0, 0], "$maxDistance": 5.1 } },
    );
    let ids: Vec<i32> = first_batch(&reply)
        .iter()
        .map(|d| d.get_i32("_id").unwrap_or(-1))
        .collect();
    assert_eq!(ids, vec![1, 2], "{:?}", reply);
}

/// `$geoWithin` and `$geoIntersects` work without an index.
#[test]
fn geo_within_and_intersects_need_no_index() {
    let router = router();
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "g": { "type": "Point", "coordinates": [5, 5] } },
            doc! { "_id": 2, "g": { "type": "Point", "coordinates": [50, 50] } },
        ],
    );
    let reply = find(
        &router,
        "t",
        doc! { "g": { "$geoWithin": { "$geometry": { "type": "Polygon", "coordinates": [[[0, 0], [0, 10], [10, 10], [10, 0], [0, 0]]] } } } },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let ids: Vec<i32> = first_batch(&reply)
        .iter()
        .map(|d| d.get_i32("_id").unwrap_or(-1))
        .collect();
    assert_eq!(ids, vec![1], "{:?}", reply);

    let reply = find(
        &router,
        "t",
        doc! { "g": { "$geoIntersects": { "$geometry": { "type": "Point", "coordinates": [5, 5] } } } },
    );
    let ids: Vec<i32> = first_batch(&reply)
        .iter()
        .map(|d| d.get_i32("_id").unwrap_or(-1))
        .collect();
    assert_eq!(ids, vec![1], "{:?}", reply);
}

/// `$geoNear` without a geospatial index is mongod's error.
#[test]
fn geo_near_requires_a_geo_index() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "g": { "type": "Point", "coordinates": [0, 0] } }],
    );
    let reply = router
        .handle(op(doc! {
            "aggregate": "t",
            "pipeline": [{
                "$geoNear": {
                    "near": { "type": "Point", "coordinates": [0, 0] },
                    "spherical": true,
                },
            }],
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    // Without a `key` the stage rides the collection's only geospatial index.
    // mongod 9.0.9 answers its IndexNotFound code 27 with this sentence, before
    // any plan is enumerated; 9.0.9 answered 291 here instead.
    assert_eq!(code, 27, "{:?}", reply);
    assert_eq!(
        msg, "$geoNear requires a 2d or 2dsphere index, but none were found",
        "{:?}",
        reply
    );
}

/// `$geoNear` computes the distance like mongod: meters for a 2dsphere
/// index, coordinate units for a 2d index.
#[test]
fn geo_near_distances() {
    let router = router();
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "g": { "type": "Point", "coordinates": [-73.9667, 40.78] } },
            doc! { "_id": 2, "g": { "type": "Point", "coordinates": [-73.9833, 40.75] } },
        ],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "g": "2dsphere" },  "name": "g_2dsphere" }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "aggregate": "t",
            "pipeline": [{
                "$geoNear": {
                    "near": { "type": "Point", "coordinates": [-73.9667, 40.78] },
                    "spherical": true,
                    "distanceField": "d",
                    "key": "g",
                },
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let docs = first_batch(&reply);
    assert_eq!(docs.len(), 2, "{:?}", reply);
    assert_eq!(docs[0].get_i32("_id"), Ok(1));
    assert_eq!(docs[0].get_f64("d"), Ok(0.0));
    let d = docs[1].get_f64("d").unwrap();
    assert!(
        (d - 3620.984580201546).abs() < 1e-6,
        "distance was {d}, mongod says 3620.984580201546"
    );
}

/// `$geoNear` must be the first stage.
#[test]
fn geo_near_must_be_first() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "g": { "type": "Point", "coordinates": [0, 0] } }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "g": "2dsphere" },  "name": "g_2dsphere" }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "aggregate": "t",
            "pipeline": [
                { "$match": { "_id": 1 } },
                { "$geoNear": {
                    "near": { "type": "Point", "coordinates": [0, 0] },
                    "spherical": true,
                    "key": "g",
                } },
            ],
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 40603, "{:?}", reply);
    assert!(msg.contains("$geoNear was not the first stage"), "{msg}");
}

/// A geospatial index is echoed by `listIndexes`.
#[test]
fn geo_index_is_echoed() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "g": { "type": "Point", "coordinates": [0, 0] } }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "g": "2dsphere" },  "name": "g_2dsphere" }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! { "listIndexes": "t", "$db": "t" }))
        .body;
    let batch = first_batch(&reply);
    let geo = batch
        .iter()
        .find(|d| d.get_str("name").unwrap_or_default() == "g_2dsphere")
        .expect("the geo index");
    assert_eq!(
        geo.get_document("key").unwrap().get_str("g"),
        Ok("2dsphere")
    );
}
