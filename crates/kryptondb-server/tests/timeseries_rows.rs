//! The time-series rows mongod enforces.
//!
//! Three things were measured on mongod 8.3.9 and mongod 9.0.8 (2026-12-08):
//!
//! * a time-series collection may not carry a validator (the code 72,
//! * the options echo carries the EFFECTIVE bucket span, even when the
//!   create did not name one (the "hours" granularity answers 2592000);
//! * a time-series BUCKET namespace may not be created directly (mongod
//!   9.0.8: the code 491,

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

fn create(r: &Router, name: &str, options: Document) -> Document {
    let mut body = doc! { "create": name };
    for (k, v) in options {
        body.insert(k, v);
    }
    body.insert("$db", "ts");
    r.handle(op(body)).body
}

#[test]
fn a_time_series_collection_may_not_carry_a_validator() {
    let r = router();
    let reply = create(
        &r,
        "ts1",
        doc! {
            "timeseries": { "timeField": "t" },
            "validator": { "t": { "$type": "int" } },
            "validationLevel": "moderate",
        },
    );
    assert_eq!(reply.get("code"), Some(&Bson::Int32(72)), "{reply:?}");
    assert_eq!(
        reply.get_str("errmsg"),
        Ok("ts.ts1: 'timeseries' is not allowed with 'validator'"),
        "{reply:?}"
    );
}

#[test]
fn the_options_echo_carries_the_effective_bucket_span() {
    let r = router();
    let reply = create(
        &r,
        "ts2",
        doc! {
            "timeseries": { "timeField": "t", "metaField": "m", "granularity": "hours" },
        },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let listed = r
        .handle(op(doc! {
            "$db": "ts",
            "listCollections": 1,
            "filter": { "name": "ts2" },
        }))
        .body;
    let options = match listed.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a
                .first()
                .and_then(|v| v.as_document())
                .and_then(|d| d.get_document("options").ok())
                .cloned(),
            _ => None,
        },
        _ => None,
    }
    .expect("the options");
    let ts = options
        .get_document("timeseries")
        .expect("the timeseries options");
    assert_eq!(ts.get_str("timeField"), Ok("t"), "{options:?}");
    assert_eq!(ts.get_str("metaField"), Ok("m"), "{options:?}");
    assert_eq!(ts.get_str("granularity"), Ok("hours"), "{options:?}");
    assert_eq!(
        ts.get_i64("bucketMaxSpanSeconds"),
        Ok(2_592_000),
        "the effective bucket span: {options:?}"
    );
}

#[test]
fn a_bucket_namespace_may_not_be_created_directly() {
    let r = router();
    let reply = create(
        &r,
        "system.buckets.manual",
        doc! { "timeseries": { "timeField": "t" } },
    );
    assert_eq!(reply.get("code"), Some(&Bson::Int32(491)), "{reply:?}");
    assert_eq!(
        reply.get_str("codeName"),
        Ok("CommandNotSupportedOnLegacyTimeseriesBucketsNamespace"),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg"),
        Ok("Command create on namespace ts.system.buckets.manual is not supported. Direct access to timeseries buckets namespaces is not allowed anymore. Please target the main timeseries namespace instead. Use the rawData API to directly read timeseries buckets data in raw format."),
        "{reply:?}"
    );
}
