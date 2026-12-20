//! Server-side JavaScript: `$where`, `$function` and `$accumulator`.
//!
//! Every expected value and error code was produced by a real `mongod`
//! (probe9 against 9.0.9), not invented here.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with_seed() -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    router.handle(op(doc! {
        "insert": "c",
        "documents": [
            { "_id": 1, "a": 5, "name": "bob", "tags": ["x", "y"], "nested": { "n": 7 }, "score": 3 },
            { "_id": 2, "a": 1, "name": "ann", "tags": ["z"], "nested": { "n": 1 }, "score": 9 },
            { "_id": 3, "a": 9, "name": "cid", "tags": [], "nested": { "n": 3 }, "score": 5 },
        ],
        "$db": "t",
    }));
    router
}

fn find(router: &Router, filter: Document) -> Vec<i32> {
    let reply = router
        .handle(op(doc! { "find": "c", "filter": filter, "$db": "t" }))
        .body;
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document())
                .filter_map(|d| d.get_i32("_id").ok())
                .collect()
        })
        .unwrap_or_else(|| panic!("no cursor in {reply:?}"))
}

fn error_of(reply: &Document) -> (i32, String) {
    let code = match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => -1,
    };
    (
        code,
        reply.get_str("errmsg").unwrap_or_default().to_string(),
    )
}

// ---------------------------------------------------------------- $where ----

/// `$where` binds the document to `this` (and `obj`).
#[test]
fn where_binds_this_and_obj() {
    let router = router_with_seed();
    assert_eq!(
        find(&router, doc! { "$where": "this.a > 3" }),
        vec![1, 3],
        "mongod: [1,3]"
    );
    assert_eq!(
        find(&router, doc! { "$where": "obj.a > 3" }),
        vec![1, 3],
        "mongod: [1,3]"
    );
}

/// Nested fields and array properties resolve like in the shell.
#[test]
fn where_reaches_nested_fields_and_arrays() {
    let router = router_with_seed();
    assert_eq!(
        find(&router, doc! { "$where": "this.nested.n == 7" }),
        vec![1]
    );
    assert_eq!(
        find(&router, doc! { "$where": "this.tags.length == 1" }),
        vec![2]
    );
}

/// JavaScript truthiness decides: a numeric 0 rejects the document.
#[test]
fn where_uses_js_truthiness() {
    let router = router_with_seed();
    // Every `a` is non-zero: all documents match.
    assert_eq!(find(&router, doc! { "$where": "this.a" }), vec![1, 2, 3]);
    // `this.a - 5` is 0 for _id 1: it drops out (mongod: [2,3]).
    assert_eq!(find(&router, doc! { "$where": "this.a - 5" }), vec![2, 3]);
}

/// `$where` composes with ordinary predicates and with `$and`.
#[test]
fn where_composes_with_other_predicates() {
    let router = router_with_seed();
    assert_eq!(
        find(&router, doc! { "$where": "this.a > 0", "a": { "$gt": 4 } }),
        vec![1, 3]
    );
    assert_eq!(
        find(&router, doc! { "$and": [{ "$where": "this.a > 3" }] }),
        vec![1, 3]
    );
}

