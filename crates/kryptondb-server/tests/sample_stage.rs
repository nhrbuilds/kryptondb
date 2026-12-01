//! `$sample`: mongod's random subset stage. Probed on 8.3.9:
//!  - the spec must be an object (28745 "the $sample stage specification must
//!    be an object"),
//!  - it must carry a numeric `size` (28746 "size argument to $sample must be
//!    a number"), no other option (28748 "unrecognized option to $sample: X")
//!    and it must carry one at all (28749 "$sample stage must specify a
//!    size"),
//!  - the size must be positive (28747 "size argument to $sample must be a
//!    positive integer"),
//!  - the sampled documents come back in a RANDOM order, and two runs over
//!    the same documents differ.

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
    e.insert_documents(
        "s",
        "c",
        (0..10).map(|i| doc! { "_id": i }).collect::<Vec<_>>(),
    )
    .unwrap();
    Router::new(e)
}

fn sampled(r: &Router, spec: impl Into<Bson>) -> Document {
    r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$sample": spec }],
        "cursor": {},
        "$db": "s",
    }))
    .body
}

fn ids(body: &Document) -> Vec<i32> {
    body.get_document("cursor")
        .ok()
        .and_then(|c| c.get("firstBatch"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document().and_then(|d| d.get_i32("_id").ok()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn sample_is_random_and_sized() {
    let r = router();

    // The sample has the requested size...
    let first = ids(&sampled(&r, doc! { "size": 5 }));
    assert_eq!(first.len(), 5, "{:?}", first);

    // ...and two runs over the same documents differ (mongod's $sample is
    // a sort by a random value, so both the subset and its order move).
    let second = ids(&sampled(&r, doc! { "size": 5 }));
    let third = ids(&sampled(&r, doc! { "size": 5 }));
    assert!(
        first != second || first != third,
        "$sample returned the same ids every run: {first:?} {second:?} {third:?}"
    );

    // A size larger than the collection returns everything.
    let all = ids(&sampled(&r, doc! { "size": 20 }));
    assert_eq!(all.len(), 10, "{:?}", all);

    // A fractional size is truncated like mongod's safeNumberLong().
    let frac = ids(&sampled(&r, doc! { "size": 2.5 }));
    assert_eq!(frac.len(), 2, "{:?}", frac);
}

#[test]
fn sample_validation_matches_mongod() {
    let r = router();
    for (spec, code, errmsg) in [
        (
            Bson::Int32(5),
            28745,
            "the $sample stage specification must be an object",
        ),
        (
            doc! { "size": "x" }.into(),
            28746,
            "size argument to $sample must be a number",
        ),
        (
            doc! { "size": 0 }.into(),
            28747,
            "size argument to $sample must be a positive integer",
        ),
        (
            doc! { "size": -1 }.into(),
            28747,
            "size argument to $sample must be a positive integer",
        ),
        (
            doc! { "size": 3, "bogus": 1 }.into(),
            28748,
            "unrecognized option to $sample: bogus",
        ),
        (doc! {}.into(), 28749, "$sample stage must specify a size"),
    ] {
        let body = sampled(&r, spec.clone());
        assert_eq!(body.get("ok"), Some(&Bson::Double(0.0)), "{:?}", body);
        assert_eq!(body.get_i32("code"), Ok(code), "{:?}", body);
        assert_eq!(body.get_str("errmsg"), Ok(errmsg), "{:?}", body);
    }
}
