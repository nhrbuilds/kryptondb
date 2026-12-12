//! Expression operator parity, operator by operator.
//!
//! Expected values transcribe mongod's documented behavior for each operator
//! family: array, object, string, conversion, date, math, set, and the
//! `$$`-variable system. Unknown operators and bad shapes must be errors,
//! never silent values.

use bson::{doc, Bson, Document};
use kryptondb_core::expression::eval_expression;

fn ev(doc: &Document, expr: impl Into<Bson>) -> Bson {
    eval_expression(doc, &expr.into()).unwrap_or_else(|e| panic!("eval failed: {e}"))
}

fn ev_err(doc: &Document, expr: impl Into<Bson>) -> String {
    eval_expression(doc, &expr.into())
        .err()
        .unwrap_or_else(|| panic!("expected an error, got a value"))
}

fn ev_fails(doc: &Document, expr: impl Into<Bson>) -> bool {
    eval_expression(doc, &expr.into()).is_err()
}

#[test]
fn array_operators() {
    let d = doc! { "arr": [3, 1, 2], "n": 5 };
    assert_eq!(ev(&d, doc! { "$isArray": "$arr" }), Bson::Boolean(true));
    assert_eq!(ev(&d, doc! { "$isArray": "$n" }), Bson::Boolean(false));
    assert_eq!(ev(&d, doc! { "$first": "$arr" }), Bson::Int32(3));
    assert_eq!(ev(&d, doc! { "$last": "$arr" }), Bson::Int32(2));
    assert_eq!(
        ev(&d, doc! { "$reverseArray": "$arr" }),
        Bson::Array(vec![Bson::Int32(2), Bson::Int32(1), Bson::Int32(3)])
    );
    // $slice: positive n, negative n, and [skip, n].
    assert_eq!(
        ev(&d, doc! { "$slice": ["$arr", 2] }),
        Bson::Array(vec![Bson::Int32(3), Bson::Int32(1)])
    );
    assert_eq!(
        ev(&d, doc! { "$slice": ["$arr", -2] }),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)])
    );
    assert_eq!(
        ev(&d, doc! { "$slice": ["$arr", 1, 2] }),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)])
    );
    // $indexOfArray: found, absent, with bounds.
    assert_eq!(
        ev(&d, doc! { "$indexOfArray": ["$arr", 1] }),
        Bson::Int32(1)
    );
    assert_eq!(
        ev(&d, doc! { "$indexOfArray": ["$arr", 9] }),
        Bson::Int32(-1)
    );
    assert_eq!(
        ev(&d, doc! { "$indexOfArray": ["$arr", 1, 2] }),
        Bson::Int32(-1)
    );
    // $range with step.
    assert_eq!(
        ev(
            &d,
            doc! { "$range": [Bson::Int32(0), Bson::Int32(5), Bson::Int32(2)] }
        ),
        Bson::Array(vec![Bson::Int32(0), Bson::Int32(2), Bson::Int32(4)])
    );
    assert!(ev_fails(
        &d,
        doc! { "$range": [Bson::Int32(0), Bson::Int32(2), Bson::Int32(0)] }
    ));
    // $concatArrays.
    assert_eq!(
        ev(
            &d,
            doc! { "$concatArrays": [[Bson::Int32(1)], [Bson::Int32(2), Bson::Int32(3)]] }
        ),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2), Bson::Int32(3)])
    );
}

#[test]
fn map_filter_reduce() {
    let d = doc! { "scores": [1, 2, 3], "items": [{"p": 10}, {"p": 20}] };
    // $map with default $$this and a custom `as`.
    assert_eq!(
        ev(
            &d,
            doc! { "$map": { "input": "$scores", "in": { "$multiply": ["$$this", 2] } } }
        ),
        Bson::Array(vec![Bson::Int32(2), Bson::Int32(4), Bson::Int32(6)])
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$map": { "input": "$scores", "as": "s", "in": "$$s" } }
        ),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2), Bson::Int32(3)])
    );
    // $filter with cond and limit.
    assert_eq!(
        ev(
            &d,
            doc! { "$filter": { "input": "$scores", "cond": { "$gt": ["$$this", 1] } } }
        ),
        Bson::Array(vec![Bson::Int32(2), Bson::Int32(3)])
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$filter": { "input": "$scores", "cond": { "$gt": ["$$this", 0] }, "limit": 1 } }
        ),
        Bson::Array(vec![Bson::Int32(1)])
    );
    // $reduce carries $$value across elements.
    assert_eq!(
        ev(
            &d,
            doc! { "$reduce": { "input": "$scores", "initialValue": 0, "in": { "$add": ["$$value", "$$this"] } } }
        ),
        Bson::Int32(6)
    );
}

