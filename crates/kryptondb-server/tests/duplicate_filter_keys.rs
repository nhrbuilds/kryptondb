//! A filter that names the same field twice must AND both predicates.
//!
//! mongod's matcher builds a predicate for every element of the filter
//! document, so a repeated field name narrows the query instead of
//! replacing it: `{s: {$eq: 5}, s: {$ne: 100}}` matches the document with
//! `s = 5` and nothing else, and `{s: {$eq: 5}, s: {$eq: 7}}` matches
//! nothing at all. The rule was probed against mongod 8.3.9 on 2026-12-04,
//! indexed and unindexed — the answer is the same either way.
//!
//! A BSON document is a map, so the second predicate would replace the
//! first, and the query would answer WIDER than it was asked: the document
//! with `s = 7` would match `{s: {$eq: 5}, s: {$ne: 100}}`. The command's
//! bytes are patched into the explicit `$and` form before the command is
//! parsed, so the matcher sees what mongod's matcher sees.
//!
//! The test drives the WIRE path (`decode_from_bytes`), because that is
//! where the bytes are still intact: a `Document` cannot hold a repeated
//! field name, so a test that builds the command as a `Document` would
//! never see the bug.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::{decode_from_bytes, OpMsg};
use kryptondb_server::Router;
use std::sync::Arc;

/// A document's bytes: a length prefix, the elements, a terminator.
fn doc_bytes(elements: &[(&str, u8, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, ty, value) in elements {
        body.push(*ty);
        body.extend_from_slice(name.as_bytes());
        body.push(0);
        body.extend_from_slice(value);
    }
    let total = (4 + body.len() + 1) as i32;
    let mut out = Vec::with_capacity(body.len() + 5);
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&body);
    out.push(0);
    out
}

fn int32(v: i32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn string(v: &str) -> Vec<u8> {
    let mut out = (v.len() as i32 + 1).to_le_bytes().to_vec();
    out.extend_from_slice(v.as_bytes());
    out.push(0);
    out
}

/// An OP_MSG frame around a command body.
fn op_msg(body: Vec<u8>) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0i32.to_le_bytes()); // flag bits
    payload.push(0u8); // section kind 0: body
    payload.extend_from_slice(&body);
    let mut out = Vec::with_capacity(payload.len() + 16);
    out.extend_from_slice(&((16 + payload.len()) as i32).to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes()); // request id
    out.extend_from_slice(&0i32.to_le_bytes()); // response to
    out.extend_from_slice(&2013i32.to_le_bytes()); // OP_MSG
    out.extend_from_slice(&payload);
    out
}

/// A filter element naming `s` twice, each with one operator.
fn duplicate_filter(op1: (&str, i32), op2: (&str, i32)) -> Vec<u8> {
    let clause = |(op, v): (&str, i32)| {
        let value = int32(v);
        doc_bytes(&[(op, 0x10, &value)])
    };
    let first = clause(op1);
    let second = clause(op2);
    doc_bytes(&[("s", 0x03, &first), ("s", 0x03, &second)])
}

fn router_with(docs: Vec<Document>) -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let resp = router.handle(OpMsg::with_body(
        doc! { "insert": "t", "documents": docs, "$db": "dupk" },
        1,
        0,
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "insert failed");
    router
}

fn ids(router: &Router, cmd: OpMsg) -> Vec<i32> {
    let resp = router.handle(cmd);
    assert_eq!(
        resp.body.get_f64("ok").unwrap(),
        1.0,
        "find failed: {resp:?}"
    );
    let cursor = resp.body.get_document("cursor").expect("cursor").clone();
    cursor
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|d| d.as_document())
        .filter_map(|d| d.get_i32("_id").ok())
        .collect()
}

/// The ids a wire-level find returns.
fn wire_ids(router: &Router, filter: Vec<u8>) -> Vec<i32> {
    let collection = string("t");
    let db = string("dupk");
    let body = doc_bytes(&[
        ("find", 0x02, &collection),
        ("filter", 0x03, &filter),
        ("$db", 0x02, &db),
    ]);
    let msg = decode_from_bytes(&op_msg(body)).expect("the frame parses");
    ids(router, msg)
}

