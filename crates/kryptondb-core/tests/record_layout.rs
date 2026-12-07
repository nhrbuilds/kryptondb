//! The RECORD LAYOUT: a stored record carries its `_id` FIRST, the
//! layout mongod stores a document in (probed on 8.3.9 and 9.0.8, the
//! script `scripts/perf-campaign/probe_record_layout.py`).
//!
//! The rule is a STORAGE rule: the record mongod keeps has its `_id` in
//! front, whatever order the write carried the fields in. The other fields
//! keep their own order.

use bson::doc;
use kryptondb_core::Engine;

/// The field order of the record the collection holds.
fn stored_order(e: &Engine, db: &str, coll: &str) -> Vec<String> {
    let found = e
        .find_documents(db, coll, None, None, None)
        .expect("the collection reads");
    let first = found.first().expect("a stored document");
    first.keys().cloned().collect()
}

#[test]
fn an_insert_stores_the_id_first() {
    // The `_id` in the middle of the write: mongod stores it in front.
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! { "z": 1, "_id": 5, "a": 2 }])
        .unwrap();
    assert_eq!(stored_order(&e, "t", "c"), vec!["_id", "z", "a"]);
}

#[test]
fn an_insert_stores_the_id_first_when_it_is_last() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! { "z": 1, "a": 2, "_id": 5 }])
        .unwrap();
    assert_eq!(stored_order(&e, "t", "c"), vec!["_id", "z", "a"]);
}

#[test]
fn an_insert_keeps_the_other_fields_in_their_own_order() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! { "z": 1, "_id": 5, "a": 2, "m": 3 }])
        .unwrap();
    assert_eq!(stored_order(&e, "t", "c"), vec!["_id", "z", "a", "m"]);
}

#[test]
fn a_replacement_stores_the_id_first() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1, "b": 2 }])
        .unwrap();
    // The replacement carries its `_id` in the middle.
    e.update_documents(
        "t",
        "c",
        &doc! { "_id": 1 },
        &doc! { "a": 1, "_id": 1, "b": 2 },
        false,
        false,
    )
    .unwrap();
    assert_eq!(stored_order(&e, "t", "c"), vec!["_id", "a", "b"]);
}

#[test]
fn a_replacement_without_an_id_keeps_the_stored_one_in_front() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1, "b": 2 }])
        .unwrap();
    // The replacement omits the `_id`: mongod keeps the stored one, and it
    // is in front.
    e.update_documents(
        "t",
        "c",
        &doc! { "_id": 1 },
        &doc! { "b": 2, "a": 1 },
        false,
        false,
    )
    .unwrap();
    assert_eq!(stored_order(&e, "t", "c"), vec!["_id", "b", "a"]);
}

#[test]
fn an_upsert_stores_the_id_first() {
    let e = Engine::new();
    e.update_documents(
        "t",
        "c",
        &doc! { "k": 1 },
        &doc! { "b": 1, "a": 2 },
        false,
        true,
    )
    .unwrap();
    assert_eq!(stored_order(&e, "t", "c"), vec!["_id", "b", "a"]);
}

#[test]
fn the_byte_view_and_the_parsed_view_agree_after_the_move() {
    // The record is stored in its canonical form, and the two views of it
    // (the bytes and the parse) are the same document in the same order.
    let mut stored =
        kryptondb_core::raw::StoredDoc::from_document(doc! { "z": 1, "_id": 5, "a": 2 })
            .expect("the document encodes");
    stored.id_first();
    let parsed = stored.parse().clone();
    assert_eq!(
        parsed.keys().cloned().collect::<Vec<_>>(),
        vec!["_id", "z", "a"],
        "the parse follows the bytes"
    );
    let first = stored.iter().next().expect("the first element");
    assert_eq!(first.name(), "_id", "the first element is the `_id`");
    // The bytes still validate: the move does not break the record.
    assert!(
        kryptondb_core::raw::validate_document(stored.as_bytes()).is_ok(),
        "the moved record still validates"
    );
}

#[test]
fn a_record_that_already_leads_with_its_id_is_left_alone() {
    let mut stored = kryptondb_core::raw::StoredDoc::from_document(doc! { "_id": 5, "z": 1 })
        .expect("the document encodes");
    let before = stored.as_bytes().to_vec();
    stored.id_first();
    assert_eq!(
        stored.as_bytes(),
        before.as_slice(),
        "a record that already leads with its `_id` is untouched"
    );
}