/// A script that does not parse fails the query loudly (mongod 139).
#[test]
fn where_syntax_error_fails_loudly() {
    let router = router_with_seed();
    let reply = router
        .handle(op(doc! {
            "find": "c", "filter": { "$where": "this.a >" }, "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 139, "{reply:?}");
    assert!(msg.starts_with("SyntaxError"), "{msg}");
}

/// A script that throws for any document fails the whole query (mongod 139).
#[test]
fn where_runtime_error_fails_loudly() {
    let router = router_with_seed();
    let reply = router
        .handle(op(doc! {
            "find": "c",
            "filter": { "$where": "this.nope.deep > 1" },
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 139, "{reply:?}");
    assert!(
        msg.contains("TypeError") || msg.contains("can't access"),
        "mongod surfaces the JS error, got: {msg}"
    );
}

/// `$where` type errors are mongod's.
#[test]
fn where_type_errors() {
    let router = router_with_seed();
    let reply = router
        .handle(op(
            doc! { "find": "c", "filter": { "$where": 5 }, "$db": "t" },
        ))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{reply:?}");
    assert_eq!(msg, "$where got bad type");

    let reply = router
        .handle(op(doc! {
            "find": "c", "filter": { "a": { "$where": "this.a > 3" } }, "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{reply:?}");
    assert_eq!(msg, "$where cannot be applied to a field");
}

// ------------------------------------------------------------- $function ----

fn aggregate_project(router: &Router, expr: Document) -> Vec<Bson> {
    let reply = router
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$project": { "_id": 0, "x": Bson::Document(expr) } }],
            "$db": "t",
        }))
        .body;
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document())
                .filter_map(|d| d.get("x").cloned())
                .collect()
        })
        .unwrap_or_default()
}

/// `$function` returns BSON-typed values (int, double, string).
#[test]
fn function_returns_bson_typed_values() {
    let router = router_with_seed();
    let values = aggregate_project(
        &router,
        doc! { "$function": { "body": "function() { return 1; }", "args": [], "lang": "js" } },
    );
    assert!(values.contains(&Bson::Int32(1)), "{values:?}");
    let values = aggregate_project(
        &router,
        doc! { "$function": { "body": "function() { return 1.5; }", "args": [], "lang": "js" } },
    );
    assert!(values.contains(&Bson::Double(1.5)), "{values:?}");
    let values = aggregate_project(
        &router,
        doc! { "$function": { "body": "function() { return 'hi'; }", "args": [], "lang": "js" } },
    );
    assert!(values.contains(&Bson::String("hi".into())), "{values:?}");
}

/// `$function` receives its arguments and documents as plain JS values.
#[test]
fn function_receives_args_and_documents() {
    let router = router_with_seed();
    let values = aggregate_project(
        &router,
        doc! { "$function": {
            "body": "function(a, b) { return a + b; }",
            "args": [2, 3],
            "lang": "js",
        } },
    );
    assert!(values.contains(&Bson::Int32(5)), "{values:?}");

    let values = aggregate_project(
        &router,
        doc! { "$function": {
            "body": "function(d) { return d.a * 2; }",
            "args": ["$$ROOT"],
            "lang": "js",
        } },
    );
    // mongod: [10, 2, 18]
    assert!(values.contains(&Bson::Int32(10)), "{values:?}");
    assert!(values.contains(&Bson::Int32(2)), "{values:?}");
    assert!(values.contains(&Bson::Int32(18)), "{values:?}");
}

/// A non-js language is mongod's error.
#[test]
fn function_rejects_non_js_language() {
    let router = router_with_seed();
    let reply = router
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$project": { "x": { "$function": {
                "body": "function() { return 1; }", "args": [], "lang": "python",
            } } } }],
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 31419, "{reply:?}");
    assert!(
        msg.contains("Currently the only supported language specifier is 'js'"),
        "{msg}"
    );
}

/// mongod compiles a `$where` script as an expression OR as a function body,
/// and a code evaluating to a function is CALLED with the document as `this`
/// (probed 9.0.9, probe60).
#[test]
fn where_accepts_function_bodies() {
    let router = router_with_seed();
    // The body form: a top-level `return`.
    assert_eq!(
        find(&router, doc! { "$where": "return this.a > 3" }),
        vec![1, 3]
    );
    // A block with a return, with and without the trailing semicolon.
    assert_eq!(
        find(&router, doc! { "$where": "{ return this.a > 3; }" }),
        vec![1, 3]
    );
    // A function expression is called with the document.
    assert_eq!(
        find(
            &router,
            doc! { "$where": "function() { return this.a > 3; }" }
        ),
        vec![1, 3]
    );
    // A statement body without a return is undefined → falsey (mongod: []).
    assert_eq!(
        find(
            &router,
            doc! { "$where": "if (this.a > 3) { true } else { false }" }
        ),
        Vec::<i32>::new()
    );
}

/// `$function`'s spec validation, in mongod's parse order (probed 9.0.9,
/// probe60/probe60b): object → body → body constant/type → args → lang →
/// lang value; the args array is required at evaluation time.
#[test]
fn function_spec_validation_matches_mongod() {
    let router = router_with_seed();
    let cases: Vec<(Bson, i32, &str)> = vec![
        (
            doc! { "args": [], "lang": "js" }.into(),
            31261,
            "The body function must be specified.",
        ),
        (
            doc! { "body": "function() { return 1; }", "lang": "js" }.into(),
            31263,
            "The args field must be specified.",
        ),
        (
            doc! { "body": "function() { return 1; }", "args": [] }.into(),
            31418,
            "The lang field must be specified.",
        ),
        (
            doc! { "body": "function() { return 1; }", "args": [], "lang": 5 }.into(),
            31419,
            "Currently the only supported language specifier is 'js'.",
        ),
        (
            doc! { "body": 5, "args": [], "lang": "js" }.into(),
            31262,
            "The body function must evaluate to type string or code",
        ),
        (
            doc! { "body": "$x", "args": [], "lang": "js" }.into(),
            31432,
            "The body function must be a constant expression",
        ),
        (
            doc! { "body": "function(a) { return a; }", "args": "$a", "lang": "js" }.into(),
            31266,
            "The args field must be of type array",
        ),
        (
            Bson::Int32(5),
            31260,
            "$function requires an object as an argument, found: int",
        ),
    ];
    for (spec, code, msg) in cases {
        let shown = format!("{spec:?}");
        let reply = router
            .handle(op(doc! {
                "aggregate": "c",
                "pipeline": [{ "$project": { "x": { "$function": spec } } }],
                "$db": "t",
            }))
            .body;
        let (got_code, got_msg) = error_of(&reply);
        assert_eq!(got_code, code, "spec {shown} → {reply:?}");
        assert!(got_msg.contains(msg), "spec {shown} → {got_msg}");
    }
    // A BSON `code` body is a constant and runs (probed: v = 1).
    let reply = router
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$project": { "x": { "$function": {
                "body": Bson::JavaScriptCode("function() { return 1; }".into()),
                "args": [],
                "lang": "js",
            } } } }],
            "$db": "t",
        }))
        .body;
    assert!(
        reply.get_document("cursor").is_ok(),
        "code body should run: {reply:?}"
    );
}

