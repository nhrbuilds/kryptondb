//! The immutable `_id`: the rules mongod applies to a write that
//! touches the primary key (probed on 8.3.9 and 9.0.8, 147 cases, the
//! script `scripts/perf-campaign/probe_immutable_id.py`).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;

/// The refusal of a write, as (code, message).
fn refusal(result: Result<(usize, usize), kryptondb_core::EngineError>) -> (i32, String) {
    match result {
        Err(kryptondb_core::EngineError::IdRefused { code, message }) => (code, message),
        other => panic!("expected an immutable-field refusal, got {:?}", other),
    }
}

fn seeded() -> Engine {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "x": 1}])
        .unwrap();
    e
}

#[test]
fn a_write_of_the_value_the_id_holds_is_accepted() {
    let e = seeded();
    // mongod accepts the write and counts no modification (probed 8.3.9
    // and 9.0.8: n 1, nModified 0).
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": {"_id": 1}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(docs[0].get_i32("_id").unwrap(), 1);
}

#[test]
fn a_write_that_changes_the_id_is_refused_with_mongods_message() {
    let e = seeded();
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$set": {"_id": 2}},
        false,
        false,
    ));
    assert_eq!(code, 66);
    assert_eq!(
        message,
        "Performing an update on the path '_id' would modify the immutable field '_id'"
    );
    // The document is untouched.
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(docs[0].get_i32("_id").unwrap(), 1);
    assert_eq!(docs[0].get_i32("x").unwrap(), 1);
}

#[test]
fn the_types_count_when_the_id_is_compared() {
    let e = seeded();
    // An int 1 over a stored int 1 is the same value; a long 1 is not.
    let (code, _) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$set": {"_id": Bson::Int64(1)}},
        false,
        false,
    ));
    assert_eq!(code, 66);
    let (code, _) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$set": {"_id": 1.0}},
        false,
        false,
    ));
    assert_eq!(code, 66);
}

#[test]
fn a_sub_path_of_the_id_follows_the_path_that_changed() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": {"a": 1, "b": 2}, "x": 1}])
        .unwrap();
    // The field the write named is there: the path is the one mongod names.
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"x": 1},
        &doc! {"$set": {"_id.b": 3}},
        false,
        false,
    ));
    assert_eq!(code, 66);
    assert_eq!(
        message,
        "Performing an update on the path '_id.b' would modify the immutable field '_id'"
    );
    // The value the field already holds: the write changes nothing.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"x": 1},
            &doc! {"$set": {"_id.b": 2}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
}

#[test]
fn a_write_that_creates_a_field_inside_the_id_names_the_container() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": {"a": 1}, "x": 1}])
        .unwrap();
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"x": 1},
        &doc! {"$set": {"_id.b": 1}},
        false,
        false,
    ));
    assert_eq!(code, 66);
    assert_eq!(
        message,
        "Updating the path '_id' to _id: { a: 1, b: 1 } would modify the immutable field '_id'"
    );
}

#[test]
fn a_path_that_cannot_traverse_the_id_is_refused_before_the_write() {
    let e = seeded();
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$set": {"_id.b": 1}},
        false,
        false,
    ));
    assert_eq!(code, 28);
    assert_eq!(message, "Cannot create field 'b' in element {_id: 1}");
}

#[test]
fn a_rename_onto_the_id_is_refused_and_a_rename_of_a_missing_field_is_inert() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "old": "x", "x": 1}])
        .unwrap();
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"x": 1},
        &doc! {"$rename": {"old": "_id"}},
        false,
        false,
    ));
    assert_eq!(code, 66);
    assert_eq!(
        message,
        "Performing an update on the path '_id' would modify the immutable field '_id'"
    );
    // A rename whose source is not there changes nothing.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"x": 1},
            &doc! {"$rename": {"missing": "_id"}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
}