#[test]
fn set_and_vector_similarity_expressions() {
    let d = doc! { "a": [1, 2], "b": [2, 1, 3] };
    assert_eq!(ev(&d, doc! { "$in": [1, "$b"] }), Bson::Boolean(true));
    assert_eq!(
        ev(&d, doc! { "$setIsSubset": ["$a", "$b"] }),
        Bson::Boolean(true)
    );
    assert_eq!(
        ev(&d, doc! { "$setIsSubset": [[1, 2], [[1, 2]]] }),
        Bson::Boolean(false)
    );
    let rand = ev(&d, doc! { "$rand": {} }).as_f64().unwrap();
    assert!((0.0..1.0).contains(&rand));
    assert_eq!(
        ev(&d, doc! { "$similarityCosine": [[1, 0], [0, 1]] }),
        Bson::Double(0.0)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$similarityDotProduct": { "vectors": [[1, 2], [3, 4]], "score": true } }
        ),
        Bson::Double(6.0)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$similarityEuclidean": { "vectors": [[1, 2], [4, 6]], "score": true } }
        ),
        Bson::Double(1.0 / 6.0)
    );
    let left = bson::binary::Binary::from(&bson::binary::Vector::Float32(vec![1.0, 2.0]));
    let right = bson::binary::Binary::from(&bson::binary::Vector::Int8(vec![3, 4]));
    assert_eq!(
        ev(
            &d,
            doc! { "$similarityDotProduct": [Bson::Binary(left), Bson::Binary(right)] }
        ),
        Bson::Double(11.0)
    );
    assert!(ev_fails(&d, doc! { "$similarityCosine": [[1], [1, 2]] }));
}

#[test]
fn object_operators() {
    let d = doc! { "x": 1, "a": {"x": 1, "y": 2}, "b": {"y": 3, "z": 4} };
    // $mergeObjects: later wins.
    assert_eq!(
        ev(&d, doc! { "$mergeObjects": ["$a", "$b"] }),
        Bson::Document(doc! { "x": 1, "y": 3, "z": 4 })
    );
    // $objectToArray / $arrayToObject round-trip.
    let pairs = ev(&d, doc! { "$objectToArray": "$a" });
    assert_eq!(
        pairs,
        Bson::Array(vec![
            Bson::Document(doc! { "k": "x", "v": 1 }),
            Bson::Document(doc! { "k": "y", "v": 2 }),
        ])
    );
    assert_eq!(
        ev(&d, doc! { "$arrayToObject": pairs }),
        Bson::Document(doc! { "x": 1, "y": 2 })
    );
    // $getField shorthand and document form.
    assert_eq!(ev(&d, doc! { "$getField": "x" }), Bson::Int32(1));
    assert_eq!(
        ev(&d, doc! { "$getField": { "field": "y", "input": "$b" } }),
        Bson::Int32(3)
    );
    // $setField / $unsetField.
    assert_eq!(
        ev(
            &d,
            doc! { "$setField": { "field": "z", "input": "$a", "value": 9 } }
        ),
        Bson::Document(doc! { "x": 1, "y": 2, "z": 9 })
    );
    assert_eq!(
        ev(&d, doc! { "$unsetField": { "field": "x", "input": "$a" } }),
        Bson::Document(doc! { "y": 2 })
    );
}

#[test]
fn string_operators() {
    let d = doc! { "s": "Hello World", "csv": "a,b,c" };
    assert_eq!(ev(&d, doc! { "$strLenBytes": "$s" }), Bson::Int32(11));
    assert_eq!(
        ev(&d, doc! { "$split": ["$csv", ","] }),
        Bson::Array(vec![
            Bson::String("a".into()),
            Bson::String("b".into()),
            Bson::String("c".into())
        ])
    );
    assert_eq!(
        ev(&d, doc! { "$strcasecmp": ["abc", "ABD"] }),
        Bson::Int32(-1)
    );
    assert_eq!(
        ev(&d, doc! { "$substr": ["$s", 6, 5] }),
        Bson::String("World".into())
    );
    assert_eq!(
        ev(&d, doc! { "$substrCP": ["$s", 0, 5] }),
        Bson::String("Hello".into())
    );
    // $replaceAll.
    assert_eq!(
        ev(
            &d,
            doc! { "$replaceAll": { "input": "a-b-a", "find": "-", "replacement": "+" } }
        ),
        Bson::String("a+b+a".into())
    );
    // Trim family: doc form, default whitespace and explicit chars.
    assert_eq!(
        ev(&d, doc! { "$trim": { "input": "  hi  " } }),
        Bson::String("hi".into())
    );
    assert_eq!(
        ev(&d, doc! { "$trim": { "input": "xxhixx", "chars": "x" } }),
        Bson::String("hi".into())
    );
    assert_eq!(
        ev(&d, doc! { "$ltrim": { "input": "xxhi", "chars": "x" } }),
        Bson::String("hi".into())
    );
    assert_eq!(
        ev(&d, doc! { "$rtrim": { "input": "hixx", "chars": "x" } }),
        Bson::String("hi".into())
    );
    // $regexMatch / $regexFind / $regexFindAll.
    assert_eq!(
        ev(
            &d,
            doc! { "$regexMatch": { "input": "$s", "regex": "wor.d", "options": "i" } }
        ),
        Bson::Boolean(true)
    );
    let found = ev(
        &d,
        doc! { "$regexFind": { "input": "$s", "regex": "W(o)rld" } },
    );
    assert_eq!(
        found,
        Bson::Document(doc! {
            "match": "World",
            "idx": 6,
            "captures": Bson::Array(vec![Bson::String("o".into())]),
        })
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$regexFindAll": { "input": "aa", "regex": "a" } }
        )
        .as_array()
        .unwrap()
        .len(),
        2
    );
    // Unknown regex flag is an error, not a silent false.
    assert!(ev_fails(
        &d,
        doc! { "$regexMatch": { "input": "$s", "regex": "a", "options": "q" } }
    ));
}