#[test]
fn a_repeated_field_name_ands_both_predicates() {
    let router = router_with(vec![
        doc! { "_id": 1, "s": 5 },
        doc! { "_id": 2, "s": 7 },
        doc! { "_id": 3, "s": 9 },
    ]);

    // Both predicates apply: the document with s = 5 and nothing else.
    assert_eq!(
        wire_ids(&router, duplicate_filter(("$eq", 5), ("$ne", 100))),
        vec![1]
    );
    // The order of the two elements does not change the answer.
    assert_eq!(
        wire_ids(&router, duplicate_filter(("$ne", 100), ("$eq", 5))),
        vec![1]
    );
    // Two equalities that cannot both hold match nothing.
    assert_eq!(
        wire_ids(&router, duplicate_filter(("$eq", 5), ("$eq", 7))),
        Vec::<i32>::new()
    );
    // One predicate alone matches what it should.
    assert_eq!(
        wire_ids(&router, duplicate_filter(("$gte", 5), ("$lte", 7))),
        vec![1, 2]
    );
}

#[test]
fn two_repeated_names_are_anded_too() {
    // A second `$and` element would collapse in the map the command is
    // parsed into, dropping the first name's clauses — so both names' four
    // predicates must survive.
    let router = router_with(vec![
        doc! { "_id": 1, "s": 5, "a": 1 },
        doc! { "_id": 2, "s": 5, "a": 2 },
        doc! { "_id": 3, "s": 7, "a": 1 },
    ]);
    let five = int32(5);
    let hundred = int32(100);
    let one = int32(1);
    let two = int32(2);
    let s_eq = doc_bytes(&[("$eq", 0x10, &five)]);
    let s_ne = doc_bytes(&[("$ne", 0x10, &hundred)]);
    let a_eq = doc_bytes(&[("$eq", 0x10, &one)]);
    let a_ne = doc_bytes(&[("$ne", 0x10, &two)]);
    let filter = doc_bytes(&[
        ("s", 0x03, &s_eq),
        ("s", 0x03, &s_ne),
        ("a", 0x03, &a_eq),
        ("a", 0x03, &a_ne),
    ]);
    // Only _id 1 satisfies all four.
    assert_eq!(wire_ids(&router, filter), vec![1]);
}

#[test]
fn the_count_command_ands_a_repeated_field_name_too() {
    let router = router_with(vec![
        doc! { "_id": 1, "s": 5 },
        doc! { "_id": 2, "s": 7 },
        doc! { "_id": 3, "s": 9 },
    ]);
    let collection = string("t");
    let db = string("dupk");
    let filter = duplicate_filter(("$eq", 5), ("$ne", 100));
    let body = doc_bytes(&[
        ("count", 0x02, &collection),
        ("query", 0x03, &filter),
        ("$db", 0x02, &db),
    ]);
    let msg = decode_from_bytes(&op_msg(body)).expect("the frame parses");
    let resp = router.handle(msg);
    assert_eq!(
        resp.body.get_f64("ok").unwrap(),
        1.0,
        "count failed: {resp:?}"
    );
    assert_eq!(
        resp.body.get_i32("n").unwrap(),
        1,
        "count must see both predicates"
    );
}

#[test]
fn a_filter_without_a_repeated_field_name_is_untouched() {
    let router = router_with(vec![doc! { "_id": 1, "s": 5 }]);
    let value = int32(5);
    let filter = doc_bytes(&[("s", 0x10, &value)]);
    assert_eq!(wire_ids(&router, filter.clone()), vec![1]);
    // The parsed filter is the filter that was sent: no `$and` wrapper.
    let collection = string("t");
    let db = string("dupk");
    let body = doc_bytes(&[
        ("find", 0x02, &collection),
        ("filter", 0x03, &filter),
        ("$db", 0x02, &db),
    ]);
    let msg = decode_from_bytes(&op_msg(body)).expect("the frame parses");
    let parsed = msg.body.get_document("filter").expect("filter");
    assert!(
        !parsed.contains_key("$and"),
        "an ordinary filter must not be rewritten: {parsed:?}"
    );
    assert_eq!(parsed.get("s"), Some(&Bson::Int32(5)));
}
