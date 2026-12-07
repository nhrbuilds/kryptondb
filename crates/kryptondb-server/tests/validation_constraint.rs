//! `validationLevel: "constraint"` (MongoDB 9.0): a stored level of
//! its own, the refusals mongod makes around it, and the write
//! semantics under it.
//!
//! Every refusal here was measured against mongod 9.0.8 (the reference
//! for this surface). mongod 8.3.9 refuses the level itself with code
//! 72 "Validation level 'constraint' is not supported with current FCV"
//! -- kryptondb has no FCV, so it accepts the level, and the divergence
//! is recorded in scripts/perf-campaign/results/2026-12-06/mongo9-surface.md.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn run(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

/// mongod's own words, with the code that carries them.
fn refusal(router: &Router, body: Document) -> (i32, String) {
    let reply = run(router, body);
    assert_eq!(reply.get("ok"), Some(&Bson::Double(0.0)), "{reply:?}");
    let code = reply.get("code").and_then(|c| c.as_i32()).unwrap_or(-1);
    let errmsg = reply
        .get("errmsg")
        .and_then(|m| m.as_str())
        .unwrap_or_default()
        .to_string();
    (code, errmsg)
}

/// The per-document write error of a reply, in mongod's shape.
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

fn create(router: &Router, name: &str, extra: Document) -> Document {
    let mut body = doc! { "create": name, "$db": "t" };
    for (k, v) in extra {
        body.insert(k, v);
    }
    run(router, body)
}

fn coll_mod(router: &Router, name: &str, extra: Document) -> Document {
    let mut body = doc! { "collMod": name, "$db": "t" };
    for (k, v) in extra {
        body.insert(k, v);
    }
    run(router, body)
}

fn insert(router: &Router, name: &str, d: Document) -> Document {
    run(
        router,
        doc! { "insert": name, "documents": [d], "$db": "t" },
    )
}

