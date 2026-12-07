//! The 8.x conversion/timestamp/hash expression family, pinned to monitor
//! probes (probe21*.js) where the value is not documented.

use bson::{doc, Bson, Document};
use kryptondb_core::expression::eval_expression;

fn ev(expr: impl Into<Bson>) -> Bson {
    eval_expression(&doc! {}, &expr.into()).unwrap_or_else(|e| panic!("eval failed: {e}"))
}

fn ev_err(expr: impl Into<Bson>) -> String {
    eval_expression(&doc! {}, &expr.into())
        .err()
        .unwrap_or_else(|| panic!("expected an error, got a value"))
}

#[test]
fn to_array_and_to_object_parse_json_strings() {
    assert_eq!(
        ev(doc! { "$toArray": "[1, 2, 3]" }),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2), Bson::Int32(3)])
    );
    assert_eq!(
        ev(doc! { "$toObject": "{\"a\": 1}" }),
        Bson::Document(doc! { "a": Bson::Int32(1) })
    );
    // Null passes through.
    assert_eq!(ev(doc! { "$toArray": Bson::Null }), Bson::Null);
    assert_eq!(ev(doc! { "$toObject": Bson::Null }), Bson::Null);
    // A JSON value of the wrong shape is an error, as is a non-string.
    assert!(ev_err(doc! { "$toArray": "{\"a\": 1}" })
        .contains("Input doesn't match expected type 'array'"));
    assert!(
        ev_err(doc! { "$toObject": "[1]" }).contains("Input doesn't match expected type 'object'")
    );
    // mongod's own words (probed 8.3.9 and 9.0.8, 2026-12-08):
    // "Input doesn't represent valid JSON".
    assert!(ev_err(doc! { "$toArray": "true" }).contains("Input doesn't represent valid JSON"));
    assert!(ev_err(doc! { "$toObject": "not json" }).contains("Input doesn't represent valid JSON"));
}

#[test]
fn to_uuid_round_trips_and_rejects_bad_strings() {
    let uuid = "C5A5FB55-D25F-48B7-90FD-8FA44317A2EC";
    let Bson::Binary(bin) = ev(doc! { "$toUUID": uuid }) else {
        panic!("expected binData");
    };
    assert_eq!(bin.subtype, bson::spec::BinarySubtype::Uuid);
    assert_eq!(
        bin.bytes,
        vec![
            0xC5, 0xA5, 0xFB, 0x55, 0xD2, 0x5F, 0x48, 0xB7, 0x90, 0xFD, 0x8F, 0xA4, 0x43, 0x17,
            0xA2, 0xEC
        ]
    );
    // A UUID binary passes through unchanged; null passes through.
    assert_eq!(
        ev(doc! { "$toUUID": Bson::Binary(bin.clone()) }),
        Bson::Binary(bin)
    );
    assert_eq!(ev(doc! { "$toUUID": Bson::Null }), Bson::Null);
    assert!(ev_err(doc! { "$toUUID": "nope" })
        .contains("Failed to parse BinData 'nope' in $convert with no onError value"));
}

#[test]
fn timestamp_parts_read_seconds_and_increment() {
    let ts = Bson::Timestamp(bson::Timestamp {
        time: 2,
        increment: 7,
    });
    assert_eq!(ev(doc! { "$tsSecond": ts.clone() }), Bson::Int64(2));
    assert_eq!(ev(doc! { "$tsIncrement": ts.clone() }), Bson::Int64(7));
    assert_eq!(ev(doc! { "$tsSecond": Bson::Null }), Bson::Null);
    assert!(ev_err(doc! { "$tsSecond": 1 }).contains("must be a timestamp"));
}

#[test]
fn create_object_id_takes_only_an_empty_object() {
    assert!(matches!(
        ev(doc! { "$createObjectId": {} }),
        Bson::ObjectId(_)
    ));
    assert!(ev_err(doc! { "$createObjectId": "x" })
        .contains("$createObjectId only accepts the empty object as argument"));
}

#[test]
fn hash_algorithms_match_probed_mongod_digests() {
    // probe21d: mongosh against mongod 8.3.9.
    let Bson::Binary(md5) = ev(doc! { "$hash": { "input": "foobar", "algorithm": "md5" } }) else {
        panic!("expected binData");
    };
    assert_eq!(md5.subtype, bson::spec::BinarySubtype::Generic);
    assert_eq!(hex(&md5.bytes), "3858F62230AC3C915F300C664312C63F");
    assert_eq!(
        ev(doc! { "$hexHash": { "input": "foobar", "algorithm": "sha256" } }),
        Bson::String("C3AB8FF13720E8AD9047DD39466B3C8974E592C2FA383D4A3960714CAEF0C4F2".into())
    );
    assert_eq!(
        ev(doc! { "$hexHash": { "input": "foobar", "algorithm": "xxh64" } }),
        Bson::String("A2AA05ED9085AAF9".into())
    );
    // The canonical xxHash64 test vector.
    assert_eq!(
        ev(doc! { "$hexHash": { "input": "abc", "algorithm": "xxh64" } }),
        Bson::String("44BC2CF5AD770999".into())
    );
    // Null input short-circuits before the algorithm is examined.
    assert_eq!(
        ev(doc! { "$hash": { "input": Bson::Null, "algorithm": "md5" } }),
        Bson::Null
    );
    assert!(
        ev_err(doc! { "$hash": { "input": "x", "algorithm": "sha1" } })
            .contains("only supported algorithms")
    );
    assert!(ev_err(doc! { "$hash": { "input": 5, "algorithm": "md5" } })
        .contains("requires that 'input' be a valid UTF-8 string or binData"));
}

#[test]
fn to_hashed_index_key_is_the_hashed_index_function() {
    // Same pinned value as hashed.rs, through the expression surface.
    assert_eq!(
        ev(doc! { "$toHashedIndexKey": 5 }),
        Bson::Int64(4_470_791_281_878_691_347)
    );
    assert_eq!(
        ev(doc! { "$toHashedIndexKey": "hello" }),
        Bson::Int64(5_347_277_839_332_858_538)
    );
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::new();
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02X}");
    }
    s
}

#[allow(dead_code)]
fn assert_doc(v: Bson) -> Document {
    v.as_document().cloned().expect("document")
}
