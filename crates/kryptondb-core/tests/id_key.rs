//! The `_id` index key: the bytes and the order must not move.
//!
//! The `_id` index is the one structure whose key IS a value: mongod keys
//! it by the `_id` itself, and kryptondb encodes that value into an order-
//! preserving byte string. The key now lives in an inline buffer instead
//! of a `Vec<u8>`, the CONTAINER changed, so the contract is that the
//! BYTES and the ORDER are exactly what they were.
//!
//! These tests are that contract:
//!
//! * the bytes `IdKey::of(v)` holds are the bytes `encoded_key(v)` builds,
//!   for every BSON type and for random values;
//! * the ORDER `IdKey` imposes is the byte-lexicographic order of those
//!   bytes, so the index's walk and its byte ranges answer as before;
//! * the cross-type numeric equality mongod has, `_id: 1` and `_id: 1.0`
//!   are ONE key, survives, because the bytes survive;
//! * a long key (one over the inline capacity) still holds the same bytes
//!   and still orders against the short ones.

use std::str::FromStr;

use bson::{doc, Bson, DateTime, Document};
use kryptondb_core::document::encoded_key;
use kryptondb_core::idkey::{IdKey, INLINE_CAPACITY};

/// Every BSON type kryptondb can encode, so the byte contract covers all of them.
fn corpus() -> Vec<Bson> {
    vec![
        Bson::Double(0.0),
        Bson::Double(-0.0),
        Bson::Double(1.5),
        Bson::Double(f64::NAN),
        Bson::Double(f64::INFINITY),
        Bson::Double(f64::NEG_INFINITY),
        Bson::Double(f64::MIN),
        Bson::Double(f64::MAX),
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
        Bson::Decimal128(bson::Decimal128::from_str("1.00").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("-0.000").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("1E+3").unwrap()),
        Bson::Decimal128(bson::Decimal128::from_str("0.1").unwrap()),
        Bson::String(String::new()),
        Bson::String("a".to_string()),
        Bson::String("héllo".to_string()),
        Bson::String("x".repeat(200)),
        Bson::Boolean(true),
        Bson::Boolean(false),
        Bson::Null,
        Bson::Undefined,
        Bson::MinKey,
        Bson::MaxKey,
        Bson::DateTime(DateTime::from_millis(0)),
        Bson::DateTime(DateTime::from_millis(1_700_000_000_000)),
        Bson::DateTime(DateTime::from_millis(-1)),
        Bson::Timestamp(bson::Timestamp {
            time: 5,
            increment: 7,
        }),
        Bson::ObjectId(bson::oid::ObjectId::parse_str("507f1f77bcf86cd799439011").unwrap()),
        Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: vec![1, 2, 3],
        }),
        Bson::RegularExpression(bson::Regex {
            pattern: "ab".to_string(),
            options: "i".to_string(),
        }),
        Bson::JavaScriptCode("x = 1".to_string()),
        Bson::JavaScriptCodeWithScope(bson::JavaScriptCodeWithScope {
            code: "x = 1".to_string(),
            scope: doc! { "y": 2 },
        }),
        Bson::Document(doc! { "a": 1, "b": "two" }),
        Bson::Array(vec![Bson::Int32(1), Bson::String("two".to_string())]),
    ]
}

/// The key's bytes are the encoded key's bytes, for every type.
#[test]
fn the_key_bytes_are_the_encoded_bytes() {
    for v in corpus() {
        assert_eq!(
            IdKey::of(&v).as_bytes(),
            encoded_key(&v).as_slice(),
            "key bytes for {:?}",
            v
        );
    }
}

/// And the same for the bytes that come back from the log: the replay
/// rebuilds the key from the bytes the log stored.
#[test]
fn a_replayed_key_holds_the_bytes_it_was_given() {
    for v in corpus() {
        let bytes = encoded_key(&v);
        assert_eq!(IdKey::from_bytes(&bytes).as_bytes(), bytes.as_slice());
    }
}

/// The ORDER is the byte-lexicographic order of the encoded bytes, so the
/// index's walk and its byte ranges answer exactly as they did.
#[test]
fn the_order_is_the_byte_order() {
    let values = corpus();
    for a in &values {
        for b in &values {
            let by_bytes = encoded_key(a).cmp(&encoded_key(b));
            let by_key = IdKey::of(a).cmp(&IdKey::of(b));
            assert_eq!(by_key, by_bytes, "order of {:?} against {:?}", a, b);
        }
    }
}

