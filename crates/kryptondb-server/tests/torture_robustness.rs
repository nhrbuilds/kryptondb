//! Invalid/mixed/quota/panic/crash fuzzing, server must never panic or hang.
use bson::{doc, Bson};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(b: bson::Document) -> OpMsg {
    OpMsg::with_body(b, 1, 0)
}
#[test]
fn invalid_names_rejected() {
    let e = Engine::new();
    for bad in ["", "a$b", "a.b", "a..b", "-x", ".x", "a b", "é", "a\0b"] {
        let r = e.insert_documents(bad, "c", vec![doc! {"_id":1}]);
        assert!(r.is_err(), "db name {:?} must be rejected: {:?}", bad, r);
    }
    for long in ["x".repeat(65).as_str(), "x".repeat(200).as_str()] {
        assert!(
            e.insert_documents(long, "c", vec![doc! {"_id":1}]).is_err(),
            "long db name must be rejected"
        );
    }
    for bad in ["", "$c", "c\0"] {
        assert!(
            e.insert_documents("t", bad, vec![doc! {"_id":1}]).is_err(),
            "coll {:?} must be rejected",
            bad
        );
    }
    assert!(e
        .insert_documents("t", &"x".repeat(121), vec![doc! {"_id":1}])
        .is_err());
    // valid odd ones accepted
    assert!(e
        .insert_documents("a-b_c9", "c", vec![doc! {"_id":1}])
        .is_ok());
}

#[test]
fn dup_id_and_immutable() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id":1}]).unwrap();
    assert!(
        e.insert_documents("t", "c", vec![doc! {"_id":1}]).is_err(),
        "dup _id must error"
    );
    // _id immutable on update
    let r = e.update_documents(
        "t",
        "c",
        &doc! {"_id":1},
        &doc! {"$set": doc!{"_id": 2}},
        false,
        false,
    );
    assert!(r.is_err(), "immutable _id update must error: {:?}", r);
    let r2 = e.update_documents(
        "t",
        "c",
        &doc! {"_id":1},
        &doc! {"_id": 9, "v": 5},
        false,
        false,
    );
    assert!(r2.is_err(), "replacement changing _id must error: {:?}", r2);
}

#[test]
fn oversized_batch_rejected() {
    let e = Engine::new();
    let docs: Vec<_> = (0..100_001).map(|i| doc! {"_id": i}).collect();
    let r = e.insert_documents("t", "c", docs);
    assert!(r.is_err(), "100k+ batch must be TooLarge: {:?}", r);
    let docs2: Vec<_> = (0..100_000).map(|i| doc! {"_id": i}).collect();
    assert!(
        e.insert_documents("t", "c", docs2).is_ok(),
        "100k batch must succeed"
    );
}

#[test]
fn mixed_type_mess() {
    let e = Engine::new();
    let docs = vec![
        doc! {"_id": 1, "v": Bson::Double(-1.5), "s": "a", "arr": Bson::Array(vec![Bson::Int32(1), Bson::Double(2.5)])},
        doc! {"_id": 2, "v": Bson::Int64(-1), "s": Bson::Boolean(true), "arr": Bson::Array(vec![])},
        doc! {"_id": 3, "v": Bson::Double(f64::NAN), "s": Bson::Null},
        doc! {"_id": 4, "v": Bson::Double(f64::INFINITY), "s": Bson::ObjectId(bson::oid::ObjectId::from_bytes([1;12]))},
        doc! {"_id": 5}, // missing everything
        doc! {"_id": 6, "v": Bson::Double(f64::NEG_INFINITY)},
        doc! {"_id": 7, "v": "text not a number"},
        doc! {"_id": 8, "v": Bson::Binary(bson::Binary{subtype: 0u8.into(), bytes: vec![1,2,3]})},
    ];
    e.insert_documents("t", "c", docs).unwrap();
    // none of these may panic; results may be partial but must be deterministic
    for f in [
        doc! {"v": doc!{"$gt": 0}},
        doc! {"v": doc!{"$lt": 0}},
        doc! {"v": doc!{"$gte": -2}},
        doc! {"s": "a"},
        doc! {"arr": 1},
        doc! {"missing": 1},
        doc! {"v": doc!{"$in": [1, Bson::Double(2.5), "x"]}},
        doc! {"v": doc!{"$exists": true}},
    ] {
        let _ = e.find_documents("t", "c", Some(&f), None, None);
        let _ = e.count_matching("t", "c", Some(&f), None, None, None);
    }
    let sorted = e
        .find_with_opts("t", "c", None, None, None, Some(&doc! {"v": 1}), None, None)
        .unwrap();
    println!("mixed sort len={} (no panic)", sorted.len());
    let sorted2 = e
        .find_with_opts(
            "t",
            "c",
            None,
            None,
            None,
            Some(&doc! {"v": -1}),
            None,
            None,
        )
        .unwrap();
    println!("mixed sort desc len={} (no panic)", sorted2.len());
    let distinct = e.distinct("t", "c", "v", None, None).unwrap();
    println!("mixed distinct {} values", distinct.len());
}

