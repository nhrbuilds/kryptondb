//! The covered / index-only find: the documents it builds from index keys
//! must be the documents the fetch lane returns.
//!
//! Two things are pinned here: the key decoder reads an encoded key back as
//! the value it was written from (and declines the two encodings that cannot
//! be read back -- a number, whose key is type-erased by design, and the
//! code/symbol/dbpointer tag), and the covered lane answers exactly what the
//! fetch lane answers, in the same order, for every shape it accepts.

use bson::{doc, Bson, Document};
use kryptondb_core::document::{decode_key_component, encoded_key};
use kryptondb_core::Engine;

/// The values whose encoded key reads back as the value itself.
fn round_trippable() -> Vec<Bson> {
    vec![
        Bson::String("v0".into()),
        Bson::String("a longer string, with é and 中".into()),
        Bson::Boolean(true),
        Bson::Boolean(false),
        Bson::Null,
        Bson::Undefined,
        Bson::MinKey,
        Bson::MaxKey,
        Bson::ObjectId(bson::oid::ObjectId::from_bytes([7; 12])),
        Bson::DateTime(bson::DateTime::from_millis(1_700_000_000_123)),
        Bson::DateTime(bson::DateTime::from_millis(-1)),
        Bson::Timestamp(bson::Timestamp {
            time: 42,
            increment: 7,
        }),
        Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: vec![1, 2, 3],
        }),
        Bson::RegularExpression(bson::Regex {
            pattern: "^v1".into(),
            options: "i".into(),
        }),
        Bson::Document(doc! { "k": 1, "j": "x" }),
        Bson::Array(vec![Bson::Int32(1), Bson::String("x".into())]),
    ]
}

#[test]
fn a_key_reads_back_as_the_value_it_was_written_from() {
    for v in round_trippable() {
        let key = encoded_key(&v);
        assert_eq!(
            decode_key_component(&key),
            Some(v.clone()),
            "the key of {v:?} must read back as itself"
        );
    }
}

#[test]
fn a_number_or_a_code_key_is_declined_by_the_plain_decoder() {
    // The numeric key is type-erased by design: 5 as an int32, an int64, a
    // double and a decimal share one key, so the PLAIN decoder cannot know
    // the stored type and must decline. The covered lane answers a numeric
    // key only through the integer decoder below, and only when the index's
    // own type mask names the type.
    for v in [
        Bson::Int32(5),
        Bson::Int64(5),
        Bson::Double(5.0),
        Bson::Decimal128(bson::Decimal128::from_bytes([0; 16])),
        Bson::JavaScriptCode("x".into()),
        Bson::Symbol("x".into()),
    ] {
        assert_eq!(
            decode_key_component(&encoded_key(&v)),
            None,
            "{v:?} must not decode from its key"
        );
    }
}

#[test]
fn an_integer_key_decodes_to_the_integer_it_was_written_from() {
    // The integer decoder is self-checking: a candidate is accepted only
    // when re-encoding it reproduces the key, so a wrong answer cannot pass.
    for v in [
        0i64,
        1,
        -1,
        42,
        -42,
        1_000_000,
        -1_000_000,
        i64::MAX,
        i64::MIN + 1,
        9_007_199_254_740_993,
    ] {
        let key = encoded_key(&Bson::Int64(v));
        assert_eq!(
            kryptondb_core::document::decode_numeric_key_int(&key),
            Some(v),
            "the key of {v} must decode to itself"
        );
    }
    // An int32's key is the same key, and decodes to the same value.
    for v in [0i32, 7, -7, i32::MAX, i32::MIN] {
        let key = encoded_key(&Bson::Int32(v));
        assert_eq!(
            kryptondb_core::document::decode_numeric_key_int(&key),
            Some(v as i64),
        );
    }
}

fn corpus() -> Vec<Document> {
    (0..200)
        .map(|i| {
            doc! {
                "_id": i,
                "s": format!("v{}", i % 40),
                "n": i,
                "pad": "x".repeat(40),
            }
        })
        .collect()
}

fn engine_with_corpus() -> Engine {
    let engine = Engine::new();
    engine.insert_documents("db", "c", corpus()).unwrap();
    engine.create_index("db", "c", &doc! { "s": 1 }).unwrap();
    engine.create_index("db", "c", &doc! { "n": 1 }).unwrap();
    engine
}

