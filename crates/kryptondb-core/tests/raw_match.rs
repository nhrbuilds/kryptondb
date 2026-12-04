//! The byte-mode matcher must answer every filter exactly the way the
//! parsed matcher does, that is its whole reason to exist. Random
//! documents (every leaf type, arrays, nesting, dotted names) crossed with
//! random filters over the operator set, plus the fallback triggers, are
//! asserted equal, predicate by predicate.

use bson::{doc, Bson, Document};
use kryptondb_core::document::{matches, matches_collated, matches_raw, matches_raw_collated};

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
        1 => Bson::Int64(rng.below(4000) as i64 - 2000),
        2 => Bson::Double((rng.below(400) as f64 - 200.0) / 8.0),
        3 => Bson::String(format!("s{}", rng.below(12))),
        4 => Bson::Boolean(rng.below(2) == 1),
        5 => Bson::Null,
        6 => Bson::DateTime(bson::DateTime::from_millis(
            rng.below(100) as i64 * 86_400_000,
        )),
        7 => Bson::ObjectId(bson::oid::ObjectId::from_bytes({
            let mut b = [0u8; 12];
            b[..8].copy_from_slice(&rng.next().to_le_bytes());
            b
        })),
        8 => Bson::Timestamp(bson::Timestamp {
            time: rng.below(50) as u32,
            increment: 1,
        }),
        9 if depth < 2 => {
            let mut d = Document::new();
            for _ in 0..rng.below(4) {
                d.insert(
                    FIELDS[rng.below(FIELDS.len() as u64) as usize],
                    random_bson(rng, depth + 1),
                );
            }
            Bson::Document(d)
        }
        10..=12 if depth < 2 => {
            let n = rng.below(4);
            Bson::Array((0..n).map(|_| random_bson(rng, depth + 1)).collect())
        }
        13 => Bson::RegularExpression(bson::Regex {
            pattern: "^s".into(),
            options: "".into(),
        }),
        14 => Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: vec![rng.next() as u8, rng.next() as u8],
        }),
        _ => Bson::Decimal128(bson::Decimal128::from_bytes({
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&rng.next().to_le_bytes());
            b
        })),
    }
}

const FIELDS: &[&str] = &["a", "b", "n", "sub", "arr", "0", "tags"];

fn random_doc(rng: &mut Lcg) -> Document {
    let mut d = Document::new();
    for _ in 0..rng.below(6) {
        d.insert(
            FIELDS[rng.below(FIELDS.len() as u64) as usize],
            random_bson(rng, 0),
        );
    }
    // A shaped subdoc + array of subdocs so dotted paths have meat.
    if rng.below(2) == 1 {
        d.insert(
            "sub",
            doc! { "k": rng.below(5) as i32, "deep": { "x": rng.below(5) as i32 } },
        );
    }
    if rng.below(2) == 1 {
        d.insert(
            "arr",
            Bson::Array(
                (0..rng.below(4))
                    .map(|_| doc! { "k": rng.below(5) as i32 })
                    .map(Bson::Document)
                    .collect(),
            ),
        );
    }
    if rng.below(3) == 1 {
        d.insert(
            "tags",
            Bson::Array(vec!["rust".into(), "db".into(), 7i32.into()]),
        );
    }
    d
}

fn random_scalar(rng: &mut Lcg) -> Bson {
    match rng.below(7) {
        0 => Bson::Int32(rng.below(6) as i32),
        1 => Bson::Int64(rng.below(6) as i64),
        2 => Bson::Double((rng.below(3)) as f64),
        3 => Bson::String(rng.pick(&["s1", "s3", "rust", "db", "zz"]).to_string()),
        4 => Bson::Null,
        5 => Bson::Boolean(rng.below(2) == 1),
        _ => Bson::Int32(2),
    }
}

