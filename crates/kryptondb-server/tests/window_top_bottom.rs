//! The `$top`, `$topN`, `$bottom` and `$bottomN` window functions.
//!
//! mongod's rules (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-08):
//! the argument is an object with an `output` expression and a `sortBy`
//! document, and the N variants also take an `n`; the value is the first
//! (or the last) row of the window in the operator's OWN sort order.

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
        "t",
        "c",
        vec![
            doc! { "_id": 1, "x": "p", "a": 1, "v": 10, "w": { "k": 1 } },
            doc! { "_id": 2, "x": "p", "a": 2, "v": 30, "w": { "k": 2 } },
            doc! { "_id": 3, "x": "p", "a": 3, "v": 20, "w": { "k": 3 } },
        ],
    )
    .unwrap();
    Router::new(e)
}

fn window(r: &Router, output: Document) -> Document {
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$setWindowFields": {
            "partitionBy": "$x",
            "sortBy": { "a": 1 },
            "output": output,
        } }],
        "$db": "t",
    }));
    resp.body
}

fn values(body: &Document) -> Vec<Bson> {
    match body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a
                .iter()
                .filter_map(|v| v.as_document())
                .map(|d| d.get("o").cloned().unwrap_or(Bson::Null))
                .collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

#[test]
fn top_and_bottom_take_the_first_and_the_last_of_the_windows_sort() {
    let r = router();
    // The value of the first row in the operator's own sort order.
    let body = window(
        &r,
        doc! { "o": { "$top": { "output": "$v", "sortBy": { "v": -1 } } } },
    );
    assert_eq!(body.get("ok"), Some(&Bson::Double(1.0)), "{body:?}");
    assert_eq!(
        values(&body),
        vec![Bson::Int32(30), Bson::Int32(30), Bson::Int32(30)],
        "{body:?}"
    );
    // $bottom takes the last one.
    let body = window(
        &r,
        doc! { "o": { "$bottom": { "output": "$v", "sortBy": { "v": 1 } } } },
    );
    assert_eq!(
        values(&body),
        vec![Bson::Int32(30), Bson::Int32(30), Bson::Int32(30)],
        "{body:?}"
    );
    // The N variants answer an array, in the sortBy's own order.
    let body = window(
        &r,
        doc! { "o": { "$topN": { "output": "$v", "n": 2, "sortBy": { "v": -1 } } } },
    );
    assert_eq!(
        values(&body),
        vec![
            Bson::Array(vec![Bson::Int32(30), Bson::Int32(20)]),
            Bson::Array(vec![Bson::Int32(30), Bson::Int32(20)]),
            Bson::Array(vec![Bson::Int32(30), Bson::Int32(20)]),
        ],
        "{body:?}"
    );
    // $bottomN takes the LAST rows, in the sortBy's own order.
    let body = window(
        &r,
        doc! { "o": { "$bottomN": { "output": "$v", "n": 2, "sortBy": { "v": 1 } } } },
    );
    assert_eq!(
        values(&body),
        vec![
            Bson::Array(vec![Bson::Int32(20), Bson::Int32(30)]),
            Bson::Array(vec![Bson::Int32(20), Bson::Int32(30)]),
            Bson::Array(vec![Bson::Int32(20), Bson::Int32(30)]),
        ],
        "{body:?}"
    );
}

#[test]
fn the_top_family_refuses_what_mongod_refuses() {
    let r = router();
    // No 'sortBy'.
    let body = window(&r, doc! { "o": { "$top": { "output": "$v" } } });
    assert_eq!(body.get("code"), Some(&Bson::Int32(5788005)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Missing value for 'sortBy'"),
        "{body:?}"
    );
    // No 'output'.
    let body = window(&r, doc! { "o": { "$top": { "sortBy": { "v": -1 } } } });
    assert_eq!(body.get("code"), Some(&Bson::Int32(5788004)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Missing value for 'output'"),
        "{body:?}"
    );
    // No 'n' (checked before 'output').
    let body = window(&r, doc! { "o": { "$topN": { "output": "$v" } } });
    assert_eq!(body.get("code"), Some(&Bson::Int32(5788003)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Missing value for 'n'"),
        "{body:?}"
    );
    // An unknown argument.
    let body = window(
        &r,
        doc! { "o": { "$top": { "output": "$v", "sortBy": { "v": -1 }, "bogus": 1 } } },
    );
    assert_eq!(body.get("code"), Some(&Bson::Int32(5788002)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Unknown argument to $top 'bogus'"),
        "{body:?}"
    );
    // A 'n' that is not an integer.
    let body = window(
        &r,
        doc! { "o": { "$topN": { "output": "$v", "n": "x", "sortBy": { "v": -1 } } } },
    );
    assert_eq!(body.get("code"), Some(&Bson::Int32(5787902)), "{body:?}");
    // A 'n' that is not positive.
    let body = window(
        &r,
        doc! { "o": { "$topN": { "output": "$v", "n": -1, "sortBy": { "v": -1 } } } },
    );
    assert_eq!(body.get("code"), Some(&Bson::Int32(5787908)), "{body:?}");
    // The argument must be an object.
    let body = window(&r, doc! { "o": { "$top": "$v" } });
    assert_eq!(body.get("code"), Some(&Bson::Int32(5788001)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("specification must be an object; found $top: \"v\""),
        "{body:?}"
    );
}
