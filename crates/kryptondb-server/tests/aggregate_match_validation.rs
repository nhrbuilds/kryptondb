//! The aggregate streaming head must validate its `$match` filter.
//!
//! `run_pipeline` streams `[$match]? $group` over a plain collection straight
//! into the hashagg (`group_head`), reading the record bytes and running the
//! byte matcher. That path never called `validate_filter`, while the `$match`
//! STAGE arm and every `find`/`count` lane do. So an invalid query was
//! silently answered — usually with 0 documents — instead of raising the
//! error mongod raises.
//!
//! It was reachable from any client, because the driver's `countDocuments` is
//! exactly `[{$match}, {$group: {_id: 1, n: {$sum: 1}}}]`.
//!
//! Probed against mongod 8.3.9: an unknown operator, a bad `$regex` flag, an
//! invalid pattern, a non-integer `$size`, a zero `$mod` divisor and a regex
//! `$ne` operand all raise. Every row below was answered before the fix.

use bson::{doc, Bson, Document, Regex};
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
        "d",
        "c",
        vec![
            doc! { "_id": 1, "s": "v0" },
            doc! { "_id": 2, "s": "v1" },
            doc! { "_id": 3, "s": "v10" },
        ],
    )
    .unwrap();
    Router::new(e)
}

/// The filter, the code mongod raises, and whether mongod's message is
/// reachable. `find` and `count` already agreed with mongod on all of these;
/// the aggregate head did not.
fn invalid_filters() -> Vec<(Document, i32)> {
    vec![
        (doc! { "s": { "$bogusOp": 1 } }, 2),
        (doc! { "s": { "$size": "x" } }, 2),
        (doc! { "s": { "$mod": [0, 1] } }, 2),
        (
            doc! { "s": { "$ne": Bson::RegularExpression(Regex {
            pattern: "^v1".into(), options: String::new() }) } },
            2,
        ),
        (doc! { "s": { "$regex": "v", "$options": "q" } }, 51108),
        (doc! { "s": { "$regex": "(" } }, 51091),
    ]
}

/// The headline: the streaming head must raise what `find` and `count` raise.
#[test]
fn the_streaming_group_head_rejects_an_invalid_match() {
    let router = router();
    for (filter, code) in invalid_filters() {
        let label = format!("{filter:?}");

        // `find` — the reference behaviour, already correct.
        let resp = router.handle(op(doc! {
            "find": "c", "filter": filter.clone(), "$db": "d",
        }));
        assert_eq!(
            resp.body.get("code"),
            Some(&Bson::Int32(code)),
            "find {label} must raise {code}: {:?}",
            resp.body
        );

        // `count` — also already correct.
        let resp = router.handle(op(doc! {
            "count": "c", "query": filter.clone(), "$db": "d",
        }));
        assert_eq!(
            resp.body.get("code"),
            Some(&Bson::Int32(code)),
            "count {label} must raise {code}: {:?}",
            resp.body
        );

        // The streaming head: `[$match, $group]`.
        let resp = router.handle(op(doc! {
            "aggregate": "c",
            "pipeline": [
                { "$match": filter.clone() },
                { "$group": { "_id": 1, "n": { "$sum": 1 } } },
            ],
            "cursor": {},
            "$db": "d",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "aggregate {label} must FAIL, not answer: {:?}",
            resp.body
        );
        assert_eq!(
            resp.body.get("code"),
            Some(&Bson::Int32(code)),
            "aggregate {label} must raise {code}: {:?}",
            resp.body
        );
    }
}

/// The driver's `countDocuments` is this pipeline, so it must fail too.
#[test]
fn count_documents_rejects_an_invalid_match() {
    let router = router();
    for (filter, code) in invalid_filters() {
        let label = format!("{filter:?}");
        let resp = router.handle(op(doc! {
            "aggregate": "c",
            "pipeline": [
                { "$match": filter },
                { "$group": { "_id": 1, "n": { "$sum": 1 } } },
            ],
            "cursor": {},
            "$db": "d",
        }));
        assert_eq!(
            resp.body.get("code"),
            Some(&Bson::Int32(code)),
            "countDocuments {label} must raise {code}: {:?}",
            resp.body
        );
    }
}

/// A VALID filter must still stream, and must still count correctly — the
/// validation must not cost the fast path.
#[test]
fn a_valid_match_still_streams_and_counts_correctly() {
    let router = router();
    for (filter, expected) in [
        (doc! {}, 3_i64),
        (doc! { "s": "v1" }, 1),
        (doc! { "s": { "$regex": "^v1" } }, 2),
        (doc! { "s": { "$in": ["v0", "v10"] } }, 2),
        (doc! { "s": { "$ne": "v1" } }, 2),
        (doc! { "s": { "$exists": true } }, 3),
    ] {
        let label = format!("{filter:?}");
        let resp = router.handle(op(doc! {
            "aggregate": "c",
            "pipeline": [
                { "$match": filter.clone() },
                { "$group": { "_id": 1, "n": { "$sum": 1 } } },
            ],
            "cursor": {},
            "$db": "d",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "a valid {label} must succeed: {:?}",
            resp.body
        );
        let batch = resp
            .body
            .get("cursor")
            .and_then(|v| v.as_document())
            .and_then(|c| c.get("firstBatch"))
            .and_then(|v| v.as_array())
            .unwrap_or_else(|| panic!("{label}: no firstBatch in {:?}", resp.body));
        let n = batch
            .first()
            .and_then(|d| d.as_document())
            .and_then(|d| d.get("n"))
            .and_then(|v| match v {
                Bson::Int32(i) => Some(*i as i64),
                Bson::Int64(i) => Some(*i),
                Bson::Double(d) => Some(*d as i64),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label}: no `n` in {batch:?}"));
        assert_eq!(
            n, expected,
            "the streaming head must count {label} correctly"
        );
    }
}

/// The `[$match]? $sort [$limit]` top-N streaming head goes through the
/// engine's find, which validates. Pin that so a future refactor does not
/// quietly drop it the way the group head did.
#[test]
fn the_sort_head_also_rejects_an_invalid_match() {
    let router = router();
    for (filter, code) in invalid_filters() {
        let label = format!("{filter:?}");
        let resp = router.handle(op(doc! {
            "aggregate": "c",
            "pipeline": [
                { "$match": filter },
                { "$sort": { "s": 1 } },
                { "$limit": 2 },
            ],
            "cursor": {},
            "$db": "d",
        }));
        assert_eq!(
            resp.body.get("code"),
            Some(&Bson::Int32(code)),
            "the sort head must raise {code} for {label}: {:?}",
            resp.body
        );
    }
}
