//! Regex operands: what a regex in a query means, and which index lane may
//! answer it.
//!
//! Three defects lived here, all silent wrong answers, all found by probing
//! mongod 8.3.9 (`scripts/perf-campaign/probe_index_shapes.js`, recorded in
//! `scripts/perf-campaign/results/2026-12-04/index-shapes-probe.md`).
//!
//! 1. **A bare regex in value position was planned as an equality.** The
//!    matcher reads `{s: /re/}` as a match expression, but the planner looked
//!    up `encoded_key(regex)` — the key a stored regex VALUE sits under — so
//!    the candidate set held only documents whose field *holds* an equal
//!    regex, and the re-check could not recover the strings the pattern
//!    matches. `find` returned 1 document where mongod returns 4, and `count`
//!    agreed with the wrong `find`. It reached `update` and `delete` too.
//!
//! 2. **A stored regex value was invisible to the `$regex` OPERATOR form.**
//!    mongod matches a field holding a regex when the stored pattern AND
//!    options equal the query's; `regex_matches` returned `false` for
//!    anything but a string, so `{s: {$regex: /^v1/}}` missed it even with no
//!    index at all.
//!
//! 3. **`$ne` accepted a regex operand.** mongod refuses it with code 2
//!    BadValue, "Can't have regex as arg to $ne.", at any depth.
//!
//! **The sharpest form of defect 1:** adding `.sort({_id:1})` changed the
//! answer, because the sort routes `find` through the `_id_` index lane,
//! which walks everything and re-checks. So every assertion below asks the
//! UNSORTED question, and the sorted one is pinned separately to show they
//! must agree.

use bson::{doc, Bson, Document, Regex};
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

fn re(pattern: &str, options: &str) -> Bson {
    Bson::RegularExpression(Regex {
        pattern: pattern.to_string(),
        options: options.to_string(),
    })
}

/// The corpus every assertion below is pinned to, probed against mongod 8.3.9.
///
/// `_id: 15` and `_id: 16` hold a regex VALUE, not a string — they are what
/// separates a match expression from a value equality.
fn corpus() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "s": "v0" },
        doc! { "_id": 2, "s": "v1" },
        doc! { "_id": 3, "s": "v10" },
        doc! { "_id": 4, "s": "v.1" },
        doc! { "_id": 5, "s": "éclair" },
        doc! { "_id": 7, "s": "V1" },
        doc! { "_id": 8, "s": "xv1" },
        doc! { "_id": 9, "s": "v1\nv2" },
        doc! { "_id": 10, "s": 5 },
        doc! { "_id": 12, "s": Bson::Null },
        doc! { "_id": 15, "s": re("^v1", "") },
        doc! { "_id": 16, "s": re("^v2", "") },
    ]
}

fn router_with(index: bool) -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("d", "c", corpus()).unwrap();
    let router = Router::new(e);
    if index {
        let resp = router.handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "s": 1 }, "name": "s_1" }],
            "$db": "d",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "createIndexes must succeed: {:?}",
            resp.body
        );
    }
    router
}

