//! Small helpers shared by command handlers: numeric coercion, namespace
//! lookup, batching and the common sort/projection paths.

use bson::{doc, Bson, Document};

use crate::cursors::{DEFAULT_BATCH, MAX_BATCH};

/// The batch a `getMore` drains: the command's own `batchSize` when it names
/// one, and a full batch when it does not. mongod's first `find` batch is 101
/// documents; a `getMore` with no `batchSize` keeps filling the reply (probed
/// 9.0.9: 99,898 documents in one reply).
pub(crate) fn get_more_batch_size(body: &Document) -> usize {
    match body.get("batchSize").and_then(as_i64) {
        // A requested batch size is honoured the way mongod honours it, up
        // to the reply budget; the old clamp to one 10,000-document batch
        // made a 100,000-document find pay ten round trips.
        Some(n) => n.max(1) as usize,
        None => crate::cursors::GET_MORE_MAX_DOCS,
    }
}

pub(crate) fn get_batch_size(body: &Document) -> usize {
    let from_cursor = body
        .get("cursor")
        .and_then(|v| v.as_document())
        .and_then(|d| d.get("batchSize"))
        .and_then(as_i64);
    // `batchSize: 0` survives the clamp: mongod opens the cursor and returns
    // an EMPTY first batch, it never answers with a document the client did
    // not ask for. Any other value clamps into the reply budget.
    from_cursor
        .or_else(|| body.get("batchSize").and_then(as_i64))
        .unwrap_or(DEFAULT_BATCH as i64)
        .clamp(0, MAX_BATCH as i64) as usize
}

/// How many leading records a FIRST batch carries: the command's document
/// cap, then the byte budget mongod applies to one batch.
///
/// A batch is bounded by bytes, not only by a document count: a `find` over
/// three 16 MB documents would otherwise compose a reply past the 48 MB wire
/// cap, which cannot be sent at all (the client waits forever, or reads an
/// error). One record is always taken, so a single oversized document still
/// makes progress and the reply stays under the wire cap.
pub(crate) fn batch_len_records(
    records: &[std::sync::Arc<kryptondb_core::raw::StoredDoc>],
    max_docs: usize,
) -> usize {
    let cap = max_docs.min(records.len());
    let mut bytes = 0usize;
    for (i, record) in records.iter().take(cap).enumerate() {
        bytes = bytes.saturating_add(record.as_bytes().len() + 16);
        if bytes > crate::cursors::GET_MORE_BYTE_BUDGET {
            return (i + 1).min(cap).max(1);
        }
    }
    cap
}

/// [`batch_len_records`] for documents that are already BSON bytes.
pub(crate) fn batch_len_bytes(docs: &[Vec<u8>], max_docs: usize) -> usize {
    let cap = max_docs.min(docs.len());
    let mut bytes = 0usize;
    for (i, doc) in docs.iter().take(cap).enumerate() {
        bytes = bytes.saturating_add(doc.len() + 16);
        if bytes > crate::cursors::GET_MORE_BYTE_BUDGET {
            return (i + 1).min(cap).max(1);
        }
    }
    cap
}

/// A count or a byte size the way mongod writes it: Int32 when the value fits,
/// Int64 when it does not.
///
/// mongod's stats and stage outputs use a narrow integer whenever the value
/// fits in one (`count: 3`, not `count: NumberLong(3)`), and a driver that
/// decodes replies into typed objects sees the difference.
pub(crate) fn num(v: i64) -> Bson {
    match i32::try_from(v) {
        Ok(narrow) => Bson::Int32(narrow),
        Err(_) => Bson::Int64(v),
    }
}

/// The reply a command earns when the cursor store is full of cursors that
/// are still alive.
///
/// The store used to evict its oldest cursor to make room, which ended
/// another client's open iteration without a word: its next `getMore`
/// answered CursorNotFound, and a paginating client could silently stop
/// halfway through a collection. A refusal is visible to the caller, who can
/// retry, and leaves every open cursor untouched. `10600` is this server's
/// own identifier for the limit, not a vendor code.
pub(crate) fn cursor_limit_reply() -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": "cannot open a cursor: the server is at its open-cursor limit",
        "code": 10600_i32,
        "codeName": "CursorLimitExceeded",
    }
}

