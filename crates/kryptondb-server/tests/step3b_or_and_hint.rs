//! Step 3B integration tests:
//! - Multi-branch `$or` index union across `find`, `count`, `distinct`, `aggregate`, and `explain`
//! - `hint` enforcement (name, key pattern, `{_id: 1}`, `$natural`, bad-hint code 2) across
//!   `find`, `count`, `distinct`, `aggregate`, and `explain`.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn call(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn first_batch(reply: &Document) -> Vec<Document> {
    reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .map(|b| b.as_document().unwrap().clone())
        .collect()
}

fn seeded_router() -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine.clone());
    // 500 docs: doc 10 matches BOTH a == 10 and b == 10 (dedupe check!).
    let docs: Vec<Document> = (0..500_i32)
        .map(|i| {
            doc! {
                "_id": i,
                "a": i % 50,
                "b": if i == 10 { 10_i32 } else { i % 100 },
                "c": 500 - i,
                "u": i % 25,
            }
        })
        .collect();
    engine.insert_documents("t", "c", docs).unwrap();
    let idx = call(
        &router,
        doc! {
            "createIndexes": "c",
            "indexes": [
                { "key": { "a": 1_i32 }, "name": "a_1" },
                { "key": { "b": 1_i32 }, "name": "b_1" },
            ],
            "$db": "t",
        },
    );
    assert_eq!(idx.get_f64("ok"), Ok(1.0), "{idx:?}");
    router
}

#[test]
fn or_multi_branch_index_union_plans_and_deduplicates_across_commands() {
    let r = seeded_router();
    let filter = doc! { "$or": [{ "a": 10_i32 }, { "b": 10_i32 }] };

    // Expected matches: a == 10 (i in {10,60,110,160,210,260,310,360,410,460} -> 10 docs)
    // union b == 10 (i in {10,110,210,310,410} -> already subset! Let's also test disjoint b == 7)
    let filter2 = doc! { "$or": [{ "a": 10_i32 }, { "b": 7_i32 }] };
    // a == 10: 10 docs (10, 60, ..., 460); b == 7: 5 docs (7, 107, 207, 307, 407) -> 15 docs.
    let find_rep = call(
        &r,
        doc! { "find": "c", "filter": filter2.clone(), "$db": "t" },
    );
    assert_eq!(find_rep.get_f64("ok"), Ok(1.0));
    assert_eq!(first_batch(&find_rep).len(), 15);

    // Overlapping branches must deduplicate cleanly (10 docs, NOT 15).
    let find_overlap = call(
        &r,
        doc! { "find": "c", "filter": filter.clone(), "$db": "t" },
    );
    assert_eq!(first_batch(&find_overlap).len(), 10);

    // Explain on find must show FETCH -> OR -> [IXSCAN a_1, IXSCAN b_1] and low keysExamined.
    let exp = call(
        &r,
        doc! {
            "explain": { "find": "c", "filter": filter2.clone() },
            "verbosity": "executionStats",
            "$db": "t",
        },
    );
    assert_eq!(exp.get_f64("ok"), Ok(1.0), "{exp:?}");
    let wp = exp
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap();
    assert_eq!(wp.get_str("stage"), Ok("FETCH"), "{wp:?}");
    let or_stage = wp.get_document("inputStage").unwrap();
    assert_eq!(or_stage.get_str("stage"), Ok("OR"), "{or_stage:?}");
    let inputs = or_stage.get_array("inputStages").unwrap();
    assert_eq!(inputs.len(), 2);
    assert_eq!(
        inputs[0].as_document().unwrap().get_str("indexName"),
        Ok("a_1")
    );
    assert_eq!(
        inputs[1].as_document().unwrap().get_str("indexName"),
        Ok("b_1")
    );
    let stats = exp.get_document("executionStats").unwrap();
    assert_eq!(stats.get_i64("nReturned"), Ok(15));
    assert!(
        stats.get_i64("totalKeysExamined").unwrap() <= 20,
        "should examine only branch keys, not 500: {stats:?}"
    );

    // Sorted + skip + limit over $or union.
    let sorted = call(
        &r,
        doc! {
            "find": "c",
            "filter": filter2.clone(),
            "sort": { "c": 1_i32 },
            "skip": 2_i32,
            "limit": 4_i32,
            "$db": "t",
        },
    );
    let sbatch = first_batch(&sorted);
    assert_eq!(sbatch.len(), 4);
    let cs: Vec<i32> = sbatch.iter().map(|d| d.get_i32("c").unwrap()).collect();
    assert!(cs.windows(2).all(|w| w[0] <= w[1]), "sorted: {cs:?}");

    // Unindexed branch falls back to COLLSCAN cleanly and still returns exact matches.
    let mixed = doc! { "$or": [{ "a": 10_i32 }, { "u": 1_i32 }] };
    let exp_mixed = call(
        &r,
        doc! { "explain": { "find": "c", "filter": mixed.clone() }, "$db": "t" },
    );
    let mixed_wp = exp_mixed
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap();
    assert_eq!(mixed_wp.get_str("stage"), Ok("SUBPLAN"));
    assert_eq!(
        mixed_wp
            .get_document("inputStage")
            .unwrap()
            .get_str("stage"),
        Ok("COLLSCAN")
    );
    let mixed_docs = first_batch(&call(&r, doc! { "find": "c", "filter": mixed, "$db": "t" }));
    assert_eq!(mixed_docs.len(), 30); // 10 (a==10) + 20 (u==1), disjoint

    // count, distinct, and aggregate all honor $or index union.
    let cnt = call(
        &r,
        doc! { "count": "c", "query": filter2.clone(), "$db": "t" },
    );
    assert_eq!(cnt.get_i32("n"), Ok(15));

    let dist = call(
        &r,
        doc! { "distinct": "c", "key": "a", "query": filter2.clone(), "$db": "t" },
    );
    assert_eq!(dist.get_f64("ok"), Ok(1.0));
    let vals = dist.get_array("values").unwrap();
    assert_eq!(vals, &vec![Bson::Int32(7), Bson::Int32(10)]);

    let agg = call(
        &r,
        doc! {
            "aggregate": "c",
            "pipeline": [{ "$match": filter2.clone() }],
            "cursor": {},
            "$db": "t",
        },
    );
    assert_eq!(first_batch(&agg).len(), 15);
}

