//! Query collation must work end-to-end at realistic scale, through the wire.
//!
//! mongod's collation rules these tests hold the server to:
//! * strength 2 (secondary) ignores case but not accents, so `{title: "café"}`
//!   with `{locale: "en", strength: 2}` finds `CAFÉ` and `Café` but never
//!   `cafe`;
//! * `numericOrdering` orders digit runs by value (`a2 < a10`), where byte
//!   order puts `a10` first;
//! * an invalid collation document fails the whole command with BadValue;
//! * a collated index only serves a query carrying the same collation (and
//!   `listIndexes` echoes the collation back);
//! * `distinct` and `count` obey the same collation as `find`.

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

/// getMore replies carry `nextBatch`; find replies carry `firstBatch`.
fn any_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor").and_then(|v| v.as_document()) {
        Some(c) => match (c.get("nextBatch"), c.get("firstBatch")) {
            (Some(Bson::Array(a)), _) | (None, Some(Bson::Array(a))) => {
                a.iter().filter_map(|v| v.as_document().cloned()).collect()
            }
            _ => vec![],
        },
        None => vec![],
    }
}

/// A real driver pages a cursor with getMore until it is exhausted: find
/// replies default to a 101-doc firstBatch, so drain the rest.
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
        let got = any_batch(&resp);
        if got.is_empty() {
            break;
        }
        out.extend(got);
    }
    out
}

fn as_i64_pub(v: &Bson) -> Option<i64> {
    match v {
        Bson::Int32(i) => Some(*i as i64),
        Bson::Int64(i) => Some(*i),
        Bson::Double(d) => Some(*d as i64),
        _ => None,
    }
}

const N: usize = 600;

/// Which café spelling doc `i` carries. Docs with `i % 5 == 0` cycle through
/// the three case variants of "café"; every other doc gets a unique filler
/// word, so a case-insensitive match finds exactly the `i % 5 == 0` docs and
/// an exact byte match finds exactly the `i % 15 == 0` subset.
fn cafe_variant(i: usize) -> &'static str {
    ["café", "CAFÉ", "Café"][(i / 5) % 3]
}

/// Which acme spelling doc `i` carries (docs with `i % 3 == 0`).
fn acme_variant(i: usize) -> &'static str {
    ["acme", "ACME", "Acme"][(i / 3) % 3]
}

/// Deterministic 600-doc corpus: café title variants every 5th doc, acme
/// brand variants every 3rd doc, unique fillers everywhere else, and an
/// `item<k>` tag mixing digit runs of different widths for numericOrdering.
fn corpus() -> Vec<Document> {
    let mut out = Vec::with_capacity(N);
    for i in 0..N {
        let title = if i % 5 == 0 {
            cafe_variant(i).to_string()
        } else {
            format!("word{}", i)
        };
        let brand = if i % 3 == 0 {
            acme_variant(i).to_string()
        } else {
            format!("b{}", i)
        };
        out.push(doc! {
            "_id": i as i32,
            "title": title,
            "brand": brand,
            "tag": format!("item{}", i % 20),
            "score": (i % 7) as i32,
        });
    }
    out
}

fn wire() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("shop", "items", corpus()).unwrap();
    Router::new(e)
}

