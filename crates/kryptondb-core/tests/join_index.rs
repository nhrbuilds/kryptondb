//! The join key: the same answers, computed from the values.
//!
//! A `$lookup`/`$graphLookup` join used to compare the foreign and local
//! values by their ENCODED key, a 45-byte canonical decimal for a number.
//! The join now compares the values themselves (a number by its exact
//! numeric equality, everything else by its encoded key), which is what
//! mongod does and what the join's answer has always been.
//!
//! This test is the differential proof: over a corpus of every BSON type,
//! the join index must return EXACTLY the positions the encoded-key map
//! returned. A change that moved a single value would break it.

use std::str::FromStr;

use bson::{doc, oid::ObjectId, Bson, Decimal128, Document};
use kryptondb_core::collation::parse_collation;
use kryptondb_core::collection::{encoded_key_collated, JoinIndex};

/// The corpus: numbers of every type (equal and unequal), the zeros, the
/// NaN, the values that share an f64 window without being equal, and one
/// value of every other type.
fn corpus() -> Vec<Bson> {
    let mut v: Vec<Bson> = vec![
        // Numbers, equal across types.
        Bson::Int32(5),
        Bson::Int64(5),
        Bson::Double(5.0),
        Bson::Decimal128(Decimal128::from_str("5.00").unwrap()),
        // Numbers that are NOT equal, including the pairs that share a window.
        Bson::Double(0.1),
        Bson::Decimal128(Decimal128::from_str("0.1").unwrap()),
        Bson::Int64(9007199254740992),
        Bson::Int64(9007199254740993),
        Bson::Double(9007199254740992.0),
        Bson::Double(f64::NAN),
        Bson::Double(f64::NAN),
        // The zeros: the same number to mongod (probed 8.3.9, a $lookup joins
        // -0.0 with 0.0).
        Bson::Double(0.0),
        Bson::Double(-0.0),
        Bson::Int32(0),
        // Negatives and fractions.
        Bson::Int32(-7),
        Bson::Double(-7.5),
        Bson::Decimal128(Decimal128::from_str("-7.50").unwrap()),
        Bson::Decimal128(Decimal128::from_str("1.000").unwrap()),
        // Everything else.
        Bson::String("alpha".into()),
        Bson::String("beta".into()),
        Bson::String("ALPHA".into()),
        Bson::Null,
        Bson::Undefined,
        Bson::Boolean(true),
        Bson::Boolean(false),
        Bson::DateTime(bson::DateTime::from_millis(1_700_000_000_000)),
        Bson::ObjectId(ObjectId::parse_str("64b7f1c2a1b2c3d4e5f60718").unwrap()),
        Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: vec![1, 2, 3],
        }),
        Bson::Timestamp(bson::Timestamp {
            time: 5,
            increment: 7,
        }),
        Bson::MinKey,
        Bson::MaxKey,
    ];
    let mut doc = Document::new();
    doc.insert("a", 1i32);
    v.push(Bson::Document(doc));
    v.push(Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)]));
    v
}

/// The answer the join used to give: the encoded-key map.
fn reference_positions(
    values: &[Bson],
    coll: Option<&kryptondb_core::collation::MongodCollator>,
) -> std::collections::HashMap<Vec<u8>, Vec<usize>> {
    let mut map: std::collections::HashMap<Vec<u8>, Vec<usize>> = std::collections::HashMap::new();
    for (pos, v) in values.iter().enumerate() {
        map.entry(encoded_key_collated(v, coll))
            .or_default()
            .push(pos);
    }
    map
}

fn check(coll: Option<&kryptondb_core::collation::MongodCollator>, label: &str) {
    let values = corpus();
    let mut index = JoinIndex::new();
    for (pos, v) in values.iter().enumerate() {
        index.insert(v, pos, coll);
    }
    let reference = reference_positions(&values, coll);
    for (pos, v) in values.iter().enumerate() {
        let expected = reference
            .get(&encoded_key_collated(v, coll))
            .map(|p| p.as_slice())
            .unwrap_or(&[]);
        let got = index.positions(v, coll).unwrap_or(&[]);
        assert_eq!(
            got, expected,
            "{}: the join for value #{} ({:?}) must not move",
            label, pos, v
        );
    }
}

#[test]
fn join_index_agrees_with_the_encoded_key_map() {
    check(None, "no collation");
}

#[test]
fn join_index_agrees_with_the_encoded_key_map_under_a_collation() {
    // A case-insensitive collation: "alpha" and "ALPHA" are one string.
    let spec = doc! { "locale": "en", "strength": 2 };
    let coll = parse_collation(Some(&spec)).expect("the collation must parse");
    check(coll.as_deref(), "en strength 2");
}

/// The join answers the same thing when the same value appears twice: both
/// foreign positions come back, in order.
#[test]
fn a_repeated_value_keeps_every_position() {
    let values = [
        Bson::Int64(7),
        Bson::Int64(7),
        Bson::Int64(8),
        Bson::Int64(7),
    ];
    let mut index = JoinIndex::new();
    for (pos, v) in values.iter().enumerate() {
        index.insert(v, pos, None);
    }
    assert_eq!(
        index.positions(&Bson::Int64(7), None),
        Some(&[0usize, 1, 3][..])
    );
    assert_eq!(index.positions(&Bson::Int64(8), None), Some(&[2usize][..]));
    assert_eq!(index.positions(&Bson::Int64(9), None), None);
}

/// A value that is not on the foreign side has no answer, even when it
/// shares its window with one that is: the exact comparison decides.
#[test]
fn a_window_hit_is_verified_exactly() {
    let values = [Bson::Int64(9007199254740992), Bson::Int64(9007199254740993)];
    let mut index = JoinIndex::new();
    for (pos, v) in values.iter().enumerate() {
        index.insert(v, pos, None);
    }
    assert_eq!(
        index.positions(&Bson::Int64(9007199254740992), None),
        Some(&[0usize][..])
    );
    assert_eq!(
        index.positions(&Bson::Int64(9007199254740993), None),
        Some(&[1usize][..])
    );
    assert_eq!(index.positions(&Bson::Int64(9007199254740994), None), None);
}

/// A bucket that fills up spills into the encoded-key map: the answers stay
/// the same, the scan does not grow.
#[test]
fn a_full_bucket_spills_without_changing_the_answers() {
    // Nine distinct decimals that all round to the double 1.0, one
    // window, nine values.
    let decimals: Vec<Bson> = (1..=9)
        .map(|i| {
            Bson::Decimal128(
                Decimal128::from_str(&format!("1.00000000000000000000000000000000{}", i)).unwrap(),
            )
        })
        .collect();
    let mut index = JoinIndex::new();
    for (pos, v) in decimals.iter().enumerate() {
        index.insert(v, pos, None);
    }
    for (pos, v) in decimals.iter().enumerate() {
        assert_eq!(
            index.positions(v, None),
            Some(&[pos][..]),
            "the spilled bucket must still answer for {:?}",
            v
        );
    }
    assert_eq!(
        index.positions(&Bson::Int64(1), None),
        None,
        "an integer is not one of those decimals"
    );
}
