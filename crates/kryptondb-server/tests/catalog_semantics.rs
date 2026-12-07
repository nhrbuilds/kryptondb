//! Catalog and write semantics restored to mongod parity: `create` on an
//! existing namespace fails with NamespaceExists, BSON documents deeper than
//! mongod's user-storage limit fail loudly, `{$natural: ±1}` orders by the
//! insertion sequence, and `hint` is validated against real indexes.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(engine: Arc<Engine>) -> Router {
    Router::new(engine)
}

fn batch(resp: &Document) -> Vec<Document> {
    resp.get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect()
}

/// create on an existing namespace: mongod's code 48; auto-created inserts
/// remain unaffected.
#[test]
fn create_existing_namespace_exists() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let resp = router.handle(op(doc! { "create": "c", "$db": "t" }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));

    let resp = router.handle(op(doc! { "create": "c", "$db": "t" }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(48)));
    assert_eq!(
        resp.body.get("codeName"),
        Some(&Bson::String("NamespaceExists".into()))
    );
    let msg = resp.body.get_str("errmsg").unwrap_or_default();
    assert!(msg.contains("already exists"), "{msg}");
    assert!(msg.contains("t.c"), "mongod names the namespace: {msg}");

    // Insert auto-create is NOT affected.
    let resp = router.handle(op(doc! {
        "insert": "other", "documents": [{ "_id": 1_i32 }], "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
}

/// mongod's two nesting limits (probed live on 8.3.9): inserts accept
/// documents nested to depth 199 and fail the WHOLE command at depth 200
/// (ok:0, code 15, element path in the message, nothing written, ordered
/// or not); update results may only nest to 180 and fail per-statement in
/// writeErrors with "Plan executor error during update".
#[test]
fn bson_depth_limit() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());

    let nest =
        |levels: usize| (1..levels).fold(doc! { "leaf": 1_i32 }, |acc, _| doc! { "in": acc });

    // Depth 180 insert: legal.
    let resp = router.handle(op(doc! {
        "insert": "c", "documents": [{ "_id": 1_i32, "v": nest(179) }], "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "depth 180 insert is legal: {:?}",
        resp.body
    );

    // Depth 181..199: parses, but fails per document in writeErrors with
    // mongod's exact entry ("cannot insert document…", code 15, ordered or
    // not; the other documents in the batch are still written).
    let resp = router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 2_i32, "x": 1_i32 }, { "_id": 3_i32, "v": nest(190) }],
        "ordered": false,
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
    assert_eq!(err.get("index"), Some(&Bson::Int32(1)));
    assert_eq!(err.get("code"), Some(&Bson::Int32(15)));
    assert_eq!(
        err.get_str("errmsg").unwrap_or_default(),
        "cannot insert document because it exceeds 180 levels of nesting"
    );
    assert!(
        err.get("codeName").is_none(),
        "mongod's writeErrors entry has no codeName"
    );
    let resp = router.handle(op(doc! { "count": "c", "$db": "t" }));
    assert_eq!(resp.body.get("n"), Some(&Bson::Int32(2)), "{:?}", resp.body);

    // Depth 200 insert: the whole command fails with mongod's exact shape.
    let resp = router.handle(op(doc! {
        "insert": "c", "documents": [{ "_id": 4_i32, "v": nest(199) }], "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(15)));
    assert_eq!(
        resp.body.get("codeName"),
        Some(&Bson::String("Overflow".into()))
    );
    let msg = resp.body.get_str("errmsg").unwrap_or_default();
    assert!(
        msg.starts_with("BSONObj exceeds maximum nested object depth in element with field name 'documents.0.v."),
        "{msg}"
    );
    assert!(msg.ends_with("' in object with unknown _id"), "{msg}");

    // Unordered with a deep document at index 1: still the whole command,
    // and NOTHING is written.
    let resp = router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 5_i32, "x": 1_i32 }, { "_id": 6_i32, "v": nest(199) }],
        "ordered": false,
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    let msg = resp.body.get_str("errmsg").unwrap_or_default();
    assert!(msg.contains("'documents.1.v."), "{msg}");
    let resp = router.handle(op(doc! { "count": "c", "$db": "t" }));
    assert_eq!(
        resp.body.get("n"),
        Some(&Bson::Int32(2)),
        "tier 3 wrote nothing; only the two tier-2 survivors: {:?}",
        resp.body
    );

    // An update whose result nests past 180 fails per-statement.
    let resp = router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 7_i32, "v": 1_i32 }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 7_i32 }, "u": { "$set": { "deep": nest(180) } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "update depth failure is a writeError: {:?}",
        resp.body
    );
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1, "{:?}", resp.body);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get("index"), Some(&Bson::Int32(0)));
    assert_eq!(err.get("code"), Some(&Bson::Int32(15)));
    assert_eq!(
        err.get_str("errmsg").unwrap_or_default(),
        "Plan executor error during update :: caused by :: Document exceeds maximum nesting depth of 180"
    );
    assert!(
        err.get("codeName").is_none(),
        "mongod's writeErrors entry has no codeName"
    );
}

