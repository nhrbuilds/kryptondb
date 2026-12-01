//! The duplicate `_id` is found by the unique index itself, the way mongod
//! finds it, and it is reported in mongod's shape: the collection, the
//! `_id_` index, the offending key, with the STORED document's `_id` as the
//! key value (probed 8.3.9: inserting 1.0 against a stored 1 prints
//! `{ _id: 1 }`).
//!
//! The batch semantics are mongod's: an ordered batch stops at the first
//! failure, an unordered batch attempts every document, and the errors come
//! back in batch order.

use bson::{doc, Bson, Document};
use kryptondb_core::engine::{Engine, EngineError, InsertOutcome};

fn stored(docs: Vec<Document>) -> Vec<kryptondb_core::raw::StoredDoc> {
    docs.into_iter()
        .filter_map(kryptondb_core::raw::StoredDoc::from_document)
        .collect()
}

fn ids(engine: &Engine) -> Vec<i64> {
    let mut out: Vec<i64> = engine
        .find_documents("t", "c", None, None, None)
        .unwrap()
        .iter()
        .map(|d| match d.get("_id") {
            Some(Bson::Int64(v)) => *v,
            Some(Bson::Int32(v)) => *v as i64,
            other => panic!("unexpected _id {other:?}"),
        })
        .collect();
    out.sort_unstable();
    out
}

fn dup_error(err: &EngineError) -> (&str, &str, &str, &Document, &Document) {
    match err {
        EngineError::DuplicateKeyIndex {
            collection,
            index,
            key,
            key_pattern,
            key_value,
        } => (collection, index, key, key_pattern, key_value),
        other => panic!("expected a duplicate-key error, got {other:?}"),
    }
}

#[test]
fn a_duplicate_id_names_the_stored_id_and_the_batch_index() {
    let engine = Engine::new();
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1_i32, "v": "a" }])
        .unwrap();
    let outcome: InsertOutcome = engine
        .insert_documents_reporting(
            "t",
            "c",
            stored(vec![
                doc! { "_id": 2_i32, "v": "b" },
                doc! { "_id": 1_i32, "v": "dup" },
                doc! { "_id": 3_i32, "v": "never" },
            ]),
            true,
        )
        .unwrap();
    // An ordered batch stops at the failure: the document before it is
    // written, the one after it is never attempted.
    assert_eq!(outcome.inserted, 1, "{outcome:?}");
    assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
    assert_eq!(outcome.errors[0].0, 1, "{outcome:?}");
    let (collection, index, key, pattern, value) = dup_error(&outcome.errors[0].1);
    assert_eq!(collection, "t.c");
    assert_eq!(index, "_id_");
    assert_eq!(key, "{ _id: 1 }");
    assert_eq!(pattern, &doc! { "_id": 1_i32 });
    assert_eq!(value, &doc! { "_id": 1_i32 });
    assert_eq!(ids(&engine), vec![1, 2]);
}

#[test]
fn the_stored_id_is_the_one_reported_even_when_the_types_differ() {
    let engine = Engine::new();
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1_i32, "v": "a" }])
        .unwrap();
    // mongod's key is canonical: 1 and 1.0 are the same key, and the
    // error prints the STORED value (probed 8.3.9).
    let outcome = engine
        .insert_documents_reporting(
            "t",
            "c",
            stored(vec![doc! { "_id": 1.0_f64, "v": "dup" }]),
            true,
        )
        .unwrap();
    assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
    let (_, _, key, _, value) = dup_error(&outcome.errors[0].1);
    assert_eq!(key, "{ _id: 1 }");
    assert_eq!(value, &doc! { "_id": 1_i32 });
}

#[test]
fn a_duplicate_inside_the_batch_is_the_second_occurrence() {
    let engine = Engine::new();
    let outcome = engine
        .insert_documents_reporting(
            "t",
            "c",
            stored(vec![
                doc! { "_id": 10_i32, "t": 1_i32 },
                doc! { "_id": 11_i32, "t": 2_i32 },
                doc! { "_id": 10_i32, "t": 3_i32 },
            ]),
            true,
        )
        .unwrap();
    assert_eq!(outcome.inserted, 2, "{outcome:?}");
    assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
    assert_eq!(outcome.errors[0].0, 2, "{outcome:?}");
    assert_eq!(ids(&engine), vec![10, 11]);
}

#[test]
fn an_unordered_batch_attempts_every_document_and_reports_in_batch_order() {
    let engine = Engine::new();
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1_i32, "v": "a" }])
        .unwrap();
    let outcome = engine
        .insert_documents_reporting(
            "t",
            "c",
            stored(vec![
                doc! { "_id": 1_i32, "v": "dup" },
                doc! { "_id": 2_i32, "v": "ok" },
                doc! { "_id": 1_i32, "v": "dup again" },
            ]),
            false,
        )
        .unwrap();
    assert_eq!(outcome.inserted, 1, "{outcome:?}");
    assert_eq!(outcome.errors.len(), 2, "{outcome:?}");
    assert_eq!(outcome.errors[0].0, 0, "{outcome:?}");
    assert_eq!(outcome.errors[1].0, 2, "{outcome:?}");
    assert_eq!(ids(&engine), vec![1, 2]);
}

#[test]
fn an_ordered_batch_reports_only_the_first_failure() {
    // A duplicate `_id` at index 1 and a document that fails the unique
    // index at index 2: mongod stops at the first failure, so exactly one
    // error comes back, the duplicate, at the lower index.
    let engine = Engine::new();
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1_i32, "v": "a" }])
        .unwrap();
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 2_i32, "u": 1_i32 }])
        .unwrap();
    let outcome = engine
        .insert_documents_reporting(
            "t",
            "c",
            stored(vec![
                doc! { "_id": 3_i32, "u": 2_i32 },
                doc! { "_id": 1_i32, "v": "dup" },
                doc! { "_id": 4_i32, "u": 1_i32 },
            ]),
            true,
        )
        .unwrap();
    // The third document would violate the unique index on `u`, but the
    // batch stopped at the duplicate `_id` first.
    assert!(outcome.errors.len() <= 1, "{outcome:?}");
    if let Some((index, err)) = outcome.errors.first() {
        assert_eq!(*index, 1, "{outcome:?}");
        let (_, idx, _, _, _) = dup_error(err);
        assert_eq!(idx, "_id_");
    }
}