/// A failed `$function` must not poison the thread-local where-error slot:
/// a later `$where` on the same thread reports its own error, not the stale
/// one (a failed `$function` returned "Error: boom" for a syntax error).
#[test]
fn function_failure_does_not_poison_where() {
    let router = router_with_seed();
    // Fail a $function (syntax error).
    let reply = router
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$project": { "x": { "$function": {
                "body": "function( {", "args": [], "lang": "js",
            } } } }],
            "$db": "t",
        }))
        .body;
    let (code, _) = error_of(&reply);
    assert_eq!(code, 139, "{reply:?}");
    // A following $where on the same thread runs cleanly.
    assert_eq!(find(&router, doc! { "$where": "this.a > 3" }), vec![1, 3]);
}

/// A throwing `$function` fails the stage (mongod 139).
#[test]
fn function_throw_fails_loudly() {
    let router = router_with_seed();
    let reply = router
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$project": { "x": { "$function": {
                "body": "function() { throw new Error('boom'); }", "args": [], "lang": "js",
            } } } }],
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 139, "{reply:?}");
    assert!(msg.contains("boom"), "{msg}");
}

/// `$function` works inside `$expr` (a `$match` predicate).
#[test]
fn function_in_expr_match() {
    let router = router_with_seed();
    let ids = find(
        &router,
        doc! { "$expr": { "$function": {
            "body": "function(d) { return d.a > 3; }",
            "args": ["$$ROOT"],
            "lang": "js",
        } } },
    );
    assert_eq!(ids, vec![1, 3], "mongod: [1,3]");
}

// ---------------------------------------------------------- $accumulator ----

fn group_accumulator(router: &Router, accumulator: Document) -> (Option<Document>, Document) {
    let reply = router
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$group": { "_id": null, "hi": { "$accumulator": accumulator } } }],
            "$db": "t",
        }))
        .body;
    let row = reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .and_then(|a| a.first().and_then(|v| v.as_document().cloned()));
    (row, reply)
}

/// The full `$accumulator` contract: init/accumulate/merge/finalize with
/// per-document accumulateArgs.
#[test]
fn accumulator_full_form() {
    let router = router_with_seed();
    let (row, reply) = group_accumulator(
        &router,
        doc! {
            "init": "function() { return { max: 0, n: 0 }; }",
            "accumulate": "function(state, v) { state.n += 1; if (v > state.max) state.max = v; return state; }",
            "merge": "function(s1, s2) { return { max: Math.max(s1.max, s2.max), n: s1.n + s2.n }; }",
            "finalize": "function(state) { return { max: state.max, n: state.n }; }",
            "accumulateArgs": ["$score"],
        },
    );
    assert!(row.is_some(), "{reply:?}");
    let inner = row.unwrap();
    let hi = inner.get_document("hi").expect("the result");
    let max = match hi.get("max") {
        Some(Bson::Int32(v)) => *v as i64,
        Some(Bson::Int64(v)) => *v,
        other => panic!("unexpected max {other:?}"),
    };
    let n = match hi.get("n") {
        Some(Bson::Int32(v)) => *v as i64,
        Some(Bson::Int64(v)) => *v,
        other => panic!("unexpected n {other:?}"),
    };
    assert_eq!(max, 9);
    assert_eq!(n, 3);
}

/// Without finalize the raw state comes back (mongod: sum of scores = 17).
#[test]
fn accumulator_without_finalize() {
    let router = router_with_seed();
    let (row, reply) = group_accumulator(
        &router,
        doc! {
            "init": "function() { return 0; }",
            "accumulate": "function(state, v) { return state + v; }",
            "merge": "function(s1, s2) { return s1 + s2; }",
            "accumulateArgs": ["$score"],
        },
    );
    assert!(row.is_some(), "{reply:?}");
    let inner = row.unwrap();
    let hi = inner.get("hi").expect("the result");
    let sum = match hi {
        Bson::Int32(v) => *v as i64,
        Bson::Int64(v) => *v,
        Bson::Double(v) => *v as i64,
        other => panic!("unexpected sum {other:?}"),
    };
    assert_eq!(sum, 17, "3 + 9 + 5");
}