#[test]
fn conversion_operators() {
    let d = doc! { "n": 42, "s": "7", "f": 3.9, "t": true };
    assert_eq!(ev(&d, doc! { "$toLong": "$n" }), Bson::Int64(42));
    assert_eq!(ev(&d, doc! { "$toInt": "$f" }), Bson::Int32(3));
    // $toInt errors on out-of-range instead of truncating.
    assert!(ev_fails(&d, doc! { "$toInt": Bson::Int64(5_000_000_000) }));
    // $convert with onError and onNull.
    assert_eq!(
        ev(
            &d,
            doc! { "$convert": { "input": "$s", "to": "int", "onError": -1 } }
        ),
        Bson::Int32(7)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$convert": { "input": "not a number", "to": "int", "onError": "bad" } }
        ),
        Bson::String("bad".into())
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$convert": { "input": Bson::Null, "to": "int", "onNull": 0 } }
        ),
        Bson::Int32(0)
    );
    // $toObjectId from hex.
    let oid = bson::oid::ObjectId::new();
    assert_eq!(
        ev(&d, doc! { "$toObjectId": oid.to_hex() }),
        Bson::ObjectId(oid)
    );
    // $toDate from millis and from an ISO string.
    assert_eq!(
        ev(&d, doc! { "$toDate": Bson::Int64(0) }),
        Bson::DateTime(bson::DateTime::from_millis(0))
    );
    assert_eq!(
        ev(&d, doc! { "$toDate": "2026-01-02T03:04:05Z" }),
        Bson::DateTime(bson::DateTime::parse_rfc3339_str("2026-01-02T03:04:05Z").unwrap())
    );
}

#[test]
fn date_operators_utc() {
    let d = doc! {};
    // 2026-03-15T10:20:30.456Z, a Sunday.
    let date =
        Bson::DateTime(bson::DateTime::parse_rfc3339_str("2026-03-15T10:20:30.456Z").unwrap());
    let parts = doc! { "date": date.clone() };
    assert_eq!(ev(&d, doc! { "$year": parts.clone() }), Bson::Int32(2026));
    assert_eq!(ev(&d, doc! { "$month": parts.clone() }), Bson::Int32(3));
    assert_eq!(
        ev(&d, doc! { "$dayOfMonth": parts.clone() }),
        Bson::Int32(15)
    );
    assert_eq!(ev(&d, doc! { "$hour": parts.clone() }), Bson::Int32(10));
    assert_eq!(ev(&d, doc! { "$minute": parts.clone() }), Bson::Int32(20));
    assert_eq!(ev(&d, doc! { "$second": parts.clone() }), Bson::Int32(30));
    assert_eq!(
        ev(&d, doc! { "$millisecond": parts.clone() }),
        Bson::Int32(456)
    );
    // $dayOfWeek: 1 = Sunday; 2026-03-15 is a Sunday.
    assert_eq!(ev(&d, doc! { "$dayOfWeek": parts.clone() }), Bson::Int32(1));
    assert_eq!(
        ev(&d, doc! { "$dayOfYear": parts.clone() }),
        Bson::Int32(74)
    );
    // $dateToString with the documented format specifiers.
    assert_eq!(
        ev(
            &d,
            doc! { "$dateToString": { "date": date.clone(), "format": "%Y-%m-%dT%H:%M:%S.%LZ" } }
        ),
        Bson::String("2026-03-15T10:20:30.456Z".into())
    );
    // $dateAdd / $dateSubtract.
    let plus = ev(
        &d,
        doc! { "$dateAdd": { "startDate": date.clone(), "unit": "day", "amount": 3 } },
    );
    let expected = bson::DateTime::parse_rfc3339_str("2026-03-18T10:20:30.456Z").unwrap();
    assert_eq!(plus, Bson::DateTime(expected));
    let minus = ev(
        &d,
        doc! { "$dateSubtract": { "startDate": date.clone(), "unit": "hour", "amount": 10 } },
    );
    let expected = bson::DateTime::parse_rfc3339_str("2026-03-15T00:20:30.456Z").unwrap();
    assert_eq!(minus, Bson::DateTime(expected));
    // Month arithmetic crosses year boundaries correctly.
    let jan31 = Bson::DateTime(bson::DateTime::parse_rfc3339_str("2026-01-31T00:00:00Z").unwrap());
    let feb = ev(
        &d,
        doc! { "$dateAdd": { "startDate": jan31, "unit": "month", "amount": 1 } },
    );
    assert_eq!(
        feb,
        Bson::DateTime(bson::DateTime::parse_rfc3339_str("2026-02-28T00:00:00Z").unwrap())
    );
    // $dateDiff counts unit boundaries.
    let diff = ev(
        &d,
        doc! { "$dateDiff": {
            "startDate": Bson::DateTime(bson::DateTime::parse_rfc3339_str("2026-01-31T00:00:00Z").unwrap()),
            "endDate": Bson::DateTime(bson::DateTime::parse_rfc3339_str("2026-03-01T00:00:00Z").unwrap()),
            "unit": "month",
        } },
    );
    assert_eq!(diff, Bson::Int64(1));
    // $dateTrunc to the hour and to the month.
    let trunc_hour = ev(
        &d,
        doc! { "$dateTrunc": { "date": date.clone(), "unit": "hour" } },
    );
    assert_eq!(
        trunc_hour,
        Bson::DateTime(bson::DateTime::parse_rfc3339_str("2026-03-15T10:00:00Z").unwrap())
    );
    let trunc_month = ev(
        &d,
        doc! { "$dateTrunc": { "date": date.clone(), "unit": "month" } },
    );
    assert_eq!(
        trunc_month,
        Bson::DateTime(bson::DateTime::parse_rfc3339_str("2026-03-01T00:00:00Z").unwrap())
    );
    // $dateToParts round-trips through $dateFromParts.
    let parts_doc = ev(&d, doc! { "$dateToParts": { "date": date.clone() } });
    let rebuilt = ev(&d, doc! { "$dateFromParts": parts_doc });
    assert_eq!(rebuilt, date);
}

