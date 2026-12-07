//! The trigonometry family, `$sigmoid`, `$indexOfBytes`/`$indexOfCP` and
//! `$replaceOne`, every expectation is a probed mongod 8.3.9 result
//! (probe20.js / probe20b.js), including the error messages and codes.
//!
//! Floating-point references are the literals returned by the probe. Results
//! that depend on platform math can differ by one representable double.
#![allow(clippy::approx_constant)]

use bson::{doc, Bson, Decimal128, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn first_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1 }])
        .unwrap();
    Router::new(e)
}

/// Evaluate `expr` as a projection of one document; returns the raw value.
fn eval(expr: Document) -> Result<Bson, (i32, String)> {
    let expr = Bson::Document(expr);
    let router = router();
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "v": expr } }],
        "$db": "t",
    }));
    if resp.body.get("ok") != Some(&Bson::Double(1.0)) {
        let code = resp
            .body
            .get("code")
            .and_then(|c| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
            .unwrap_or(0) as i32;
        let msg = resp
            .body
            .get("errmsg")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        return Err((code, msg));
    }
    let batch = first_batch(&resp.body);
    Ok(batch
        .first()
        .and_then(|d| d.get("v").cloned())
        .unwrap_or(Bson::Null))
}

fn eval_f64(expr: Document) -> f64 {
    match eval(expr) {
        Ok(Bson::Double(d)) => d,
        Ok(other) => panic!("expected a double, got {other:?}"),
        Err(e) => panic!("expected a double, got error {e:?}"),
    }
}

#[track_caller]
fn assert_within_one_ulp(expr: Document, expected: f64) {
    let actual = eval_f64(expr);
    assert!(
        (expected.next_down()..=expected.next_up()).contains(&actual),
        "expected {expected:?} within one ULP, got {actual:?}"
    );
}

/// A real BSON regex value (bson's `Regex::new` is crate-private).
fn bson_regex(pattern: &str, options: &str) -> Bson {
    let extended = Bson::Document(doc! {
        "$regularExpression": { "pattern": pattern, "options": options }
    });
    bson::from_bson::<Bson>(extended).expect("regex value")
}

fn dec(s: &str) -> Bson {
    Bson::Decimal128(s.parse::<Decimal128>().unwrap())
}

#[test]
fn trig_matches_probed_mongod_values() {
    // probe20: the probed double results.
    assert_eq!(eval_f64(doc! { "$sin": 0.0 }), 0.0);
    assert_eq!(eval_f64(doc! { "$cos": 0.0 }), 1.0);
    assert_eq!(eval_f64(doc! { "$tan": 0.0 }), 0.0);
    assert_within_one_ulp(doc! { "$asin": 1.0 }, 1.5707963267948966);
    assert_within_one_ulp(doc! { "$asin": 0.5 }, 0.5235987755982989);
    assert_eq!(eval_f64(doc! { "$acos": 1.0 }), 0.0);
    assert_within_one_ulp(doc! { "$acos": 0.0 }, 1.5707963267948966);
    assert_within_one_ulp(doc! { "$atan": 1.0 }, 0.7853981633974483);
    assert_within_one_ulp(doc! { "$atan2": [1.0, 1.0] }, 0.7853981633974483);
    assert_within_one_ulp(doc! { "$atan2": [0.0, -1.0] }, 3.141592653589793);
    assert_within_one_ulp(doc! { "$atan2": [-0.0, -1.0] }, -3.141592653589793);
    assert_eq!(eval_f64(doc! { "$sinh": 0.0 }), 0.0);
    assert_eq!(eval_f64(doc! { "$cosh": 0.0 }), 1.0);
    assert_eq!(eval_f64(doc! { "$tanh": 0.0 }), 0.0);
    assert_within_one_ulp(doc! { "$asinh": 1.0 }, 0.881373587019543);
    assert_eq!(eval_f64(doc! { "$acosh": 1.0 }), 0.0);
    assert_within_one_ulp(doc! { "$atanh": 0.5 }, 0.5493061443340549);
    assert_eq!(
        eval_f64(doc! { "$degreesToRadians": 180.0 }),
        3.141592653589793
    );
    assert_eq!(
        eval_f64(doc! { "$radiansToDegrees": std::f64::consts::PI }),
        180.0
    );
    assert_within_one_ulp(doc! { "$sin": 1 }, 0.8414709848078965);
    assert_within_one_ulp(doc! { "$sin": 1i64 }, 0.8414709848078965);
}