fn random_operator(rng: &mut Lcg) -> (String, Bson) {
    match rng.below(14) {
        0 => ("$eq".to_string(), random_scalar(rng)),
        1 => ("$ne".to_string(), random_scalar(rng)),
        2 => ("$gt".to_string(), random_scalar(rng)),
        3 => ("$gte".to_string(), random_scalar(rng)),
        4 => ("$lt".to_string(), random_scalar(rng)),
        5 => ("$lte".to_string(), random_scalar(rng)),
        6 => (
            "$in".to_string(),
            Bson::Array((0..rng.below(4)).map(|_| random_scalar(rng)).collect()),
        ),
        7 => (
            "$nin".to_string(),
            Bson::Array((0..rng.below(3)).map(|_| random_scalar(rng)).collect()),
        ),
        8 => (
            "$all".to_string(),
            Bson::Array((0..1 + rng.below(2)).map(|_| random_scalar(rng)).collect()),
        ),
        9 => ("$size".to_string(), Bson::Int32(rng.below(4) as i32)),
        10 => ("$exists".to_string(), Bson::Boolean(rng.below(2) == 1)),
        11 => (
            "$type".to_string(),
            rng.pick(&[
                Bson::String("number".into()),
                Bson::String("string".into()),
                Bson::String("array".into()),
                Bson::String("null".into()),
                Bson::Int32(2),
                Bson::Int32(4),
            ])
            .clone(),
        ),
        12 => (
            "$mod".to_string(),
            Bson::Array(vec![
                Bson::Int32(1 + rng.below(4) as i32),
                Bson::Int32(rng.below(3) as i32),
            ]),
        ),
        _ => (
            rng.pick(&[
                "$bitsAllSet",
                "$bitsAnySet",
                "$bitsAllClear",
                "$bitsAnyClear",
            ])
            .to_string(),
            Bson::Int32(rng.below(4) as i32),
        ),
    }
}

const PATHS: &[&str] = &[
    "a",
    "b",
    "n",
    "sub",
    "sub.k",
    "sub.deep.x",
    "arr",
    "arr.k",
    "arr.0.k",
    "0",
    "tags",
    "missing",
    "sub.deep",
];

fn random_predicate(rng: &mut Lcg) -> (String, Bson) {
    let path = rng.pick(PATHS).to_string();
    match rng.below(10) {
        0 => (path, random_scalar(rng)), // implicit equality
        1 => {
            // Field-level $not over a small operator doc.
            let (op, val) = random_operator(rng);
            (
                path,
                Bson::Document(doc! { "$not": Bson::Document(doc! { op.clone(): val }) }),
            )
        }
        2 => {
            // $elemMatch, operator form.
            let (op, val) = random_operator(rng);
            (
                path,
                Bson::Document(doc! { "$elemMatch": Bson::Document(doc! { op.clone(): val }) }),
            )
        }
        3 => {
            // $elemMatch, document form.
            (
                path,
                Bson::Document(
                    doc! { "$elemMatch": Bson::Document(doc! { "k": { "$gte": rng.below(4) as i32 } }) },
                ),
            )
        }
        4 => {
            // Regex value (match-expression semantics).
            (
                path,
                if rng.below(2) == 1 {
                    Bson::RegularExpression(bson::Regex {
                        pattern: "^s".into(),
                        options: "".into(),
                    })
                } else {
                    Bson::RegularExpression(bson::Regex {
                        pattern: "rust|db".into(),
                        options: "i".into(),
                    })
                },
            )
        }
        5 => {
            // $regex + $options pair.
            (
                path,
                Bson::Document(doc! { "$regex": "r", "$options": "i" }),
            )
        }
        _ => {
            let (op, val) = random_operator(rng);
            (path, Bson::Document(doc! { op: val }))
        }
    }
}

fn random_filter(rng: &mut Lcg) -> Document {
    let mut f = Document::new();
    for _ in 0..1 + rng.below(3) {
        let (k, v) = random_predicate(rng);
        f.insert(k, v);
    }
    match rng.below(8) {
        0 => {
            // A top-level combinator wrapping sub-filters.
            let subs: Vec<Bson> = (0..1 + rng.below(2))
                .map(|_| random_filter(rng))
                .map(Bson::Document)
                .collect();
            let key = rng.pick(&["$and", "$or", "$nor"]).to_string();
            let mut out = Document::new();
            out.insert(key, Bson::Array(subs));
            // Keep the clauses too, so both matchers see the same filter.
            for (k, v) in f {
                out.insert(k, v);
            }
            out
        }
        1 => {
            // A fallback trigger the byte matcher must hand to the parsed
            // matcher.
            let which = rng.pick(&["$expr", "$where", "$sampleRate"]);
            let value = match *which {
                "$expr" => {
                    Bson::Document(doc! { "$eq": [rng.below(3) as i32, rng.below(3) as i32] })
                }
                "$where" => Bson::String("this.a === this.a".into()),
                _ => Bson::Double(1.0),
            };
            f.insert(which.to_string(), value);
            f
        }
        _ => f,
    }
}