/// A collection created with the `constraint` level accepts it, and
/// holds every write to the validator.
#[test]
fn constraint_creates_and_validates_every_write() {
    let router = router();
    let reply = create(
        &router,
        "c",
        doc! {
            "validator": { "x": { "$gt": 10 } },
            "validationLevel": "constraint",
        },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");

    // A valid document goes in.
    let reply = insert(&router, "c", doc! { "x": 11 });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");

    // An invalid one is refused with mongod's code and words.
    let reply = insert(&router, "c", doc! { "x": 1 });
    let err = write_error(&reply, 0);
    assert_eq!(err.get("code"), Some(&Bson::Int32(121)));
    assert_eq!(
        err.get("errmsg"),
        Some(&Bson::String("Document failed validation".into()))
    );

    // The UPDATE path names the plan executor (probed 9.0.8).
    let reply = run(
        &router,
        doc! {
            "update": "c",
            "updates": [{ "q": { "x": 11 }, "u": { "$set": { "x": 2 } } }],
            "$db": "t",
        },
    );
    let err = write_error(&reply, 0);
    assert_eq!(err.get("code"), Some(&Bson::Int32(121)));
    assert_eq!(
        err.get("errmsg"),
        Some(&Bson::String(
            "Plan executor error during update :: caused by :: Document failed validation".into()
        ))
    );
}

/// The validator is FROZEN while the level is `constraint`.
#[test]
fn constraint_freezes_the_validator() {
    let router = router();
    create(
        &router,
        "c",
        doc! {
            "validator": { "x": { "$gt": 10 } },
            "validationLevel": "constraint",
        },
    );
    let (code, errmsg) = refusal(
        &router,
        doc! { "collMod": "c", "validator": { "x": { "$gt": 100 } }, "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Validator cannot be changed when Validation level is 'constraint'"
    );
}

/// `warn` cannot be combined with `constraint` -- neither at create time
/// (mongod's create-side message carries no prefix) nor later.
#[test]
fn constraint_refuses_the_warn_action() {
    let router = router();
    let (code, errmsg) = refusal(
        &router,
        doc! {
            "create": "c",
            "validator": { "x": 1 },
            "validationLevel": "constraint",
            "validationAction": "warn",
            "$db": "t",
        },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Validation action of 'warn' is not allowed when Validation level is 'constraint'"
    );

    create(
        &router,
        "d",
        doc! {
            "validator": { "x": 1 },
            "validationLevel": "constraint",
        },
    );
    let (code, errmsg) = refusal(
        &router,
        doc! { "collMod": "d", "validationAction": "warn", "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'"
    );
}

/// Leaving `constraint` is allowed, and the validator is free again.
#[test]
fn constraint_can_be_left() {
    let router = router();
    create(
        &router,
        "c",
        doc! {
            "validator": { "x": { "$gt": 10 } },
            "validationLevel": "constraint",
        },
    );
    let reply = coll_mod(&router, "c", doc! { "validationLevel": "strict" });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = coll_mod(&router, "c", doc! { "validator": { "x": { "$gt": 100 } } });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
}

/// The UPGRADE to `constraint` is mongod's two-step protocol: the level
/// can only be reached from an explicit `strict`, the validator cannot
/// change in the same collMod, and the prepare flag has to be set
/// first. The flag itself is a MongoDB 9.0 field that kryptondb does
/// not accept yet, so every upgrade is refused -- with mongod's own
/// words.
#[test]
fn the_upgrade_to_constraint_is_refused_in_mongods_words() {
    let router = router();
    // No level at all: mongod says the level can only be changed from
    // 'strict'.
    create(&router, "a", doc! { "validator": { "x": 1 } });
    let (code, errmsg) = refusal(
        &router,
        doc! { "collMod": "a", "validationLevel": "constraint", "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: validationLevel can only be changed to 'constraint' from 'strict'"
    );

    // An explicit 'strict' reaches the prepare step.
    create(
        &router,
        "b",
        doc! { "validator": { "x": 1 }, "validationLevel": "strict" },
    );
    let (code, errmsg) = refusal(
        &router,
        doc! { "collMod": "b", "validationLevel": "constraint", "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true"
    );

    // The validator cannot change in the same collMod that upgrades.
    let (code, errmsg) = refusal(
        &router,
        doc! {
            "collMod": "b",
            "validationLevel": "constraint",
            "validator": { "x": { "$gt": 1 } },
            "$db": "t",
        },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Cannot change the validator in the same collMod that upgrades validationLevel to 'constraint'"
    );
}

/// A collection already AT `constraint` accepts the level again (it is
/// not an upgrade).
#[test]
fn constraint_is_not_an_upgrade_of_itself() {
    let router = router();
    create(
        &router,
        "c",
        doc! {
            "validator": { "x": 1 },
            "validationLevel": "constraint",
        },
    );
    let reply = coll_mod(&router, "c", doc! { "validationLevel": "constraint" });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
}

/// The level's own enumeration: mongod's words, mongod's code.
#[test]
fn the_level_enumeration_is_mongods_own() {
    let router = router();
    let (code, errmsg) = refusal(
        &router,
        doc! { "create": "c", "validationLevel": "bogus", "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Enumeration value 'bogus' for field 'create.validationLevel' is not a valid value."
    );
    let (code, errmsg) = refusal(
        &router,
        doc! { "create": "c", "validationAction": "yell", "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Enumeration value 'yell' for field 'create.validationAction' is not a valid value."
    );
    let (code, errmsg) = refusal(
        &router,
        doc! { "collMod": "c", "validationLevel": "bogus", "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Enumeration value 'bogus' for field 'collMod.validationLevel' is not a valid value."
    );
}

/// The ORDER of mongod's refusals: the `warn` rule is checked FIRST,
/// because it keys off the RESULTING level. A collMod that asks for
/// `constraint` AND the `warn` action is refused with the `warn`
/// words even when the level itself cannot be reached (probed 9.0.8).
#[test]
fn the_warn_rule_is_checked_before_the_upgrade_rules() {
    let router = router();
    // A strict collection: the level could be reached, but the action
    // cannot be combined with it.
    create(
        &router,
        "s",
        doc! { "validator": { "x": 1 }, "validationLevel": "strict" },
    );
    let (code, errmsg) = refusal(
        &router,
        doc! {
            "collMod": "s",
            "validationLevel": "constraint",
            "validationAction": "warn",
            "validator": { "x": { "$gt": 1 } },
            "$db": "t",
        },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'"
    );

    // A moderate collection: the level could NOT be reached at all, and
    // the `warn` rule is still the one that answers.
    create(
        &router,
        "m",
        doc! { "validator": { "x": 1 }, "validationLevel": "moderate" },
    );
    let (code, errmsg) = refusal(
        &router,
        doc! {
            "collMod": "m",
            "validationLevel": "constraint",
            "validationAction": "warn",
            "$db": "t",
        },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'"
    );
}

/// The PREPARE protocol: the first step of mongod's two-step upgrade.
#[test]
fn the_prepare_flag_reaches_the_constraint_level() {
    let router = router();
    create(
        &router,
        "c",
        doc! { "validator": { "a": { "$gt": 10 } }, "validationLevel": "strict" },
    );
    // The flag is accepted on its own.
    let reply = coll_mod(
        &router,
        "c",
        doc! { "prepareConstraintValidationLevel": true },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    // The upgrade now works.
    let reply = coll_mod(&router, "c", doc! { "validationLevel": "constraint" });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    // And the level is held: the validator cannot change any more.
    let (code, errmsg) = refusal(
        &router,
        doc! { "collMod": "c", "validator": { "a": { "$gt": 100 } }, "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Validator cannot be changed when Validation level is 'constraint'"
    );
}

/// The flag and the upgrade in ONE collMod do not make it (the flag has
/// to be set in an EARLIER collMod).
#[test]
fn the_prepare_flag_and_the_upgrade_in_one_coll_mod_are_refused() {
    let router = router();
    create(
        &router,
        "c",
        doc! { "validator": { "a": { "$gt": 10 } }, "validationLevel": "strict" },
    );
    let (code, errmsg) = refusal(
        &router,
        doc! {
            "collMod": "c",
            "prepareConstraintValidationLevel": true,
            "validationLevel": "constraint",
            "$db": "t",
        },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true"
    );
}

/// While the flag is set the validator cannot change -- and the check is
/// on the STORED flag, so even a collMod that clears it cannot carry a
/// validator.
#[test]
fn the_validator_is_frozen_while_the_flag_is_set() {
    let router = router();
    create(
        &router,
        "c",
        doc! { "validator": { "a": { "$gt": 10 } }, "validationLevel": "strict" },
    );
    coll_mod(
        &router,
        "c",
        doc! { "prepareConstraintValidationLevel": true },
    );
    let (code, errmsg) = refusal(
        &router,
        doc! { "collMod": "c", "validator": { "a": { "$gt": 100 } }, "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Validator cannot be changed while prepareConstraintValidationLevel is set. To make validator changes, first run: db.runCommand({collMod: \"<collection>\", prepareConstraintValidationLevel: false})"
    );
    // Clearing the flag in the same collMod does not help.
    let (code, errmsg) = refusal(
        &router,
        doc! {
            "collMod": "c",
            "prepareConstraintValidationLevel": false,
            "validator": { "a": { "$gt": 100 } },
            "$db": "t",
        },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Validator cannot be changed while prepareConstraintValidationLevel is set. To make validator changes, first run: db.runCommand({collMod: \"<collection>\", prepareConstraintValidationLevel: false})"
    );
}

/// The upgrade refuses a collection that does not satisfy the validator,
/// and names the FIRST document that does not (mongod's own code and
/// words, with the dollar-nor hint).
#[test]
fn the_upgrade_names_the_first_document_that_breaks_the_validator() {
    let router = router();
    // The documents go in before the validator does.
    create(&router, "c", doc! {});
    let reply = insert(&router, "c", doc! { "_id": 9, "a": 5 });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = insert(&router, "c", doc! { "_id": 5, "a": 50 });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = insert(&router, "c", doc! { "_id": 2, "a": 1 });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    coll_mod(&router, "c", doc! { "validator": { "a": { "$gt": 10 } } });
    coll_mod(
        &router,
        "c",
        doc! { "prepareConstraintValidationLevel": true },
    );
    let reply = coll_mod(&router, "c", doc! { "validationLevel": "constraint" });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(0.0)), "{reply:?}");
    assert_eq!(reply.get("code"), Some(&Bson::Int32(12370902)));
    assert_eq!(
        reply.get("codeName"),
        Some(&Bson::String("Location12370902".into()))
    );
    assert_eq!(
        reply.get("errmsg"),
        Some(&Bson::String(
            "Cannot upgrade validationLevel to 'constraint': the collection contains documents that do not satisfy the validator. First offending document _id: 9 Run db.c.find({\"$nor\": [{ a: { $gt: 10 } }]}) to find non-compliant documents."
                .into()
        ))
    );
}

/// A collection with NO level at all is given one by the flag (mongod
/// materialises strict), and the upgrade then reaches the level.
#[test]
fn the_flag_materialises_the_level_the_upgrade_needs() {
    let router = router();
    create(&router, "c", doc! { "validator": { "a": { "$gt": 10 } } });
    let reply = coll_mod(
        &router,
        "c",
        doc! { "prepareConstraintValidationLevel": true },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = coll_mod(&router, "c", doc! { "validationLevel": "constraint" });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
}

/// The flag's own type: a string is refused with mongod's code and
/// words, and a number is read as a truthiness.
#[test]
fn the_flag_is_typed_and_read_as_a_truthiness() {
    let router = router();
    create(
        &router,
        "c",
        doc! { "validator": { "a": { "$gt": 10 } }, "validationLevel": "strict" },
    );
    let (code, errmsg) = refusal(
        &router,
        doc! {
            "collMod": "c",
            "prepareConstraintValidationLevel": "yes",
            "$db": "t",
        },
    );
    assert_eq!(code, 14);
    assert_eq!(
        errmsg,
        "BSON field 'collMod.prepareConstraintValidationLevel' is the wrong type 'string', expected types '[int, long, bool, double, decimal]'"
    );
    // 0 clears the flag: the upgrade is still refused.
    let reply = coll_mod(&router, "c", doc! { "prepareConstraintValidationLevel": 0 });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let (code, errmsg) = refusal(
        &router,
        doc! { "collMod": "c", "validationLevel": "constraint", "$db": "t" },
    );
    assert_eq!(code, 2);
    assert_eq!(
        errmsg,
        "Failed to set validation options :: caused by :: Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true"
    );
    // 1 sets it: the upgrade now works.
    let reply = coll_mod(&router, "c", doc! { "prepareConstraintValidationLevel": 1 });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = coll_mod(&router, "c", doc! { "validationLevel": "constraint" });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
}