#[test]
fn math_and_set_operators() {
    let d = doc! { "a": [1, 2, 3], "b": [3, 4] };
    assert_eq!(
        ev(&d, doc! { "$pow": [Bson::Int32(2), Bson::Int32(10)] }),
        Bson::Double(1024.0)
    );
    assert_eq!(ev(&d, doc! { "$exp": Bson::Int32(0) }), Bson::Double(1.0));
    assert_eq!(ev(&d, doc! { "$ln": Bson::Int32(1) }), Bson::Double(0.0));
    assert_eq!(
        ev(&d, doc! { "$log": [Bson::Int32(8), Bson::Int32(2)] }),
        Bson::Double(3.0)
    );
    assert_eq!(
        ev(&d, doc! { "$log10": Bson::Int32(100) }),
        Bson::Double(2.0)
    );
    assert_eq!(
        ev(&d, doc! { "$trunc": [Bson::Double(1.999), Bson::Int32(1)] }),
        Bson::Double(1.9)
    );
    // Bitwise.
    assert_eq!(
        ev(&d, doc! { "$bitAnd": [Bson::Int32(12), Bson::Int32(10)] }),
        Bson::Int32(8)
    );
    assert_eq!(
        ev(&d, doc! { "$bitOr": [Bson::Int32(12), Bson::Int32(10)] }),
        Bson::Int32(14)
    );
    assert_eq!(
        ev(&d, doc! { "$bitXor": [Bson::Int32(12), Bson::Int32(10)] }),
        Bson::Int32(6)
    );
    assert_eq!(ev(&d, doc! { "$bitNot": Bson::Int32(0) }), Bson::Int32(-1));
    // Sets.
    assert_eq!(
        ev(&d, doc! { "$setUnion": ["$a", "$b"] }),
        Bson::Array(vec![
            Bson::Int32(1),
            Bson::Int32(2),
            Bson::Int32(3),
            Bson::Int32(4)
        ])
    );
    assert_eq!(
        ev(&d, doc! { "$setIntersection": ["$a", "$b"] }),
        Bson::Array(vec![Bson::Int32(3)])
    );
    assert_eq!(
        ev(&d, doc! { "$setDifference": ["$a", "$b"] }),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)])
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$setEquals": ["$a", [Bson::Int32(3), Bson::Int32(2), Bson::Int32(1)]] }
        ),
        Bson::Boolean(true)
    );
    // Null operand propagates, like mongod.
    assert_eq!(ev(&d, doc! { "$setUnion": ["$a", Bson::Null] }), Bson::Null);
    // $allElementsTrue / $anyElementTrue: exactly one array argument.
    assert_eq!(
        ev(
            &d,
            doc! { "$allElementsTrue": [[Bson::Int32(1), Bson::Boolean(true)]] }
        ),
        Bson::Boolean(true)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$anyElementTrue": [[Bson::Int32(0), Bson::Boolean(false)]] }
        ),
        Bson::Boolean(false)
    );
    assert!(ev_fails(&d, doc! { "$allElementsTrue": [Bson::Int32(1)] }));
}

#[test]
fn variables_and_let() {
    let d = doc! { "user": { "name": "ana" } };
    assert_eq!(
        ev(&d, doc! { "$literal": "$$notEvaluated" }),
        Bson::String("$$notEvaluated".into())
    );
    assert_eq!(
        ev(&d, Bson::String("$$ROOT.user.name".into())),
        Bson::String("ana".into())
    );
    assert_eq!(
        ev(&d, Bson::String("$$CURRENT.user.name".into())),
        Bson::String("ana".into())
    );
    // $NOW is a date; $type sees it.
    assert_eq!(
        ev(&d, doc! { "$type": Bson::String("$$NOW".into()) }),
        Bson::String("date".into())
    );
    // Undefined variables are errors.
    assert_eq!(
        ev_err(&d, Bson::String("$$undefinedVar".into())),
        "Use of undefined variable: undefinedVar"
    );
    // $let binds and shadows.
    assert_eq!(
        ev(
            &d,
            doc! { "$let": { "vars": { "x": 5 }, "in": { "$add": ["$$x", 1] } } }
        ),
        Bson::Int32(6)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$let": { "vars": { "user": "$user" }, "in": "$$user.name" } }
        ),
        Bson::String("ana".into())
    );
}