#[test]
fn sigmoid_matches_probed_values() {
    assert_eq!(eval_f64(doc! { "$sigmoid": 0.0 }), 0.5);
    assert_within_one_ulp(doc! { "$sigmoid": 1.0 }, 0.7310585786300049);
    assert_within_one_ulp(doc! { "$sigmoid": -1.0 }, 0.2689414213699951);
    assert_eq!(eval_f64(doc! { "$sigmoid": 1000.0 }), 1.0);
    assert_eq!(eval_f64(doc! { "$sigmoid": -1000.0 }), 0.0);
}

#[test]
fn trig_null_and_missing_are_null() {
    assert_eq!(eval(doc! { "$sin": Bson::Null }).unwrap(), Bson::Null);
    assert_eq!(eval(doc! { "$sin": "$nope" }).unwrap(), Bson::Null);
    assert_eq!(eval(doc! { "$sigmoid": Bson::Null }).unwrap(), Bson::Null);
}

#[test]
fn trig_type_errors_use_mongod_message() {
    // probe20: "$sin only supports numeric types, not string" (code 28765).
    let (code, msg) = eval(doc! { "$sin": "abc" }).unwrap_err();
    assert!(
        msg.contains("$sin only supports numeric types, not string"),
        "unexpected message: {msg}"
    );
    assert_eq!(code, 28765);
    // probe20b: `$sigmoid` is mongod's `$multiply` underneath, so the
    // message and the TypeMismatch code (14) are its own (probed 8.3.9 and
    // 9.0.8, 2026-12-08).
    let (code, msg) = eval(doc! { "$sigmoid": "x" }).unwrap_err();
    assert!(
        msg.contains("$multiply only supports numeric types, not string"),
        "unexpected message: {msg}"
    );
    assert_eq!(code, 14);
    let (code, msg) = eval(doc! { "$sigmoid": [1, 2] }).unwrap_err();
    assert!(
        msg.contains("$multiply only supports numeric types, not array"),
        "unexpected message: {msg}"
    );
    assert_eq!(code, 14);
}

#[test]
fn trig_domain_errors_use_mongod_message() {
    // probe20: "cannot apply $asin to 2, value must be in [-1,1]" (50989).
    // The expression is constant, so mongod's optimizer folds it before
    // the pipeline runs and the failure is the optimizer's (probed 8.3.9
    // and 9.0.8).
    let (code, msg) = eval(doc! { "$asin": 2.0 }).unwrap_err();
    assert_eq!(
        msg,
        "Failed to optimize pipeline :: caused by :: cannot apply $asin to 2, value must be in [-1,1]"
    );
    assert_eq!(code, 50989);
    let (_, msg) = eval(doc! { "$acos": -1.5 }).unwrap_err();
    assert!(
        msg.contains("cannot apply $acos to -1.5, value must be in [-1,1]"),
        "unexpected message: {msg}"
    );
    let (_, msg) = eval(doc! { "$atanh": 2.0 }).unwrap_err();
    assert!(
        msg.contains("cannot apply $atanh to 2, value must be in [-1,1]"),
        "unexpected message: {msg}"
    );
    let (_, msg) = eval(doc! { "$acosh": 0.0 }).unwrap_err();
    assert!(
        msg.contains("cannot apply $acosh to 0, value must be in [1,inf]"),
        "unexpected message: {msg}"
    );
    let (_, msg) = eval(doc! { "$sin": f64::INFINITY }).unwrap_err();
    assert!(
        msg.contains("cannot apply $sin to Infinity, value must be in (-inf,inf)"),
        "unexpected message: {msg}"
    );
}

#[test]
fn trig_arity_errors_use_mongod_message() {
    // probe20: "Expression $sin takes exactly 1 arguments. 2 were passed in."
    let (code, msg) = eval(doc! { "$sin": [0.0, 1.0] }).unwrap_err();
    assert!(
        msg.contains("Expression $sin takes exactly 1 arguments. 2 were passed in."),
        "unexpected message: {msg}"
    );
    assert_eq!(code, 16020);
    let (code, msg) = eval(doc! { "$atan2": [1.0] }).unwrap_err();
    assert!(
        msg.contains("Expression $atan2 takes exactly 2 arguments. 1 were passed in."),
        "unexpected message: {msg}"
    );
    assert_eq!(code, 16020);
}