/// [`batch_len_records`] for parsed documents.
pub(crate) fn batch_len_docs(docs: &[Document], max_docs: usize) -> usize {
    let cap = max_docs.min(docs.len());
    let mut bytes = 0usize;
    for (i, doc) in docs.iter().take(cap).enumerate() {
        bytes = bytes.saturating_add(kryptondb_core::collection::doc_bytes(doc) as usize + 16);
        if bytes > crate::cursors::GET_MORE_BYTE_BUDGET {
            return (i + 1).min(cap).max(1);
        }
    }
    cap
}

pub(crate) fn get_db_from_body(body: &Document) -> String {
    if let Some(Bson::String(s)) = body.get("$db") {
        return s.clone();
    }
    "test".to_string()
}

/// mongod 9.0's `querySettings` field (probed 9.0.9): the field is a
/// document, its `maxTimeMS` is a number, and a `queryKnobs` entry names
/// a knob that may not be set through QuerySettings.
///
/// The reference does NOT apply a command-level `maxTimeMS` to that query
/// -- the setting belongs to the query SHAPE, not to the command -- so the
/// field is accepted and honoured exactly as far as mongod honours it.
pub fn validate_query_settings(command: &str, body: &Document) -> Result<(), Document> {
    let Some(settings) = body.get("querySettings") else {
        return Ok(());
    };
    let Bson::Document(settings) = settings else {
        return Err(doc! {
            "ok": 0.0,
            "errmsg": format!(
                "BSON field '{}.querySettings' is the wrong type '{}', expected type 'object'",
                command,
                crate::commands::aggregation::bson_type_name(settings)
            ),
            "code": 14_i32,
            "codeName": "TypeMismatch",
        });
    };
    if let Some(value) = settings.get("maxTimeMS") {
        if !matches!(
            value,
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
        ) {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field '{}.querySettings.maxTimeMS' is the wrong type '{}', expected types '[int, double, decimal, long]'",
                    command,
                    crate::commands::aggregation::bson_type_name(value)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            });
        }
    }
    if let Some(Bson::Document(knobs)) = settings.get("queryKnobs") {
        // No knob may be set through QuerySettings (probed 9.0.9): the
        // first one is the one mongod names.
        if let Some(knob) = knobs.keys().next() {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "failed to parse query knob {}: query knob not settable via QuerySettings: {}",
                    knob, knob
                ),
                "code": 12194501_i32,
                "codeName": "Location12194501",
            });
        }
    }
    Ok(())
}
pub fn as_i64(v: &Bson) -> Option<i64> {
    match v {
        Bson::Int32(i) => Some(*i as i64),
        Bson::Int64(i) => Some(*i),
        Bson::Double(d) => Some(*d as i64),
        _ => None,
    }
}