#[test]
fn zip_and_n_selectors() {
    let d = doc! { "a": [1, 2, 3], "b": [4, 5] };
    // $zip truncates to the shortest by default.
    assert_eq!(
        ev(&d, doc! { "$zip": { "inputs": ["$a", "$b"] } }),
        Bson::Array(vec![
            Bson::Array(vec![Bson::Int32(1), Bson::Int32(4)]),
            Bson::Array(vec![Bson::Int32(2), Bson::Int32(5)]),
        ])
    );
    // useLongestLength with defaults.
    assert_eq!(
        ev(
            &d,
            doc! { "$zip": { "inputs": ["$a", "$b"], "useLongestLength": true, "defaults": [Bson::Int32(0), Bson::Int32(9)] } }
        ),
        Bson::Array(vec![
            Bson::Array(vec![Bson::Int32(1), Bson::Int32(4)]),
            Bson::Array(vec![Bson::Int32(2), Bson::Int32(5)]),
            Bson::Array(vec![Bson::Int32(3), Bson::Int32(9)]),
        ])
    );
    // $firstN/$lastN preserve order; $maxN/$minN sort.
    assert_eq!(
        ev(&d, doc! { "$firstN": { "input": "$a", "n": 2 } }),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)])
    );
    assert_eq!(
        ev(&d, doc! { "$lastN": { "input": "$a", "n": 2 } }),
        Bson::Array(vec![Bson::Int32(2), Bson::Int32(3)])
    );
    assert_eq!(
        ev(&d, doc! { "$maxN": { "input": "$a", "n": 2 } }),
        Bson::Array(vec![Bson::Int32(3), Bson::Int32(2)])
    );
    assert_eq!(
        ev(&d, doc! { "$minN": { "input": "$a", "n": 2 } }),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)])
    );
}

#[test]
fn remove_marker_and_unknown_ops() {
    let d = doc! { "x": 1 };
    // $$REMOVE is stripped from document literals, the field disappears.
    assert_eq!(
        ev(
            &d,
            doc! { "keep": "$x", "drop": Bson::String("$$REMOVE".into()) }
        ),
        Bson::Document(doc! { "keep": 1 })
    );
    // Unknown operators stay errors with the same message shape.
    assert_eq!(
        ev_err(&d, doc! { "$definitelyNotAnOp": 1 }),
        "unknown operator: $definitelyNotAnOp"
    );
    // Truthiness follows mongod: empty string/array are truthy; 0/null are not.
    assert_eq!(
        ev(&d, doc! { "$cond": ["", "t", "f"] }),
        Bson::String("t".into())
    );
    assert_eq!(
        ev(&d, doc! { "$cond": [0, "t", "f"] }),
        Bson::String("f".into())
    );
    // $ifNull is variadic in mongod 5.0+.
    assert_eq!(
        ev(&d, doc! { "$ifNull": [Bson::Null, Bson::Null, "third"] }),
        Bson::String("third".into())
    );
    // $sortArray on primitives and by field.
    assert_eq!(
        ev(
            &d,
            doc! { "$sortArray": { "input": [Bson::Int32(3), Bson::Int32(1)], "sortBy": Bson::Int32(1) } }
        ),
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(3)])
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$sortArray": { "input": [{"k": 2}, {"k": 1}], "sortBy": doc! { "k": -1 } } }
        ),
        Bson::Array(vec![
            Bson::Document(doc! { "k": 2 }),
            Bson::Document(doc! { "k": 1 }),
        ])
    );
}

