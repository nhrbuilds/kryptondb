//! `collMod` index changes: hiding, unique / prepareUnique conversion, the dry
//! run, and the refusals around them. Shapes and codes probed against a live
//! mongod 9.0.9; the reply fields carry only what the statement changed.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn call(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn ok(reply: &Document) -> Document {
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{reply:?}");
    reply.clone()
}

fn err_code(reply: &Document) -> (i32, String) {
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{reply:?}");
    (
        reply.get_i32("code").expect("code"),
        reply.get_str("codeName").expect("codeName").to_string(),
    )
}

fn first_batch(reply: &Document) -> Vec<Document> {
    reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .map(|b| b.as_document().unwrap().clone())
        .collect()
}

fn list_indexes(router: &Router, coll: &str) -> Vec<Document> {
    let reply = call(
        router,
        doc! { "listIndexes": coll, "cursor": { "batchSize": 100_i32 }, "$db": "t" },
    );
    first_batch(&ok(&reply))
}

fn index_named(router: &Router, name: &str) -> Document {
    list_indexes(router, "c")
        .into_iter()
        .find(|i| i.get_str("name") == Ok(name))
        .unwrap_or_else(|| panic!("{name} is listed"))
}

fn plan_stages(reply: &Document) -> Vec<String> {
    fn walk(node: &Document, out: &mut Vec<String>) {
        if let Ok(stage) = node.get_str("stage") {
            out.push(stage.to_string());
        }
        for key in ["inputStage", "innerStage", "outerStage"] {
            if let Ok(inner) = node.get_document(key) {
                walk(inner, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(plan) = reply
        .get_document("queryPlanner")
        .and_then(|q| q.get_document("winningPlan"))
    {
        walk(plan, &mut out);
    }
    out
}

fn write_error_codes(reply: &Document) -> Vec<i32> {
    reply
        .get_array("writeErrors")
        .map(|errors| {
            errors
                .iter()
                .map(|e| e.as_document().unwrap().get_i32("code").unwrap())
                .collect()
        })
        .unwrap_or_default()
}

/// Two documents on `k` 1..3 and a plain `k_1` index; `u` carries a duplicate
/// pair so the conversion has something to trip over.
fn seeded() -> Router {
    let router = Router::new(Arc::new(Engine::new()));
    ok(&call(
        &router,
        doc! {
            "insert": "c",
            "documents": [
                { "_id": 1, "k": 1_i32, "u": "a" },
                { "_id": 2, "k": 2_i32, "u": "b" },
                { "_id": 3, "k": 3_i32, "u": "a" },
            ],
            "$db": "t",
        },
    ));
    let reply = call(
        &router,
        doc! {
            "createIndexes": "c",
            "indexes": [
                { "key": { "k": 1_i32 }, "name": "k_1" },
                { "key": { "u": 1_i32 }, "name": "u_1" },
            ],
            "$db": "t",
        },
    );
    ok(&reply);
    router
}

fn find_with_hint(router: &Router, hint: Bson) -> Document {
    call(
        router,
        doc! {
            "find": "c", "filter": { "k": { "$gte": 1_i32 } }, "hint": hint, "$db": "t",
        },
    )
}

// -------------------------------------------------------------- hiding ------

#[test]
fn hiding_an_index_takes_it_off_the_planner_and_out_of_hints() {
    let r = seeded();
    assert_eq!(
        plan_stages(&ok(&call(
            &r,
            doc! { "explain": { "find": "c", "filter": { "k": 3_i32 } }, "$db": "t" },
        ))),
        vec!["FETCH", "IXSCAN"],
        "the k_1 index plans the query while visible"
    );
    assert!(ok(&find_with_hint(&r, Bson::String("k_1".into()))).contains_key("cursor"));

    // Hiding by name answers with both sides of the change.
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "hidden": true }, "$db": "t" },
    ));
    assert_eq!(reply.get_bool("hidden_old"), Ok(false), "{reply:?}");
    assert_eq!(reply.get_bool("hidden_new"), Ok(true), "{reply:?}");

    let listed = list_indexes(&r, "c");
    let k = listed
        .iter()
        .find(|i| i.get_str("name") == Ok("k_1"))
        .expect("k_1 stays listed");
    assert_eq!(k.get_bool("hidden"), Ok(true), "{k:?}");
    assert_eq!(k.get_document("key").unwrap().get_i32("k"), Ok(1));

    // A hidden index no longer corresponds to a hint, by name or by pattern.
    for hint in [
        Bson::String("k_1".into()),
        Bson::Document(doc! { "k": 1_i32 }),
    ] {
        assert_eq!(
            err_code(&find_with_hint(&r, hint.clone())),
            (2, "BadValue".into()),
            "{hint:?}"
        );
    }
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "count": "c", "query": { "k": 3_i32 }, "hint": "k_1", "$db": "t" },
        )),
        (2, "BadValue".into())
    );
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "distinct": "c", "key": "k", "query": { "k": 3_i32 }, "hint": "k_1", "$db": "t" },
        )),
        (2, "BadValue".into())
    );

    // Hidden from the planner, not from the data: the same query still answers.
    assert_eq!(
        plan_stages(&ok(&call(
            &r,
            doc! { "explain": { "find": "c", "filter": { "k": 3_i32 } }, "$db": "t" },
        ))),
        vec!["COLLSCAN"],
        "a hidden index cannot plan the query"
    );
    let plain = ok(&call(
        &r,
        doc! { "find": "c", "filter": { "k": 3_i32 }, "$db": "t" },
    ));
    assert_eq!(first_batch(&plain).len(), 1);

    // Unhiding by key pattern restores both the plan and the hint.
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "keyPattern": { "k": 1_i32 }, "hidden": false }, "$db": "t" },
    ));
    assert_eq!(reply.get_bool("hidden_old"), Ok(true), "{reply:?}");
    assert_eq!(reply.get_bool("hidden_new"), Ok(false), "{reply:?}");
    assert_eq!(
        plan_stages(&ok(&call(
            &r,
            doc! { "explain": { "find": "c", "filter": { "k": 3_i32 } }, "$db": "t" },
        ))),
        vec!["FETCH", "IXSCAN"]
    );
    assert_eq!(
        first_batch(&find_with_hint(&r, Bson::String("k_1".into()))).len(),
        3
    );

    // Hiding again under the same statement shape stays stable.
    ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "hidden": true }, "$db": "t" },
    ));
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "hidden": true }, "$db": "t" },
    ));
    assert!(
        reply.get("hidden_old").is_none(),
        "an unchanged value is not reported: {reply:?}"
    );
    assert!(
        reply.get("hidden_new").is_none(),
        "an unchanged value is not reported: {reply:?}"
    );
}