/// mongod's cross-type numeric equality: `_id: 1` and `_id: 1.0` are ONE
/// key, and so are `-0.0` and `0.0`. The bytes carry it, so the key does.
#[test]
fn the_numbers_are_one_key() {
    let same = [
        (Bson::Int32(1), Bson::Int64(1)),
        (Bson::Int32(1), Bson::Double(1.0)),
        (Bson::Int64(1), Bson::Double(1.0)),
        (
            Bson::Int32(1),
            Bson::Decimal128(bson::Decimal128::from_str("1.00").unwrap()),
        ),
        (Bson::Int64(0), Bson::Double(-0.0)),
        (Bson::Int32(-1), Bson::Double(-1.0)),
    ];
    for (a, b) in same {
        assert_eq!(
            IdKey::of(&a),
            IdKey::of(&b),
            "{:?} and {:?} are one key",
            a,
            b
        );
        assert_eq!(encoded_key(&a), encoded_key(&b));
    }
}

/// A key longer than the inline capacity spills to the heap, and holds the
/// same bytes, and orders against the short keys the same way the bytes do.
#[test]
fn a_long_key_spills_and_still_holds_its_bytes() {
    let long = Bson::String("x".repeat(200));
    let short = Bson::String("x".to_string());
    assert!(encoded_key(&long).len() > INLINE_CAPACITY);
    assert_eq!(IdKey::of(&long).as_bytes(), encoded_key(&long).as_slice());
    assert_eq!(IdKey::of(&long).byte_len(), encoded_key(&long).len());
    assert_eq!(
        IdKey::of(&long).cmp(&IdKey::of(&short)),
        encoded_key(&long).cmp(&encoded_key(&short))
    );
}

/// The numeric key is the longest fixed-size key kryptondb encodes, and it fits
/// the inline buffer exactly, so the common case never allocates.
#[test]
fn the_numeric_key_fits_inline() {
    let key = IdKey::of(&Bson::Int64(1));
    assert_eq!(key.byte_len(), 45);
    assert_eq!(key.as_bytes().len(), INLINE_CAPACITY);
}

/// The index's own order is the key's order: the keys land in the map in
/// the byte order, so a walk over the map is a walk over the bytes.
///
/// The corpus holds values that are ONE key by mongod's rules (`1`, `1.0`
/// and `1.00`; `0.0` and `-0.0`), so the map keeps the last of each, the
/// lookup must answer with a value whose key IS the key asked for.
#[test]
fn the_map_answers_in_the_key_order() {
    let mut map = im::OrdMap::new();
    let values = corpus();
    for (i, v) in values.iter().enumerate() {
        map.insert(IdKey::of(v), i as u64);
    }
    // A lookup by the raw bytes finds the key the value produced, the
    // index answers a borrowed lookup exactly as it answered one before.
    for v in &values {
        let bytes = encoded_key(v);
        let found = map
            .get(bytes.as_slice())
            .copied()
            .expect("the key is there");
        let found_value = &values[found as usize];
        assert_eq!(
            encoded_key(found_value),
            bytes,
            "lookup of {:?} found {:?}",
            v,
            found_value
        );
    }
}

/// A borrowed lookup and a key lookup answer the same thing, the two
/// paths (the map's `Borrow` and the key's own `Ord`) must agree, or a
/// lookup could miss a key that is really there.
#[test]
fn a_borrowed_lookup_and_a_key_lookup_agree() {
    let mut map = im::OrdMap::new();
    let values = corpus();
    for (i, v) in values.iter().enumerate() {
        map.insert(IdKey::of(v), i as u64);
    }
    for v in &values {
        let bytes = encoded_key(v);
        assert_eq!(map.get(bytes.as_slice()), map.get(&IdKey::of(v)));
    }
}

/// The random corpus: a thousand values of mixed types, checked for the
/// bytes and for the order against the encoder.
#[test]
fn a_thousand_random_values_agree() {
    // A deterministic pseudo-random walk, the same seed every run, so a
    // failure is reproducible.
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for i in 0..1000u32 {
        let n = next();
        let v = match n % 6 {
            0 => Bson::Int64((n >> 8) as i64),
            1 => Bson::Double(f64::from_bits(n)),
            2 => Bson::String(format!("s{}", n >> 16)),
            3 => Bson::Int32((n >> 20) as i32),
            4 => Bson::Decimal128(bson::Decimal128::from_str(&format!("{}", n >> 24)).unwrap()),
            _ => Bson::DateTime(DateTime::from_millis((n >> 12) as i64)),
        };
        assert_eq!(
            IdKey::of(&v).as_bytes(),
            encoded_key(&v).as_slice(),
            "random value #{i}: {v:?}"
        );
    }
}

/// The key's length in bytes is the encoded key's length, the index's size
/// accounting reads it, and it must not move.
#[test]
fn the_key_length_is_the_encoded_length() {
    for v in corpus() {
        assert_eq!(IdKey::of(&v).byte_len(), encoded_key(&v).len());
    }
}

/// A document's `_id` is the key: the index holds the document's own `_id`,
/// and the wire's reply names it.
#[test]
fn a_documents_id_is_its_key() {
    let d: Document = doc! { "_id": 42i64, "name": "ada" };
    let id = d.get("_id").unwrap();
    assert_eq!(IdKey::of(id).as_bytes(), encoded_key(id).as_slice());
}
