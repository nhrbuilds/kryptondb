//! The compiled expression evaluator must answer exactly what the
//! reference evaluator answers, and it must answer it the same way over a
//! record's BYTES as over a parsed document.
//!
//! The compiled form is a subset of the reference evaluator's language: it
//! declines what it cannot prove equivalent. This suite is the proof: random
//! documents crossed with random expressions are evaluated by BOTH, and the
//! two answers must agree - value for value, error for error - and the raw
//! answer must agree with the parsed one.

use bson::{doc, Bson, Document};
use kryptondb_core::compiled_expr::{CompiledExpr, CompiledExprs};
use kryptondb_core::document::{expr_truthy, matches, matches_raw_compiled};
use kryptondb_core::expression::eval_expression;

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

const FIELDS: &[&str] = &["a", "b", "n", "sub", "arr", "0", "tags"];

fn random_bson(rng: &mut Lcg, depth: usize) -> Bson {
    let t = rng.below(if depth < 2 { 14 } else { 11 });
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
        _ => Bson::Decimal128(bson::Decimal128::from_bytes({
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&rng.next().to_le_bytes());
            b
        })),
    }
}

fn random_doc(rng: &mut Lcg) -> Document {
    let mut d = Document::new();
    for _ in 0..rng.below(6) {
        d.insert(
            FIELDS[rng.below(FIELDS.len() as u64) as usize],
            random_bson(rng, 0),
        );
    }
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
    match rng.below(8) {
        0 => Bson::Int32(rng.below(6) as i32),
        1 => Bson::Int64(rng.below(6) as i64),
        2 => Bson::Double((rng.below(3)) as f64),
        3 => Bson::String(rng.pick(&["s1", "s3", "rust", "db", "zz"]).to_string()),
        4 => Bson::Null,
        5 => Bson::Boolean(rng.below(2) == 1),
        6 => Bson::DateTime(bson::DateTime::from_millis(rng.below(100) as i64)),
        _ => Bson::Int32(2),
    }
}

/// A field path expression, in the shape the reference evaluator reads.
fn random_path(rng: &mut Lcg) -> Bson {
    match rng.below(6) {
        0 => Bson::String(format!("${}", rng.pick(FIELDS))),
        1 => Bson::String(format!("$.{}", rng.pick(FIELDS))),
        2 => Bson::String(format!("$.{}.k", rng.pick(FIELDS))),
        3 => Bson::String(format!("$.{}.deep.x", rng.pick(FIELDS))),
        4 => Bson::String(format!("$.{}.0", rng.pick(FIELDS))),
        _ => Bson::String("$.missing.path".to_string()),
    }
}

/// An expression inside the compiled form's language.
fn random_expr(rng: &mut Lcg, depth: usize) -> Bson {
    let t = rng.below(if depth < 2 { 12 } else { 5 });
    match t {
        0 | 1 => random_path(rng),
        2 => random_scalar(rng),
        3 => Bson::Boolean(rng.below(2) == 1),
        4 => Bson::String(rng.pick(&["plain", "other"]).to_string()),
        5..=8 => {
            let op = rng.pick(&["$eq", "$ne", "$gt", "$gte", "$lt", "$lte"]);
            Bson::Document(doc! {
                op.to_string(): [random_expr(rng, depth + 1), random_expr(rng, depth + 1)]
            })
        }
        9 => {
            let op = rng.pick(&["$add", "$subtract", "$multiply", "$divide", "$mod"]);
            Bson::Document(doc! {
                op.to_string(): [random_expr(rng, depth + 1), random_expr(rng, depth + 1)]
            })
        }
        10 => {
            let op = rng.pick(&["$and", "$or"]);
            let n = rng.below(3) as usize;
            Bson::Document(doc! {
                op.to_string(): (0..n).map(|_| random_expr(rng, depth + 1)).collect::<Vec<Bson>>()
            })
        }
        _ => {
            let mut d = Document::new();
            if rng.below(2) == 1 {
                d.insert("$not", Bson::Array(vec![random_expr(rng, depth + 1)]));
            } else {
                d.insert("$not", random_expr(rng, depth + 1));
            }
            Bson::Document(d)
        }
    }
}