/// mongod's required-argument errors.
#[test]
fn accumulator_required_argument_errors() {
    let router = router_with_seed();
    let cases: Vec<(Document, i32, &str)> = vec![
        (
            doc! {
                "accumulate": "function(s, v) { return s; }",
                "merge": "function(a, b) { return a; }",
                "accumulateArgs": [],
            },
            4544707,
            "init",
        ),
        (
            doc! {
                "init": "function() { return 0; }",
                "merge": "function(a, b) { return a; }",
                "accumulateArgs": [],
            },
            4544708,
            "accumulate",
        ),
        (
            doc! {
                "init": "function() { return 0; }",
                "accumulate": "function(s, v) { return s; }",
                "accumulateArgs": [],
            },
            4544709,
            "merge",
        ),
        (
            doc! {
                "init": "function() { return 0; }",
                "accumulate": "function(s, v) { return s; }",
                "merge": "function(a, b) { return a; }",
            },
            4544710,
            "accumulateArgs",
        ),
    ];
    for (accumulator, code, arg) in cases {
        let (_, reply) = group_accumulator(&router, accumulator);
        let (got, msg) = error_of(&reply);
        assert_eq!(got, code, "for {arg}: {reply:?}");
        assert!(msg.contains(arg), "{msg}");
    }
}

/// An unknown field is mongod's 4544706; a bad lang is 4544705.
#[test]
fn accumulator_field_and_lang_errors() {
    let router = router_with_seed();
    let (_, reply) = group_accumulator(
        &router,
        doc! {
            "init": "function() { return 0; }",
            "accumulate": "function(s, v) { return s; }",
            "merge": "function(a, b) { return a; }",
            "accumulateArgs": [],
            "nope": 1,
        },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 4544706, "{reply:?}");
    assert!(msg.contains("nope"), "{msg}");

    let (_, reply) = group_accumulator(
        &router,
        doc! {
            "init": "function() { return 0; }",
            "accumulate": "function(s, v) { return s; }",
            "merge": "function(a, b) { return a; }",
            "accumulateArgs": [],
            "lang": "python",
        },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 4544705, "{reply:?}");
    assert!(msg.contains("lang: 'js'"), "{msg}");
}

/// A script error inside the accumulator fails the stage (mongod 139).
#[test]
fn accumulator_script_error_fails_loudly() {
    let router = router_with_seed();
    let (_, reply) = group_accumulator(
        &router,
        doc! {
            "init": "function() { return 0; }",
            "accumulate": "function(s, v) { throw new Error('fold failed'); }",
            "merge": "function(a, b) { return a; }",
            "accumulateArgs": ["$score"],
        },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 139, "{reply:?}");
    assert!(msg.contains("fold failed"), "{msg}");
}

/// `$where` is legal in `find` but refused anywhere in an aggregation
/// `$match` (mongod 9.0.9: code 2, BadValue), with or without explain.
#[test]
fn where_is_refused_in_an_aggregation_match() {
    let r = router_with_seed();
    // The find path still evaluates it.
    assert_eq!(find(&r, doc! { "$where": "this.a > 2" }), vec![1, 3]);
    for pipeline in [
        doc! { "$match": { "$where": "this.a > 2" } },
        doc! { "$match": { "$and": [{ "$where": "this.a > 2" }] } },
        doc! { "$match": { "a": { "$elemMatch": { "$where": "true" } } } },
    ] {
        let reply = r
            .handle(op(doc! {
                "aggregate": "c", "pipeline": [pipeline], "cursor": {}, "$db": "t",
            }))
            .body;
        assert_eq!(reply.get("ok"), Some(&Bson::Double(0.0)), "{reply:?}");
        assert_eq!(reply.get_i32("code"), Ok(2), "{reply:?}");
        assert_eq!(reply.get_str("codeName"), Ok("BadValue"), "{reply:?}");
    }
    // explain: true goes through the same parse.
    let reply = r
        .handle(op(doc! {
            "aggregate": "c", "pipeline": [{ "$match": { "$where": "this.a > 2" } }],
            "cursor": {}, "explain": true, "$db": "t",
        }))
        .body;
    assert_eq!(reply.get_i32("code"), Ok(2), "{reply:?}");
    // A literal document with a `$`-prefixed key is matched, not parsed.
    let reply = r
        .handle(op(doc! {
            "aggregate": "c", "pipeline": [{ "$match": { "nested": { "n": 7 } } }],
            "cursor": {}, "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
}