// ------------------------------------------------------------ uniqueness ----

/// The two-step conversion: `prepareUnique` stands alone, then `unique: true`
/// finishes it. A plain index cannot jump straight to unique.
#[test]
fn converting_an_index_to_unique_runs_the_two_step_protocol() {
    let r = seeded();

    // Directly asking for unique on an unprepared index is refused.
    let (code, name) = err_code(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "u_1", "unique": true }, "$db": "t" },
    ));
    assert_eq!((code, name.as_str()), (72, "InvalidOptions"));

    // Preparing reports both sides of the flag and stamps it on the index,
    // which starts refusing new duplicates right away.
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "u_1", "prepareUnique": true }, "$db": "t" },
    ));
    assert_eq!(reply.get_bool("prepareUnique_old"), Ok(false), "{reply:?}");
    assert_eq!(reply.get_bool("prepareUnique_new"), Ok(true), "{reply:?}");
    let u = index_named(&r, "u_1");
    assert_eq!(u.get_bool("prepareUnique"), Ok(true), "{u:?}");
    assert!(
        u.get("unique").is_none(),
        "prepared is not yet unique: {u:?}"
    );
    let dup = call(
        &r,
        doc! { "insert": "c", "documents": [{ "_id": 5, "u": "b" }], "$db": "t" },
    );
    assert_eq!(write_error_codes(&dup), vec![11000], "{dup:?}");
    assert_eq!(dup.get_i32("n"), Ok(0), "{dup:?}");

    // The old duplicate pair still blocks the conversion.
    let (code, name) = err_code(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "u_1", "unique": true }, "$db": "t" },
    ));
    assert_eq!((code, name.as_str()), (359, "CannotConvertIndexToUnique"));

    // Clearing it lets the same statement through.
    ok(&call(
        &r,
        doc! { "delete": "c", "deletes": [{ "q": { "_id": 3_i32 }, "limit": 1_i32 }], "$db": "t" },
    ));
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "u_1", "unique": true }, "$db": "t" },
    ));
    assert_eq!(reply.get_bool("unique_new"), Ok(true), "{reply:?}");
    assert!(reply.get("unique_old").is_none(), "{reply:?}");
    let u = index_named(&r, "u_1");
    assert_eq!(u.get_bool("unique"), Ok(true), "{u:?}");
    assert!(
        u.get("prepareUnique").is_none(),
        "the conversion clears the flag: {u:?}"
    );

    // Enforcement is real after the conversion.
    let dup = call(
        &r,
        doc! { "insert": "c", "documents": [{ "_id": 6, "u": "b" }], "$db": "t" },
    );
    assert_eq!(write_error_codes(&dup), vec![11000], "{dup:?}");

    // There is no path back to non-unique.
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "collMod": "c", "index": { "name": "u_1", "unique": false }, "$db": "t" },
        )),
        (2, "BadValue".into())
    );
}

