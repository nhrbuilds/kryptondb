//! The byte view and the parsed view of a stored document must agree, on
//! acceptance, on every element's value, on path resolution, on canonical
//! keys, and on size. This is the contract every byte-mode fast path (the
//! raw record store, the raw matcher, raw replies) stands on: the raw walk
//! and the materializer see the same document, always.

use bson::{doc, Bson, Document};
use kryptondb_core::decode::decode_document;
use kryptondb_core::raw::{
    encoded_key_of_element, find_element, get_path_values_raw, id_key_of_stored, validate_document,
    StoredDoc,
};

/// Agreement on acceptance: the validator admits exactly what the store can
/// materialize (fast decoder, or serde for the deprecated family).
fn accept_agrees(bytes: &[u8]) {
    let validated = validate_document(bytes).is_ok();
    let parseable = decode_document(bytes).is_ok() || bson::from_slice::<Document>(bytes).is_ok();
    assert_eq!(
        validated,
        parseable,
        "validator/decoder disagreement over {} bytes",
        bytes.len()
    );
}

/// A document of every type the store can hold: the raw view must recover
/// the parsed values, the canonical keys, and the exact size.
#[test]
fn every_type_roundtrips_through_the_byte_view() {
    let d = doc! {
        "dbl": 1.5, "neg": -2.25, "str": "héllo", "empty_str": "",
        "sub": { "k": 1 }, "arr": [1, "x", { "b": 2 }, [3]],
        "bin": bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![1, 2, 3] },
        "bin_old": bson::Binary { subtype: bson::spec::BinarySubtype::BinaryOld, bytes: vec![7, 8] },
        "und": Bson::Undefined, "oid": bson::oid::ObjectId::from_bytes([7u8; 12]),
        "btrue": true, "bfalse": false, "date": bson::DateTime::from_millis(1_700_000_123_456),
        "date_neg": bson::DateTime::from_millis(-88_000_000_000),
        "n": Bson::Null, "re": bson::Regex { pattern: "a.*".into(), options: "i".into() },
        "i32": 5i32, "i32neg": -5i32, "ts": bson::Timestamp { time: 9, increment: 3 },
        "i64": 6i64, "i64big": i64::MIN, "dec": bson::Decimal128::from_bytes([3u8; 16]),
        "code": Bson::JavaScriptCode("x => x".into()),
        "sym": Bson::Symbol("sym".into()),
        "cws": Bson::JavaScriptCodeWithScope(bson::JavaScriptCodeWithScope {
            code: "f()".into(),
            scope: doc! { "a": 1 },
        }),
    };
    let bytes = bson::to_vec(&d).unwrap();
    accept_agrees(&bytes);

    let s = StoredDoc::from_raw_bytes(bytes.clone()).expect("valid");
    let parsed = s.parse().clone();
    assert_eq!(s.wire_len(), bytes.len());
    assert_eq!(
        s.wire_len() as u64,
        kryptondb_core::document::bson_encoded_len(&parsed).unwrap()
    );

    for el in s.iter() {
        let want = parsed.get(el.name()).expect("same fields");
        assert_eq!(
            &el.to_bson().expect("element decodes"),
            want,
            "value {}",
            el.name()
        );
        let key = encoded_key_of_element(&el).expect("key encodes");
        assert_eq!(
            key,
            kryptondb_core::document::encoded_key(want),
            "key {}",
            el.name()
        );
    }
    // The document has no _id in this corpus, id_key_of_stored is None and
    // so is the parsed _id lookup.
    assert!(parsed.get("_id").is_none());
    assert!(id_key_of_stored(s.as_bytes()).is_none());
}

