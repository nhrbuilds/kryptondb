//! The update's write checks read the record's bytes, mongod validates the
//! record it is about to store, not a tree it built from it. The byte
//! answer must be the parsed answer: the same documents pass, the same
//! documents fail, and the same error comes back.

use bson::{doc, Bson, Document};
use kryptondb_core::collection::{ValidationAction, ValidationLevel};
use kryptondb_core::document::{bson_depth_doc, matches};
use kryptondb_core::Engine;

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len() as u64) as usize]
    }
}

fn random_doc(rng: &mut Lcg, id: i32) -> Document {
    let mut d = Document::new();
    d.insert("_id", Bson::Int32(id));
    d.insert("a", Bson::Int32(rng.below(10) as i32));
    match rng.below(4) {
        0 => {
            d.insert("b", Bson::Int32(rng.below(10) as i32));
        }
        1 => {
            d.insert("b", Bson::String("x".into()));
        }
        2 => {
            d.insert("b", Bson::Double(1.5));
        }
        _ => {}
    }
    d
}

fn random_validator(rng: &mut Lcg) -> Document {
    let fields = ["a", "b", "missing"];
    let field = *rng.pick(&fields);
    let value = match rng.below(4) {
        0 => Bson::Int32(3),
        1 => Bson::String("x".into()),
        2 => Bson::Double(1.5),
        _ => Bson::Boolean(true),
    };
    let op = match rng.below(4) {
        0 => doc! { "$exists": true },
        1 => doc! { "$gt": value.clone() },
        2 => doc! { "$eq": value.clone() },
        _ => doc! { "$ne": value.clone() },
    };
    doc! { field: op }
}

/// What the PARSED rules say about an updated document: mongod's
/// user-storage depth limit and the collection validator.
fn parsed_verdict(
    updated: &Document,
    original: &Document,
    validator: &Document,
    level: ValidationLevel,
    action: ValidationAction,
) -> Result<(), &'static str> {
    if bson_depth_doc(updated) > kryptondb_core::document::MAX_USER_DOC_DEPTH {
        return Err("depth");
    }
    if level == ValidationLevel::Off {
        return Ok(());
    }
    if matches(updated, validator) {
        return Ok(());
    }
    if action == ValidationAction::Warn {
        return Ok(());
    }
    if level == ValidationLevel::Moderate && !matches(original, validator) {
        return Ok(());
    }
    Err("validation")
}

#[test]
fn the_byte_validator_agrees_with_the_parsed_one() {
    let mut rng = Lcg(0x5CA4_0006);
    for round in 0..60 {
        let level = match round % 3 {
            0 => ValidationLevel::Strict,
            1 => ValidationLevel::Moderate,
            _ => ValidationLevel::Off,
        };
        let action = if round % 2 == 0 {
            ValidationAction::Error
        } else {
            ValidationAction::Warn
        };
        let validator = random_validator(&mut rng);
        let engine = Engine::new();
        engine
            .create_collection_opts("t", "c", None, None, None, None, None, false)
            .unwrap();
        let docs: Vec<Document> = (0..8).map(|i| random_doc(&mut rng, i)).collect();
        engine.insert_documents("t", "c", docs.clone()).unwrap();
        // The validator goes on AFTER the inserts: the documents under it
        // are the ones the updates are applied to.
        engine
            .coll_mod(
                "t",
                "c",
                Some(validator.clone()),
                Some(level),
                Some(action),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        for original in &docs {
            // The update changes one field; the parsed rules are computed
            // on the same document the engine will store.
            let mut updated = original.clone();
            updated.insert("a", Bson::Int32(rng.below(10) as i32));
            // A write that changes nothing is not written and not
            // validated (probed 8.3.9 and 9.0.8: a $set of the value the
            // field already holds on a document the validator refuses is
            // accepted, with nModified 0).
            let expected = if kryptondb_core::document::documents_equal_ordered(original, &updated)
            {
                Ok(())
            } else {
                parsed_verdict(&updated, original, &validator, level, action)
            };
            let got = engine.update_documents(
                "t",
                "c",
                &doc! { "_id": original.get("_id").unwrap().clone() },
                &doc! { "$set": { "a": updated.get("a").unwrap().clone() } },
                false,
                false,
            );
            match (expected, got) {
                (Ok(()), Ok(_)) => {}
                (Err(_), Err(kryptondb_core::EngineError::DocumentValidation { err_info, .. })) => {
                    // The verdict path is the boolean matcher; the report
                    // rides along and must name the document it failed.
                    assert!(err_info.is_some(), "the failure carries errInfo");
                }
                (Err("depth"), Err(kryptondb_core::EngineError::BsonDepth(_))) => {}
                (expected, got) => panic!(
                    "round {round}: validator {validator:?} level {level:?} action {action:?} \
                     doc {original:?} -> {updated:?}: expected {expected:?}, got {got:?}"
                ),
            }
        }
    }
}

/// The unique-index check on an update reads the record's bytes too, and
/// the record being rewritten must not conflict with ITSELF.
#[test]
fn the_byte_unique_check_agrees_with_the_parsed_one() {
    let engine = Engine::new();
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": 1_i32, "u": 1_i32 },
                doc! { "_id": 2_i32, "u": 2_i32 },
            ],
        )
        .unwrap();
    engine
        .create_index_full(
            "t",
            "c",
            &doc! { "u": 1_i32 },
            None,
            None,
            None,
            true, // unique
            false,
            None,
            None,
        )
        .unwrap();
    // A record may keep its own key: the check excludes the record being
    // rewritten.
    engine
        .update_documents(
            "t",
            "c",
            &doc! { "_id": 1_i32 },
            &doc! { "$set": { "u": 1_i32 } },
            false,
            false,
        )
        .expect("a record does not conflict with itself");
    // Taking another record's key fails.
    let got = engine.update_documents(
        "t",
        "c",
        &doc! { "_id": 1_i32 },
        &doc! { "$set": { "u": 2_i32 } },
        false,
        false,
    );
    assert!(
        matches!(
            got,
            Err(kryptondb_core::EngineError::DuplicateKeyIndex { .. })
        ),
        "expected a unique-key violation, got {got:?}"
    );
    // The document that was written before the failed update is untouched.
    let found = engine
        .find_documents("t", "c", Some(&doc! { "_id": 1_i32 }), None, None)
        .unwrap();
    assert_eq!(found[0].get("u"), Some(&Bson::Int32(1)));
}
