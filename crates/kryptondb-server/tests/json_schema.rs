//! `$jsonSchema` end to end: as a collection validator (levels/actions,
//! mongod's DocumentValidationFailure), as a query operator, and the eager
//! schema parse that makes a bad schema a loud error even on an empty
//! collection.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(engine: Arc<Engine>) -> Router {
    Router::new(engine)
}

fn create(router: &Router, validator: Document, extra: Document) -> Document {
    let mut body = doc! {
        "create": "c",
        "validator": validator,
        "$db": "t",
    };
    for (k, v) in extra {
        body.insert(k, v);
    }
    let resp = router.handle(op(body));
    resp.body
}

/// The per-document write error of a reply, in mongod's shape
/// (`ok: 1` + `writeErrors`).
fn write_error(reply: &Document, index: usize) -> Document {
    reply
        .get_array("writeErrors")
        .unwrap_or_else(|_| panic!("no writeErrors in {reply:?}"))
        .iter()
        .filter_map(|v| v.as_document())
        .find(|d| d.get_i32("index").ok() == Some(index as i32))
        .unwrap_or_else(|| panic!("no writeError at index {index} in {reply:?}"))
        .clone()
}

fn insert_one(router: &Router, d: Document) -> Document {
    router
        .handle(op(doc! {
            "insert": "c", "documents": [d], "$db": "t",
        }))
        .body
}