/// The byte-composed cursor reply, mongod's output-builder mechanism: the
/// batch is written as the records' own bytes, so a reply never re-encodes a
/// document it is only carrying. The output is exactly the bytes
/// `bson::to_vec(doc! { "cursor": { "id": id, "ns": ns, field: [...] },
/// "ok": 1.0 })` produces (pinned byte-for-byte by the unit tests below),
/// built by arithmetic instead of a serializer pass.
///
/// A projection rides along: each record's projected bytes are written
/// instead of the record's own, the projected document never becomes a
/// BSON tree on the way out.
pub fn compose_cursor_batch(
    records: &[std::sync::Arc<kryptondb_core::raw::StoredDoc>],
    id: i64,
    ns: &str,
    field: &str,
    projection: Option<&kryptondb_core::collection::ParsedProjection>,
) -> Vec<u8> {
    // The reply is written in ONE pass, in the order the wire wants it, and
    // the three length prefixes are patched in afterwards: a batch of ten
    // thousand documents costs one allocation and one copy per document,
    // where the previous shape built every projected document in a buffer of
    // its own and copied it twice.
    //
    // Size the output buffer accurately: for a flat inclusion projection over
    // a large batch, sample the first document's projected size instead of
    // over-allocating 4x the final reply bytes (and avoid an extra 10k-doc
    // pre-pass).
    let payload: usize = match (projection, records.first()) {
        (Some(p), Some(first)) if p.is_flat_inclusion() && records.len() > 16 => {
            let mut sample = Vec::with_capacity(first.as_bytes().len());
            if kryptondb_core::collection::project_stored_bytes_into(
                first.as_bytes(),
                p,
                &mut sample,
            )
            .is_some()
            {
                sample.len().saturating_add(8).saturating_mul(records.len())
            } else {
                records.iter().map(|r| r.as_bytes().len()).sum()
            }
        }
        _ => records.iter().map(|r| r.as_bytes().len()).sum(),
    };
    let mut out: Vec<u8> = Vec::with_capacity(
        4 + (1 + 6 + 1)
            + (1 + 3 + 8)
            + (1 + 3 + 4 + ns.len() + 1)
            + (1 + field.len() + 1)
            + 4
            + payload
            + records.len() * 12
            + (1 + 3 + 8)
            + 1,
    );
    out.extend_from_slice(&[0, 0, 0, 0]); // the reply's own length
    out.push(0x03);
    out.extend_from_slice(b"cursor\0");
    let cursor_len_at = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]); // the cursor subdocument's length
    out.push(0x12);
    out.extend_from_slice(b"id\0");
    out.extend_from_slice(&id.to_le_bytes());
    out.push(0x02);
    out.extend_from_slice(b"ns\0");
    out.extend_from_slice(&((ns.len() + 1) as i32).to_le_bytes());
    out.extend_from_slice(ns.as_bytes());
    out.push(0);
    out.push(0x04);
    out.extend_from_slice(field.as_bytes());
    out.push(0);
    let batch_len_at = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]); // the batch array's length
    for (i, r) in records.iter().enumerate() {
        out.push(0x03);
        append_index_name(i, &mut out);
        out.push(0);
        match projection {
            // The projected document is written straight into the reply;
            // a shape the byte reader cannot rebuild falls back to the
            // parsed projector, which answers the same document.
            Some(p) => {
                let start = out.len();
                if kryptondb_core::collection::project_stored_bytes_into(r.as_bytes(), p, &mut out)
                    .is_none()
                {
                    out.truncate(start);
                    let bytes =
                        kryptondb_core::collection::project_stored_to_bytes(r.as_bytes(), p);
                    out.extend_from_slice(&bytes);
                }
            }
            None => out.extend_from_slice(r.as_bytes()),
        }
    }
    out.push(0); // the batch array's terminator
    let batch_len = out.len() - batch_len_at;
    out[batch_len_at..batch_len_at + 4].copy_from_slice(&(batch_len as i32).to_le_bytes());
    out.push(0); // the cursor subdocument's terminator
    let cursor_len = out.len() - cursor_len_at;
    out[cursor_len_at..cursor_len_at + 4].copy_from_slice(&(cursor_len as i32).to_le_bytes());
    out.push(0x01);
    out.extend_from_slice(b"ok\0");
    out.extend_from_slice(&1.0f64.to_le_bytes());
    out.push(0); // the reply's terminator
    let total = out.len();
    out[0..4].copy_from_slice(&(total as i32).to_le_bytes());
    out
}

/// An array element's index name, written without allocating: the batch
/// names its elements `0`, `1`, ... and a reply of a hundred thousand
/// documents would otherwise allocate a `String` per element to write six
/// bytes.
fn append_index_name(i: usize, out: &mut Vec<u8>) {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    let mut n = i;
    loop {
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[pos..]);
}