#[test]
fn router_never_panics_on_garbage() {
    let r = Router::new(Arc::new(Engine::new()));
    let cases = vec![
        doc! {},
        doc! {"$db": "test"},
        doc! {"find": 123},
        doc! {"find": "c", "filter": 42},
        doc! {"find": "c", "sort": doc!{"v": 0}},
        doc! {"find": "c", "limit": -5, "skip": -3},
        doc! {"insert": "c", "documents": 99},
        doc! {"insert": "c", "documents": Bson::Array(vec![Bson::Int32(1), doc!{"_id":1}.into()])},
        doc! {"update": "c", "updates": Bson::Array(vec![doc!{"q": doc!{}, "u": doc!{"$set": doc!{"a":1}}}.into()])},
        doc! {"delete": "c", "deletes": Bson::Array(vec![doc!{"q": doc!{}, "limit": -1}.into()])},
        doc! {"aggregate": "c", "pipeline": Bson::Array(vec![doc!{"$bogusStage": doc!{}}.into()])},
        doc! {"aggregate": "c", "pipeline": Bson::Array(vec![doc!{"$group": Bson::Int32(5)}.into()])},
        doc! {"aggregate": "c", "pipeline": Bson::Array(vec![doc!{"$match": 5}.into()])},
        doc! {"count": "c", "limit": -1, "skip": -1},
        doc! {"getMore": 999999999},
        doc! {"killCursors": "c", "cursors": Bson::Array(vec![Bson::String("x".into()), Bson::Int64(1)])},
        doc! {"drop": 5},
        doc! {"forkDatabase": "src"},
        doc! {"forkDatabase": "src", "as": "dst"},
        doc! {"bogus": doc!{"nested": doc!{"deep": 1}}},
        // deeply nested filter (depth attack)
        {
            let mut inner = doc! {};
            for _ in 0..100 {
                inner = doc! {"$and": Bson::Array(vec![Bson::Document(inner)])};
            }
            doc! {"find": "c", "filter": inner}
        },
        // $in far over 1000 limit (fail-closed required)
        doc! {"find": "c", "filter": doc!{"v": doc!{"$in": Bson::Array((0..5000).map(Bson::Int64).collect())}}},
        // oversized string key
        doc! {"find": "c", "filter": doc!{ "x".repeat(300): 1 }},
    ];
    for (i, b) in cases.iter().enumerate() {
        let resp = r.handle(op(b.clone()));
        eprintln!(
            "case {} ok={:?} keys={:?}",
            i,
            resp.body.get("ok"),
            resp.body.keys().collect::<Vec<_>>()
        );
        assert!(
            resp.body.get("ok").is_some(),
            "every reply must carry ok (case {})",
            i
        );
    }
}

#[test]
fn upsert_and_replacement_edges() {
    let e = Engine::new();
    // upsert creates
    let (m, md) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 99},
            &doc! {"$set": doc!{"v": 1}},
            false,
            true,
        )
        .unwrap();
    assert_eq!((m, md), (0, 1));
    assert_eq!(e.count_documents("t", "c").unwrap(), 1);
    // replacement keeps _id
    let (m2, md2) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 99},
            &doc! {"v": 2, "_id": 99},
            false,
            false,
        )
        .unwrap();
    assert_eq!((m2, md2), (1, 1));
    let docs = e.find_documents("t", "c", None, None, None).unwrap();
    assert_eq!(docs[0].get("_id").unwrap().as_i32().unwrap(), 99);
    assert_eq!(docs[0].get("v").unwrap().as_i32().unwrap(), 2);
}

#[test]
fn fork_system_db_blocked() {
    let e = Engine::new();
    e.insert_documents("src", "c", vec![doc! {"_id":1}])
        .unwrap();
    for sys in ["admin", "local", "config"] {
        assert!(
            e.fork_database("src", sys).is_err(),
            "fork to system db {} must be blocked",
            sys
        );
    }
    assert!(
        e.fork_database("admin", "x").is_err(),
        "fork from nonexistent/system must error"
    );
    assert!(
        e.fork_database("src", "src").is_err(),
        "fork onto existing must error"
    );
    assert!(e.fork_database("nonexistent", "x").is_err());
    assert!(
        !e.drop_database("admin").unwrap(),
        "drop system db must be refused"
    );
}

#[test]
fn second_index_drop_recreate() {
    let e = Engine::new();
    e.insert_documents(
        "t",
        "c",
        (0..20).map(|i| doc! {"_id": i, "s": i % 3}).collect(),
    )
    .unwrap();
    e.create_index("t", "c", &doc! {"s":1}).unwrap();
    let a = e
        .find_documents("t", "c", Some(&doc! {"s": 0}), None, None)
        .unwrap();
    let _ = e.drop_collection("t", "c");
    e.insert_documents("t", "c", (0..5).map(|i| doc! {"_id": i, "s": 0}).collect())
        .unwrap();
    let b = e
        .find_documents("t", "c", Some(&doc! {"s": 0}), None, None)
        .unwrap();
    assert_eq!(a.len(), 7); // 0,3,6,9,12,15,18
    assert_eq!(b.len(), 5); // no index after reinsert -> full scan, but still 5
                            // re-create index after drop, must rebuild from existing docs
    e.create_index("t", "c", &doc! {"s":1}).unwrap();
    let c = e
        .find_documents("t", "c", Some(&doc! {"s": 0}), None, None)
        .unwrap();
    assert_eq!(c.len(), 5);
}
