//! The mapReduce sandbox: emit collection and Array.sum compatibility.

use bson::{doc, Bson};
use kryptondb_core::js::{finalize_value, map_emitted, reduce_values};

#[test]
fn map_emits_pairs_from_this() {
    let pairs = map_emitted(
        "function() { emit(this.a, 1); emit('x', this._id); }",
        &doc! { "_id": 7, "a": 3 },
    )
    .unwrap();
    assert_eq!(
        pairs,
        vec![
            (Bson::Int32(3), Bson::Int32(1)),
            (Bson::String("x".into()), Bson::Int32(7)),
        ]
    );
}

#[test]
fn reduce_sums_values_with_mongod_array_helpers() {
    let v = reduce_values(
        "function(k, v) { return Array.sum(v); }",
        &Bson::Int32(1),
        &[Bson::Int32(1), Bson::Int32(1)],
    )
    .unwrap();
    assert_eq!(v, Bson::Int32(2), "Array.sum must add the values");
    let v = reduce_values(
        "function(k, v) { return v.length; }",
        &Bson::Int32(1),
        &[Bson::Int32(1), Bson::Int32(2)],
    )
    .unwrap();
    assert_eq!(v, Bson::Int32(2));
}

#[test]
fn finalize_transforms_the_reduced_value() {
    let v = finalize_value(
        "function(k, v) { return v * 10; }",
        &Bson::Int32(1),
        &Bson::Int32(4),
    )
    .unwrap();
    assert_eq!(v, Bson::Int32(40));
}
