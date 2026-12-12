//! `bson_encoded_len` must equal `bson::to_vec(..).len()` bit for bit over
//! every BSON type and nesting shape, the walker replaced serialization on
//! the insert/update hot paths, so any divergence would corrupt the
//! mongod-probed size accounting (the 22-byte doc, the 16MB cap checks).

use bson::{
    doc, oid::ObjectId, spec::BinarySubtype, Binary, Bson, DateTime, Decimal128, Document,
    JavaScriptCodeWithScope, Regex, Timestamp,
};
use kryptondb_core::document::bson_encoded_len;

fn assert_len(d: &Document) {
    let walked = bson_encoded_len(d).expect("encodable");
    let serialized = bson::to_vec(d).expect("serializable").len() as u64;
    assert_eq!(walked, serialized, "walker diverged for {d:?}");
}

#[test]
fn every_type_and_nesting_matches_to_vec() {
    // DbPointer has no public constructor: build it through its extended-JSON
    // form (the same path the driver uses).
    let dbpointer = bson::from_document::<Bson>(doc! {
        "$dbPointer": { "$ref": "db.coll", "$id": ObjectId::from_bytes([3u8; 12]) }
    })
    .expect("dbpointer");
    let scalars = doc! {
        "double": Bson::Double(3.25),
        "string": Bson::String("héllo".into()),
        "doc": doc! { "x": Bson::Int32(1) },
        "array": Bson::Array(vec![Bson::Int32(1), Bson::String("a".into())]),
        "bin_generic": Bson::Binary(Binary { subtype: BinarySubtype::Generic, bytes: vec![1, 2, 3] }),
        "bin_old": Bson::Binary(Binary { subtype: BinarySubtype::BinaryOld, bytes: vec![9; 7] }),
        "bin_uuid": Bson::Binary(Binary { subtype: BinarySubtype::Uuid, bytes: vec![0u8; 16] }),
        "undef": Bson::Undefined,
        "oid": Bson::ObjectId(ObjectId::from_bytes([7u8; 12])),
        "bool": Bson::Boolean(true),
        "date": Bson::DateTime(DateTime::from_millis(1_700_000_000_123)),
        "null": Bson::Null,
        "regex": Bson::RegularExpression(Regex { pattern: "a.c".into(), options: "im".into() }),
        "dbpointer": dbpointer,
        "code": Bson::JavaScriptCodeWithScope(JavaScriptCodeWithScope {
            code: "return 1;".into(),
            scope: Document::new(),
        }),
        "cws": Bson::JavaScriptCodeWithScope(JavaScriptCodeWithScope {
            code: "f()".into(),
            scope: doc! { "k": Bson::Int32(2) },
        }),
        "int32": Bson::Int32(-42),
        "timestamp": Bson::Timestamp(Timestamp { time: 7, increment: 9 }),
        "int64": Bson::Int64(i64::MIN),
        "dec128": Bson::Decimal128(Decimal128::from_bytes([
            0x06, 0x31, 0xF0, 0x3F, 0xD8, 0x1B, 0x62, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40,
            0x00, 0x00,
        ])),
        "minkey": Bson::MinKey,
        "maxkey": Bson::MaxKey,
        "": Bson::Int32(0), // empty key
        "k": Bson::Int32(1), // one-char key
        "longer-key-name": Bson::Int32(2),
    };
    assert_len(&scalars);

    // Deep nesting: arrays of arrays of documents.
    let mut inner = doc! { "leaf": Bson::Int32(5) };
    for _ in 0..6 {
        inner = doc! { "wrap": Bson::Array(vec![Bson::Document(inner), Bson::Null]) };
    }
    assert_len(&doc! { "nested": inner });

    // Empty document and empty array values.
    assert_len(&doc! { "e": {}, "a": Bson::Array(vec![]) });
    assert_len(&doc! {});

    // Big strings (multi-byte UTF-8 length accounting).
    let big = "é".repeat(3000);
    assert_len(&doc! {
        "s": Bson::String(big),
        "b": Bson::Binary(Binary { subtype: BinarySubtype::Generic, bytes: vec![7u8; 100_000] })
    });

    // The mongod-probed anchor: {_id: Int32, s: string} is 22 + s.len().
    let probe = doc! { "_id": Bson::Int32(1), "s": Bson::String("abc".into()) };
    assert_eq!(bson_encoded_len(&probe), Some(22 + 3));
}