/// What the reference evaluator answered: a value, or an error. The error
/// MESSAGE is not compared (the two lanes word their errors differently);
/// the outcome is.
#[derive(Debug, PartialEq)]
enum Outcome {
    Value(Bson),
    Error,
}

fn outcome(result: Result<Bson, String>) -> Outcome {
    match result {
        Ok(v) => Outcome::Value(v),
        Err(_) => Outcome::Error,
    }
}

/// The compiled evaluator and the reference evaluator must answer the same
/// question the same way, over a parsed document and over the record's
/// bytes.
#[test]
fn the_compiled_evaluator_answers_what_the_reference_evaluator_answers() {
    let mut rng = Lcg(0x5eed_1234);
    let now = bson::DateTime::from_millis(1_700_000_000_000);
    let mut compiled_count = 0usize;
    for _ in 0..4000 {
        let doc = random_doc(&mut rng);
        let expr = random_expr(&mut rng, 0);
        let Some(compiled) = CompiledExpr::compile_at(&expr, now) else {
            continue;
        };
        compiled_count += 1;

        let reference = outcome(eval_expression(&doc, &expr));
        let parsed = outcome(compiled.eval_doc(&doc));
        assert_eq!(
            reference, parsed,
            "compiled and reference disagree on {:?} over {:?}",
            expr, doc
        );

        // The same expression over the record's bytes.
        let raw = bson::to_vec(&doc).expect("the document encodes");
        let over_bytes = outcome(compiled.eval_raw(&raw));
        assert_eq!(
            reference, over_bytes,
            "compiled over bytes and reference disagree on {:?} over {:?}",
            expr, doc
        );
    }
    assert!(
        compiled_count > 500,
        "the corpus must exercise the compiled form, compiled {compiled_count}"
    );
}

/// The byte matcher with the compiled `$expr` must answer exactly what the
/// parsed matcher answers, filter for filter.
#[test]
fn the_byte_matcher_with_a_compiled_expr_answers_what_the_parsed_matcher_answers() {
    let mut rng = Lcg(0xfeed_9999);
    let mut with_expr = 0usize;
    for _ in 0..3000 {
        let doc = random_doc(&mut rng);
        let expr = random_expr(&mut rng, 0);
        let mut filter = Document::new();
        filter.insert("$expr", expr.clone());
        // A second predicate, so the `$expr` is not the filter's only key.
        if rng.below(2) == 1 {
            filter.insert("n", Bson::Int32(rng.below(6) as i32));
        }
        let compiled = CompiledExprs::for_filter(&filter);
        if compiled.is_some() {
            with_expr += 1;
        }
        let raw = bson::to_vec(&doc).expect("the document encodes");
        let over_bytes = matches_raw_compiled(&raw, &filter, None, compiled.as_ref());
        let parsed = matches(&doc, &filter);
        assert_eq!(
            parsed, over_bytes,
            "byte matcher and parsed matcher disagree on {:?} over {:?}",
            filter, doc
        );
    }
    assert!(
        with_expr > 500,
        "the corpus must exercise the compiled form, compiled {with_expr}"
    );
}

/// A `$expr` the compiled form answers must be answered the same way by the
/// compiled form and by the reference evaluator, for the shape the parity
/// profile measures.
#[test]
fn a_compiled_range_expr_agrees_with_the_reference() {
    let doc = doc! { "i": 12i32, "s": "hello" };
    let expr = Bson::Document(doc! { "$gte": ["$i", 10i32] });
    let compiled = CompiledExpr::compile_at(&expr, bson::DateTime::now()).expect("compiles");
    let reference = eval_expression(&doc, &expr).expect("evaluates");
    assert!(expr_truthy(&reference));
    assert!(expr_truthy(&compiled.eval_doc(&doc).expect("evaluates")));
    let raw = bson::to_vec(&doc).expect("encodes");
    assert!(expr_truthy(&compiled.eval_raw(&raw).expect("evaluates")));
}