/// The `_id` key read off the bytes equals the key built from the parsed
/// `_id`, across every shape an `_id` takes.
#[test]
fn id_keys_agree_across_types() {
    let ids: Vec<Bson> = vec![
        Bson::Int32(0),
        Bson::Int32(-1),
        Bson::Int32(i32::MAX),
        Bson::Int64(1),
        Bson::Int64(i64::MAX),
        Bson::Double(0.0),
        Bson::Double(-0.0),
        Bson::Double(1.5),
        Bson::Double(f64::NAN),
        Bson::Double(f64::INFINITY),
        "s".into(),
        "".into(),
        "héllo".into(),
        true.into(),
        false.into(),
        Bson::Null,
        Bson::Undefined,
        bson::oid::ObjectId::from_bytes([1u8; 12]).into(),
        bson::DateTime::from_millis(0).into(),
        bson::DateTime::from_millis(-5).into(),
        bson::Timestamp {
            time: 2,
            increment: 3,
        }
        .into(),
        bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: vec![1, 2],
        }
        .into(),
        bson::Regex {
            pattern: "p".into(),
            options: "".into(),
        }
        .into(),
        doc! { "a": 1 }.into(),
        Bson::Array(vec![1.into(), "x".into()]),
        Bson::MinKey,
        Bson::MaxKey,
        Bson::JavaScriptCode("c".into()),
    ];
    for id in ids {
        let d = doc! { "_id": id.clone(), "other": 1 };
        let bytes = bson::to_vec(&d).unwrap();
        accept_agrees(&bytes);
        let s = StoredDoc::from_raw_bytes(bytes.clone()).expect("valid");
        let parsed = s.parse().clone();
        let want = kryptondb_core::document::id_key(parsed.get("_id").unwrap());
        assert_eq!(
            id_key_of_stored(&bytes).expect("_id found"),
            want,
            "id type {:?}",
            id
        );
    }
}

/// Path resolution off the bytes matches the parsed resolver, over a matrix
/// of shapes (arrays of documents, arrays of arrays, numeric names, nested
/// misses).
#[test]
fn path_resolution_agrees_with_the_parsed_world() {
    let docs: Vec<Document> = vec![
        doc! { "a": 1 },
        doc! { "a": { "b": { "c": 7 } } },
        doc! { "a": [{ "b": 1 }, { "b": 2 }] },
        doc! { "a": [1, 2, 3] },
        doc! { "a": [[1, 2], [3, 4]] },
        doc! { "a": [{ "b": [{ "c": 1 }] }, { "b": { "c": 2 } }] },
        doc! { "a": [] },
        doc! { "a": [{}, 5, { "b": null }] },
        doc! { "0": "zero", "a": { "0": "sub-zero" } },
        doc! { "a.b": "literal-dotted" },
        doc! { "a": { "b": [ { "c": 1 }, 2 ] } },
        doc! { "x": doc! { "a": doc! { "b": 9 } } },
    ];
    let paths = [
        "a", "a.b", "a.c", "a.0", "a.0.b", "a.1", "a.1.b", "a.b.c", "a.0.c", "0", "a.0.b.c",
        "x.a.b", "missing", "a.9", "a.b.0",
    ];
    for d in &docs {
        let bytes = bson::to_vec(d).unwrap();
        for path in paths {
            let raw: Vec<Bson> = get_path_values_raw(&bytes, path)
                .into_iter()
                .map(|e| e.to_bson().expect("element decodes"))
                .collect();
            let want: Vec<Bson> = kryptondb_core::document::get_path_values(d, path)
                .into_iter()
                .cloned()
                .collect();
            assert_eq!(raw, want, "doc {d}, path {path}");
        }
    }
}