/// `{$natural: 1|-1}` is the insertion sequence (or its reverse), even when
/// _id order differs from insertion order.
#[test]
fn natural_sort_is_insertion_order() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    // Insert with DESCENDING _ids so _id byte order is insertion order's
    // exact opposite.
    let docs: Vec<Document> = (0..30).map(|i| doc! { "_id": 99 - i, "seq": i }).collect();
    engine.insert_documents("t", "c", docs).unwrap();

    let find_sorted = |sort: Document| -> Vec<i64> {
        let resp = router.handle(op(doc! {
            "find": "c", "filter": {}, "sort": sort, "batchSize": 100_i32, "$db": "t",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
        batch(&resp.body)
            .iter()
            .filter_map(|d| d.get_i32("seq").ok().map(|v| v as i64))
            .collect()
    };

    // Insertion order: seq 0..29. Reverse insertion: 29..0. _id order would
    // be seq 29..0, so the FIRST assertion alone proves $natural works.
    assert_eq!(
        find_sorted(doc! { "$natural": 1_i32 }),
        (0..30).collect::<Vec<_>>()
    );
    assert_eq!(
        find_sorted(doc! { "$natural": -1_i32 }),
        (0..30).rev().collect::<Vec<_>>()
    );

    // Skip/limit compose with the natural order.
    let resp = router.handle(op(doc! {
        "find": "c", "filter": {}, "sort": { "$natural": 1_i32 },
        "skip": 28_i32, "batchSize": 100_i32, "$db": "t",
    }));
    let seqs = batch(&resp.body)
        .iter()
        .filter_map(|d| d.get_i32("seq").ok().map(|v| v as i64))
        .collect::<Vec<_>>();
    assert_eq!(seqs, vec![28, 29]);

    // An aggregation `$sort` rejects a `$`-prefixed key, mongod's FieldPath
    // error (probed 8.3.9: 16410); `$natural` is a FIND-only sort.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$sort": { "$natural": -1_i32 } }, { "$limit": 3_i32 }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get_i32("code"), Ok(16410), "{:?}", resp.body);
    assert_eq!(
        resp.body.get_str("errmsg"),
        Ok("Consider using $getField or $setField for a field path with '.' or '$'. :: caused by :: FieldPath field names may not start with '$', given '$natural'."),
        "{:?}",
        resp.body
    );

    // findAndModify picks by natural order: the first-inserted doc.
    let resp = router.handle(op(doc! {
        "findAndModify": "c",
        "query": { "seq": { "$gte": 0_i32 } },
        "sort": { "$natural": 1_i32 },
        "update": { "$set": { "picked": true } },
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let picked = resp.body.get_document("value").unwrap().clone();
    assert_eq!(picked.get_i32("seq"), Ok(0), "first inserted wins");
}

/// `hint` is validated against the real index catalog on every command that
/// accepts it; an unknown hint is mongod's BadValue.
#[test]
fn hint_validation() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    engine
        .insert_documents(
            "t",
            "c",
            (0..50)
                .map(|i| doc! { "_id": i, "a": i % 7, "b": i })
                .collect(),
        )
        .unwrap();
    let resp = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "a": 1_i32 }, "name": "a_1" }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    // Valid hints: by name and by key pattern.
    for hint in [
        Bson::String("a_1".into()),
        doc! { "a": 1_i32 }.into(),
        Bson::String("_id_".into()),
    ] {
        let mut body = doc! { "find": "c", "filter": { "a": 3_i32 }, "$db": "t" };
        body.insert("hint", hint);
        let resp = router.handle(op(body));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
    }

    // Invalid hints fail with mongod's message.
    for hint in [Bson::String("nope".into()), doc! { "b": 1_i32 }.into()] {
        let mut body = doc! { "find": "c", "filter": { "a": 3_i32 }, "$db": "t" };
        body.insert("hint", hint);
        let resp = router.handle(op(body));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "{:?}",
            resp.body
        );
        assert_eq!(resp.body.get("code"), Some(&Bson::Int32(2)));
        assert!(resp
            .body
            .get_str("errmsg")
            .unwrap_or_default()
            .contains("does not correspond to an existing index"));
    }

    // count, distinct, update, delete, findAndModify all validate.
    let mk = |cmd: &str, extra: Document| -> Document {
        let mut body = doc! { "$db": "t" };
        body.insert(cmd, Bson::String("c".into()));
        for (k, v) in extra {
            body.insert(k, v);
        }
        body
    };
    let mut count = mk("count", doc! { "query": { "a": 3_i32 } });
    count.insert("hint", Bson::String("nope".into()));
    assert_eq!(
        router.handle(op(count)).body.get("code"),
        Some(&Bson::Int32(2))
    );

    let mut distinct = mk("distinct", doc! { "key": "a" });
    distinct.insert("hint", Bson::String("nope".into()));
    assert_eq!(
        router.handle(op(distinct)).body.get("code"),
        Some(&Bson::Int32(2))
    );

    // The hint of an `update` or a `delete` belongs to the STATEMENT,
    // not to the command: a command-level hint is a field the command's IDL
    // does not know, and mongod refuses it with 40415 (probed 8.3.9 and
    // 9.0.8).
    let mut update = mk(
        "update",
        doc! { "updates": [{ "q": { "a": 3_i32 }, "u": { "$set": { "x": 1_i32 } } }] },
    );
    update.insert("hint", Bson::String("nope".into()));
    let resp = router.handle(op(update)).body;
    assert_eq!(resp.get("code"), Some(&Bson::Int32(40415)), "{:?}", resp);
    assert_eq!(
        resp.get_str("errmsg"),
        Ok("BSON field 'update.hint' is an unknown field."),
        "{:?}",
        resp
    );

    let mut delete = mk(
        "delete",
        doc! { "deletes": [{ "q": { "a": 3_i32 }, "limit": 1_i32 }] },
    );
    delete.insert("hint", Bson::String("nope".into()));
    let resp = router.handle(op(delete)).body;
    assert_eq!(resp.get("code"), Some(&Bson::Int32(40415)), "{:?}", resp);
    assert_eq!(
        resp.get_str("errmsg"),
        Ok("BSON field 'delete.hint' is an unknown field."),
        "{:?}",
        resp
    );

    let mut fam = mk(
        "findAndModify",
        doc! { "query": { "a": 3_i32 }, "update": { "$set": { "x": 1_i32 } } },
    );
    fam.insert("hint", Bson::String("nope".into()));
    assert_eq!(
        router.handle(op(fam)).body.get("code"),
        Some(&Bson::Int32(2))
    );

    // aggregate: the hint option and the $hint stage.
    let mut agg = doc! {
        "aggregate": "c", "pipeline": [{ "$match": { "a": 3_i32 } }], "$db": "t",
    };
    agg.insert("hint", Bson::String("nope".into()));
    assert_eq!(
        router.handle(op(agg)).body.get("code"),
        Some(&Bson::Int32(2))
    );

    let agg = doc! {
        "aggregate": "c",
        "pipeline": [{ "$hint": "nope" }, { "$match": { "a": 3_i32 } }],
        "$db": "t",
    };
    assert_eq!(
        router.handle(op(agg)).body.get("code"),
        Some(&Bson::Int32(2))
    );

    // Valid $hint stage passes.
    let agg = doc! {
        "aggregate": "c",
        "pipeline": [{ "$hint": "a_1" }, { "$match": { "a": 3_i32 } }],
        "$db": "t",
    };
    let resp = router.handle(op(agg));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(batch(&resp.body).len(), 50 / 7);
}

/// mongod's per-document BSON cap (probed 8.3.9): the writeError is
/// {index, code: 10334, errmsg} with no codeName; the measured size is the
/// true serialized length; other documents in the batch still land
/// (ordered stops, unordered continues); an update names the resulting
/// document and an upsert names the synthesized one.
#[test]
fn doc_size_write_errors_match_mongod() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    // serialized size = 22 + string length for {_id, s}
    let slen_over = 16_777_217 - 22;
    let big = doc! { "_id": 2_i32, "s": "x".repeat(slen_over) };

    // one over the cap, alone: ok:1 + writeErrors[0]
    let resp = router.handle(op(doc! {
        "insert": "c", "documents": [big.clone()], "$db": "t",
    }));
    assert_eq!(resp.body.get_f64("ok"), Ok(1.0), "{:?}", resp.body);
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code"), Ok(10_334));
    assert!(err.get("codeName").is_none(), "{:?}", err);
    assert_eq!(err.get_i32("index"), Ok(0));
    assert_eq!(
        err.get_str("errmsg").unwrap(),
        "object to insert too large. size in bytes: 16777217, max size: 16777216"
    );

    // exactly at the cap: accepted.
    let resp = router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 3_i32, "s": "x".repeat(16_777_216 - 22) }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get_f64("ok"), Ok(1.0), "{:?}", resp.body);
    assert!(resp.body.get("writeErrors").is_none(), "{:?}", resp.body);

    // survivors: ordered stops at the failure; unordered writes around it.
    let resp = router.handle(op(doc! {
        "insert": "c",
        "documents": [
            { "_id": 10_i32, "a": 1_i32 },
            big,
            { "_id": 11_i32, "a": 3_i32 },
        ],
        "ordered": false,
        "$db": "t",
    }));
    assert_eq!(resp.body.get_i32("n"), Ok(2), "{:?}", resp.body);
    let err = resp.body.get_array("writeErrors").unwrap()[0]
        .as_document()
        .unwrap()
        .clone();
    assert_eq!(err.get_i32("index"), Ok(1));
    let count = router.handle(op(doc! { "count": "c", "$db": "t" }));
    assert_eq!(count.body.get_i32("n"), Ok(3), "{:?}", count.body);

    // update whose result is over the cap.
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 10_i32 }, "u": { "s": "y".repeat(slen_over) } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get_f64("ok"), Ok(1.0), "{:?}", resp.body);
    let err = resp.body.get_array("writeErrors").expect("writeErrors")[0]
        .as_document()
        .unwrap()
        .clone();
    assert_eq!(err.get_i32("code"), Ok(10_334));
    assert_eq!(
        err.get_str("errmsg").unwrap(),
        "Plan executor error during update :: caused by :: Resulting document after update is larger than 16777216"
    );

    // upsert whose synthesized document is over the cap.
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 99_i32 }, "u": { "s": "z".repeat(slen_over) }, "upsert": true }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get_f64("ok"), Ok(1.0), "{:?}", resp.body);
    let err = resp.body.get_array("writeErrors").expect("writeErrors")[0]
        .as_document()
        .unwrap()
        .clone();
    assert_eq!(err.get_i32("code"), Ok(10_334));
    assert_eq!(
        err.get_str("errmsg").unwrap(),
        "Plan executor error during update :: caused by :: Document to upsert is larger than 16777216"
    );
}