#[test]
fn byte_matcher_equals_parsed_matcher() {
    let mut rng = Lcg(0x00C0_FFEE_1234_5678);
    let mut agreed = 0u64;
    let mut both_true = 0u64;
    for _ in 0..4000 {
        let d = random_doc(&mut rng);
        let bytes = bson::to_vec(&d).unwrap();
        let filter = random_filter(&mut rng);
        let raw = matches_raw(&bytes, &filter);
        let parsed = matches(&d, &filter);
        assert_eq!(raw, parsed, "doc {d}\nfilter {filter}");
        if raw {
            both_true += 1;
        }
        agreed += 1;
    }
    // The corpus must exercise matching AND non-matching, or it is not a
    // differential test.
    assert!(
        agreed > 3000 && both_true > 100,
        "agreed {agreed} true {both_true}"
    );
}

#[test]
fn collated_filters_answer_through_the_fallback() {
    let coll = kryptondb_core::collation::parse_collation(Some(&doc! { "locale": "en" }))
        .expect("collation")
        .expect("non-simple locale gives a collator");
    let mut rng = Lcg(0x0DD1_CA7E_0002);
    for _ in 0..300 {
        let d = random_doc(&mut rng);
        let bytes = bson::to_vec(&d).unwrap();
        let filter = random_filter(&mut rng);
        assert_eq!(
            matches_raw_collated(&bytes, &filter, Some(&coll)),
            matches_collated(&d, &filter, Some(&coll)),
            "doc {d}\nfilter {filter}"
        );
    }
}

/// A missing field compares as NULL, and MongoDB's comparison is
/// TYPE-BRACKETED: a null never compares against a number, a string or a
/// date. Probed 8.3.9 on a corpus holding an int, an explicit null and a
/// missing field — `{$gte: null}` and `{$lte: null}` match the missing
/// document, `{$gt: null}` and `{$lt: null}` do not, `{$gte: MinKey}` and
/// `{$gt: MinKey}` match it (null is above MinKey), `{$lt: MaxKey}` and
/// `{$lte: MaxKey}` match it, and NO ordinary bound does.
#[test]
fn a_missing_field_compares_as_null() {
    use bson::Bson;
    let cases: Vec<(Document, Document, bool)> = vec![
        // null bounds: a missing field is null, so it equals null
        (doc! {}, doc! { "a": { "$gte": Bson::Null } }, true),
        (doc! {}, doc! { "a": { "$lte": Bson::Null } }, true),
        (doc! {}, doc! { "a": { "$gt": Bson::Null } }, false),
        (doc! {}, doc! { "a": { "$lt": Bson::Null } }, false),
        // MinKey is below null and MaxKey above it
        (doc! {}, doc! { "a": { "$gte": Bson::MinKey } }, true),
        (doc! {}, doc! { "a": { "$gt": Bson::MinKey } }, true),
        (doc! {}, doc! { "a": { "$lte": Bson::MinKey } }, false),
        (doc! {}, doc! { "a": { "$lt": Bson::MinKey } }, false),
        (doc! {}, doc! { "a": { "$gte": Bson::MaxKey } }, false),
        (doc! {}, doc! { "a": { "$gt": Bson::MaxKey } }, false),
        (doc! {}, doc! { "a": { "$lte": Bson::MaxKey } }, true),
        (doc! {}, doc! { "a": { "$lt": Bson::MaxKey } }, true),
        // type bracketing: a null never compares against another type
        (doc! {}, doc! { "a": { "$gte": 5 } }, false),
        (doc! {}, doc! { "a": { "$lte": 5 } }, false),
        (doc! {}, doc! { "a": { "$gt": 5 } }, false),
        (doc! {}, doc! { "a": { "$lt": 5 } }, false),
        (doc! {}, doc! { "a": { "$gte": "s" } }, false),
        (doc! {}, doc! { "a": { "$lte": "s" } }, false),
        // an EXPLICIT null behaves the same way
        (
            doc! { "a": Bson::Null },
            doc! { "a": { "$gte": Bson::Null } },
            true,
        ),
        (doc! { "a": Bson::Null }, doc! { "a": { "$gte": 5 } }, false),
        (
            doc! { "a": Bson::Null },
            doc! { "a": { "$gte": Bson::MinKey } },
            true,
        ),
        // a present non-null value is unaffected
        (doc! { "a": 5 }, doc! { "a": { "$gte": 5 } }, true),
        (doc! { "a": 5 }, doc! { "a": { "$gte": Bson::Null } }, false),
        (
            doc! { "a": 5 },
            doc! { "a": { "$gte": Bson::MinKey } },
            true,
        ),
    ];
    for (d, filter, expected) in &cases {
        let bytes = bson::to_vec(d).unwrap();
        assert_eq!(
            matches(d, filter),
            *expected,
            "parsed: doc {d} filter {filter}"
        );
        assert_eq!(
            matches_raw(&bytes, filter),
            *expected,
            "byte lane: doc {d} filter {filter}"
        );
    }
}