/// Deterministic fuzz: random documents (every leaf type, arrays, nesting,
/// numeric names), validator, element values, keys and path resolution all
/// agree with the parsed world.
#[test]
fn random_documents_agree_with_the_parsed_world() {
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
    }
    fn random_bson(rng: &mut Lcg, depth: usize) -> Bson {
        let t = rng.below(match depth {
            0..=1 => 16,
            _ => 14,
        });
        match t {
            0 => Bson::Double((rng.below(2000) as f64 - 1000.0) / 7.0),
            1 => Bson::String(format!("s{}", rng.below(30))),
            2 if depth < 3 => {
                let mut d = Document::new();
                for _ in 0..rng.below(4) {
                    d.insert(format!("k{}", rng.below(6)), random_bson(rng, depth + 1));
                }
                Bson::Document(d)
            }
            3 | 4 if depth < 3 => {
                let n = rng.below(5);
                Bson::Array((0..n).map(|_| random_bson(rng, depth + 1)).collect())
            }
            5 => Bson::Boolean(rng.below(2) == 1),
            6 => Bson::Int32(rng.below(4000) as i32 - 2000),
            7 => Bson::Int64(rng.below(u64::MAX >> 20) as i64),
            8 => Bson::Null,
            9 => Bson::DateTime(bson::DateTime::from_millis(
                rng.below(2_000_000_000_000) as i64 - 500_000_000_000,
            )),
            10 => {
                let v = rng.next().to_le_bytes();
                let mut b = [0u8; 12];
                b[..8].copy_from_slice(&v);
                Bson::ObjectId(bson::oid::ObjectId::from_bytes(b))
            }
            11 => Bson::Timestamp(bson::Timestamp {
                time: rng.below(1 << 30) as u32,
                increment: rng.below(1 << 20) as u32,
            }),
            12 => {
                let v = rng.next().to_le_bytes();
                let mut b = [0u8; 16];
                b[..8].copy_from_slice(&v);
                Bson::Decimal128(bson::Decimal128::from_bytes(b))
            }
            13 => Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::Generic,
                bytes: (0..rng.below(9)).map(|_| rng.next() as u8).collect(),
            }),
            _ => Bson::Int32(rng.below(100) as i32),
        }
    }
    let mut rng = Lcg(0x5EED_1234_ABCD_0001);
    let names = ["f", "g", "0", "1", "k2", "nested"];
    for _ in 0..600 {
        let mut d = Document::new();
        let top_fields = rng.below(5);
        for _ in 0..top_fields {
            let name = names[rng.below(names.len() as u64) as usize];
            d.insert(name, random_bson(&mut rng, 0));
        }
        let bytes = bson::to_vec(&d).unwrap();
        accept_agrees(&bytes);
        if validate_document(&bytes).is_err() {
            // A random doc over a numeric-name collision (insert replaces)
            // can still be valid; only assert the parse side agrees.
            continue;
        }
        let parsed = decode_document(&bytes).unwrap();
        let s = StoredDoc::from_raw_bytes(bytes.clone()).unwrap();
        for el in s.iter() {
            let want = parsed.get(el.name()).unwrap();
            assert_eq!(&el.to_bson().unwrap(), want, "value {}", el.name());
        }
        for a in &names {
            for b in &names {
                let path = format!("{a}.{b}");
                let raw: Vec<Bson> = get_path_values_raw(&bytes, &path)
                    .into_iter()
                    .map(|e| e.to_bson().unwrap())
                    .collect();
                let want: Vec<Bson> = kryptondb_core::document::get_path_values(&parsed, &path)
                    .into_iter()
                    .cloned()
                    .collect();
                assert_eq!(raw, want, "path {path}");
            }
        }
    }
}

/// Broken bytes: whatever the mutation, the validator and the materializers
/// never disagree in the direction that matters, a buffer the validator
/// keeps is always one the store can parse.
#[test]
fn mutated_bytes_never_validate_without_parsing() {
    let d = doc! {
        "_id": 1, "s": "a string", "arr": [1, 2, 3],
        "sub": { "x": 1.5, "y": [true, null] }, "oid": bson::oid::ObjectId::from_bytes([3u8; 12]),
    };
    let good = bson::to_vec(&d).unwrap();
    let mut rng = 0xDEADBEEF_u64;
    let mut checked = 0;
    for _ in 0..3000 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        let mut bytes = good.clone();
        let flip = (rng as usize) % bytes.len();
        bytes[flip] ^= (rng >> 33) as u8 | 1;
        if validate_document(&bytes).is_ok() {
            assert!(
                decode_document(&bytes).is_ok() || bson::from_slice::<Document>(&bytes).is_ok(),
                "validated bytes that do not parse (flipped byte {flip})"
            );
            checked += 1;
        }
    }
    // The mutation corpus must actually produce both verdicts, or the test
    // is not exercising anything.
    assert!(checked > 10, "only {checked} mutations stayed valid");
}

/// The first `_id` in the bytes is the stored one; get() on a name matches
/// the parsed world's collapse-in-place semantics.
#[test]
fn find_element_is_the_parsed_get() {
    let d = doc! { "_id": 42, "m": "first" };
    let bytes = bson::to_vec(&d).unwrap();
    let el = find_element(&bytes, "m").expect("field");
    assert_eq!(el.as_str(), Some("first"));
    let id = find_element(&bytes, "_id").expect("_id");
    assert_eq!(id.to_bson().unwrap(), Bson::Int32(42));
    assert!(find_element(&bytes, "nope").is_none());
}

