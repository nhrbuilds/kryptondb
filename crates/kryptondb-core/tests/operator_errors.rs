//! The update modifiers' error messages: the code mongod carries and
//! the words it uses (probed on 8.3.9 and 9.0.8, 61 cases, the script
//! `scripts/perf-campaign/probe_operator_errors.py`).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;

/// The refusal of a write, as (code, message). The message is BARE:
/// the command that ran the write prefixes it.
fn refusal(result: Result<(usize, usize), kryptondb_core::EngineError>) -> (i32, String) {
    match result {
        Err(kryptondb_core::EngineError::UpdateRefused { code, message }) => (code, message),
        other => panic!("expected an update refusal, got {:?}", other),
    }
}

fn seeded(value: Bson) -> Engine {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "f": value}])
        .unwrap();
    e
}

fn push(e: &Engine, field: &str) -> (i32, String) {
    let mut inner = Document::new();
    inner.insert(field, 1);
    let update = doc! {"$push": inner};
    refusal(e.update_documents("t", "c", &doc! {"_id": 1}, &update, false, false))
}

fn add_to_set(e: &Engine, field: &str) -> (i32, String) {
    let mut inner = Document::new();
    inner.insert(field, 1);
    let update = doc! {"$addToSet": inner};
    refusal(e.update_documents("t", "c", &doc! {"_id": 1}, &update, false, false))
}

#[test]
fn push_names_the_type_the_path_and_the_document() {
    let e = seeded(Bson::Int32(5));
    let (code, message) = push(&e, "f");
    assert_eq!(code, 2);
    assert_eq!(
        message,
        "The field 'f' must be an array but is of type int in document {_id: 1}"
    );
}

#[test]
fn add_to_set_says_its_own_sentence_and_names_the_last_segment() {
    let e = seeded(Bson::Int32(5));
    let (code, message) = add_to_set(&e, "f");
    assert_eq!(code, 2);
    assert_eq!(
        message,
        "Cannot apply $addToSet to non-array field. Field named 'f' has non-array type int"
    );
}

#[test]
fn the_type_word_is_the_bson_type_name() {
    // Every one of these was measured against mongod 8.3.9 and 9.0.8:
    // a number is not "number", and anything else is not "value".
    let cases: Vec<(Bson, &str)> = vec![
        (Bson::Int32(1), "int"),
        (Bson::Int64(1), "long"),
        (Bson::Double(1.5), "double"),
        (Bson::String("x".to_string()), "string"),
        (Bson::Boolean(true), "bool"),
        (Bson::Null, "null"),
        (Bson::Document(doc! {"a": 1}), "object"),
        (Bson::DateTime(bson::DateTime::from_millis(0)), "date"),
        (
            Bson::ObjectId(bson::oid::ObjectId::from_bytes([1; 12])),
            "objectId",
        ),
        (
            Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::Generic,
                bytes: vec![1, 2],
            }),
            "binData",
        ),
    ];
    for (value, word) in cases {
        let e = seeded(value.clone());
        let (_, message) = push(&e, "f");
        assert!(
            message.contains(&format!("is of type {word} ")),
            "expected the type word {word} in {message:?}"
        );
        let (_, message) = add_to_set(&e, "f");
        assert!(
            message.contains(&format!("has non-array type {word}")),
            "expected the type word {word} in {message:?}"
        );
    }
}

#[test]
fn the_nested_path_is_named_whole_by_push_and_by_its_leaf_by_add_to_set() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "a": {"b": 5}}])
        .unwrap();
    let (code, message) = push(&e, "a.b");
    assert_eq!(code, 2);
    assert_eq!(
        message,
        "The field 'a.b' must be an array but is of type int in document {_id: 1}"
    );
    let (code, message) = add_to_set(&e, "a.b");
    assert_eq!(code, 2);
    assert_eq!(
        message,
        "Cannot apply $addToSet to non-array field. Field named 'b' has non-array type int"
    );
}

#[test]
fn the_inc_refusal_names_the_type_it_found() {
    let e = seeded(Bson::ObjectId(bson::oid::ObjectId::from_bytes([2; 12])));
    let (code, message) = refusal(e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$inc": {"f": 1}},
        false,
        false,
    ));
    assert_eq!(code, 14);
    assert_eq!(
        message,
        "Cannot apply $inc to a value of non-numeric type. {_id: 1} has the field 'f' of non-numeric type objectId"
    );
}

#[test]
fn an_array_is_accepted_by_the_array_operators() {
    let e = seeded(Bson::Array(vec![Bson::Int32(1)]));
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$push": {"f": 2}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 1));
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(
        docs[0].get_array("f").unwrap(),
        &vec![Bson::Int32(1), Bson::Int32(2)]
    );
}