#[test]
fn hint_is_enforced_across_find_count_distinct_aggregate_and_explain() {
    let r = seeded_router();

    // 1. find + explain: force b_1 instead of a_1, force _id_, force $natural (forward & backward).
    let exp_b = call(
        &r,
        doc! {
            "explain": {
                "find": "c",
                "filter": { "a": 10_i32, "b": 10_i32 },
                "hint": "b_1",
            },
            "$db": "t",
        },
    );
    let ix_b = exp_b
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap()
        .get_document("inputStage")
        .unwrap();
    assert_eq!(ix_b.get_str("stage"), Ok("IXSCAN"));
    assert_eq!(ix_b.get_str("indexName"), Ok("b_1"));

    let exp_id = call(
        &r,
        doc! {
            "explain": {
                "find": "c",
                "filter": { "a": 10_i32 },
                "hint": { "_id": 1_i32 },
            },
            "$db": "t",
        },
    );
    let ix_id = exp_id
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap()
        .get_document("inputStage")
        .unwrap();
    assert_eq!(ix_id.get_str("indexName"), Ok("_id_"));

    let exp_nat = call(
        &r,
        doc! {
            "explain": {
                "find": "c",
                "filter": { "a": 10_i32 },
                "hint": { "$natural": -1_i32 },
            },
            "$db": "t",
        },
    );
    let wp_nat = exp_nat
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap();
    assert_eq!(wp_nat.get_str("stage"), Ok("COLLSCAN"));
    assert_eq!(wp_nat.get_str("direction"), Ok("backward"));

    // Verify find with hint: {$natural: -1} actually returns docs in reverse insertion order.
    let nat_docs = first_batch(&call(
        &r,
        doc! { "find": "c", "filter": {}, "hint": { "$natural": -1_i32 }, "limit": 5_i32, "$db": "t" },
    ));
    let ids: Vec<i32> = nat_docs.iter().map(|d| d.get_i32("_id").unwrap()).collect();
    assert_eq!(ids, vec![499, 498, 497, 496, 495]);

    // 2. count with hint (name, key pattern, {_id: 1}, {$natural: 1}) + explain.
    for hint in [
        Bson::String("b_1".into()),
        doc! { "a": 1_i32 }.into(),
        doc! { "_id": 1_i32 }.into(),
        doc! { "$natural": 1_i32 }.into(),
    ] {
        let rep = call(
            &r,
            doc! { "count": "c", "query": { "a": 10_i32, "b": 10_i32 }, "hint": hint, "$db": "t" },
        );
        assert_eq!(rep.get_f64("ok"), Ok(1.0), "{rep:?}");
        assert_eq!(rep.get_i32("n"), Ok(5));
    }
    let exp_cnt_nat = call(
        &r,
        doc! {
            "explain": { "count": "c", "query": { "a": 10_i32 }, "hint": { "$natural": 1_i32 } },
            "$db": "t",
        },
    );
    let cnt_in = exp_cnt_nat
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap()
        .get_document("inputStage")
        .unwrap();
    assert_eq!(cnt_in.get_str("stage"), Ok("COLLSCAN"));

    // 3. distinct with hint + explain.
    for hint in [
        Bson::String("a_1".into()),
        doc! { "b": 1_i32 }.into(),
        doc! { "_id": 1_i32 }.into(),
        doc! { "$natural": 1_i32 }.into(),
    ] {
        let rep = call(
            &r,
            doc! { "distinct": "c", "key": "a", "query": { "b": 10_i32 }, "hint": hint, "$db": "t" },
        );
        assert_eq!(rep.get_f64("ok"), Ok(1.0), "{rep:?}");
        assert_eq!(rep.get_array("values").unwrap(), &vec![Bson::Int32(10)]);
    }
    let exp_dist = call(
        &r,
        doc! {
            "explain": { "distinct": "c", "key": "a", "query": { "a": 10_i32 }, "hint": "b_1" },
            "$db": "t",
        },
    );
    assert_eq!(
        exp_dist
            .get_document("queryPlanner")
            .unwrap()
            .get_document("winningPlan")
            .unwrap()
            .get_document("inputStage")
            .unwrap()
            .get_str("indexName"),
        Ok("b_1")
    );

    // 4. aggregate with hint option (including {$natural: -1}) and inline explain: true.
    let agg_nat = first_batch(&call(
        &r,
        doc! {
            "aggregate": "c",
            "pipeline": [{ "$limit": 3_i32 }],
            "hint": { "$natural": -1_i32 },
            "cursor": {},
            "$db": "t",
        },
    ));
    let agg_ids: Vec<i32> = agg_nat.iter().map(|d| d.get_i32("_id").unwrap()).collect();
    assert_eq!(agg_ids, vec![499, 498, 497]);

    let agg_exp = call(
        &r,
        doc! {
            "aggregate": "c",
            "pipeline": [{ "$match": { "a": 10_i32 } }],
            "hint": "b_1",
            "explain": true,
            "$db": "t",
        },
    );
    assert_eq!(
        agg_exp
            .get_document("queryPlanner")
            .unwrap()
            .get_document("winningPlan")
            .unwrap()
            .get_document("inputStage")
            .unwrap()
            .get_str("indexName"),
        Ok("b_1")
    );

    // 5. Bad hints return code 2 (BadValue) everywhere, including invalid $natural direction.
    for bad_hint in [
        Bson::String("missing_idx".into()),
        doc! { "u": 1_i32 }.into(),
        doc! { "$natural": 2_i32 }.into(),
    ] {
        for cmd in [
            doc! { "find": "c", "filter": { "a": 1_i32 }, "hint": bad_hint.clone(), "$db": "t" },
            doc! { "count": "c", "query": { "a": 1_i32 }, "hint": bad_hint.clone(), "$db": "t" },
            doc! { "distinct": "c", "key": "a", "hint": bad_hint.clone(), "$db": "t" },
            doc! { "aggregate": "c", "pipeline": [{ "$match": { "a": 1_i32 } }], "hint": bad_hint.clone(), "cursor": {}, "$db": "t" },
            doc! { "explain": { "find": "c", "filter": { "a": 1_i32 }, "hint": bad_hint.clone() }, "$db": "t" },
        ] {
            let rep = call(&r, cmd);
            assert_eq!(rep.get_f64("ok"), Ok(0.0), "{rep:?}");
            assert_eq!(rep.get_i32("code"), Ok(2), "{rep:?}");
        }
    }
}