/// The fetch lane's answer, projected the way the covered lane projects.
fn fetched(
    engine: &Engine,
    filter: &Document,
    projection: &Document,
    limit: Option<i64>,
    skip: Option<i64>,
    sort: Option<&Document>,
) -> Vec<Document> {
    let parsed = kryptondb_core::collection::parse_projection(projection);
    let arcs = engine
        .find_arcs_in("db", "c", Some(filter), limit, skip, sort, None)
        .unwrap()
        .expect("the byte lane answers");
    arcs.iter()
        .map(|a| kryptondb_core::collection::project_stored_document(a.as_bytes(), &parsed))
        .collect()
}

#[test]
fn the_covered_lane_answers_what_the_fetch_lane_answers() {
    let engine = engine_with_corpus();
    let projection = doc! { "s": 1, "_id": 0 };
    let parsed = kryptondb_core::collection::parse_projection(&projection);
    type Case = (
        &'static str,
        Document,
        Option<i64>,
        Option<i64>,
        Option<Document>,
    );
    let cases: Vec<Case> = vec![
        ("range", doc! { "s": { "$gte": "v1" } }, None, None, None),
        ("equality", doc! { "s": "v3" }, None, None, None),
        (
            "range+limit",
            doc! { "s": { "$gte": "v1" } },
            Some(5),
            None,
            None,
        ),
        (
            "range+skip+limit",
            doc! { "s": { "$gte": "v1" } },
            Some(5),
            Some(3),
            None,
        ),
        (
            "$in",
            doc! { "s": { "$in": ["v1", "v2"] } },
            None,
            None,
            None,
        ),
        (
            "sorted descending",
            doc! { "s": { "$gte": "v1" } },
            Some(5),
            None,
            Some(doc! { "s": -1 }),
        ),
        (
            "sorted ascending",
            doc! { "s": { "$gte": "v1" } },
            Some(5),
            None,
            Some(doc! { "s": 1 }),
        ),
    ];
    for (name, filter, limit, skip, sort) in cases {
        let covered = engine
            .find_covered_in(
                "db",
                "c",
                &filter,
                &parsed,
                limit,
                skip,
                sort.as_ref(),
                None,
            )
            .unwrap();
        let (docs, counts) =
            covered.unwrap_or_else(|| panic!("{name}: the covered lane must answer"));
        let expected = fetched(&engine, &filter, &projection, limit, skip, sort.as_ref());
        assert_eq!(
            docs, expected,
            "{name}: the covered answer must be the fetch answer"
        );
        assert_eq!(
            counts.docs_examined, 0,
            "{name}: a covered find fetches nothing"
        );
        assert_eq!(counts.n_returned, docs.len(), "{name}");
    }
}

#[test]
fn a_numeric_field_is_covered_only_when_its_index_keyed_one_integer_type() {
    // One type (int32, the corpus's `n`): the lane answers, and the answer is
    // the fetch lane's.
    let engine = engine_with_corpus();
    let numeric = kryptondb_core::collection::parse_projection(&doc! { "n": 1, "_id": 0 });
    let filter = doc! { "n": { "$gte": 1 } };
    let (docs, counts) = engine
        .find_covered_in("db", "c", &filter, &numeric, None, None, None, None)
        .unwrap()
        .expect("an int32-only index covers a numeric field");
    assert_eq!(
        docs,
        fetched(
            &engine,
            &filter,
            &doc! { "n": 1, "_id": 0 },
            None,
            None,
            None
        )
    );
    assert_eq!(counts.docs_examined, 0);

    // Mixed numeric types in one index: the key cannot say which entry holds
    // which type, so the lane stands down.
    let mixed = Engine::new();
    mixed
        .insert_documents(
            "db",
            "c",
            vec![doc! { "_id": 0, "n": 1_i32 }, doc! { "_id": 1, "n": 2_i64 }],
        )
        .unwrap();
    mixed.create_index("db", "c", &doc! { "n": 1 }).unwrap();
    assert!(
        mixed
            .find_covered_in(
                "db",
                "c",
                &doc! { "n": { "$gte": 0 } },
                &numeric,
                None,
                None,
                None,
                None
            )
            .unwrap()
            .is_none(),
        "a mixed numeric index must not be covered"
    );

    // A double-only index: the decode cannot reproduce the stored double
    // exactly, so the lane stands down too.
    let doubles = Engine::new();
    doubles
        .insert_documents("db", "c", vec![doc! { "_id": 0, "n": 1.5_f64 }])
        .unwrap();
    doubles.create_index("db", "c", &doc! { "n": 1 }).unwrap();
    assert!(
        doubles
            .find_covered_in(
                "db",
                "c",
                &doc! { "n": { "$gte": 0 } },
                &numeric,
                None,
                None,
                None,
                None
            )
            .unwrap()
            .is_none(),
        "a double index must not be covered"
    );
}

