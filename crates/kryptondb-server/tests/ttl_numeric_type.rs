//! A TTL index's `expireAfterSeconds`, in the widths the reference uses.
//!
//! mongod 9.0.9 accepts any BSON numeric width for `expireAfterSeconds` and
//! normalises the value into a 32-bit integer: `listIndexes` always echoes an
//! `Int32`, a double truncates toward zero, a decimal128 rounds to nearest
//! (ties to even), a value outside the 32-bit range is refused at create, and
//! anything below zero is refused. `collMod` reports the change as an
//! `Int64` pair and saturates instead of refusing at the 32-bit ceiling.
//! Every shape below was measured against the reference before it was written.

use bson::{doc, Bson, Decimal128, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::str::FromStr;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn call(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn dec(value: &str) -> Bson {
    Bson::Decimal128(Decimal128::from_str(value).expect("decimal literal"))
}

fn first_batch(reply: &Document) -> Vec<Document> {
    reply
        .get_document("cursor")
        .expect("cursor")
        .get_array("firstBatch")
        .expect("firstBatch")
        .iter()
        .map(|b| b.as_document().unwrap().clone())
        .collect()
}

fn list_indexes(router: &Router, coll: &str) -> Vec<Document> {
    let reply = call(
        router,
        doc! { "listIndexes": coll, "cursor": {}, "$db": "t" },
    );
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{reply:?}");
    first_batch(&reply)
}

fn ttl_of(router: &Router, coll: &str, name: &str) -> Bson {
    list_indexes(router, coll)
        .into_iter()
        .find(|entry| entry.get_str("name") == Ok(name))
        .unwrap_or_else(|| panic!("no index named {name}"))
        .get("expireAfterSeconds")
        .cloned()
        .unwrap_or_else(|| panic!("index {name} carries no expireAfterSeconds"))
}

fn create_with_ttl(router: &Router, coll: &str, name: &str, ttl: Bson) -> Document {
    call(
        router,
        doc! {
            "createIndexes": coll,
            "indexes": [{ "key": { "t": 1 }, "name": name, "expireAfterSeconds": ttl }],
            "$db": "t",
        },
    )
}

/// Each shape gets its own collection: one index per key pattern, so a case
/// cannot trip over the "equivalent index" conflicts of the one before it.
fn coll_for(case: &str) -> String {
    format!("c_{case}")
}

fn assert_refused(reply: &Document, code: i32) {
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{reply:?}");
    assert_eq!(reply.get_i32("code"), Ok(code), "{reply:?}");
}

#[test]
fn expire_after_seconds_is_echoed_as_an_int32_whatever_width_was_sent() {
    let r = router();
    for (name, ttl) in [
        ("i32", Bson::Int32(100)),
        ("i64", Bson::Int64(100)),
        ("dbl", Bson::Double(100.0)),
        ("dec", dec("100")),
    ] {
        let coll = coll_for(name);
        let reply = create_with_ttl(&r, &coll, "t_1", ttl);
        assert_eq!(reply.get_f64("ok"), Ok(1.0), "{name}: {reply:?}");
        assert_eq!(
            ttl_of(&r, &coll, "t_1"),
            Bson::Int32(100),
            "{name}: listIndexes must echo a 32-bit integer"
        );
    }
}

#[test]
fn a_fractional_ttl_truncates_for_a_double_and_rounds_for_a_decimal() {
    let r = router();
    assert_eq!(
        create_with_ttl(&r, &coll_for("dbl"), "t_1", Bson::Double(99.99)).get_f64("ok"),
        Ok(1.0)
    );
    assert_eq!(ttl_of(&r, &coll_for("dbl"), "t_1"), Bson::Int32(99));
    for (name, value, want) in [
        ("dec_low", "1.4", 1),
        ("dec_high", "1.6", 2),
        ("dec_half_odd", "1.5", 2),
        ("dec_half_even", "2.5", 2),
        ("dec_99", "99.99", 100),
    ] {
        let coll = coll_for(name);
        assert_eq!(
            create_with_ttl(&r, &coll, "t_1", dec(value)).get_f64("ok"),
            Ok(1.0)
        );
        assert_eq!(ttl_of(&r, &coll, "t_1"), Bson::Int32(want), "{value}");
    }
}

#[test]
fn a_ttl_outside_the_32_bit_range_is_refused_at_create() {
    let r = router();
    for (name, ttl) in [
        ("i64_over", Bson::Int64(3_000_000_000)),
        ("dbl_over", Bson::Double(2_147_483_648.0)),
        ("dec_over", dec("2147483647.9")),
        ("dbl_nan", Bson::Double(f64::NAN)),
    ] {
        let reply = create_with_ttl(&r, &coll_for(name), "t_1", ttl);
        assert_refused(&reply, 67);
        assert_eq!(reply.get_str("codeName"), Ok("CannotCreateIndex"), "{name}");
    }
    // The 32-bit ceiling itself fits, and a double just under it truncates in.
    for (name, ttl) in [
        ("i32_max", Bson::Int32(2_147_483_647)),
        ("dbl_under", Bson::Double(2_147_483_647.9)),
    ] {
        let coll = coll_for(name);
        assert_eq!(
            create_with_ttl(&r, &coll, "t_1", ttl).get_f64("ok"),
            Ok(1.0),
            "{name}"
        );
        assert_eq!(
            ttl_of(&r, &coll, "t_1"),
            Bson::Int32(2_147_483_647),
            "{name}"
        );
    }
}

#[test]
fn a_negative_ttl_is_refused_at_create_after_the_conversion() {
    let r = router();
    for (name, ttl) in [
        ("neg_i32", Bson::Int32(-5)),
        ("neg_i64", Bson::Int64(-5)),
        ("neg_dbl", Bson::Double(-5.5)),
        ("neg_dec", dec("-0.6")),
    ] {
        assert_refused(&create_with_ttl(&r, &coll_for(name), "t_1", ttl), 67);
    }
    // A value that rounds or truncates to zero is not negative.
    for (name, ttl) in [("dbl_zero", Bson::Double(-0.4)), ("dec_zero", dec("-0.4"))] {
        let coll = coll_for(name);
        assert_eq!(
            create_with_ttl(&r, &coll, "t_1", ttl).get_f64("ok"),
            Ok(1.0),
            "{name}"
        );
        assert_eq!(ttl_of(&r, &coll, "t_1"), Bson::Int32(0), "{name}");
    }
}

#[test]
fn a_non_numeric_ttl_is_refused_at_create() {
    let r = router();
    for (name, ttl) in [
        ("string", Bson::String("off".into())),
        ("bool", Bson::Boolean(true)),
        ("null", Bson::Null),
    ] {
        assert_refused(&create_with_ttl(&r, &coll_for(name), "t_1", ttl), 67);
    }
}

#[test]
fn coll_mod_reports_the_change_as_an_int64_and_stores_an_int32() {
    let r = router();
    call(
        &r,
        doc! { "createIndexes": "c", "indexes": [{ "key": { "t": 1 }, "name": "t_1" }], "$db": "t" },
    );
    let reply = call(
        &r,
        doc! { "collMod": "c", "index": { "name": "t_1", "expireAfterSeconds": 100_i32 }, "$db": "t" },
    );
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{reply:?}");
    assert_eq!(reply.get("expireAfterSeconds_new"), Some(&Bson::Int64(100)));
    assert_eq!(ttl_of(&r, "c", "t_1"), Bson::Int32(100));

    // A second change reports both sides as Int64.
    let reply = call(
        &r,
        doc! { "collMod": "c", "index": { "name": "t_1", "expireAfterSeconds": 2_000_i32 }, "$db": "t" },
    );
    assert_eq!(reply.get("expireAfterSeconds_old"), Some(&Bson::Int64(100)));
    assert_eq!(
        reply.get("expireAfterSeconds_new"),
        Some(&Bson::Int64(2_000))
    );
}

#[test]
fn coll_mod_saturates_at_the_32_bit_ceiling_instead_of_refusing() {
    let r = router();
    call(
        &r,
        doc! { "createIndexes": "c", "indexes": [{ "key": { "t": 1 }, "name": "t_1" }], "$db": "t" },
    );
    for (name, ttl, want) in [
        ("big_i64", Bson::Int64(3_000_000_000), 2_147_483_647_i64),
        ("big_dbl", Bson::Double(1e30), 2_147_483_647),
        ("nan", Bson::Double(f64::NAN), 0),
        ("dec_big", dec("1E+40"), 2_147_483_647),
    ] {
        let reply = call(
            &r,
            doc! { "collMod": "c", "index": { "name": "t_1", "expireAfterSeconds": ttl }, "$db": "t" },
        );
        assert_eq!(reply.get_f64("ok"), Ok(1.0), "{name}: {reply:?}");
        assert_eq!(
            reply.get("expireAfterSeconds_new"),
            Some(&Bson::Int64(want)),
            "{name}"
        );
    }
    // A negative change is still refused, with collMod's own code.
    let reply = call(
        &r,
        doc! { "collMod": "c", "index": { "name": "t_1", "expireAfterSeconds": -7_i32 }, "$db": "t" },
    );
    assert_refused(&reply, 72);
}

#[test]
fn a_time_series_collection_keeps_echoing_its_ttl_as_an_int64() {
    // The collection-level TTL is a different field from the index option:
    // measured, mongod echoes it back as an Int64 whatever was sent.
    let r = router();
    let reply = call(
        &r,
        doc! { "create": "ts", "timeseries": { "timeField": "t" }, "expireAfterSeconds": 120_i32, "$db": "t" },
    );
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{reply:?}");
    let reply = call(
        &r,
        doc! { "listCollections": 1_i32, "filter": { "name": "ts" }, "$db": "t" },
    );
    let entry = first_batch(&reply).into_iter().next().expect("collection");
    let options = entry.get_document("options").expect("options");
    assert_eq!(
        options.get("expireAfterSeconds"),
        Some(&Bson::Int64(120)),
        "{options:?}"
    );
}