/// The UNSORTED find answer — the question a plain `find` asks.
fn find_ids(router: &Router, filter: Document) -> Vec<i32> {
    let resp = router.handle(op(doc! {
        "find": "c", "filter": filter, "projection": { "_id": 1 }, "$db": "d",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "find must succeed: {:?}",
        resp.body
    );
    ids(&drain(router, resp.body))
}

/// The SORTED find answer. A sort on `_id` routes `find` through the `_id_`
/// index lane, which walks every entry and re-checks — the lane that hid
/// defect 1 for as long as the probe sorted.
fn find_ids_sorted(router: &Router, filter: Document) -> Vec<i32> {
    let resp = router.handle(op(doc! {
        "find": "c", "filter": filter, "projection": { "_id": 1 },
        "sort": { "_id": 1 }, "$db": "d",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "sorted find must succeed: {:?}",
        resp.body
    );
    ids(&drain(router, resp.body))
}

fn count(router: &Router, filter: Document) -> i64 {
    let resp = router.handle(op(doc! { "count": "c", "query": filter, "$db": "d" }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "count must succeed: {:?}",
        resp.body
    );
    match resp.body.get("n") {
        Some(Bson::Int32(n)) => *n as i64,
        Some(Bson::Int64(n)) => *n,
        Some(Bson::Double(n)) => *n as i64,
        other => panic!("count must answer `n`, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Defect 1 — a bare regex must not be planned as an equality.
// ---------------------------------------------------------------------------

/// The headline: an indexed and an unindexed collection must give the SAME
/// answer, and `find`, the sorted `find` and `count` must agree with each
/// other. Before the fix, `{s: /^v1/}` returned `[15]` indexed and
/// `[2,3,9,15]` unindexed, and the sorted find disagreed with the unsorted one.
#[test]
fn a_bare_regex_answers_the_same_with_and_without_an_index() {
    let indexed = router_with(true);
    let plain = router_with(false);

    for (filter, expected) in [
        (doc! { "s": re("^v1", "") }, vec![2, 3, 9, 15]),
        (doc! { "s": re("^v1$", "") }, vec![2]),
        (doc! { "s": re("v1", "") }, vec![2, 3, 8, 9]),
        (doc! { "s": re("^v1", "i") }, vec![2, 3, 7, 9]),
        (doc! { "s": re("^v\\.1", "") }, vec![4]),
        (doc! { "s": re("^é", "") }, vec![5]),
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            find_ids(&indexed, filter.clone()),
            expected,
            "indexed unsorted find for {label}"
        );
        assert_eq!(
            find_ids(&plain, filter.clone()),
            expected,
            "unindexed unsorted find for {label}"
        );
        assert_eq!(
            find_ids_sorted(&indexed, filter.clone()),
            expected,
            "indexed SORTED find for {label} — a sort must not change the answer"
        );
        assert_eq!(
            count(&indexed, filter.clone()),
            expected.len() as i64,
            "indexed count for {label}"
        );
        assert_eq!(
            count(&plain, filter),
            expected.len() as i64,
            "unindexed count for {label}"
        );
    }
}

/// A stored regex value must still match an EQUAL query regex, and must not
/// match a different one — the boundary between a match expression and a
/// value equality.
#[test]
fn a_stored_regex_value_matches_only_an_equal_query_regex() {
    let router = router_with(true);

    // `_id: 15` holds `/^v1/`; `_id: 16` holds `/^v2/`.
    assert_eq!(
        find_ids(&router, doc! { "s": re("^v1", "") }),
        vec![2, 3, 9, 15],
        "an equal stored regex matches, alongside the strings the pattern matches"
    );
    assert_eq!(
        find_ids(&router, doc! { "s": re("^v2", "") }),
        vec![16],
        "only the stored regex of that exact pattern matches"
    );
    // Same pattern, different options: no match against the stored value.
    assert_eq!(
        find_ids(&router, doc! { "s": re("^v1", "i") }),
        vec![2, 3, 7, 9],
        "options must match too, so `_id: 15` is out"
    );
    // A different pattern that still matches the string "v1".
    assert_eq!(
        find_ids(&router, doc! { "s": re("^v1$", "") }),
        vec![2],
        "the stored `/^v1/` is not `/^v1$/`"
    );
}

/// The candidate set feeds the write path too, not just reads.
#[test]
fn a_bare_regex_reaches_update_and_delete() {
    let router = router_with(true);

    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "s": re("^v1", "") }, "u": { "$set": { "hit": 1 } }, "multi": true }],
        "$db": "d",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "update must succeed: {:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("n"),
        Some(&Bson::Int32(4)),
        "the update must match the four documents the pattern selects: {:?}",
        resp.body
    );
    let marked = find_ids(&router, doc! { "hit": 1 });
    assert_eq!(marked, vec![2, 3, 9, 15], "the write must land on all four");

    let resp = router.handle(op(doc! {
        "delete": "c",
        "deletes": [{ "q": { "s": re("^v1", "") }, "limit": 0 }],
        "$db": "d",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "delete must succeed: {:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("n"),
        Some(&Bson::Int32(4)),
        "the delete must remove the four documents the pattern selects: {:?}",
        resp.body
    );
    assert_eq!(
        count(&router, doc! {}),
        8,
        "12 documents minus the 4 deleted"
    );
}

// ---------------------------------------------------------------------------
// Defect 2 — a stored regex value is visible to the `$regex` OPERATOR form.
// ---------------------------------------------------------------------------

/// The operator form and the bare form must mean the same thing. Before the
/// fix the operator form missed `_id: 15` even with NO index, because
/// `regex_matches` answers `false` for anything but a string.
#[test]
fn the_regex_operator_form_sees_a_stored_regex_value() {
    for index in [true, false] {
        let router = router_with(index);
        let label = if index { "indexed" } else { "unindexed" };

        assert_eq!(
            find_ids(&router, doc! { "s": { "$regex": re("^v1", "") } }),
            vec![2, 3, 9, 15],
            "{label}: `$regex` must match the stored regex of the same pattern"
        );
        assert_eq!(
            find_ids(&router, doc! { "s": { "$regex": "^v1" } }),
            vec![2, 3, 9, 15],
            "{label}: a string pattern must behave the same"
        );
        assert_eq!(
            count(&router, doc! { "s": { "$regex": re("^v1", "") } }),
            4,
            "{label}: count must agree with find"
        );
        // Options still have to match the stored value's.
        assert_eq!(
            find_ids(&router, doc! { "s": { "$regex": re("^v1", "i") } }),
            vec![2, 3, 7, 9],
            "{label}: `$options` must match the stored regex's options"
        );
    }
}

/// `$eq` is the exception: a regex operand there stays a VALUE equality.
/// Probed 8.3.9 — `{$eq: /^v1/}` returns only the stored regex, not the
/// strings the pattern matches.
#[test]
fn eq_with_a_regex_stays_a_value_equality() {
    let router = router_with(true);
    assert_eq!(
        find_ids(&router, doc! { "s": { "$eq": re("^v1", "") } }),
        vec![15],
        "`$eq` compares the regex as a value, so only the stored one matches"
    );
}

/// `$in` / `$nin` / `$all` read a regex element as a MATCH EXPRESSION, the
/// same way the bare form does. Probed 8.3.9.
#[test]
fn in_nin_and_all_read_a_regex_element_as_a_match_expression() {
    let router = router_with(true);

    assert_eq!(
        find_ids(&router, doc! { "s": { "$in": [re("^v1", "")] } }),
        vec![2, 3, 9, 15],
        "`$in` with a regex element matches the strings and the stored regex"
    );
    assert_eq!(
        find_ids(&router, doc! { "s": { "$nin": [re("^v1", "")] } }),
        vec![1, 4, 5, 7, 8, 10, 12, 16],
        "`$nin` excludes exactly what `$in` selects"
    );
    assert_eq!(
        find_ids(&router, doc! { "s": { "$all": [re("^v1", "")] } }),
        vec![2, 3, 9, 15],
        "`$all` with one regex element matches like `$in`"
    );
    // A scalar element beside the regex still compares by equality.
    assert_eq!(
        find_ids(&router, doc! { "s": { "$in": [re("^v1", ""), "v0"] } }),
        vec![1, 2, 3, 9, 15],
        "a scalar element is an equality, a regex element is a match"
    );
}

// ---------------------------------------------------------------------------
// Defect 3 — `$ne` refuses a regex operand.
// ---------------------------------------------------------------------------

/// mongod: code 2 BadValue, "Can't have regex as arg to $ne.", at any depth.
#[test]
fn ne_refuses_a_regex_operand() {
    let router = router_with(true);

    for filter in [
        doc! { "s": { "$ne": re("^v1", "") } },
        doc! { "s": { "$not": { "$ne": re("^v1", "") } } },
        doc! { "s": { "$elemMatch": { "$ne": re("^v1", "") } } },
        doc! { "$and": [{ "s": { "$ne": re("^v1", "") } }] },
    ] {
        let label = format!("{filter:?}");
        for cmd in ["find", "count"] {
            let body = if cmd == "find" {
                doc! { "find": "c", "filter": filter.clone(), "$db": "d" }
            } else {
                doc! { "count": "c", "query": filter.clone(), "$db": "d" }
            };
            let resp = router.handle(op(body));
            assert_eq!(
                resp.body.get("ok"),
                Some(&Bson::Double(0.0)),
                "{cmd} {label} must fail, got {:?}",
                resp.body
            );
            assert_eq!(
                resp.body.get("code"),
                Some(&Bson::Int32(2)),
                "{cmd} {label} must answer code 2 BadValue: {:?}",
                resp.body
            );
            assert_eq!(
                resp.body.get_str("errmsg"),
                Ok("Can't have regex as arg to $ne."),
                "{cmd} {label} must carry mongod's message: {:?}",
                resp.body
            );
        }
    }
}

/// The other operators must NOT start refusing regexes.
#[test]
fn the_other_operators_still_accept_a_regex_operand() {
    let router = router_with(true);
    for filter in [
        doc! { "s": { "$eq": re("^v1", "") } },
        doc! { "s": { "$in": [re("^v1", "")] } },
        doc! { "s": { "$nin": [re("^v1", "")] } },
        doc! { "s": { "$all": [re("^v1", "")] } },
        doc! { "s": { "$regex": re("^v1", "") } },
        doc! { "s": { "$not": re("^v1", "") } },
    ] {
        let label = format!("{filter:?}");
        let resp = router.handle(op(doc! { "find": "c", "filter": filter, "$db": "d" }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{label} must succeed: {:?}",
            resp.body
        );
    }
}