#[test]
fn trig_infinite_results_are_null() {
    // probe20b: sinh(1000) and cosh(1000) overflow to null.
    assert_eq!(eval(doc! { "$sinh": 1000.0 }).unwrap(), Bson::Null);
    assert_eq!(eval(doc! { "$cosh": 1000.0 }).unwrap(), Bson::Null);
    // atanh(±1) is infinite → null on the double path.
    assert_eq!(eval(doc! { "$atanh": 1.0 }).unwrap(), Bson::Null);
    assert_eq!(eval(doc! { "$atanh": -1.0 }).unwrap(), Bson::Null);
}

#[test]
fn trig_on_decimal_returns_decimal() {
    // probe20: a decimal argument yields a decimal result.
    match eval(doc! { "$sin": dec("1") }).unwrap() {
        Bson::Decimal128(d) => {
            // mongod computes in 34-digit decimal precision; kryptondb matches to
            // double precision and rounds the exact binary value.
            let got: f64 = d.to_string().parse().unwrap();
            assert!(
                (got - 0.8414709848078965).abs() < 1e-15,
                "unexpected value {got}"
            );
        }
        other => panic!("expected a decimal, got {other:?}"),
    }
}

#[test]
fn index_of_bytes_matches_probed_values() {
    // probe20
    assert_eq!(
        eval(doc! { "$indexOfBytes": ["hello world", "o"] }).unwrap(),
        Bson::Int32(4)
    );
    assert_eq!(
        eval(doc! { "$indexOfBytes": ["hello world", "o", 5] }).unwrap(),
        Bson::Int32(7)
    );
    assert_eq!(
        eval(doc! { "$indexOfBytes": ["hello world", "xyz"] }).unwrap(),
        Bson::Int32(-1)
    );
    assert_eq!(
        eval(doc! { "$indexOfBytes": [Bson::Null, "x"] }).unwrap(),
        Bson::Null
    );
    assert_eq!(
        eval(doc! { "$indexOfBytes": ["$nope", "x"] }).unwrap(),
        Bson::Null
    );
    assert_eq!(
        eval(doc! { "$indexOfBytes": ["hello", "l", 99] }).unwrap(),
        Bson::Int32(-1)
    );
    assert_eq!(
        eval(doc! { "$indexOfBytes": ["hello", "l", 4, 2] }).unwrap(),
        Bson::Int32(-1)
    );
    assert_eq!(
        eval(doc! { "$indexOfBytes": ["héllo", ""] }).unwrap(),
        Bson::Int32(0)
    );
    // Byte offsets, not code points: the multibyte needle starts at byte 8.
    assert_eq!(
        eval(doc! { "$indexOfBytes": ["héllo wörld", "ö"] }).unwrap(),
        Bson::Int32(8)
    );
    // The code-point variant reports 7 for the same string.
    assert_eq!(
        eval(doc! { "$indexOfCP": ["héllo wörld", "ö"] }).unwrap(),
        Bson::Int32(7)
    );
    assert_eq!(
        eval(doc! { "$indexOfCP": ["héllo", "", 2] }).unwrap(),
        Bson::Int32(2)
    );
}

#[test]
fn index_of_errors_use_mongod_messages() {
    // probe20/20b: the exact mongod error codes and texts.
    let (code, msg) = eval(doc! { "$indexOfBytes": [[1, 2], 2] }).unwrap_err();
    assert_eq!(code, 40091);
    assert!(
        msg.contains("$indexOfBytes requires a string as the first argument, found: array"),
        "unexpected message: {msg}"
    );
    let (code, msg) = eval(doc! { "$indexOfCP": [[1, 2], 2] }).unwrap_err();
    assert_eq!(code, 40093);
    assert!(
        msg.contains("$indexOfCP requires a string as the first argument, found: array"),
        "unexpected message: {msg}"
    );
    let (code, msg) = eval(doc! { "$indexOfBytes": ["x", Bson::Null] }).unwrap_err();
    assert_eq!(code, 40092);
    assert!(
        msg.contains("$indexOfBytes requires a string as the second argument, found: null"),
        "unexpected message: {msg}"
    );
    let (code, _msg) = eval(doc! { "$indexOfCP": ["x", Bson::Null] }).unwrap_err();
    assert_eq!(code, 40094);
    let (code, msg) = eval(doc! { "$indexOfBytes": ["hello", "l", -1] }).unwrap_err();
    assert_eq!(code, 40097);
    assert!(
        msg.contains("$indexOfBytes requires a nonnegative starting index, found: -1"),
        "unexpected message: {msg}"
    );
    let (code, msg) = eval(doc! { "$indexOfBytes": ["hello", "l", 2.5] }).unwrap_err();
    assert_eq!(code, 40096);
    assert!(
        msg.contains("requires an integral starting index"),
        "unexpected message: {msg}"
    );
}