/// maxWriteBatchSize: 100001 operations fail the WHOLE command with code 16
/// before anything is written, inserts, updates and deletes alike
/// (probed 8.3.9).
#[test]
fn write_batches_over_100000_fail_whole_command() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    router.handle(op(
        doc! { "insert": "c", "documents": [{ "_id": 1_i32 }], "$db": "t" },
    ));

    let docs: Vec<Document> = (0..100_001).map(|i| doc! { "_id": i + 10_i32 }).collect();
    let resp = router.handle(op(doc! { "insert": "c", "documents": docs, "$db": "t" }));
    assert_eq!(resp.body.get_f64("ok"), Ok(0.0), "{:?}", resp.body);
    assert_eq!(resp.body.get_i32("code"), Ok(16));
    assert_eq!(resp.body.get_str("codeName"), Ok("InvalidLength"));
    assert_eq!(
        resp.body.get_str("errmsg").unwrap(),
        "Write batch sizes must be between 1 and 100000. Got 100001 operations."
    );

    let updates: Vec<Document> = (0..100_001)
        .map(|i| doc! { "q": { "_id": i }, "u": { "$set": { "a": 1_i32 } } })
        .collect();
    let resp = router.handle(op(doc! { "update": "c", "updates": updates, "$db": "t" }));
    assert_eq!(resp.body.get_f64("ok"), Ok(0.0), "{:?}", resp.body);
    assert_eq!(resp.body.get_i32("code"), Ok(16));
    assert_eq!(resp.body.get_str("codeName"), Ok("InvalidLength"));

    let deletes: Vec<Document> = (0..100_001)
        .map(|i| doc! { "q": { "_id": i }, "limit": 1_i32 })
        .collect();
    let resp = router.handle(op(doc! { "delete": "c", "deletes": deletes, "$db": "t" }));
    assert_eq!(resp.body.get_f64("ok"), Ok(0.0), "{:?}", resp.body);
    assert_eq!(resp.body.get_i32("code"), Ok(16));
    assert_eq!(resp.body.get_str("codeName"), Ok("InvalidLength"));

    // nothing was written by the rejected batches.
    let count = router.handle(op(doc! { "count": "c", "$db": "t" }));
    assert_eq!(count.body.get_i32("n"), Ok(1), "{:?}", count.body);
}
