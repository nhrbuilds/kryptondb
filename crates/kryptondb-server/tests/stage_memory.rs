//! Stage memory limits: mongod's single-array cap on `$push`/`$addToSet`
//! (146 ExceededMemoryLimit, probed 8.3.9 with the exact numbers) and the
//! per-operation budget (kryptondb never spills; mongod 8.3 spills instead, the
//! designed difference, README truth table).

use std::sync::Arc;

use bson::{doc, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

/// The probed corpus: 30k docs of a 4096-byte pad. mongod 8.3.9 answers the
/// single-array cap after 25512 elements (each element costs 4110 bytes in
/// its SBE accounting: 9 + 4 + len + 1, and 25512 x 4110 = 104854320).
fn router_with_corpus() -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let pad = "x".repeat(4096);
    let batch: Vec<Document> = (0..30_000)
        .map(|i| doc! { "_id": i, "k": i, "pad": pad.clone() })
        .collect();
    router.handle(op(doc! {
        "insert": "c",
        "documents": batch,
        "$db": "t",
    }));
    router
}

fn error_of(reply: &Document) -> (i32, String, String) {
    (
        reply.get_i32("code").unwrap_or(0),
        reply.get_str("codeName").unwrap_or("").to_string(),
        reply.get_str("errmsg").unwrap_or("").to_string(),
    )
}

fn aggregate(router: &Router, pipeline: Document) -> Document {
    router
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [pipeline],
            "cursor": {},
            "$db": "t",
        }))
        .body
}

/// A $push array crossing 104857600 bytes answers mongod's exact 146, the
/// numbers match the live probe (25512 elements, 104854320 bytes, 4110).
#[test]
fn push_single_array_cap_matches_mongod() {
    let router = router_with_corpus();
    let reply = aggregate(
        &router,
        doc! { "$group": { "_id": null, "all": { "$push": "$pad" } } },
    );
    let (code, code_name, msg) = error_of(&reply);
    assert_eq!(code, 146, "{reply:?}");
    assert_eq!(code_name, "ExceededMemoryLimit");
    assert_eq!(
        msg,
        "Used too much memory for a single array. Memory limit: 104857600 bytes. \
         The array contains 25512 elements and is of size 104854320 bytes. \
         The element being added has size 4110 bytes.",
        "{msg}"
    );
}

/// The same cap applies to `$addToSet`, with DISTINCT values (a deduped
/// corpus stays tiny, as mongod's own probe shape does).
#[test]
fn addtoset_single_array_cap() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let pad = "x".repeat(4096);
    let batch: Vec<Document> = (0..30_000)
        .map(|i| {
            doc! { "_id": i, "k": i, "pad": format!("{pad}{i:08}") }
        })
        .collect();
    router.handle(op(doc! {
        "insert": "c",
        "documents": batch,
        "$db": "t",
    }));
    let reply = aggregate(
        &router,
        doc! { "$group": { "_id": null, "all": { "$addToSet": "$pad" } } },
    );
    let (code, code_name, _) = error_of(&reply);
    assert_eq!(code, 146, "{reply:?}");
    assert_eq!(code_name, "ExceededMemoryLimit");
}

/// $group over many buckets whose accumulated arrays total over the budget:
/// mongod 8.3 spills and succeeds; kryptondb never spills, so the designed
/// difference is mongod's own 292 shape.
#[test]
fn group_total_over_budget_fails_loudly() {
    let router = router_with_corpus();
    let reply = aggregate(
        &router,
        doc! { "$group": { "_id": "$k", "all": { "$push": "$pad" } } },
    );
    let (code, code_name, msg) = error_of(&reply);
    assert_eq!(code, 292, "{reply:?}");
    assert_eq!(code_name, "QueryExceededMemoryLimitNoDiskUseAllowed");
    assert_eq!(
        msg,
        "Exceeded memory limit for $group, but didn't allow external sort. \
         Pass allowDiskUse:true to opt in."
    );
}

/// A $sort stage whose input is over the budget answers the sorter's 292
/// (mongod 8.3 spills instead, the designed difference).
#[test]
fn sort_stage_over_budget_fails_loudly() {
    let router = router_with_corpus();
    let reply = aggregate(&router, doc! { "$sort": { "k": 1_i32 } });
    let (code, code_name, msg) = error_of(&reply);
    assert_eq!(code, 292, "{reply:?}");
    assert_eq!(code_name, "QueryExceededMemoryLimitNoDiskUseAllowed");
    assert_eq!(
        msg,
        "Sort exceeded memory limit of 104857600 bytes, but did not opt in to external sorting."
    );
}

/// mongod's SBE accounting (sbe/values/row.cpp getApproximateSize): scalars
/// are the 9-byte cell; a StringBig carries 9 + 4 + len + 1; decimals +16;
/// object ids +12.
#[test]
fn sbe_value_size_matches_mongod_accounting() {
    use kryptondb_server::stage_memory::sbe_value_size;
    assert_eq!(sbe_value_size(&bson::Bson::Int32(5)), 9);
    assert_eq!(sbe_value_size(&bson::Bson::Null), 9);
    assert_eq!(sbe_value_size(&bson::Bson::Double(1.0)), 9);
    assert_eq!(sbe_value_size(&bson::Bson::String("1234567".into())), 9);
    assert_eq!(sbe_value_size(&bson::Bson::String("12345678".into())), 22);
    assert_eq!(sbe_value_size(&bson::Bson::String("x".repeat(4096))), 4110);
    let dec_bytes = [0u8; 16];
    let dec = bson::Decimal128::from_bytes(dec_bytes);
    assert_eq!(sbe_value_size(&bson::Bson::Decimal128(dec)), 25);
    assert_eq!(
        sbe_value_size(&bson::Bson::ObjectId(bson::oid::ObjectId::new())),
        21
    );
}