#[test]
fn replace_one_matches_probed_values() {
    // probe20
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "aXbXc", "find": "X", "replacement": "-" } })
            .unwrap(),
        Bson::String("a-bXc".into())
    );
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "abc", "find": "z", "replacement": "-" } }).unwrap(),
        Bson::String("abc".into())
    );
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "", "find": "a", "replacement": "-" } }).unwrap(),
        Bson::String("".into())
    );
    // An empty `find` prepends the replacement (mongod's rule).
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "abc", "find": "", "replacement": "-" } }).unwrap(),
        Bson::String("-abc".into())
    );
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": Bson::Null, "find": "a", "replacement": "-" } })
            .unwrap(),
        Bson::Null
    );
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "abc", "find": Bson::Null, "replacement": "-" } })
            .unwrap(),
        Bson::Null
    );
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "$nope", "find": "a", "replacement": "-" } })
            .unwrap(),
        Bson::Null
    );
    // A regex `find` replaces the first match only. mongod's
    // `ExpressionReplaceOne::_doEval` uses `input.find(find)`, a LITERAL
    // substring search, so a regex `find` is matched as a regex and only
    // the first match is replaced. Probed: /./ on "a.c" => "-.c" (the "a" is
    // replaced), while the *string* "." on "a.c" => "a-c" (the "." is).
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "a.c", "find": bson_regex(".", ""), "replacement": "-" } }).unwrap(),
        Bson::String("-.c".into())
    );
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "a.c", "find": ".", "replacement": "-" } }).unwrap(),
        Bson::String("a-c".into())
    );
    // A regex find keeps capture-group syntax literal: mongod does not
    // expand $1 in the replacement.
    assert_eq!(
        eval(doc! { "$replaceOne": { "input": "a1b2", "find": bson_regex("([0-9])", ""), "replacement": "<$1>" } }).unwrap(),
        Bson::String("a<$1>b2".into())
    );
}

#[test]
fn replace_one_errors_use_mongod_messages() {
    // probe20/20b: the exact mongod codes and texts.
    let (code, msg) =
        eval(doc! { "$replaceOne": { "input": 123, "find": "1", "replacement": "-" } })
            .unwrap_err();
    assert_eq!(code, 10503904);
    assert!(
        msg.contains("$replaceOne requires that 'input' be a string, found: 123"),
        "unexpected message: {msg}"
    );
    let (code, msg) =
        eval(doc! { "$replaceOne": { "input": "abc", "find": 1, "replacement": "-" } })
            .unwrap_err();
    assert_eq!(code, 10503903);
    assert!(
        msg.contains(
            "$replaceOne requires that 'find' be a string or regular expression, found: 1"
        ),
        "unexpected message: {msg}"
    );
    let (code, msg) =
        eval(doc! { "$replaceOne": { "input": "abc", "find": "a", "replacement": 1 } })
            .unwrap_err();
    assert_eq!(code, 10503902);
    assert!(
        msg.contains("$replaceOne requires that 'replacement' be a string, found: 1"),
        "unexpected message: {msg}"
    );
    let (code, msg) = eval(doc! { "$replaceOne": { "input": "abc", "find": "a" } }).unwrap_err();
    assert_eq!(code, 51747);
    assert!(
        msg.contains("$replaceOne requires 'replacement' to be specified"),
        "unexpected message: {msg}"
    );
    let (code, msg) = eval(
        doc! { "$replaceOne": { "input": "abc", "find": "a", "replacement": "-", "junk": 1 } },
    )
    .unwrap_err();
    assert_eq!(code, 51750);
    assert!(
        msg.contains("$replaceOne found an unknown argument: junk"),
        "unexpected message: {msg}"
    );
}