/// Whether two outcomes are the same answer. A NaN is the same answer as a
/// NaN (the two lanes can produce different NaN payloads), and every other
/// value compares by itself.
fn same_outcome(a: &Outcome, b: &Outcome) -> bool {
    match (a, b) {
        (Outcome::Value(x), Outcome::Value(y)) => match (x, y) {
            (Bson::Double(p), Bson::Double(q)) => (p.is_nan() && q.is_nan()) || p == q,
            _ => x == y,
        },
        (Outcome::Error, Outcome::Error) => true,
        _ => false,
    }
}

/// The numeric fast path of the compiled evaluator must answer exactly what
/// the reference evaluator answers, for every numeric shape and for the
/// operands in either order.
///
/// The fast path decides a comparison between a field's numeric value and a
/// numeric literal on the record's bytes, and it must not drift from the
/// reference evaluator: the values below are the ones the two comparisons
/// can disagree about (a double that is not exactly an integer, a value
/// beyond the exact integer range, a NaN, an infinity, a zero divisor).
#[test]
fn the_numeric_fast_path_agrees_with_the_reference() {
    let values = vec![
        Bson::Int32(0),
        Bson::Int32(-1),
        Bson::Int32(i32::MAX),
        Bson::Int32(i32::MIN),
        Bson::Int64(9_007_199_254_740_993),
        Bson::Int64(-9_007_199_254_740_993),
        Bson::Int64(i64::MAX),
        Bson::Double(0.5),
        Bson::Double(-0.0),
        Bson::Double(f64::NAN),
        Bson::Double(f64::INFINITY),
        Bson::Double(f64::NEG_INFINITY),
        Bson::Double(9007199254740992.0),
        Bson::Double(1e300),
    ];
    let literals = vec![
        Bson::Int32(0),
        Bson::Int32(1),
        Bson::Int32(i32::MAX),
        Bson::Int64(9_007_199_254_740_993),
        Bson::Int64(i64::MAX),
        Bson::Double(0.0),
        Bson::Double(0.5),
        Bson::Double(f64::NAN),
        Bson::Double(f64::INFINITY),
        Bson::Double(1e300),
    ];
    let ops = ["$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$cmp"];
    let arith = ["$add", "$subtract", "$multiply", "$divide", "$mod"];
    let now = bson::DateTime::from_millis(1_700_000_000_000);
    for value in &values {
        for literal in &literals {
            let doc = doc! { "v": value.clone() };
            let raw = bson::to_vec(&doc).expect("encodes");
            for op in ops {
                // The field on the left and the literal on the right, and
                // the other way round.
                for expr in [
                    Bson::Document(doc! { op.to_string(): ["$v", literal.clone()] }),
                    Bson::Document(doc! { op.to_string(): [literal.clone(), "$v"] }),
                ] {
                    let Some(compiled) = CompiledExpr::compile_at(&expr, now) else {
                        continue;
                    };
                    let reference = outcome(eval_expression(&doc, &expr));
                    let over_bytes = outcome(compiled.eval_raw(&raw));
                    assert!(
                        same_outcome(&reference, &over_bytes),
                        "compiled over bytes and reference disagree on {:?} over {:?}: {:?} vs {:?}",
                        expr, doc, reference, over_bytes
                    );
                }
            }
            for op in arith {
                for expr in [
                    Bson::Document(doc! { op.to_string(): ["$v", literal.clone()] }),
                    Bson::Document(doc! { op.to_string(): [literal.clone(), "$v"] }),
                ] {
                    let Some(compiled) = CompiledExpr::compile_at(&expr, now) else {
                        continue;
                    };
                    let reference = outcome(eval_expression(&doc, &expr));
                    let over_bytes = outcome(compiled.eval_raw(&raw));
                    assert!(
                        same_outcome(&reference, &over_bytes),
                        "compiled over bytes and reference disagree on {:?} over {:?}: {:?} vs {:?}",
                        expr, doc, reference, over_bytes
                    );
                }
            }
        }
    }
}