/// Deterministic corner cases the fuzz might skim past: nullish equality
/// through arrays, missing-field negations, $exists on dotted paths, and
/// multikey array membership.
#[test]
fn corner_cases_agree() {
    let cases: Vec<(Document, Document)> = vec![
        (doc! { "a": null }, doc! { "a": null }),
        (doc! { "a": Bson::Undefined }, doc! { "a": null }),
        (doc! { "a": [1, null] }, doc! { "a": null }),
        (doc! { "a": [1, [2]] }, doc! { "a.0": 1 }),
        (doc! { "a": [[2]] }, doc! { "a": [2] }),
        (doc! { "a": [[2]] }, doc! { "a.0": [2] }),
        (doc! {}, doc! { "a": { "$ne": 1 } }),
        (doc! {}, doc! { "a": { "$nin": [1] } }),
        (doc! {}, doc! { "a": { "$exists": false } }),
        (doc! { "a": 1 }, doc! { "a": { "$exists": true } }),
        (doc! { "a": { "b": null } }, doc! { "a.b": null }),
        (doc! { "a": [null] }, doc! { "a.b": null }),
        (
            doc! { "a": [{ "b": 1 }, { "b": 2 }] },
            doc! { "a.b": { "$in": [2] } },
        ),
        (doc! { "a": [{ "b": [1, 2] }] }, doc! { "a.b": 2 }),
        (doc! { "a": [3, 4] }, doc! { "a": { "$all": [3, 4] } }),
        (doc! { "a": [3, 4] }, doc! { "a": { "$size": 2 } }),
        (doc! { "a": [1, 2] }, doc! { "a.0": { "$lt": 2 } }),
        (doc! { "a": "hi" }, doc! { "a": { "$regex": "^h" } }),
        (doc! { "a": 6 }, doc! { "a": { "$type": "number" } }),
        (doc! { "a": [6] }, doc! { "a.0": { "$bitsAnySet": 2 } }),
        (
            doc! { "a": { "b": { "c": 5 } } },
            doc! { "a.b.c": { "$gte": 5 } },
        ),
        (
            doc! { "a": 1, "b": 2 },
            doc! { "$or": [{ "a": 1 }, { "b": 9 }] },
        ),
        (doc! { "a": 1, "b": 2 }, doc! { "$nor": [{ "a": 1 }] }),
        (doc! { "a": 1, "b": 2 }, doc! { "$not": { "a": 9 } }),
        (doc! { "5": "five" }, doc! { "5": "five" }),
        (doc! { "a": [{ "0": "zero" }] }, doc! { "a.0": "zero" }),
    ];
    for (d, filter) in &cases {
        let bytes = bson::to_vec(d).unwrap();
        assert_eq!(
            matches_raw(&bytes, filter),
            matches(d, filter),
            "doc {d} filter {filter}"
        );
    }
}
