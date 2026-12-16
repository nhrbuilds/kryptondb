//! The update patches the record in place, mongod's mutable BSON: the
//! record's bytes are copied and only the element that changed is
//! re-encoded.
//!
//! The patched record must be the record the parsed path builds: the same
//! values, in the same field order. The test computes the parsed answer
//! with the engine's own parsed update and compares it with what the
//! engine stored.

use bson::{doc, Bson, Document};
use kryptondb_core::engine::apply_update_doc;
use kryptondb_core::Engine;
use std::collections::HashMap;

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

fn random_bson(rng: &mut Lcg) -> Bson {
    match rng.below(9) {
        0 => Bson::Int32(rng.below(20) as i32 - 10),
        1 => Bson::Int64(rng.below(40) as i64 - 20),
        2 => Bson::Double((rng.below(1000) as f64 - 500.0) / 8.0),
        3 => Bson::String(format!("s{}", rng.below(5))),
        4 => Bson::Boolean(rng.below(2) == 0),
        5 => Bson::Null,
        6 => Bson::Array(vec![Bson::Int32(rng.below(5) as i32)]),
        7 => Bson::Document(doc! { "k": rng.below(5) as i32 }),
        _ => Bson::DateTime(bson::DateTime::from_millis(
            1_700_000_000_000 + rng.below(1000) as i64,
        )),
    }
}

fn random_doc(rng: &mut Lcg, id: i32) -> Document {
    let mut d = Document::new();
    d.insert("_id", Bson::Int32(id));
    // A handful of fields, some of them numbers (an `$inc` needs one), some
    // of them not.
    let fields = ["a", "b", "c", "d"];
    let n = 1 + rng.below(4) as usize;
    for field in fields.iter().take(n).copied() {
        let value = if rng.below(2) == 0 {
            Bson::Int32(rng.below(20) as i32 - 10)
        } else {
            random_bson(rng)
        };
        d.insert(field, value);
    }
    d
}

/// An update the byte patch can apply: `$set`, `$unset` or `$inc` on
/// top-level fields.
fn random_update(rng: &mut Lcg, doc: &Document) -> Document {
    // Field names that LOOK like operators are legal names: the parsed
    // path treats a path with a `$` in it as an operator, and the patch
    // stands down for those.
    let fields = ["a", "b", "c", "d", "e", "a[]", "a$b"];
    let mut update = Document::new();
    // One path per update: two operators writing the same path is the
    // statement-level conflict mongod refuses with code 40, before any
    // document is touched (covered by step1_data_integrity).
    let mut written: Vec<&str> = Vec::new();
    let ops = 1 + rng.below(2) as usize;
    for _ in 0..ops {
        let op = *rng.pick(&["$set", "$unset", "$inc"]);
        let mut spec = Document::new();
        let n = 1 + rng.below(2) as usize;
        for _ in 0..n {
            let field = *rng.pick(&fields);
            if written.contains(&field) {
                continue;
            }
            written.push(field);
            let value = match op {
                "$set" => random_bson(rng),
                "$unset" => Bson::Int32(1),
                _ => {
                    // An `$inc` is only meaningful on a number, the parsed
                    // path raises otherwise, and the patch stands down.
                    Bson::Int32(rng.below(7) as i32 - 3)
                }
            };
            spec.insert(field, value);
        }
        update.insert(op, spec);
    }
    // The parsed answer is computed for the same document, so the update
    // has to be one the parsed path accepts.
    let mut probe = doc.clone();
    if apply_update_doc(&mut probe, None, &update, &HashMap::new(), &Document::new()).is_err() {
        return doc! { "$set": { "a": 1_i32 } };
    }
    update
}

/// The field order and the values of a document, as a comparable list.
fn shape(doc: &Document) -> Vec<(String, Bson)> {
    doc.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

#[test]
fn the_patched_record_is_the_parsed_record() {
    let mut rng = Lcg(0x5CA4_0007);
    for round in 0..200 {
        let engine = Engine::new();
        let doc = random_doc(&mut rng, 1);
        engine
            .insert_documents("t", "c", vec![doc.clone()])
            .unwrap();
        let update = random_update(&mut rng, &doc);
        // What the parsed path builds.
        let mut expected = doc.clone();
        apply_update_doc(
            &mut expected,
            None,
            &update,
            &HashMap::new(),
            &Document::new(),
        )
        .expect("the update is one the parsed path accepts");
        // What the engine stored.
        let (matched, modified) = engine
            .update_documents("t", "c", &doc! { "_id": 1_i32 }, &update, false, false)
            .expect("update");
        assert_eq!(matched, 1, "round {round}");
        // A write that changes nothing is not a modification (probed 9.0.9
        // and 9.0.9), and the random updates include those.
        let changed = !kryptondb_core::document::documents_equal_ordered(&doc, &expected);
        assert_eq!(modified, if changed { 1 } else { 0 }, "round {round}");
        let found = engine
            .find_documents("t", "c", Some(&doc! { "_id": 1_i32 }), None, None)
            .unwrap();
        assert_eq!(
            shape(&found[0]),
            shape(&expected),
            "round {round}: doc {doc:?} update {update:?}"
        );
    }
}

/// The patched record keeps the fields it did not touch, byte for byte.
#[test]
fn the_patched_record_keeps_the_untouched_fields() {
    let engine = Engine::new();
    let doc = doc! {
        "_id": 1_i32, "s": "keep", "n": 1_i32, "sub": { "k": 1_i32, "v": "x" },
    };
    engine
        .insert_documents("t", "c", vec![doc.clone()])
        .unwrap();
    engine
        .update_documents(
            "t",
            "c",
            &doc! { "_id": 1_i32 },
            &doc! { "$inc": { "n": 4_i32 } },
            false,
            false,
        )
        .unwrap();
    let found = engine
        .find_documents("t", "c", Some(&doc! { "_id": 1_i32 }), None, None)
        .unwrap();
    let d = &found[0];
    assert_eq!(d.get("n"), Some(&Bson::Int32(5)));
    assert_eq!(d.get("s"), Some(&Bson::String("keep".into())));
    assert_eq!(
        d.get("sub"),
        Some(&Bson::Document(doc! { "k": 1_i32, "v": "x" }))
    );
    // The field order is the record's own: the patched field keeps its
    // place, a new field is appended.
    let names: Vec<&str> = d.keys().map(|k| k.as_str()).collect();
    assert_eq!(names, vec!["_id", "s", "n", "sub"]);
}
