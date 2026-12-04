//! The byte matcher's numeric fast path must answer exactly what the
//! parsed matcher answers.
//!
//! The fast path decides a numeric comparison on the record's bytes; the
//! parsed matcher decides it on the parsed values. The two must agree on
//! every shape: the numeric types, their cross-type comparisons, the
//! boundary values, the missing field, the array, the non-numeric value.

use bson::{doc, Bson, Document};
use kryptondb_core::document;
use std::str::FromStr;

/// A deterministic generator: the corpus is fixed, so a failure is
/// reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The numbers the comparison must decide, one per shape the rules
/// distinguish: the integer types, the double type, the boundary values
/// where the exact comparison matters, and the non-finite doubles.
fn numbers() -> Vec<Bson> {
    vec![
        Bson::Int32(0),
        Bson::Int32(1),
        Bson::Int32(-1),
        Bson::Int32(i32::MAX),
        Bson::Int32(i32::MIN),
        Bson::Int64(0),
        Bson::Int64(1),
        Bson::Int64(-1),
        Bson::Int64(i64::MAX),
        Bson::Int64(i64::MIN),
        Bson::Int64(9_007_199_254_740_993),
        Bson::Double(0.0),
        Bson::Double(-0.0),
        Bson::Double(1.5),
        Bson::Double(2.0),
        Bson::Double(-2.0),
        Bson::Double(0.5),
        Bson::Double(1e300),
        Bson::Double(-1e300),
        Bson::Double(f64::INFINITY),
        Bson::Double(f64::NEG_INFINITY),
        Bson::Double(f64::NAN),
        Bson::Double(9_007_199_254_740_992.0),
        Bson::Decimal128(bson::Decimal128::from_str("0").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("1.25").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("-1.25").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("1.250").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("5000.25").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("-5000.25").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("0.00").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("1E+3").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("1E-3").unwrap()),
    ]
}

/// A filter with one comparison operator over one number.
fn operator_filter(op: &str, operand: Bson) -> Document {
    let mut ops = Document::new();
    ops.insert(op, operand);
    let mut filter = Document::new();
    filter.insert("f", ops);
    filter
}

/// The filters the comparison must decide: every comparison operator
/// over every number, and the plain equality mongod accepts too.
fn filters() -> Vec<Document> {
    let mut out: Vec<Document> = Vec::new();
    for operand in numbers() {
        for op in ["$eq", "$ne", "$gt", "$gte", "$lt", "$lte"] {
            out.push(operator_filter(op, operand.clone()));
        }
        out.push(doc! { "f": operand.clone() });
    }
    out
}

/// The documents the comparison must decide: every number as the field's
/// value, plus the shapes the fast path declines (a string, an array, a
/// document) and the missing field.
fn documents() -> Vec<Document> {
    let mut out: Vec<Document> = Vec::new();
    for (i, value) in numbers().iter().enumerate() {
        out.push(doc! { "_id": i as i32, "f": value.clone() });
    }
    out.push(doc! { "_id": 900, "f": "text" });
    out.push(doc! { "_id": 901, "f": Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)]) });
    out.push(doc! { "_id": 902 });
    out
}

#[test]
fn the_numeric_fast_path_agrees_with_the_parsed_matcher() {
    let docs = documents();
    let filters = filters();
    let mut checked = 0usize;
    for doc in &docs {
        let raw = bson::to_vec(doc).expect("a document serializes");
        for filter in &filters {
            let fast = document::matches_raw(&raw, filter);
            let reference = document::matches(doc, filter);
            assert_eq!(
                fast, reference,
                "the byte matcher and the parsed matcher disagree on {filter:?} over {doc:?}"
            );
            checked += 1;
        }
    }
    assert!(checked > 500, "the corpus must be large enough to matter");
}

/// The same agreement over a RANDOM corpus: random values, random
/// operators and random filters, so a shape nobody thought of is still
/// compared.
#[test]
fn the_numeric_fast_path_agrees_with_the_parsed_matcher_on_random_data() {
    let mut rng = Rng(0x5DEE_CE66_D9E3_779B);
    let mut values: Vec<Bson> = numbers();
    for _ in 0..64 {
        let pick = rng.below(6);
        let v = match pick {
            0 => Bson::Int32(rng.next() as i32),
            1 => Bson::Int64(rng.next() as i64),
            2 => Bson::Double((rng.next() as i64) as f64 / 7.0),
            3 => Bson::Double(rng.next() as f64),
            4 => Bson::Int32(i32::MAX - (rng.next() % 3) as i32),
            _ => Bson::Double((rng.next() as i64) as f64 * 1e17),
        };
        values.push(v);
    }
    let mut checked = 0usize;
    for value in &values {
        let doc = doc! { "_id": 1, "f": value.clone() };
        let raw = bson::to_vec(&doc).expect("a document serializes");
        for operand in &values {
            for op in ["$eq", "$ne", "$gt", "$gte", "$lt", "$lte"] {
                let filter = operator_filter(op, operand.clone());
                assert_eq!(
                    document::matches_raw(&raw, &filter),
                    document::matches(&doc, &filter),
                    "the byte matcher and the parsed matcher disagree on {filter:?} over {doc:?}"
                );
                checked += 1;
            }
        }
    }
    assert!(
        checked > 10_000,
        "the random corpus must be large enough to matter"
    );
}