#[test]
fn preparing_and_unpreparing_a_plain_index() {
    let r = seeded();
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "prepareUnique": true }, "$db": "t" },
    ));
    assert_eq!(reply.get_bool("prepareUnique_new"), Ok(true), "{reply:?}");
    // Repeating it changes nothing and reports nothing.
    let again = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "prepareUnique": true }, "$db": "t" },
    ));
    assert!(again.get("prepareUnique_new").is_none(), "{again:?}");
    // Unpreparing clears the flag, and duplicates are accepted again.
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "prepareUnique": false }, "$db": "t" },
    ));
    assert_eq!(reply.get_bool("prepareUnique_old"), Ok(true), "{reply:?}");
    assert_eq!(reply.get_bool("prepareUnique_new"), Ok(false), "{reply:?}");
    let k = index_named(&r, "k_1");
    assert!(k.get("prepareUnique").is_none(), "{k:?}");
    // An index that is already unique has nothing to prepare: ok, no fields.
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "_id_", "prepareUnique": true }, "$db": "t" },
    ));
    assert_eq!(reply.keys().count(), 1, "{reply:?}");
}

// -------------------------------------------------------------- dry run -----

#[test]
fn a_dry_run_validates_the_conversion_without_applying_it() {
    let r = seeded();
    ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "prepareUnique": true }, "$db": "t" },
    ));

    // Nothing to report on a clean collection: the dry run only answers ok.
    let reply = ok(&call(
        &r,
        doc! {
            "collMod": "c", "index": { "name": "k_1", "unique": true },
            "dryRun": true, "$db": "t",
        },
    ));
    assert_eq!(
        reply.keys().count(),
        1,
        "a dry run answers only ok: {reply:?}"
    );
    assert!(
        index_named(&r, "k_1").get("unique").is_none(),
        "the dry run did not convert"
    );

    // Duplicates are reported with the conversion's own error, and still nothing applies.
    ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "u_1", "prepareUnique": true }, "$db": "t" },
    ));
    let (code, name) = err_code(&call(
        &r,
        doc! {
            "collMod": "c", "index": { "name": "u_1", "unique": true },
            "dryRun": true, "$db": "t",
        },
    ));
    assert_eq!((code, name.as_str()), (359, "CannotConvertIndexToUnique"));
    let u = index_named(&r, "u_1");
    assert!(u.get("unique").is_none(), "{u:?}");
    assert_eq!(u.get_bool("prepareUnique"), Ok(true), "{u:?}");

    // A dry run only applies to that one shape.
    for body in [
        doc! { "collMod": "c", "index": { "name": "k_1", "hidden": true }, "dryRun": true, "$db": "t" },
        doc! { "collMod": "c", "index": { "name": "k_1", "prepareUnique": true }, "dryRun": true, "$db": "t" },
        doc! { "collMod": "c", "validator": { "k": { "$exists": true } }, "dryRun": true, "$db": "t" },
        doc! { "collMod": "c", "index": { "name": "k_1", "expireAfterSeconds": 30_i64 }, "dryRun": true, "$db": "t" },
        doc! { "collMod": "c", "dryRun": true, "$db": "t" },
    ] {
        assert_eq!(
            err_code(&call(&r, body.clone())),
            (72, "InvalidOptions".into()),
            "{body:?}"
        );
    }
    // An unprepared index is refused by the conversion itself, dry run or not.
    ok(&call(
        &r,
        doc! { "insert": "f", "documents": [{ "_id": 1, "t": 10_i32 }], "$db": "t" },
    ));
    ok(&call(
        &r,
        doc! { "createIndexes": "f", "indexes": [{ "key": { "t": 1_i32 }, "name": "t_1" }], "$db": "t" },
    ));
    let (code, name) = err_code(&call(
        &r,
        doc! {
            "collMod": "f", "index": { "name": "t_1", "unique": true },
            "dryRun": true, "$db": "t",
        },
    ));
    assert_eq!((code, name.as_str()), (72, "InvalidOptions"));
    // The dry-run flag is typed, and null reads as absent.
    let (code, name) = err_code(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "unique": true }, "dryRun": "yes", "$db": "t" },
    ));
    assert_eq!((code, name.as_str()), (14, "TypeMismatch"));
    let reply = ok(&call(
        &r,
        doc! {
            "collMod": "c", "index": { "name": "k_1", "hidden": true },
            "dryRun": Bson::Null, "$db": "t",
        },
    ));
    assert_eq!(reply.get_bool("hidden_new"), Ok(true), "{reply:?}");
}

