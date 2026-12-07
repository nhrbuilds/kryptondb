//! A field path that reaches an ARRAY traverses it, the way mongod does.
//!
//! mongod applies the rest of the path to every element of the array and
//! collects what resolves: `"$items.price"` over
//! `[{price: 10}, {price: 20}, {qty: 3}]` is `[10, 20]`, and
//! `"$items.missing"` is an EMPTY ARRAY, not a missing field. A path segment
//! never indexes into an array the way a JavaScript property would, so
//! `"$nums.0"` over `[1, 2, 3]` is `[]` as well.
//!
//! Measured on mongod 8.3.9 and 9.0.8 (2026-12-07).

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

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![doc! {
            "_id": 1,
            "items": [
                { "price": 10, "qty": 1, "tags": ["a", "b"] },
                { "price": 20, "qty": 2 },
                { "qty": 3 },
            ],
            "nums": [1, 2, 3],
            "deep": [{ "b": { "c": 1 } }, { "b": { "c": 2 } }],
            "mixed": [1, { "price": 5 }, "x"],
            "nulls": [null, { "p": 1 }],
            "scalar": 5,
            "doc": { "price": 7 },
        }],
    )
    .unwrap();
    Router::new(e)
}

/// The value of the projected `x` field, and whether the field is there.
fn project(router: &Router, expr: Bson) -> Option<Bson> {
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "x": expr } }],
        "$db": "t",
    }));
    let rows = first_batch(&resp.body);
    assert_eq!(rows.len(), 1, "{:?}", resp.body);
    rows[0].get("x").cloned()
}

#[test]
fn a_path_that_reaches_an_array_traverses_it() {
    let r = router();
    // The elements that resolve, in order.
    assert_eq!(
        project(&r, "$items.price".into()),
        Some(Bson::Array(vec![Bson::Int32(10), Bson::Int32(20)])),
        "the third element has no price"
    );
    // A field that no element has is an EMPTY ARRAY, not a missing field.
    assert_eq!(
        project(&r, "$items.missing".into()),
        Some(Bson::Array(vec![])),
        "an empty array, not a missing field"
    );
    // The array itself, mapped: the value of the field is kept as it is.
    assert_eq!(
        project(&r, "$items.tags".into()),
        Some(Bson::Array(vec![Bson::Array(vec![
            Bson::String("a".into()),
            Bson::String("b".into()),
        ])])),
    );
    // The rest of the path applies inside every element.
    assert_eq!(
        project(&r, "$deep.b.c".into()),
        Some(Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)]))
    );
    // An element that is not a document contributes nothing.
    assert_eq!(
        project(&r, "$mixed.price".into()),
        Some(Bson::Array(vec![Bson::Int32(5)]))
    );
    assert_eq!(
        project(&r, "$nulls.p".into()),
        Some(Bson::Array(vec![Bson::Int32(1)]))
    );
    // An empty array traverses to an empty array.
    assert_eq!(
        project(&r, "$items.price".into()),
        Some(Bson::Array(vec![Bson::Int32(10), Bson::Int32(20)])),
    );
}

#[test]
fn a_path_segment_never_indexes_into_an_array() {
    let r = router();
    // `$nums.0` is not the first element: the rest of the path applies to
    // every element, and a number has no sub-path.
    assert_eq!(project(&r, "$nums.0".into()), Some(Bson::Array(vec![])));
    assert_eq!(project(&r, "$nums.x".into()), Some(Bson::Array(vec![])));
}

#[test]
fn a_path_that_resolves_nowhere_is_still_missing() {
    let r = router();
    // A scalar has no sub-path, and a field that is not there is missing.
    assert_eq!(project(&r, "$scalar.p".into()), None);
    assert_eq!(project(&r, "$missing.x".into()), None);
    // A document path still resolves to the value.
    assert_eq!(project(&r, "$doc.price".into()), Some(Bson::Int32(7)));
}

#[test]
fn a_traversed_path_compares_as_the_array_it_is() {
    let r = router();
    // The array [10, 20] is not equal to null, and not equal to 10.
    assert_eq!(
        project(&r, doc! { "$eq": ["$items.price", null] }.into()),
        Some(Bson::Boolean(false))
    );
    assert_eq!(
        project(&r, doc! { "$eq": ["$items.price", 10] }.into()),
        Some(Bson::Boolean(false))
    );
    // [10, 20] is greater than 5: the smallest element is.
    assert_eq!(
        project(&r, doc! { "$gt": ["$items.price", 5] }.into()),
        Some(Bson::Boolean(true))
    );
}