#[test]
fn mongodb_83_conversions_ejson_and_array_indices() {
    let d = doc! {};
    let dec = |s: &str| Bson::Decimal128(s.parse().unwrap());
    let uuid = Bson::Binary(bson::Binary {
        subtype: bson::spec::BinarySubtype::Uuid,
        bytes: (0u8..16).collect(),
    });

    // $toDecimal: strings, ints, bools, and null.
    assert_eq!(ev(&d, doc! { "$toDecimal": "1.5" }), dec("1.5"));
    assert_eq!(ev(&d, doc! { "$toDecimal": 3 }), dec("3"));
    assert_eq!(ev(&d, doc! { "$toDecimal": true }), dec("1"));
    assert_eq!(ev(&d, doc! { "$toDecimal": "$missing" }), Bson::Null);

    // $subtype returns the numeric subtype; non-binary input errors.
    assert_eq!(ev(&d, doc! { "$subtype": uuid.clone() }), Bson::Int32(4));
    assert!(ev_err(&d, doc! { "$subtype": "x" }).contains("does not have a subtype"));

    // $convert `base`: string<->integer in radix 2/8/10/16.
    assert_eq!(
        ev(
            &d,
            doc! { "$convert": { "input": "FF", "to": "int", "base": 16 } }
        ),
        Bson::Int32(255)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$convert": { "input": -5, "to": "string", "base": 2 } }
        ),
        Bson::String("-101".into())
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$convert": { "input": true, "to": "string", "base": 10 } }
        ),
        Bson::String("true".into())
    );
    assert!(ev_err(
        &d,
        doc! { "$convert": { "input": "11", "to": "int", "base": 3 } }
    )
    .contains("not a valid base"));

    // $serializeEJSON defaults to relaxed; canonical wraps typed scalars.
    assert_eq!(
        ev(
            &d,
            doc! { "$serializeEJSON": { "input": { "a": 1, "b": 2.5, "c": true } } }
        ),
        Bson::Document(doc! { "a": 1, "b": 2.5, "c": true })
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$serializeEJSON": { "input": { "a": 1, "b": 2.5 }, "relaxed": false } }
        ),
        Bson::Document(doc! {
            "a": { "$numberInt": "1" },
            "b": { "$numberDouble": "2.5" },
        })
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$serializeEJSON": {
                "input": Bson::DateTime(bson::DateTime::from_millis(1000)),
                "relaxed": false,
            } }
        ),
        Bson::Document(doc! { "$date": { "$numberLong": "1000" } })
    );
    assert_eq!(
        ev(&d, doc! { "$serializeEJSON": { "input": uuid.clone() } }),
        Bson::Document(doc! { "$uuid": "00010203-0405-0607-0809-0a0b0c0d0e0f" })
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$serializeEJSON": {
                "input": Bson::Binary(bson::Binary {
                    subtype: bson::spec::BinarySubtype::Generic,
                    bytes: vec![1, 2],
                })
            } }
        ),
        Bson::Document(doc! {
            "$binary": { "base64": "AQI=", "subType": "0" }
        })
    );
    assert_eq!(
        ev(&d, doc! { "$serializeEJSON": { "input": Bson::MinKey } }),
        Bson::Document(doc! { "$minKey": 1 })
    );

    // $deserializeEJSON turns wrapper documents back into BSON.
    assert_eq!(
        ev(
            &d,
            doc! { "$deserializeEJSON": { "input": { "$literal": {
                "a": { "$numberInt": "1" },
                "b": { "$numberLong": "2" },
                "c": { "$uuid": "00010203-0405-0607-0809-0a0b0c0d0e0f" },
                "d": { "$date": { "$numberLong": "1000" } },
                "e": { "$binary": { "base64": "AQI=", "subType": "0" } },
                "f": { "$timestamp": { "t": 5, "i": 6 } },
            } } } }
        ),
        Bson::Document(doc! {
            "a": 1_i32,
            "b": 2_i64,
            "c": uuid,
            "d": Bson::DateTime(bson::DateTime::from_millis(1000)),
            "e": Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::Generic,
                bytes: vec![1, 2],
            }),
            "f": Bson::Timestamp(bson::Timestamp { time: 5, increment: 6 }),
        })
    );

    // $toString covers every 8.3 type, not just scalars.
    assert_eq!(
        ev(&d, doc! { "$toString": { "a": 1 } }),
        Bson::String("{\"a\":1}".into())
    );
    assert_eq!(
        ev(&d, doc! { "$toString": { "$literal": [1, "x"] } }),
        Bson::String("[1,\"x\"]".into())
    );
    assert_eq!(
        ev(&d, doc! { "$toString": Bson::MinKey }),
        Bson::String("MinKey".into())
    );

    // `arrayIndexAs` and the built-in `$$IDX` bind the Int32 index.
    assert_eq!(
        ev(
            &d,
            doc! { "$map": { "input": [10, 20], "as": "x", "arrayIndexAs": "i", "in": ["$$i", "$$IDX", "$$x"] } }
        ),
        Bson::Array(vec![
            Bson::Array(vec![Bson::Int32(0), Bson::Int32(0), Bson::Int32(10)]),
            Bson::Array(vec![Bson::Int32(1), Bson::Int32(1), Bson::Int32(20)]),
        ])
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$filter": { "input": [1, 2, 3], "as": "x", "cond": { "$eq": ["$$IDX", 1] } } }
        ),
        Bson::Array(vec![Bson::Int32(2)])
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$reduce": {
                "input": [1, 2],
                "initialValue": [],
                "arrayIndexAs": "i",
                "in": { "$concatArrays": ["$$value", [["$$i", "$$this"]]] },
            } }
        ),
        Bson::Array(vec![
            Bson::Array(vec![Bson::Int32(0), Bson::Int32(1)]),
            Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)]),
        ])
    );
    // Empty `arrayIndexAs` is rejected, like mongod.
    assert!(ev_fails(
        &d,
        doc! { "$map": { "input": [1], "as": "x", "arrayIndexAs": "", "in": 1 } }
    ));
}

#[test]
fn literal_keeps_dollar_prefixed_documents() {
    let d = doc! {};
    assert_eq!(
        ev(&d, doc! { "$literal": { "$numberInt": "1" } }),
        Bson::Document(doc! { "$numberInt": "1" })
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$literal": { "$binary": { "base64": "AQI=", "subType": "0" } } }
        ),
        Bson::Document(doc! { "$binary": { "base64": "AQI=", "subType": "0" } })
    );
}