#[test]
fn a_replacement_may_carry_the_same_key_and_stores_its_own_value() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "x": 1}])
        .unwrap();
    // A long 1 is the same key as an int 1 (probed 8.3.9 and 9.0.8): the
    // replacement is accepted and the value it carries is stored.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"_id": Bson::Int64(1), "z": 1},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 1));
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": Bson::Int64(1)}), None, None)
        .unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].get_i64("_id").unwrap(), 1);
    // A different key is refused.
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"_id": 2, "z": 1},
        false,
        false,
    ));
    assert_eq!(code, 66);
    assert_eq!(
        message,
        "After applying the update, the (immutable) field '_id' was found to have been altered to _id: 2"
    );
}

#[test]
fn an_array_id_is_never_stored() {
    let e = Engine::new();
    // The insert path refuses it (mongod: code 53, per document).
    let result = e
        .insert_documents("t", "c", vec![doc! {"_id": [1, 2]}])
        .unwrap_err();
    match result {
        kryptondb_core::EngineError::IdRefused { code, message } => {
            assert_eq!(code, 53);
            assert_eq!(message, "The '_id' value cannot be of type array");
        }
        other => panic!("expected an array-id refusal, got {:?}", other),
    }
    // The replacement path refuses it too.
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "x": 1}])
        .unwrap();
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"_id": [1, 2], "z": 1},
        false,
        false,
    ));
    assert_eq!(code, 53);
    assert_eq!(message, "The '_id' value cannot be of type array");
}

#[test]
fn an_upsert_may_choose_its_own_id_but_not_another_one() {
    let e = Engine::new();
    // No `_id` in the filter: the `$set` names the one to store.
    let (matched, modified, upserted) = e
        .update_documents_reporting_upsert(
            "t",
            "c",
            &doc! {"x": 1},
            &doc! {"$set": {"_id": 7, "y": 2}},
            false,
            true,
            &Document::new(),
            None,
        )
        .unwrap();
    assert_eq!((matched, modified), (0, 0));
    assert_eq!(upserted, Some(Bson::Int32(7)));
    // The filter names one and the update names another: refused.
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"_id": 99},
        &doc! {"$set": {"_id": 2}},
        false,
        true,
    ));
    assert_eq!(code, 66);
    assert_eq!(
        message,
        "Performing an update on the path '_id' would modify the immutable field '_id'"
    );
    // The filter names one and the update names the same value: accepted.
    let (_, _, upserted) = e
        .update_documents_reporting_upsert(
            "t",
            "c",
            &doc! {"_id": 99},
            &doc! {"$set": {"_id": 99}},
            false,
            true,
            &Document::new(),
            None,
        )
        .unwrap();
    assert_eq!(upserted, Some(Bson::Int32(99)));
}

#[test]
fn a_pipeline_may_carry_the_same_key() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "x": 1}])
        .unwrap();
    let stages = vec![doc! {"$set": {"_id": 1.0}}];
    let (matched, modified, _) = e
        .update_documents_with_pipeline(
            "t",
            "c",
            &doc! {"_id": 1},
            &Document::new(),
            Some(&stages),
            false,
            false,
            &Document::new(),
            None,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 1));
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1.0}), None, None)
        .unwrap();
    assert_eq!(docs.len(), 1);
    // A different key is refused.
    let stages = vec![doc! {"$set": {"_id": 2}}];
    let result = e.update_documents_with_pipeline(
        "t",
        "c",
        &doc! {"_id": 1},
        &Document::new(),
        Some(&stages),
        false,
        false,
        &Document::new(),
        None,
    );
    let (code, message) = match result {
        Err(kryptondb_core::EngineError::IdRefused { code, message }) => (code, message),
        other => panic!("expected an immutable-field refusal, got {:?}", other),
    };
    assert_eq!(code, 66);
    assert_eq!(
        message,
        "After applying the update, the (immutable) field '_id' was found to have been altered to _id: 2"
    );
}