// ------------------------------------------------------------- refusals -----

#[test]
fn index_coll_mod_refusals_name_the_offending_field() {
    let r = seeded();

    // The index sub-document is a closed set of fields.
    let (code, name) = err_code(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "frobnicate": true }, "$db": "t" },
    ));
    assert_eq!((code, name.as_str()), (40415, "IDLUnknownField"));

    // Neither selector, both selectors, and no change at all.
    for (body, expected) in [
        (
            doc! { "collMod": "c", "index": { "hidden": true }, "$db": "t" },
            (72, "InvalidOptions"),
        ),
        (
            doc! { "collMod": "c", "index": { "name": "k_1", "keyPattern": { "k": 1_i32 }, "hidden": true }, "$db": "t" },
            (72, "InvalidOptions"),
        ),
        (
            doc! { "collMod": "c", "index": { "name": "k_1" }, "$db": "t" },
            (72, "InvalidOptions"),
        ),
        (
            doc! { "collMod": "c", "index": { "name": "k_1", "hidden": Bson::Null }, "$db": "t" },
            (72, "InvalidOptions"),
        ),
        (
            doc! { "collMod": "c", "index": { "name": "k_1", "prepareUnique": true, "hidden": true }, "$db": "t" },
            (72, "InvalidOptions"),
        ),
    ] {
        let (code, name) = err_code(&call(&r, body.clone()));
        assert_eq!((code, name.as_str()), expected, "{body:?}");
    }

    // A missing index, a missing collection and the _id index each have their own answer.
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "collMod": "c", "index": { "name": "nope", "hidden": true }, "$db": "t" },
        )),
        (27, "IndexNotFound".into())
    );
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "collMod": "absent", "index": { "name": "k_1", "hidden": true }, "$db": "t" },
        )),
        (26, "NamespaceNotFound".into())
    );
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "collMod": "c", "index": { "name": "_id_", "hidden": true }, "$db": "t" },
        )),
        (2, "BadValue".into())
    );
    // `_id_` is unique already: asking for unique or preparing it changes
    // nothing and reports nothing, while a TTL on it has its own refusal.
    for body in [
        doc! { "collMod": "c", "index": { "name": "_id_", "unique": true }, "$db": "t" },
        doc! { "collMod": "c", "index": { "name": "_id_", "prepareUnique": true }, "$db": "t" },
    ] {
        let reply = ok(&call(&r, body.clone()));
        assert_eq!(reply.keys().count(), 1, "{body:?} -> {reply:?}");
    }
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "collMod": "c", "index": { "name": "_id_", "unique": false }, "$db": "t" },
        )),
        (2, "BadValue".into())
    );
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "collMod": "c", "index": { "name": "_id_", "expireAfterSeconds": 60_i64 }, "$db": "t" },
        )),
        (72, "InvalidOptions".into())
    );

    // Wrong types are reported against the field that carries them.
    let (code, name) = err_code(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "hidden": "yes" }, "$db": "t" },
    ));
    assert_eq!((code, name.as_str()), (14, "TypeMismatch"));
    let (code, name) = err_code(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "expireAfterSeconds": "sixty" }, "$db": "t" },
    ));
    assert_eq!((code, name.as_str()), (14, "TypeMismatch"));
    let (code, name) = err_code(&call(
        &r,
        doc! { "collMod": "c", "index": 7_i32, "$db": "t" },
    ));
    assert_eq!((code, name.as_str()), (14, "TypeMismatch"));
    // A negative TTL cannot be stored.
    assert_eq!(
        err_code(&call(
            &r,
            doc! { "collMod": "c", "index": { "name": "k_1", "expireAfterSeconds": -1_i64 }, "$db": "t" },
        )),
        (72, "InvalidOptions".into())
    );

    // A TTL can be put on a plain index afterwards.
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "expireAfterSeconds": 60_i64 }, "$db": "t" },
    ));
    assert_eq!(reply.get_i64("expireAfterSeconds_new"), Ok(60), "{reply:?}");
    assert!(
        reply.get_i64("expireAfterSeconds_old").is_err(),
        "there was no old value to report: {reply:?}"
    );
    // The stored value is a 32-bit integer whatever width the change sent:
    // the reference normalises it (probed 9.0.9).
    assert_eq!(
        index_named(&r, "k_1").get("expireAfterSeconds"),
        Some(&Bson::Int32(60))
    );
    // A second change reports both sides.
    let reply = ok(&call(
        &r,
        doc! { "collMod": "c", "index": { "name": "k_1", "expireAfterSeconds": 90_i64 }, "$db": "t" },
    ));
    assert_eq!(reply.get_i64("expireAfterSeconds_old"), Ok(60), "{reply:?}");
    assert_eq!(reply.get_i64("expireAfterSeconds_new"), Ok(90), "{reply:?}");

    // Nothing above changed the rest of the catalog.
    let listed = list_indexes(&r, "c");
    assert_eq!(listed.len(), 3, "{listed:?}");
    assert!(
        listed.iter().all(|i| i.get("hidden").is_none()),
        "{listed:?}"
    );
    assert!(
        listed.iter().all(|i| i.get("prepareUnique").is_none()),
        "{listed:?}"
    );
}