/// (a) strength-2 find matches case variants through the WIRE: `{title:
/// "café"}` with `{locale: "en", strength: 2}` must return every café-spelled
/// doc regardless of case, and never a filler doc. With a `limit` the same
/// query rides the engine's batched path; both must agree.
#[test]
fn strength2_find_matches_case_variants_through_wire() {
    let router = wire();

    let resp = router.handle(op(doc! {
        "find": "items",
        "filter": { "title": "café" },
        "collation": { "locale": "en", "strength": 2_i32 },
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = drain(&router, resp.body);

    let expected_ids: Vec<i32> = (0..N).filter(|i| i % 5 == 0).map(|i| i as i32).collect();
    let mut got_ids: Vec<i32> = batch.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
    got_ids.sort();
    assert_eq!(
        got_ids, expected_ids,
        "strength-2 find must match every café case variant and nothing else"
    );
    // And every returned doc genuinely carries a café variant.
    for d in &batch {
        let t = d.get_str("title").unwrap_or_default();
        assert!(
            t.eq_ignore_ascii_case("café") || matches!(t, "café" | "CAFÉ" | "Café"),
            "doc {:?} is not a café variant",
            d
        );
    }

    // The batched path (limit <= MAX_BATCH) must agree.
    let resp = router.handle(op(doc! {
        "find": "items",
        "filter": { "title": "CAFÉ" },
        "collation": { "locale": "en", "strength": 2_i32 },
        "limit": 7_i32,
        "$db": "shop",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch.len(),
        7,
        "limit must cap the collated match: {:?}",
        resp.body
    );
    for d in &batch {
        assert!(
            matches!(
                d.get_str("title").unwrap_or_default(),
                "CAFÉ" | "café" | "Café"
            ),
            "collated find returned a non-variant: {:?}",
            d
        );
    }

    // Sanity: the SAME filter without a collation matches only the exact
    // bytes "café" (every 15th doc).
    let resp = router.handle(op(doc! {
        "find": "items",
        "filter": { "title": "café" },
        "$db": "shop",
    }));
    let batch = drain(&router, resp.body);
    assert_eq!(
        batch.len(),
        N / 15,
        "collation-less find must match only the exact byte form"
    );
}

/// (b) sort with collation orders strings differently than byte order:
/// `numericOrdering` puts `item2` before `item10`; byte order (and a collation
/// without numericOrdering) puts `item10` first.
#[test]
fn numeric_ordering_sort_differs_from_byte_order() {
    let router = wire();

    let sorted_tags = |collation: Option<Document>| {
        let mut body = doc! {
            "find": "items",
            "sort": { "tag": 1_i32 },
            "$db": "shop",
        };
        if let Some(c) = collation {
            body.insert("collation", c);
        }
        let resp = router.handle(op(body));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
        let docs = drain(&router, resp.body);
        // Distinct tags in first-seen order (600 docs share 20 tags).
        let mut seen: Vec<String> = Vec::new();
        for d in &docs {
            let t = d.get_str("tag").unwrap_or_default().to_string();
            if !seen.contains(&t) {
                seen.push(t);
            }
        }
        seen
    };

    let byte_order = sorted_tags(None);
    assert_eq!(
        byte_order.first().map(|s| s.as_str()),
        Some("item0"),
        "byte order starts at item0"
    );
    assert_eq!(
        byte_order.get(2).map(|s| s.as_str()),
        Some("item10"),
        "byte order puts item10 before item2: {:?}",
        byte_order
    );

    let numeric = sorted_tags(Some(doc! { "locale": "en", "numericOrdering": true }));
    let expected: Vec<String> = (0..20).map(|k| format!("item{}", k)).collect();
    assert_eq!(
        numeric, expected,
        "numericOrdering must sort digit runs by value"
    );
}

/// (c) an invalid collation document fails the whole command loudly with
/// mongod's BadValue shape and the parser's message.
#[test]
fn invalid_collation_fails_loudly() {
    let router = wire();

    for (collation, errmsg) in [
        (
            doc! { "locale": "en", "strength": 9_i32 },
            "strength field in collation must be an integer 1..5",
        ),
        (doc! {}, "locale field in collation is required"),
        (
            doc! { "locale": "en", "caseFirst": "sideways" },
            "caseFirst field in collation must be 'upper', 'lower' or 'off'",
        ),
    ] {
        let resp = router.handle(op(doc! {
            "find": "items",
            "filter": { "title": "café" },
            "collation": collation,
            "$db": "shop",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "{:?}",
            resp.body
        );
        assert_eq!(resp.body.get_i32("code"), Ok(2), "{:?}", resp.body);
        assert_eq!(
            resp.body.get_str("codeName"),
            Ok("BadValue"),
            "{:?}",
            resp.body
        );
        assert_eq!(
            resp.body.get_str("errmsg"),
            Ok(errmsg),
            "the parser's message must surface verbatim"
        );
    }
}

/// (d) index collation: an index created with {locale: "en", strength: 2}
/// echoes its collation through `listIndexes`, a strength-2 equality query
/// finds case variants through it, and mongod's planner gating keeps a
/// collation-less query off the collated index (explain shows a collection
/// scan, and the collation-less answer is the byte-exact one).
#[test]
fn collated_index_serves_equal_collation_queries_only() {
    let e = Arc::new(Engine::new());
    e.insert_documents("shop", "titles", corpus()).unwrap();
    let coll_doc = doc! { "locale": "en", "strength": 2_i32 };
    let collator = kryptondb_core::collation::parse_collation(Some(&coll_doc))
        .unwrap()
        .expect("valid collation");
    e.create_index_with_options_collated(
        "shop",
        "titles",
        &doc! { "title": 1_i32 },
        Some("title_s2".to_string()),
        None,
        Some(collator),
    )
    .unwrap();
    let router = Router::new(e.clone());

    // listIndexes echoes the collation back, like mongod.
    let infos = e.list_indexes("shop", "titles");
    let idx = infos
        .iter()
        .find(|i| i.name == "title_s2")
        .unwrap_or_else(|| {
            panic!(
                "collated index must be listed: {:?}",
                infos.iter().map(|i| &i.name).collect::<Vec<_>>()
            )
        });
    let spec = idx.collation.as_ref().expect("index collation must echo");
    assert_eq!(spec.locale, "en");
    assert_eq!(spec.strength, 2);

    // Planner gating: a collation-less query must not ride the collated index.
    let plan = e
        .explain_find_in("shop", "titles", Some(&doc! { "title": "CAFÉ" }), None)
        .unwrap();
    assert!(
        plan.index_name.is_none(),
        "collation-less query must not use a collated index: {:?}",
        plan.index_name
    );

    // With the SAME collation, the equality query finds every case variant,
    // the collated index answers it (planner gate passes; candidates come off
    // the tree and the collated matcher re-verifies).
    let resp = router.handle(op(doc! {
        "find": "titles",
        "filter": { "title": "CAFÉ" },
        "collation": { "locale": "en", "strength": 2_i32 },
        "$db": "shop",
    }));
    let batch = drain(&router, resp.body);
    let expected_ids: Vec<i32> = (0..N).filter(|i| i % 5 == 0).map(|i| i as i32).collect();
    let mut got_ids: Vec<i32> = batch.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
    got_ids.sort();
    assert_eq!(
        got_ids, expected_ids,
        "strength-2 equality must find case variants through the index"
    );

    // And the collation-less query stays byte-exact (40 docs carry "CAFÉ").
    let resp = router.handle(op(doc! {
        "find": "titles",
        "filter": { "title": "CAFÉ" },
        "$db": "shop",
    }));
    let batch = drain(&router, resp.body);
    assert_eq!(batch.len(), N / 15);
    for d in &batch {
        assert_eq!(d.get_str("title").unwrap_or_default(), "CAFÉ");
    }
}

/// (e) distinct with collation merges case variants into one value: strength 2
/// yields one `acme` entry; the collation-less distinct yields all three
/// spellings.
#[test]
fn distinct_with_collation_merges_case_variants() {
    let router = wire();

    let resp = router.handle(op(doc! {
        "distinct": "items",
        "key": "brand",
        "collation": { "locale": "en", "strength": 2_i32 },
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let values = match resp.body.get("values") {
        Some(Bson::Array(a)) => a.len(),
        other => panic!("values must be an array: {:?}", other),
    };
    // 400 unique filler brands + ONE merged acme.
    assert_eq!(
        values,
        N - N / 3 + 1,
        "case variants must merge: {:?}",
        resp.body
    );

    let resp = router.handle(op(doc! {
        "distinct": "items",
        "key": "brand",
        "collation": { "locale": "en", "strength": 2_i32 },
        "$db": "shop",
    }));
    let values = match resp.body.get("values") {
        Some(Bson::Array(a)) => a.clone(),
        other => panic!("values must be an array: {:?}", other),
    };
    let acme_spellings = values
        .iter()
        .filter(|v| matches!(v.as_str().unwrap_or_default(), "acme" | "ACME" | "Acme"))
        .count();
    assert_eq!(
        acme_spellings, 1,
        "exactly one acme value must survive collated distinct: {:?}",
        values
    );

    // Without collation: three distinct spellings.
    let resp = router.handle(op(doc! {
        "distinct": "items",
        "key": "brand",
        "$db": "shop",
    }));
    let values = match resp.body.get("values") {
        Some(Bson::Array(a)) => a.clone(),
        other => panic!("values must be an array: {:?}", other),
    };
    let acme_spellings = values
        .iter()
        .filter(|v| matches!(v.as_str().unwrap_or_default(), "acme" | "ACME" | "Acme"))
        .count();
    assert_eq!(
        acme_spellings, 3,
        "byte-order distinct keeps all three spellings: {:?}",
        values
    );
}

/// (f) count with collation obeys the same matching as find: strength 2
/// counts every café case variant; collation-less counts the byte-exact form.
#[test]
fn count_with_collation() {
    let router = wire();

    let resp = router.handle(op(doc! {
        "count": "items",
        "query": { "title": "café" },
        "collation": { "locale": "en", "strength": 2_i32 },
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("n").and_then(as_i64_pub),
        Some((N / 5) as i64),
        "strength-2 count must include every case variant: {:?}",
        resp.body
    );

    let resp = router.handle(op(doc! {
        "count": "items",
        "query": { "title": "café" },
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("n").and_then(as_i64_pub),
        Some((N / 15) as i64),
        "collation-less count must stay byte-exact: {:?}",
        resp.body
    );
}
