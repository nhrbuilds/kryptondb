//! The no-op update accounting.
//!
//! mongod counts a write that leaves the document exactly as it was as no
//! modification: the reply carries n (the documents the statement matched)
//! and nModified (the documents it actually changed), and a write that
//! changed nothing reports nModified 0. The comparison ignores the order of
//! the fields and keeps the types: an int 1 and a double 1.0 are different
//! values, so a write that changes the type of a field IS a change.
//!
//! Measured on mongod 8.3.9 and mongod 9.0.8 (they agree on every case).

use bson::{doc, Document};
use kryptondb_core::Engine;

fn setup(docs: Vec<Document>) -> Engine {
    let e = Engine::new();
    e.insert_documents("t", "c", docs).unwrap();
    e
}

#[test]
fn a_write_that_changes_nothing_is_not_a_modification() {
    let e = setup(vec![doc! {"_id": 1, "x": 1, "n": {"a": 1}, "arr": [1]}]);
    // A $set of the value the field already holds.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": {"x": 1}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
    // A $set of a nested field that already holds the value.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": {"n.a": 1}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
    // A $unset of a field that is not there.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$unset": {"zz": ""}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
    // An $addToSet of an element the array already holds.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$addToSet": {"arr": 1}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
    // An $inc of zero.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$inc": {"x": 0}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
    // A $rename of a field that is not there.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$rename": {"zz": "yy"}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
    // None of them touched the document.
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].get_i32("x").unwrap(), 1);
    assert_eq!(docs[0].get_array("arr").unwrap().len(), 1);
    assert!(docs[0].get("zz").is_none());
}

#[test]
fn a_write_that_changes_the_document_is_a_modification() {
    let e = setup(vec![doc! {"_id": 1, "x": 1.0, "arr": [1]}]);
    // A type change IS a change: an int 1 and a double 1.0 are different
    // values.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": {"x": 1}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 1));
    // A $push of an element the array already holds GROWS the array.
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$push": {"arr": 1}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 1));
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(docs[0].get_array("arr").unwrap().len(), 2);
}

#[test]
fn only_the_documents_a_multi_update_changed_are_counted() {
    let e = setup(vec![doc! {"_id": 1, "x": 1}, doc! {"_id": 2, "x": 5}]);
    let (matched, modified) = e
        .update_documents("t", "c", &doc! {}, &doc! {"$set": {"x": 5}}, true, false)
        .unwrap();
    assert_eq!((matched, modified), (2, 1));
    let docs = e.find_documents("t", "c", None, None, None).unwrap();
    assert_eq!(docs.len(), 2);
    assert_eq!(docs[0].get_i32("x").unwrap(), 5);
    assert_eq!(docs[1].get_i32("x").unwrap(), 5);
}

#[test]
fn an_update_pipeline_counts_only_what_it_changed() {
    let e = setup(vec![doc! {"_id": 1, "x": 1}]);
    // A pipeline that only reorders the fields changes nothing.
    let stages = vec![doc! {"$project": {"x": 1, "_id": 1}}];
    let (matched, modified, upserted) = e
        .update_documents_with_pipeline(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {},
            Some(&stages),
            false,
            false,
            &Document::new(),
            None,
        )
        .unwrap();
    assert_eq!((matched, modified, upserted), (1, 0, None));
    // A pipeline that changes a field is a modification.
    let stages = vec![doc! {"$set": {"x": 2}}];
    let (matched, modified, upserted) = e
        .update_documents_with_pipeline(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {},
            Some(&stages),
            false,
            false,
            &Document::new(),
            None,
        )
        .unwrap();
    assert_eq!((matched, modified, upserted), (1, 1, None));
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(docs[0].get_i32("x").unwrap(), 2);
}