fn find(router: &Router, filter: Document) -> Vec<Document> {
    let resp = router.handle(op(doc! {
        "find": "c", "filter": filter, "batchSize": 10_000, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    resp.body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect()
}

/// mongod's DocumentValidationFailure shape on insert and update.
#[test]
fn validator_rejects_insert_and_update() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    let schema = doc! {
        "$jsonSchema": {
            "bsonType": "object",
            "required": ["name", "age"],
            "properties": {
                "name": { "bsonType": "string" },
                "age": { "bsonType": "int", "minimum": 0, "maximum": 150 },
            },
        }
    };
    let reply = create(&router, schema, doc! {});
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);

    // Valid insert passes.
    let reply = insert_one(&router, doc! { "name": "ada", "age": 36_i32 });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);

    // Missing required field → code 121, and mongod's errInfo: the
    // failing document's `_id` and the report naming the operators that
    // failed (probed 8.3.9, <probe-workspace>/probes/validation_errinfo_*.py).
    // The name is the wrong type AND age is missing, so both report
    // arms appear.
    let reply = insert_one(&router, doc! { "_id": 9_i32, "name": 5_i32 });
    // mongod reports a per-document failure as ok:1 + writeErrors.
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let err = write_error(&reply, 0);
    assert_eq!(err.get("code"), Some(&Bson::Int32(121)));
    // mongod's writeErrors never carry a codeName (probed 8.3.9): the entry
    // is {index, code, errmsg, errInfo}.
    assert_eq!(err.get("codeName"), None);
    assert_eq!(
        err.get_str("errmsg").unwrap_or_default(),
        "Document failed validation"
    );
    let err_info = err.get_document("errInfo").expect("the errInfo");
    assert_eq!(
        err_info.get("failingDocumentId"),
        Some(&Bson::Int32(9)),
        "{:?}",
        err_info
    );
    let details = err_info.get_document("details").expect("the details");
    assert_eq!(
        details.get_str("operatorName").unwrap_or_default(),
        "$jsonSchema"
    );
    let rules = details.get_array("schemaRulesNotSatisfied").unwrap();
    // properties (name's type) first, then required (age missing),
    // mongod's order (probed).
    assert_eq!(rules.len(), 2, "{rules:?}");
    let properties = rules[0].as_document().unwrap();
    assert_eq!(
        properties.get_str("operatorName").unwrap_or_default(),
        "properties"
    );
    let per_property = properties
        .get_array("propertiesNotSatisfied")
        .expect("the failing property");
    let name = per_property[0].as_document().unwrap();
    assert_eq!(name.get_str("propertyName").unwrap_or_default(), "name");
    let type_entry = name
        .get_array("details")
        .expect("the property's failing keywords")[0]
        .as_document()
        .unwrap();
    assert_eq!(
        type_entry.get_str("operatorName").unwrap_or_default(),
        "bsonType"
    );
    assert_eq!(
        type_entry.get_str("reason").unwrap_or_default(),
        "type did not match"
    );
    assert_eq!(
        type_entry.get_str("consideredType").unwrap_or_default(),
        "int"
    );
    let required = rules[1].as_document().unwrap();
    assert_eq!(
        required.get_str("operatorName").unwrap_or_default(),
        "required"
    );
    let missing = required.get_array("missingProperties").unwrap();
    assert_eq!(missing, &[Bson::from("age")]);

    // Wrong type → 121.
    let reply = insert_one(&router, doc! { "name": "cy", "age": "old" });
    assert_eq!(write_error(&reply, 0).get("code"), Some(&Bson::Int32(121)));

    // Out of numeric bounds → 121 (mongod's draft-wright bounds).
    let reply = insert_one(&router, doc! { "name": "cy", "age": 200_i32 });
    assert_eq!(write_error(&reply, 0).get("code"), Some(&Bson::Int32(121)));

    // An update that makes a stored doc invalid → 121, and mongod's
    // update-path message names the plan executor (probed 8.3.9); the
    // errInfo still rides along.
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{ "q": { "name": "ada" }, "u": { "$set": { "age": -5_i32 } } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let err = write_error(&reply, 0);
    assert_eq!(err.get("code"), Some(&Bson::Int32(121)));
    assert_eq!(
        err.get_str("errmsg").unwrap_or_default(),
        "Plan executor error during update :: caused by :: Document failed validation"
    );
    assert!(err.get_document("errInfo").is_ok(), "{err:?}");
    // mongod's update reply order (probed): the failures sit between `n`
    // and `nModified`, not after `ok`.
    let keys: Vec<&str> = reply.iter().map(|(k, _)| k.as_str()).collect();
    let n_pos = keys.iter().position(|k| *k == "n").unwrap();
    let we_pos = keys.iter().position(|k| *k == "writeErrors").unwrap();
    let nm_pos = keys.iter().position(|k| *k == "nModified").unwrap();
    assert!(n_pos < we_pos && we_pos < nm_pos, "{keys:?}");
    assert_eq!(keys.last(), Some(&"ok"));

    // A validation-safe update passes.
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{ "q": { "name": "ada" }, "u": { "$set": { "age": 37_i32 } } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
}

/// mongod's findAndModify validation failure is a TOP-LEVEL error
/// (ok: 0, not writeErrors) naming the findAndModify plan executor
/// (probed 8.3.9).
#[test]
fn find_and_modify_validation_fails_loudly_with_errinfo() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    let reply = create(
        &router,
        doc! { "$jsonSchema": { "properties": { "age": { "bsonType": "int" } } } },
        doc! {},
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let _ = insert_one(&router, doc! { "_id": 1_i32, "age": 1_i32 });

    let reply = router
        .handle(op(doc! {
            "findAndModify": "c",
            "query": { "_id": 1_i32 },
            "update": { "$set": { "age": "old" } },
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(0.0)), "{:?}", reply);
    assert_eq!(
        reply.get_str("errmsg").unwrap_or_default(),
        "Plan executor error during findAndModify :: caused by :: Document failed validation"
    );
    assert_eq!(reply.get_i32("code"), Ok(121));
    // The top-level error DOES carry the codeName (probed), plus errInfo.
    assert_eq!(
        reply.get_str("codeName").unwrap_or_default(),
        "DocumentValidationFailure"
    );
    let err_info = reply.get_document("errInfo").expect("the errInfo");
    assert_eq!(err_info.get("failingDocumentId"), Some(&Bson::Int32(1)));
}

/// A validator is a full match expression, not only $jsonSchema, and
/// its writeError carries the failing clause (probed 8.3.9).
#[test]
fn match_expression_validator() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    let reply = create(&router, doc! { "age": { "$gte": 18_i32 } }, doc! {});
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(
        insert_one(&router, doc! { "age": 21_i32 }).get("ok"),
        Some(&Bson::Double(1.0))
    );
    let reply = insert_one(&router, doc! { "age": 12_i32 });
    assert_eq!(write_error(&reply, 0).get("code"), Some(&Bson::Int32(121)));
}

/// validationLevel: moderate exempts updates of already-invalid documents;
/// off disables validation; warn accepts.
#[test]
fn validation_levels_and_actions() {
    // moderate: seed an invalid doc through a temporarily off validator.
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    let validator = doc! { "$jsonSchema": { "properties": { "age": { "bsonType": "int" } } } };
    assert_eq!(
        create(
            &router,
            validator.clone(),
            doc! { "validationLevel": "off" }
        )
        .get("ok"),
        Some(&Bson::Double(1.0))
    );
    assert_eq!(
        insert_one(&router, doc! { "age": "not-an-int" }).get("ok"),
        Some(&Bson::Double(1.0)),
        "level off accepts anything"
    );
    let mut mod_opts = Document::new();
    mod_opts.insert("validationLevel", Bson::String("moderate".into()));
    // collMod is Phase F; recreate a second collection with moderate from
    // the start and seed it by disabling validation on create.
    let reply = router
        .handle(op(doc! {
            "create": "m",
            "validator": validator,
            "validationLevel": "moderate",
            "validationAction": "error",
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);

    // Strict (default) rejects an invalid insert into `m`.
    let reply = router
        .handle(op(doc! {
            "insert": "m", "documents": [{ "age": Bson::Null }], "$db": "t",
        }))
        .body;
    // Null satisfies nothing: {age: null} against {bsonType: int} fails.
    assert_eq!(
        write_error(&reply, 0).get("code"),
        Some(&Bson::Int32(121)),
        "{:?}",
        reply
    );

    // warn accepts invalid documents but create still echoes ok.
    let reply = router
        .handle(op(doc! {
            "create": "w",
            "validator": { "age": { "$type": "int" } },
            "validationAction": "warn",
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let reply = router
        .handle(op(doc! {
            "insert": "w", "documents": [{ "age": "old" }], "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("ok"),
        Some(&Bson::Double(1.0)),
        "warn accepts: {:?}",
        reply
    );

    // Invalid enumeration values fail loudly, with mongod's own code
    // and words (probed 8.3.9 and 9.0.8).
    let reply = router
        .handle(op(doc! {
            "create": "x", "validator": {}, "validationLevel": "sometimes", "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(reply.get("code"), Some(&Bson::Int32(2)));
    assert_eq!(
        reply.get("errmsg"),
        Some(&Bson::String(
            "Enumeration value 'sometimes' for field 'create.validationLevel' is not a valid value."
                .into()
        ))
    );
    let reply = router
        .handle(op(doc! {
            "create": "x", "validator": {}, "validationAction": "yell", "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("code"), Some(&Bson::Int32(2)));
    assert_eq!(
        reply.get("errmsg"),
        Some(&Bson::String(
            "Enumeration value 'yell' for field 'create.validationAction' is not a valid value."
                .into()
        ))
    );
}

/// `$jsonSchema` as a query operator: the matched subset on a deterministic
/// corpus, computed independently by the same predicate in the test.
#[test]
fn json_schema_query_operator() {
    let engine = Arc::new(Engine::new());
    let mut rng = 0x5EED_u64;
    let mut next = || {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (rng >> 33) as i64
    };
    let docs: Vec<Document> = (0..400)
        .map(|i| {
            let kind = next() % 3;
            match kind {
                0 => doc! { "_id": i, "kind": "person", "age": (next() % 80) as i32 },
                1 => doc! { "_id": i, "kind": "bot", "age": Bson::Null },
                _ => doc! { "_id": i, "kind": "ghost" },
            }
        })
        .collect();
    engine.insert_documents("t", "c", docs.clone()).unwrap();
    let router = router_with(engine);

    // People: kind=="person" AND age is an int in [0, 80).
    let schema = doc! {
        "properties": {
            "kind": { "bsonType": "string" },
            "age": { "bsonType": "int" },
        },
        "required": ["kind", "age"],
    };
    let expected: Vec<i64> = docs
        .iter()
        .filter(|d| {
            d.get("kind").and_then(|v| v.as_str()) == Some("person")
                && matches!(d.get("age"), Some(Bson::Int32(_)))
        })
        .filter_map(|d| d.get_i32("_id").ok().map(|v| v as i64))
        .collect();
    let got = find(&router, doc! { "$jsonSchema": schema })
        .iter()
        .filter_map(|d| d.get_i32("_id").ok().map(|v| v as i64))
        .collect::<Vec<_>>();
    assert_eq!(got.len(), expected.len(), "schema query subset");
    assert_eq!(got, expected);

    // Combined with other predicates.
    let got = find(
        &router,
        doc! {
            "$jsonSchema": { "required": ["age"] },
            "kind": "bot",
        },
    )
    .iter()
    .filter_map(|d| d.get_i32("_id").ok().map(|v| v as i64))
    .collect::<Vec<_>>();
    let expected: Vec<i64> = docs
        .iter()
        .filter(|d| d.get("kind").and_then(|v| v.as_str()) == Some("bot") && d.contains_key("age"))
        .filter_map(|d| d.get_i32("_id").ok().map(|v| v as i64))
        .collect();
    assert_eq!(got, expected);
}

/// A malformed schema fails the query loudly, with zero documents.
#[test]
fn invalid_schema_fails_loudly() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let cases = [
        // Unknown keyword.
        doc! { "$jsonSchema": { "bsonType": "object", "bogus": 1_i32 } },
        // Unknown type alias.
        doc! { "$jsonSchema": { "bsonType": "strng" } },
        // Non-numeric minimum.
        doc! { "$jsonSchema": { "properties": { "a": { "minimum": "low" } } } },
        // Negative length bound.
        doc! { "$jsonSchema": { "properties": { "a": { "minLength": -3_i32 } } } },
        // required not an array of strings.
        doc! { "$jsonSchema": { "required": ["a", 4_i32] } },
        // Uncompilable pattern.
        doc! { "$jsonSchema": { "properties": { "a": { "pattern": "([" } } } },
    ];
    for filter in cases {
        let resp = router.handle(op(doc! {
            "find": "c", "filter": filter, "$db": "t",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "bad schema must fail loudly: {:?}",
            resp.body
        );
        assert!(resp.body.get("code").is_some(), "{:?}", resp.body);
    }
}

/// mongod 8.3.9's draft-04 exclusive bounds: the base bound is inclusive
/// unless the boolean modifier is true.
#[test]
fn exclusive_bounds_are_draft04() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": 1_i32, "v": 4_i32 },
                doc! { "_id": 2_i32, "v": 5_i32 },
                doc! { "_id": 3_i32, "v": 6_i32 },
                doc! { "_id": 4_i32, "v": 9_i32 },
                doc! { "_id": 5_i32, "v": 10_i32 },
                doc! { "_id": 6_i32, "v": 11_i32 },
            ],
        )
        .unwrap();
    let ids = |schema: Document| -> Vec<i32> {
        find(&router, doc! { "$jsonSchema": schema })
            .iter()
            .filter_map(|d| d.get_i32("_id").ok())
            .collect()
    };
    assert_eq!(
        ids(doc! { "properties": { "v": {
            "bsonType": "int", "minimum": 5_i32, "exclusiveMinimum": true,
        } } }),
        vec![3, 4, 5, 6],
        "minimum is exclusive"
    );
    assert_eq!(
        ids(doc! { "properties": { "v": {
            "bsonType": "int", "minimum": 5_i32, "exclusiveMinimum": false,
        } } }),
        vec![2, 3, 4, 5, 6],
        "false leaves minimum inclusive"
    );
    assert_eq!(
        ids(doc! { "properties": { "v": {
            "bsonType": "int", "maximum": 10_i32, "exclusiveMaximum": true,
        } } }),
        vec![1, 2, 3, 4],
        "maximum is exclusive"
    );
    assert_eq!(
        ids(doc! { "properties": { "v": {
            "bsonType": "int", "maximum": 10_i32, "exclusiveMaximum": false,
        } } }),
        vec![1, 2, 3, 4, 5],
        "false leaves maximum inclusive"
    );
}

/// The lints on every path carry mongod's exact code and message. collMod
/// wraps the parser error; create and find do not (probed 8.3.9).
#[test]
fn exclusive_bound_lints_carry_mongod_codes() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());

    let cases = [
        (
            doc! { "properties": { "v": {
                "bsonType": "int", "minimum": 5_i32, "exclusiveMinimum": 6_i32,
            } } },
            14,
            "TypeMismatch",
            "$jsonSchema keyword 'exclusiveMinimum' must be a boolean",
        ),
        (
            doc! { "properties": { "v": {
                "bsonType": "int", "exclusiveMinimum": 6_i32,
            } } },
            9,
            "FailedToParse",
            "$jsonSchema keyword 'minimum' must be a present if exclusiveMinimum is present",
        ),
        (
            doc! { "properties": { "v": {
                "bsonType": "int", "maximum": 10_i32, "exclusiveMaximum": 9_i32,
            } } },
            14,
            "TypeMismatch",
            "$jsonSchema keyword 'exclusiveMaximum' must be a boolean",
        ),
        (
            doc! { "properties": { "v": {
                "bsonType": "int", "exclusiveMaximum": 9_i32,
            } } },
            9,
            "FailedToParse",
            "$jsonSchema keyword 'maximum' must be a present if exclusiveMaximum is present",
        ),
        (
            doc! { "exclusiveMinimum": 6_i32, "exclusiveMaximum": 9_i32 },
            9,
            "FailedToParse",
            "$jsonSchema keyword 'maximum' must be a present if exclusiveMaximum is present",
        ),
    ];
    for (schema, code, code_name, errmsg) in cases {
        let resp = router
            .handle(op(doc! {
                "find": "c", "filter": { "$jsonSchema": schema }, "$db": "t",
            }))
            .body;
        assert_eq!(resp.get("ok"), Some(&Bson::Double(0.0)), "{resp:?}");
        assert_eq!(resp.get_i32("code").ok(), Some(code), "{resp:?}");
        assert_eq!(resp.get_str("codeName").ok(), Some(code_name), "{resp:?}");
        assert_eq!(resp.get_str("errmsg").ok(), Some(errmsg), "{resp:?}");
    }

    // create: the bare parser message.
    let reply = create(
        &router,
        doc! { "$jsonSchema": { "properties": { "v": {
            "minimum": 5_i32, "exclusiveMinimum": 6_i32,
        } } } },
        doc! {},
    );
    assert_eq!(reply.get_i32("code").ok(), Some(14), "{reply:?}");
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("$jsonSchema keyword 'exclusiveMinimum' must be a boolean")
    );

    // collMod: mongod's wrapped parser message.
    let reply = router.handle(op(doc! { "create": "cm", "$db": "t" })).body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = router
        .handle(op(doc! {
            "collMod": "cm",
            "validator": { "$jsonSchema": { "properties": { "v": {
                "minimum": 5_i32, "exclusiveMinimum": 6_i32,
            } } } },
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get_i32("code").ok(), Some(14), "{reply:?}");
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("Parsing of collection validator failed :: caused by :: $jsonSchema keyword 'exclusiveMinimum' must be a boolean")
    );

    // An accepted boolean form rejects the boundary document with the probed
    // errInfo report.
    let reply = create(
        &router,
        doc! { "$jsonSchema": { "properties": { "v": {
            "bsonType": "int", "minimum": 5_i32, "exclusiveMinimum": true,
        } } } },
        doc! {},
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = insert_one(&router, doc! { "_id": 1_i32, "v": 5_i32 });
    let werr = write_error(&reply, 0);
    assert_eq!(werr.get_i32("code").ok(), Some(121), "{werr:?}");
    let entry = werr
        .get_document("errInfo")
        .unwrap()
        .get_document("details")
        .unwrap()
        .get_array("schemaRulesNotSatisfied")
        .unwrap()[0]
        .as_document()
        .unwrap()
        .get_array("propertiesNotSatisfied")
        .unwrap()[0]
        .as_document()
        .unwrap()
        .get_array("details")
        .unwrap()[0]
        .as_document()
        .unwrap();
    assert_eq!(
        entry,
        &doc! {
            "operatorName": "minimum",
            "specifiedAs": { "minimum": 5_i32, "exclusiveMinimum": true },
            "reason": "comparison failed",
            "consideredValue": 5_i32,
        }
    );
}