#[test]
fn a_covered_limit_reads_only_the_keys_it_answers_from() {
    // The lane used to collect its whole range before applying skip and
    // limit, so a covered `limit(100)` over a wide range read every key in
    // it: measured at ~10.5 ms against mongod's 0.6 ms on a 500k corpus.
    // The walk rides the shared scan now, and the counts say it is bounded.
    let engine = Engine::new();
    let docs: Vec<Document> = (0..5_000i32)
        .map(|i| doc! { "_id": i, "n": i, "pad": "x".repeat(40) })
        .collect();
    engine.insert_documents("db", "c", docs).unwrap();
    engine.create_index("db", "c", &doc! { "n": 1 }).unwrap();
    let numeric = kryptondb_core::collection::parse_projection(&doc! { "n": 1, "_id": 0 });
    let filter = doc! { "n": { "$gte": 0 } };

    let (found, counts) = engine
        .find_covered_in("db", "c", &filter, &numeric, Some(5), None, None, None)
        .unwrap()
        .expect("an int32-only index covers a numeric field");
    assert_eq!(found.len(), 5);
    assert_eq!(
        counts.keys_examined, 5,
        "a covered limit reads the keys it answers from, not the whole range"
    );
    assert_eq!(counts.docs_examined, 0);

    // A skip reads skip+limit keys and returns limit documents, mongod's
    // SKIP below the FETCH.
    let (found, counts) = engine
        .find_covered_in("db", "c", &filter, &numeric, Some(5), Some(3), None, None)
        .unwrap()
        .expect("covered");
    assert_eq!(found.len(), 5);
    assert_eq!(counts.keys_examined, 8);

    // A descending sort reads the tail in reverse, and still only what it
    // answers from.
    let sort = doc! { "n": -1 };
    let (found, counts) = engine
        .find_covered_in(
            "db",
            "c",
            &filter,
            &numeric,
            Some(5),
            None,
            Some(&sort),
            None,
        )
        .unwrap()
        .expect("covered");
    assert_eq!(found.len(), 5);
    assert_eq!(counts.keys_examined, 5);
    assert_eq!(found[0].get_i32("n").unwrap(), 4_999);

    // An `$in` list answers in the index's canonical order, not the
    // predicate's: the covered lane and the fetch lane must agree on it.
    let in_filter = doc! { "n": { "$in": [3, 1, 2] } };
    let (covered, _) = engine
        .find_covered_in("db", "c", &in_filter, &numeric, None, None, None, None)
        .unwrap()
        .expect("covered");
    assert_eq!(
        covered,
        fetched(
            &engine,
            &in_filter,
            &doc! { "n": 1, "_id": 0 },
            None,
            None,
            None
        ),
        "an `$in` answer is the index's order on both lanes"
    );
}

#[test]
fn the_covered_lane_declines_what_it_cannot_answer_exactly() {
    let engine = engine_with_corpus();
    // A numeric field's own rules are in the test above; what is left here is
    // every other shape the lane must stand down for.
    // `_id` is not in the index key.
    let with_id = kryptondb_core::collection::parse_projection(&doc! { "s": 1 });
    assert!(
        engine
            .find_covered_in(
                "db",
                "c",
                &doc! { "s": "v1" },
                &with_id,
                None,
                None,
                None,
                None
            )
            .unwrap()
            .is_none(),
        "`_id` is not in the index key"
    );
    // A second field in the projection.
    let two = kryptondb_core::collection::parse_projection(&doc! { "s": 1, "pad": 1, "_id": 0 });
    assert!(
        engine
            .find_covered_in("db", "c", &doc! { "s": "v1" }, &two, None, None, None, None)
            .unwrap()
            .is_none(),
        "a second projected field is not in the key"
    );
    // A predicate the bounds do not answer exactly.
    let regex = kryptondb_core::collection::parse_projection(&doc! { "s": 1, "_id": 0 });
    assert!(
        engine
            .find_covered_in(
                "db",
                "c",
                &doc! { "s": { "$exists": true } },
                &regex,
                None,
                None,
                None,
                None
            )
            .unwrap()
            .is_none(),
        "a predicate the bounds do not answer exactly must not be covered"
    );
}