/// The rounding family, transcribed from live mongod 9.0.9 probes
/// (probe44b–g): half-to-even ties, type preservation, exact-decimal
/// double math, the place argument's validation, and $abs's promotions.
#[test]
fn round_family_matches_mongod() {
    let d = doc! { "s": "str", "n": 2.5 };

    // Ties round half-to-even, and the result keeps the input's type.
    assert_eq!(ev(&d, doc! { "$round": 2.5 }), Bson::Double(2.0));
    assert_eq!(ev(&d, doc! { "$round": 3.5 }), Bson::Double(4.0));
    assert_eq!(ev(&d, doc! { "$round": -2.5 }), Bson::Double(-2.0));
    assert_eq!(
        ev(&d, doc! { "$round": doc! { "$literal": 7 } }),
        Bson::Int32(7)
    );
    assert_eq!(ev(&d, doc! { "$round": Bson::Int64(7) }), Bson::Int64(7));
    // Doubles go through their exact decimal expansion: 0.35 is really
    // 0.349999..., so place-1 rounding gives 0.3, and 0.45 (0.4500...0111)
    // gives 0.5.
    assert_eq!(ev(&d, doc! { "$round": [0.35, 1] }), Bson::Double(0.3));
    assert_eq!(ev(&d, doc! { "$round": [0.45, 1] }), Bson::Double(0.5));
    assert_eq!(
        ev(&d, doc! { "$round": [1234.5678, 2] }),
        Bson::Double(1234.57)
    );

    // Integers with a place scale through decimal and keep their type;
    // overflow past the integer's range is mongod's 51080.
    assert_eq!(
        ev(&d, doc! { "$round": [Bson::Int64(123_456_789), -3] }),
        Bson::Int64(123_457_000)
    );
    assert_eq!(ev(&d, doc! { "$round": [1250, -3] }), Bson::Int32(1000));
    assert!(ev_err(&d, doc! { "$round": [Bson::Int64(i64::MAX), -3] })
        .contains("invalid conversion from Decimal128 result in $round"));

    // place validation precedes the value; the range is [-20, 100] with
    // both ends legal (probed).
    assert!(ev_err(&d, doc! { "$round": [1.5, -21] })
        .contains("cannot apply $round with precision value -21 value must be in [-20, 100]"));
    assert_eq!(ev(&d, doc! { "$round": [1.5, 100] }), Bson::Double(1.5));
    assert!(ev_err(&d, doc! { "$round": [1.5, 2.5] })
        .contains("precision argument to  $round must be a integral value"));
    assert!(ev_err(&d, doc! { "$round": [1.5, "x"] })
        .contains("can't convert from BSON type string to long"));
    assert_eq!(ev(&d, doc! { "$round": [1.5, Bson::Null] }), Bson::Null);
    assert_eq!(
        ev_err(&d, doc! { "$round": [1.5, 2, 3] }),
        "Expression $round takes at least 1 arguments, and at most 2, but 3 were passed in."
    );

    // null/missing → null; NaN and ±Infinity flow through as doubles.
    assert_eq!(ev(&d, doc! { "$round": Bson::Null }), Bson::Null);
    assert_eq!(ev(&d, doc! { "$round": "$nope" }), Bson::Null);
    assert!(matches!(ev(&d, doc! { "$round": f64::NAN }), Bson::Double(f) if f.is_nan()));
    assert!(matches!(ev(&d, doc! { "$round": f64::INFINITY }), Bson::Double(f) if f.is_infinite()));
    assert!(ev_err(&d, doc! { "$round": "$s" })
        .contains("$round only supports numeric types, not string"));

    // $floor/$ceil take no place argument and run plain f64 math on
    // doubles, floor of 1e300 is 1e300, not NaN.
    assert_eq!(ev(&d, doc! { "$floor": 2.5 }), Bson::Double(2.0));
    assert_eq!(
        ev(&d, doc! { "$floor": doc! { "$literal": 7 } }),
        Bson::Int32(7)
    );
    assert_eq!(ev(&d, doc! { "$floor": 1e300 }), Bson::Double(1e300));
    assert_eq!(ev(&d, doc! { "$ceil": -2.5 }), Bson::Double(-2.0));
    assert!(ev_err(&d, doc! { "$floor": [1.5, 2] })
        .contains("Expression $floor takes exactly 1 arguments. 2 were passed in."));
    // On Decimal128 they quantize, and oversized values yield Decimal NaN
    // (probed: floor of NumberDecimal("1e34") is NaN).
    // NumberDecimal("1e34"): floor quantizes past the 34-digit coefficient
    // and mongod yields Decimal NaN (probed).
    let dec_1e34 = Bson::Decimal128(
        kryptondb_core::dec128::encode(&kryptondb_core::dec128::Dec128 {
            neg: false,
            nan: false,
            inf: false,
            coeff: 1,
            exp: 34,
        })
        .unwrap(),
    );
    let dec_nan = ev(&d, doc! { "$floor": dec_1e34 });
    let Bson::Decimal128(bytes) = dec_nan else {
        panic!("expected a decimal, got {dec_nan:?}")
    };
    assert!(kryptondb_core::dec128::decode(&bytes).nan, "{dec_nan:?}");

    // $trunc keeps mongod's decimal Infinity and the unchanged fallback.
    assert_eq!(ev(&d, doc! { "$trunc": -2.7 }), Bson::Double(-2.0));
    assert_eq!(
        ev(&d, doc! { "$trunc": [1234.5678, 2] }),
        Bson::Double(1234.56)
    );

    // $abs: Int32 min promotes to Long, Int64 min is mongod's 28680, and
    // double NaN/Infinity flow through.
    assert_eq!(
        ev(&d, doc! { "$abs": doc! { "$literal": i32::MIN } }),
        Bson::Int64(2_147_483_648)
    );
    assert_eq!(
        ev_err(&d, doc! { "$abs": Bson::Int64(i64::MIN) }),
        "can't take $abs of long long min"
    );
    assert_eq!(ev(&d, doc! { "$abs": -5.0 }), Bson::Double(5.0));
    assert!(matches!(ev(&d, doc! { "$abs": f64::NAN }), Bson::Double(f) if f.is_nan()));
}