/// The byte-composed cursor reply for documents that are ALREADY encoded:
/// the covered lane and the parsed cursors hand over their documents' own
/// bytes, so the reply carries them without a serializer pass.
pub fn compose_cursor_batch_bytes(docs: &[Vec<u8>], id: i64, ns: &str, field: &str) -> Vec<u8> {
    let payload: usize = docs.iter().map(|d| d.len()).sum();
    let mut out: Vec<u8> = Vec::with_capacity(
        4 + (1 + 6 + 1)
            + (1 + 3 + 8)
            + (1 + 3 + 4 + ns.len() + 1)
            + (1 + field.len() + 1)
            + 4
            + payload
            + docs.len() * 12
            + (1 + 3 + 8)
            + 1,
    );
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.push(0x03);
    out.extend_from_slice(b"cursor\0");
    let cursor_len_at = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.push(0x12);
    out.extend_from_slice(b"id\0");
    out.extend_from_slice(&id.to_le_bytes());
    out.push(0x02);
    out.extend_from_slice(b"ns\0");
    out.extend_from_slice(&((ns.len() + 1) as i32).to_le_bytes());
    out.extend_from_slice(ns.as_bytes());
    out.push(0);
    out.push(0x04);
    out.extend_from_slice(field.as_bytes());
    out.push(0);
    let batch_len_at = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]);
    for (i, doc) in docs.iter().enumerate() {
        out.push(0x03);
        append_index_name(i, &mut out);
        out.push(0);
        out.extend_from_slice(doc);
    }
    out.push(0);
    let batch_len = out.len() - batch_len_at;
    out[batch_len_at..batch_len_at + 4].copy_from_slice(&(batch_len as i32).to_le_bytes());
    out.push(0);
    let cursor_len = out.len() - cursor_len_at;
    out[cursor_len_at..cursor_len_at + 4].copy_from_slice(&(cursor_len as i32).to_le_bytes());
    out.push(0x01);
    out.extend_from_slice(b"ok\0");
    out.extend_from_slice(&1.0f64.to_le_bytes());
    out.push(0);
    let total = out.len();
    out[0..4].copy_from_slice(&(total as i32).to_le_bytes());
    out
}

