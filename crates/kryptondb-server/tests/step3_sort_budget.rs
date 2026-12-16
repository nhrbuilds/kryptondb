//! A blocking in-memory sort is bounded by the per-operation memory budget,
//! the way the aggregation stages are: this engine never spills, so a sort
//! that cannot fit fails with the sorter's 292 instead of exhausting memory.
//! A sort an INDEX serves is untouched by the budget.

use std::sync::Arc;

use bson::{doc, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

#[test]
fn a_blocking_sort_answers_292_over_the_budget() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "t",
            "c",
            (0..200)
                .map(|i| doc! { "_id": i, "a": i % 7, "pad": "x".repeat(200) })
                .collect(),
        )
        .unwrap();
    let router = Router::new(engine);

    // A tiny budget: any real sort of this collection is over it.
    kryptondb_server::stage_memory::set_limit(4096);
    // A collation keeps this on the PARSED lane (the record-handle lane is
    // collation-free by construction), which is the lane that clones
    // documents and therefore the one the budget protects.
    let resp = router
        .handle(op(doc! {
            "find": "c", "sort": { "a": 1_i32 },
            "collation": { "locale": "en" },
            "$db": "t",
        }))
        .body;
    assert_eq!(
        resp.get_f64("ok").unwrap(),
        0.0,
        "an unindexed sort past the budget fails: {resp:?}"
    );
    assert_eq!(resp.get_i32("code").unwrap(), 292, "{resp:?}");
    assert_eq!(
        resp.get_str("codeName").unwrap(),
        "QueryExceededMemoryLimitNoDiskUseAllowed"
    );

    // The same query with an index behind it never blocks: it rides the walk
    // and answers, budget or not.
    let engine = router.engine();
    engine.create_index("t", "c", &doc! { "a": 1_i32 }).unwrap();
    let resp = router
        .handle(op(
            doc! { "find": "c", "sort": { "a": 1_i32 }, "limit": 5_i64, "$db": "t" },
        ))
        .body;
    assert_eq!(resp.get_f64("ok").unwrap(), 1.0, "{resp:?}");
    let cursor = resp.get_document("cursor").unwrap();
    assert_eq!(
        cursor.get_array("firstBatch").unwrap().len(),
        5,
        "an indexed sort is not a blocking sort"
    );

    kryptondb_server::stage_memory::set_limit(104_857_600);
}