/// The arithmetic family's exact type ladder and overflow rules, transcribed
/// from live mongod 9.0.9 probes (probe55):
///
///  - `$add` keeps one long lane that decides its type at the end (Int32
///    while it fits, then Long, then Double),
///  - `$multiply` keeps the exact product while it fits a long long, with a
///    parallel double product that takes over on overflow,
///  - `$divide` is ALWAYS a double (except a decimal division),
///  - `$mod` keeps the int/long/double lane of its operands.
#[test]
fn arithmetic_family_matches_mongod() {
    let d = doc! { "s": "str", "n": 2.5 };
    let lmax = Bson::Int64(i64::MAX);
    let lmin = Bson::Int64(i64::MIN);

    // $add: the int lane stays an int while it fits, becomes a long, and
    // only then a double.
    assert_eq!(ev(&d, doc! { "$add": [1, 2] }), Bson::Int32(3));
    assert_eq!(
        ev(&d, doc! { "$add": [2147483647_i32, 1_i32] }),
        Bson::Int64(2147483648)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$add": [2147483647_i32, 2147483647_i32, 2147483647_i32] }
        ),
        Bson::Int64(6442450941)
    );
    assert_eq!(
        ev(&d, doc! { "$add": [lmax.clone(), 1_i32] }),
        Bson::Double(9223372036854776000.0)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$add": [lmax.clone(), lmax.clone(), lmax.clone()] }
        ),
        Bson::Double(27670116110564327000.0)
    );
    assert_eq!(
        ev(&d, doc! { "$add": [lmin.clone(), -1_i32] }),
        Bson::Double(-9223372036854776000.0)
    );
    // The long lane is a single accumulator: the type is decided at the
    // end, not after every operand.
    assert_eq!(
        ev(&d, doc! { "$add": [2147483647_i32, 1_i32, -1_i32] }),
        Bson::Int32(2147483647)
    );

    // $multiply: the exact product while it fits, the double product when
    // it does not.
    assert_eq!(ev(&d, doc! { "$multiply": [2, 3] }), Bson::Int32(6));
    assert_eq!(
        ev(&d, doc! { "$multiply": [2147483647_i32, 2147483647_i32] }),
        Bson::Int64(4611686014132420609)
    );
    assert_eq!(
        ev(&d, doc! { "$multiply": [lmax.clone(), lmax.clone()] }),
        Bson::Double(8.507059173023462e37)
    );
    assert_eq!(
        ev(&d, doc! { "$multiply": [lmax.clone(), 2_i32] }),
        Bson::Double(18446744073709552000.0)
    );
    assert_eq!(
        ev(
            &d,
            doc! { "$multiply": [2147483647_i32, 2147483647_i32, 2147483647_i32] }
        ),
        Bson::Double(9.903520300447984e27)
    );
    assert_eq!(
        ev(&d, doc! { "$multiply": [lmin.clone(), 1_i32] }),
        Bson::Int64(i64::MIN)
    );

    // $subtract: int while it fits, long, then double on overflow.
    assert_eq!(ev(&d, doc! { "$subtract": [1, 2] }), Bson::Int32(-1));
    assert_eq!(
        ev(&d, doc! { "$subtract": [-2147483648_i32, 1_i32] }),
        Bson::Int64(-2147483649)
    );
    assert_eq!(
        ev(&d, doc! { "$subtract": [lmin.clone(), 1_i32] }),
        Bson::Double(-9223372036854776000.0)
    );

    // $divide is a double even when it is exact.
    assert_eq!(ev(&d, doc! { "$divide": [4, 2] }), Bson::Double(2.0));
    assert_eq!(ev(&d, doc! { "$divide": [1, 3] }), Bson::Double(1.0 / 3.0));
    assert!(ev_err(&d, doc! { "$divide": [5, 0] }).contains("can't $divide by zero"));

    // $mod keeps the operand lane and truncates toward zero.
    assert_eq!(ev(&d, doc! { "$mod": [5, 3] }), Bson::Int32(2));
    assert_eq!(ev(&d, doc! { "$mod": [-5, 3] }), Bson::Int32(-2));
    assert_eq!(ev(&d, doc! { "$mod": [5, -3] }), Bson::Int32(2));
    assert_eq!(ev(&d, doc! { "$mod": [Bson::Int64(5), 3] }), Bson::Int64(2));
    assert_eq!(ev(&d, doc! { "$mod": [5.5, 2] }), Bson::Double(1.5));
    assert_eq!(ev(&d, doc! { "$mod": [5, 2.5] }), Bson::Double(0.0));
    // A double operand makes the remainder a double, even when the double
    // holds a whole number: mongod 9.0.9 answers $mod [5, 2.0] as the double
    // 1.0, not the int32 1.
    assert_eq!(ev(&d, doc! { "$mod": [5, 2.0] }), Bson::Double(1.0));
    assert!(ev_err(&d, doc! { "$mod": [5, 0] }).contains("can't $mod by zero"));

    // A null operand makes the whole expression null; a non-numeric one is
    // mongod's type error.
    assert_eq!(ev(&d, doc! { "$add": [Bson::Null, 2] }), Bson::Null);
    assert_eq!(ev(&d, doc! { "$multiply": [Bson::Null, 2] }), Bson::Null);
    assert_eq!(ev(&d, doc! { "$divide": [Bson::Null, 2] }), Bson::Null);
    assert!(ev_err(&d, doc! { "$add": ["$s", 2] })
        .contains("$add only supports numeric or date types, not string"));
    assert!(ev_err(&d, doc! { "$multiply": ["$s", 2] })
        .contains("$multiply only supports numeric types, not string"));
}