/// The reply for a filter or validator parse error. Almost all of these are
/// BadValue; the `$jsonSchema` exclusive-bound lints carry their own mongod
/// codes (probed 9.0.9).
pub(crate) fn filter_error_reply(errmsg: String) -> Document {
    // mongod asserts a failed query regex with 51091 and a bad option flag
    // with 51108, both Location* code names, not BadValue (probed 9.0.9).
    // The near family's unknown sibling is mongod's own location error
    // (probed 9.0.9: code 34413, Location34413), not a BadValue.
    let geo_code = if errmsg.starts_with("invalid argument in geo near query: ") {
        Some((34413_i32, "Location34413"))
    } else {
        None
    };
    let regex_code = if errmsg.starts_with("Regular expression is invalid") {
        Some((51091_i32, "Location51091"))
    } else if errmsg.starts_with(" invalid flag in regex options") {
        Some((51108_i32, "Location51108"))
    } else {
        None
    };
    if let Some((code, code_name)) = kryptondb_core::json_schema::schema_error_code(&errmsg)
        .or(kryptondb_core::document::type_error_code(&errmsg))
        .or(regex_code)
        .or(geo_code)
    {
        doc! { "ok": 0.0, "errmsg": errmsg, "code": code, "codeName": code_name }
    } else {
        doc! { "ok": 0.0, "errmsg": errmsg, "code": 2_i32, "codeName": "BadValue" }
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod cursor_compose_tests {
    use super::compose_cursor_batch;
    use bson::{doc, Bson, Document};
    use kryptondb_core::raw::StoredDoc;
    use std::sync::Arc;

    fn records(docs: &[Document]) -> Vec<Arc<StoredDoc>> {
        docs.iter()
            .map(|d| Arc::new(StoredDoc::from_document(d.clone()).expect("encode")))
            .collect()
    }

    /// The composer is the serializer's twin: for every shape the two must
    /// agree BYTE for BYTE, the drivers decode the reply, and any divergence
    /// would be a wire-visible one.
    #[test]
    fn composed_bodies_are_byte_identical_to_the_bson_encoder() {
        let cases: Vec<(Vec<Document>, i64, &str)> = vec![
            (vec![], 0, "t.firstBatch"),
            (vec![doc! { "_id": 1_i32, "i": 1_i32 }], 0, "firstBatch"),
            (
                vec![
                    doc! { "_id": 1_i32, "s": "hello", "nested": { "a": [1_i32, 2_i32] }, "ts": bson::DateTime::from_millis(1_700_000_000_123), "b": true, "n": Bson::Null, "oid": bson::oid::ObjectId::new(), "big": i64::MAX, "d": 2.5 },
                    doc! { "_id": 2_i32, "bin": bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![1, 2, 3] }, "rx": bson::Regex { pattern: "^a".into(), options: "i".into() } },
                ],
                42_i64,
                "nextBatch",
            ),
            (
                (0..150).map(|i| doc! { "_id": i as i32 }).collect(),
                7_i64,
                "firstBatch",
            ),
        ];
        for (docs, id, field) in cases {
            let recs = records(&docs);
            let composed = compose_cursor_batch(&recs, id, "db.coll", field, None);
            let batch: Vec<Bson> = docs.into_iter().map(Bson::Document).collect();
            let expected = doc! {
                "cursor": { "id": id, "ns": "db.coll", field: Bson::Array(batch) },
                "ok": 1.0,
            };
            let encoded = bson::to_vec(&expected).expect("encode");
            assert_eq!(
                composed, encoded,
                "composer and serializer disagree on {field} id={id}"
            );
            // And the composed form parses back to the same document.
            let parsed: Document = bson::from_slice(&composed).expect("decode");
            assert_eq!(parsed, expected);
        }
    }

    #[test]
    fn unicode_namespaces_and_names_compose_identically() {
        let recs = records(&[doc! { "_id": "π".to_string() }, doc! { "_id": 2_i32 }]);
        let composed = compose_cursor_batch(&recs, 1, "дб.коллекция", "firstBatch", None);
        let expected = doc! {
            "cursor": { "id": 1_i64, "ns": "дб.коллекция", "firstBatch": Bson::Array(vec![
                Bson::Document(doc! { "_id": "π" }),
                Bson::Document(doc! { "_id": 2_i32 }),
            ]) },
            "ok": 1.0,
        };
        assert_eq!(composed, bson::to_vec(&expected).expect("encode"));
    }

    #[test]
    fn the_exhaust_reader_reads_the_composed_cursor_id() {
        let recs = records(&[doc! { "_id": 1_i32 }]);
        let composed = compose_cursor_batch(&recs, 987_654_321_i64, "db.c", "firstBatch", None);
        assert_eq!(
            kryptondb_core::raw::raw_cursor_id(&composed),
            Some(987_654_321_i64)
        );
        // A parsed-body reply answers the same question through the same helper.
        let parsed_doc = doc! { "cursor": { "id": 5_i64, "ns": "db.c", "firstBatch": Bson::Array(vec![]) }, "ok": 1.0 };
        assert_eq!(
            kryptondb_core::raw::raw_cursor_id(&bson::to_vec(&parsed_doc).expect("encode")),
            Some(5_i64)
        );
    }
}

/// A command's `let` bindings, evaluated once against an empty document (they
/// are constants: literals, `$$NOW`, arithmetic over either).
pub(crate) fn let_bindings(body: &Document) -> Document {
    let mut out = Document::new();
    let Some(Bson::Document(vars)) = body.get("let") else {
        return out;
    };
    let empty = Document::new();
    for (name, value) in vars {
        let evaluated =
            kryptondb_core::expression::eval_expression(&empty, value).unwrap_or(Bson::Null);
        out.insert(name.clone(), evaluated);
    }
    out
}

/// Bind `let` variables into a filter (or any expression tree) by substituting
/// `$$var` / `$$var.path` references with their evaluated values.
pub(crate) fn bind_let(filter: &Document, vars: &Document) -> Document {
    if vars.is_empty() {
        return filter.clone();
    }
    match kryptondb_core::document::apply_let_variables(&Bson::Document(filter.clone()), vars) {
        Bson::Document(d) => d,
        _ => filter.clone(),
    }
}

/// Sort via the engine's single total-ordering implementation.
pub fn apply_sort(docs: Vec<Document>, sort: Option<&Document>) -> Vec<Document> {
    kryptondb_core::collection::apply_sort_public(docs, sort)
}

/// Projection with dot-path support via the engine implementation, so `find`,
/// `aggregate` and `findAndModify` share include/exclude semantics.
pub fn apply_projection(docs: Vec<Document>, proj: Option<&Document>) -> Vec<Document> {
    match proj {
        Some(p) => kryptondb_core::collection::project_docs(docs, p),
        None => docs,
    }
}
