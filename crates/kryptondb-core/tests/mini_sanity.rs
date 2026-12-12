use bson::doc;
use kryptondb_core::Engine;

#[test]
fn insert_then_read_back() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! { "_id": 1_i32, "a": 5_i32 }])
        .unwrap();
    e.insert_documents("t", "c", vec![doc! { "_id": 2_i32, "a": 6_i32 }])
        .unwrap();
    let all = e.find_all_documents("t", "c", None).unwrap();
    assert_eq!(all.len(), 2, "{all:?}");
    let one = e
        .find_documents("t", "c", Some(&doc! { "_id": 1_i32 }), None, None)
        .unwrap();
    assert_eq!(one.len(), 1, "{one:?}");
    let n = e
        .count_matching_in(
            "t",
            "c",
            Some(&doc! { "a": { "$gte": 5_i32 } }),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(n, Some(2), "count");
    e.create_index("t", "c", &doc! { "a": 1 }).unwrap();
    let n2 = e
        .count_matching_in(
            "t",
            "c",
            Some(&doc! { "a": { "$gte": 5_i32 } }),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(n2, Some(2), "count after index");
    let d = e.distinct("t", "c", "a", None, None).unwrap();
    assert_eq!(d.len(), 2, "distinct {d:?}");
}