/// serde's BSON encoder walks nested documents on the stack; the depth parity
/// fixtures exceed the default thread stack on some hosts (notably macOS CI).
const DEPTH_PARITY_STACK: usize = 8 * 1024 * 1024;

/// Wrap a complete document encoding as field `name` in a new single-field doc.
fn bson_wrap_field(name: &str, inner_doc: &[u8]) -> Vec<u8> {
    assert!(inner_doc.len() >= 5);
    let mut body = Vec::with_capacity(1 + name.len() + 1 + inner_doc.len() + 1);
    body.push(0x03);
    body.extend_from_slice(name.as_bytes());
    body.push(0);
    body.extend_from_slice(inner_doc);
    body.push(0);
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&((4 + body.len()) as i32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// `{ "n": … }` nested `levels` times around `{ "leaf": 1 }`, without a deep
/// `bson::to_vec` recursion.
fn nested_v_bytes(levels: usize) -> Vec<u8> {
    let mut bytes = bson::to_vec(&doc! { "leaf": 1_i32 }).unwrap();
    for _ in 1..levels {
        bytes = bson_wrap_field("n", &bytes);
    }
    bytes
}

/// Top-level `{ "_id": 1, "v": nested }` as wire bytes.
fn id_v_fixture_bytes(v: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(9 + 3 + v.len() + 1);
    body.push(0x10);
    body.extend_from_slice(b"_id\0");
    body.extend_from_slice(&1i32.to_le_bytes());
    body.push(0x03);
    body.extend_from_slice(b"v\0");
    body.extend_from_slice(v);
    body.push(0);
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&((4 + body.len()) as i32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// The depth walk off the bytes agrees with the parsed walk, and carries
/// mongod's probed rules: plain documents tier at 180/199, and a
/// code-with-scope element costs two levels (probed 8.3.9, a scope chain is
/// legal at 98 links, refused at 99; the unnamed element reads as an empty
/// path segment, `v..in`).
#[test]
fn depth_walks_agree_and_carry_mongods_rules() {
    std::thread::Builder::new()
        .stack_size(DEPTH_PARITY_STACK)
        .spawn(depth_walks_agree_and_carry_mongods_rules_body)
        .expect("spawn depth parity thread")
        .join()
        .expect("join depth parity thread");
}

fn depth_walks_agree_and_carry_mongods_rules_body() {
    let nest = |levels: usize| -> Document {
        let mut cur = doc! { "leaf": 1_i32 };
        for _ in 1..levels {
            cur = doc! { "n": cur };
        }
        cur
    };
    for levels in [1usize, 2, 10, 100, 179, 180, 190, 199, 200] {
        let nested = nest(levels);
        let d = doc! { "_id": 1_i32, "v": nested };
        let bytes = id_v_fixture_bytes(&nested_v_bytes(levels));
        assert_eq!(
            bson::to_vec(&d).unwrap(),
            bytes,
            "composed bytes diverge from serde at levels {levels}"
        );
        assert_eq!(
            kryptondb_core::raw::max_depth(&bytes),
            kryptondb_core::document::bson_depth_doc(&d),
            "levels {levels}"
        );
        assert_eq!(
            kryptondb_core::raw::depth_violation_raw(&bytes, 199),
            kryptondb_core::document::bson_depth_violation(&d, 199),
            "levels {levels}"
        );
    }

    let cws_nest = |links: usize| -> Bson {
        let mut cur = Bson::Document(doc! { "leaf": 1_i32 });
        for _ in 0..links {
            cur = Bson::JavaScriptCodeWithScope(bson::JavaScriptCodeWithScope {
                code: "x".into(),
                scope: doc! { "in": cur },
            });
        }
        cur
    };
    for links in [1usize, 5, 98, 99] {
        let d = doc! { "_id": 1_i32, "v": cws_nest(links) };
        let bytes = bson::to_vec(&d).unwrap();
        assert_eq!(
            kryptondb_core::raw::max_depth(&bytes),
            links * 2 + 2,
            "links {links}"
        );
        assert_eq!(
            kryptondb_core::raw::depth_violation_raw(&bytes, 199).is_some(),
            links >= 99,
            "links {links}"
        );
    }
    let bytes = bson::to_vec(&doc! { "v": cws_nest(2) }).unwrap();
    assert_eq!(
        kryptondb_core::raw::depth_violation_raw(&bytes, 5),
        Some("v..in..in.leaf".to_string())
    );
}
