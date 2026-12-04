//! The delete path matches the filter against the stored bytes, the way
//! mongod's matcher reads the stored record. The set of deleted documents
//! must be EXACTLY the set the parsed matcher selects, for every filter:
//! a delete that removes the wrong document is not a performance trade, it
//! is data loss.
//!
//! Random documents crossed with random filters, asserted victim by victim:
//! the deleted count, and the surviving documents, must agree with the
//! parsed matcher's answer.

use bson::{doc, Bson, Document};
use kryptondb_core::document::matches;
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

fn random_bson(rng: &mut Lcg, depth: usize) -> Bson {
    let t = rng.below(if depth < 2 { 16 } else { 13 });
    match t {
        0 => Bson::Int32(rng.below(40) as i32 - 20),
        1 => Bson::Int64(rng.below(100) as i64 - 50),
        2 => Bson::Double((rng.below(1000) as f64 - 500.0) / 8.0),
        3 => Bson::String(format!("s{}", rng.below(6))),
        4 => Bson::Boolean(rng.below(2) == 0),
        5 => Bson::Null,
        6 => Bson::DateTime(bson::DateTime::from_millis(
            1_700_000_000_000i64 + rng.below(1000) as i64,
        )),
        7 => {
            let n = rng.below(3) as usize;
            Bson::Array((0..n).map(|_| random_bson(rng, depth + 1)).collect())
        }
        8 => {
            let n = rng.below(3) as usize;
            let mut d = Document::new();
            for i in 0..n {
                d.insert(format!("k{i}"), random_bson(rng, depth + 1));
            }
            Bson::Document(d)
        }
        9 => Bson::ObjectId(bson::oid::ObjectId::from_bytes([rng.below(256) as u8; 12])),
        10 => Bson::Undefined,
        11 => Bson::Timestamp(bson::Timestamp {
            time: rng.below(1000) as u32,
            increment: rng.below(1000) as u32,
        }),
        12 => Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: vec![rng.below(256) as u8; rng.below(4) as usize],
        }),
        13 => Bson::Decimal128(bson::Decimal128::from_bytes({
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&rng.next().to_le_bytes());
            b
        })),
        14 => Bson::MaxKey,
        _ => Bson::MinKey,
    }
}

fn random_doc(rng: &mut Lcg, id: i32) -> Document {
    let mut d = Document::new();
    d.insert("_id", Bson::Int32(id));
    d.insert("a", random_bson(rng, 0));
    d.insert("b", random_bson(rng, 0));
    d.insert("c", random_bson(rng, 0));
    if rng.below(2) == 0 {
        d.insert("n.x", random_bson(rng, 1));
    }
    d
}

/// A filter OPERAND may not be a BSON `undefined`: mongod refuses it before it
/// compares anything (probed 8.3.9 — code 2 BadValue, "cannot compare to
/// undefined" for the comparison family and `$all`, "cannot insert undefined
/// into InListData" for an `$in`/`$nin` element). A differential test over a
/// query mongod rejects has no right answer to compare the two matchers
/// against, so the generator keeps `undefined` out of OPERAND position.
///
/// The DOCUMENTS still hold undefined values — that is what exercises the
/// matcher's handling of them, and it is unaffected.
fn legal_operand(rng: &mut Lcg, value: &Bson) -> Bson {
    let mut v = value.clone();
    while matches!(v, Bson::Undefined) {
        v = random_bson(rng, 1);
    }
    v
}

fn random_operator(rng: &mut Lcg, value: &Bson) -> Bson {
    let value = legal_operand(rng, value);
    match rng.below(9) {
        0 => Bson::Document(doc! { "$eq": value }),
        1 => Bson::Document(doc! { "$ne": value }),
        2 => Bson::Document(doc! { "$gt": value }),
        3 => Bson::Document(doc! { "$gte": value }),
        4 => Bson::Document(doc! { "$lt": value }),
        5 => Bson::Document(doc! { "$lte": value }),
        6 => {
            let second = random_bson(rng, 1);
            Bson::Document(doc! { "$in": [value, legal_operand(rng, &second)] })
        }
        7 => Bson::Document(doc! { "$exists": rng.below(2) == 0 }),
        _ => Bson::Document(doc! { "$nin": [value] }),
    }
}

fn random_filter(rng: &mut Lcg) -> Document {
    let mut f = Document::new();
    let fields = ["a", "b", "c", "n.x", "missing"];
    let n = 1 + rng.below(3) as usize;
    for _ in 0..n {
        let field = *rng.pick(&fields);
        let value = random_bson(rng, 0);
        f.insert(field.to_string(), random_operator(rng, &value));
    }
    f
}

/// The victims the PARSED matcher selects, the answer the byte matcher
/// must reproduce exactly.
fn parsed_victims(docs: &[Document], filter: &Document) -> Vec<i32> {
    docs.iter()
        .filter(|d| matches(d, filter))
        .map(|d| d.get("_id").and_then(|v| v.as_i32()).unwrap())
        .collect()
}

fn survivors(engine: &Engine, db: &str, coll: &str) -> Vec<i32> {
    let mut ids: Vec<i32> = engine
        .find_all_documents(db, coll, None)
        .unwrap()
        .iter()
        .map(|d| d.get("_id").and_then(|v| v.as_i32()).unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn the_byte_matcher_deletes_exactly_the_parsed_matchers_victims() {
    let mut rng = Lcg(0x00DE_1E7E_0001);
    for round in 0..120 {
        let engine = Engine::new();
        let n = 24;
        let docs: Vec<Document> = (0..n).map(|i| random_doc(&mut rng, i)).collect();
        engine.insert_documents("d", "c", docs.clone()).unwrap();
        // An index on `a` gives the delete a candidate set: the byte
        // matcher then answers over the candidates only. Without it the
        // delete walks every record.
        if round % 2 == 0 {
            engine.create_index("d", "c", &doc! { "a": 1 }).unwrap();
        }
        let filter = random_filter(&mut rng);
        let expected = parsed_victims(&docs, &filter);
        let deleted = engine.delete_documents("d", "c", &filter, None).unwrap();
        assert_eq!(
            deleted,
            expected.len(),
            "round {round}: filter {filter:?} deleted {deleted}, parsed matcher selects {:?}",
            expected
        );
        let mut expected_survivors: Vec<i32> = (0..n).filter(|i| !expected.contains(i)).collect();
        expected_survivors.sort_unstable();
        assert_eq!(
            survivors(&engine, "d", "c"),
            expected_survivors,
            "round {round}: filter {filter:?}"
        );
    }
}

#[test]
fn a_delete_with_a_collation_removes_the_same_documents() {
    // A collation sends the match through the parsed matcher (the byte walk
    // does not implement ICU rules), the victims must not change.
    let engine = Engine::new();
    let docs: Vec<Document> = (0..8)
        .map(|i| doc! { "_id": i, "s": format!("v{i}") })
        .collect();
    engine.insert_documents("d", "c", docs.clone()).unwrap();
    let coll = kryptondb_core::collation::parse_collation(Some(&doc! { "locale": "en" }))
        .unwrap()
        .unwrap();
    let filter = doc! { "s": { "$gte": "v3" } };
    let expected = parsed_victims(&docs, &filter);
    let deleted = engine
        .delete_documents_collated("d", "c", &filter, None, Some(&coll))
        .unwrap();
    assert_eq!(deleted, expected.len(), "filter {filter:?}");
    assert_eq!(survivors(&engine, "d", "c"), vec![0, 1, 2]);
}
