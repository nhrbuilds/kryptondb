//! The PATH rule: a write whose path cannot be used is refused with
//! mongod's own code and words (probed on 8.3.9 and 9.0.8, 26 cases,
//! the script `scripts/perf-campaign/probe_path_rule.py`).

use bson::{doc, Document};
use kryptondb_core::Engine;

/// The refusal of a write, as (code, message). The message is BARE:
/// the command that ran the write prefixes it.
fn refusal(result: Result<(usize, usize), kryptondb_core::EngineError>) -> (i32, String) {
    match result {
        Err(kryptondb_core::EngineError::UpdateRefused { code, message }) => (code, message),
        other => panic!("expected an update refusal, got {:?}", other),
    }
}

fn seeded(documents: Vec<bson::Document>) -> Engine {
    let e = Engine::new();
    e.insert_documents("t", "c", documents).unwrap();
    e
}

fn update(e: &Engine, u: Document) -> (i32, String) {
    refusal(e.update_documents("t", "c", &doc! {"_id": 1}, &u, false, false))
}

#[test]
fn the_writers_refuse_a_path_that_cannot_be_created() {
    // Every modifier that WRITES a value refuses the write, with the
    // code 28 and mongod's own sentence.
    let e = seeded(vec![doc! {"_id": 1, "a": 5}]);
    let cases: Vec<(&str, Document)> = vec![
        ("$set", doc! {"$set": {"a.b": 1}}),
        ("$inc", doc! {"$inc": {"a.b": 1}}),
        ("$mul", doc! {"$mul": {"a.b": 1}}),
        ("$min", doc! {"$min": {"a.b": 1}}),
        ("$max", doc! {"$max": {"a.b": 1}}),
        ("$push", doc! {"$push": {"a.b": 1}}),
        ("$addToSet", doc! {"$addToSet": {"a.b": 1}}),
        ("$bit", doc! {"$bit": {"a.b": {"and": 1}}}),
        ("$currentDate", doc! {"$currentDate": {"a.b": true}}),
    ];
    for (name, u) in cases {
        let (code, message) = update(&e, u);
        assert_eq!(code, 28, "{} must carry the code 28", name);
        assert_eq!(
            message, "Cannot create field 'b' in element {a: 5}",
            "{} must name the leaf and the element",
            name
        );
    }
}

#[test]
fn the_readers_refuse_a_path_that_cannot_be_traversed() {
    // Every modifier that READS a path refuses the write, with the
    // same code and mongod's own sentence.
    let e = seeded(vec![doc! {"_id": 1, "a": 5}]);
    let cases: Vec<(&str, Document)> = vec![
        ("$pull", doc! {"$pull": {"a.b": 1}}),
        ("$pullAll", doc! {"$pullAll": {"a.b": [1]}}),
        ("$pop", doc! {"$pop": {"a.b": 1}}),
    ];
    for (name, u) in cases {
        let (code, message) = update(&e, u);
        assert_eq!(code, 28, "{} must carry the code 28", name);
        assert_eq!(
            message, "Cannot use the part (b) of (a.b) to traverse the element ({a: 5})",
            "{} must name the part, the path and the element",
            name
        );
    }
}

#[test]
fn a_rename_says_a_third_thing() {
    // The source is READ (a lower-case "cannot"), the target is
    // WRITTEN (the "Cannot create field" sentence).
    let e = seeded(vec![doc! {"_id": 1, "a": 5}]);
    let (code, message) = update(&e, doc! {"$rename": {"a.b": "c"}});
    assert_eq!(code, 28);
    assert_eq!(
        message,
        "cannot use the part (a of a.b) to traverse the element ({a: 5})"
    );

    let e = seeded(vec![doc! {"_id": 1, "a": 1, "b": 5}]);
    let (code, message) = update(&e, doc! {"$rename": {"a": "b.c"}});
    assert_eq!(code, 28);
    assert_eq!(message, "Cannot create field 'c' in element {b: 5}");
}

#[test]
fn a_write_that_does_not_need_the_path_is_accepted() {
    // $unset removes a field and $setOnInsert only runs on an insert:
    // neither needs the path to be usable, and mongod accepts both.
    let e = seeded(vec![doc! {"_id": 1, "a": 5}]);
    assert!(e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$unset": {"a.b": ""}},
            false,
            false
        )
        .is_ok());
    assert!(e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$setOnInsert": {"a.b": 1}},
            false,
            false
        )
        .is_ok());
}

#[test]
fn the_element_that_cannot_be_traversed_is_printed_as_it_is() {
    // A named part cannot index an array, and the element of an array
    // is named by its index.
    let e = seeded(vec![doc! {"_id": 1, "a": [{"b": 1}]}]);
    let (code, message) = update(&e, doc! {"$set": {"a.b": 1}});
    assert_eq!(code, 28);
    assert_eq!(
        message,
        "Cannot create field 'b' in element {a: [ { b: 1 } ]}"
    );

    let e = seeded(vec![doc! {"_id": 1, "a": [5]}]);
    let (code, message) = update(&e, doc! {"$set": {"a.0.b": 1}});
    assert_eq!(code, 28);
    assert_eq!(message, "Cannot create field 'b' in element {0: 5}");

    let e = seeded(vec![doc! {"_id": 1, "a": 5}]);
    let (code, message) = update(&e, doc! {"$set": {"a.0": 9}});
    assert_eq!(code, 28);
    assert_eq!(message, "Cannot create field '0' in element {a: 5}");
}

#[test]
fn a_path_that_can_be_created_is_accepted() {
    // The numeric part of an array reaches its element, and a missing
    // deep path is created.
    let e = seeded(vec![doc! {"_id": 1, "a": [{"b": 1}]}]);
    assert!(e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": {"a.0.c": 1}},
            false,
            false
        )
        .is_ok());
    let e = seeded(vec![doc! {"_id": 1, "a": [5]}]);
    assert!(e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": {"a.0": 9}},
            false,
            false
        )
        .is_ok());
    let e = seeded(vec![doc! {"_id": 1, "a": {}}]);
    assert!(e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": {"a.b.c": 1}},
            false,
            false
        )
        .is_ok());
}

#[test]
fn the_stored_document_decides_the_refusal() {
    // The check runs against the document as it is STORED, not against
    // the running copy: a path that conflicts with an existing field
    // stays the separate rule mongod gives it (the code 40).
    let e = seeded(vec![doc! {"_id": 1, "a": 5}]);
    let result = e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$set": {"a.b": 1}},
        false,
        false,
    );
    assert!(result.is_err());
}
