//! Driver-parity gaps found by the v1.2.0 differential probe (KRYP-3):
//! aggregation paths, projections in `find`, sort order, date functions,
//! `$regexFind` offsets, `explain`, reply numeric types, and the error codes
//! drivers actually branch on.
//!
//! Every expectation here comes from a black-box probe against a running
//! reference server, recorded in the KRYP-3 handoff; none of it is derived
//! from vendor source.

use std::sync::Arc;

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn router_with(docs: Vec<Document>) -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", docs).unwrap();
    Router::new(e)
}

fn agg(r: &Router, pipeline: Vec<Document>) -> Document {
    r.handle(op(doc! {
        "aggregate": "c", "pipeline": pipeline, "cursor": {}, "$db": "t",
    }))
    .body
}

/// H4: `$unwind` on a dotted path unwinds the NESTED array, writing each
/// element back at that path. It used to look for a literal `"a.b"` key and
/// drop every document.
#[test]
fn unwind_dotted_path() {
    let r = router_with(vec![doc! { "_id": 1, "a": { "b": [1, 2, 3] } }]);
    let resp = agg(&r, vec![doc! { "$unwind": "$a.b" }]);
    assert_eq!(
        batch(&resp),
        vec![
            doc! { "_id": 1, "a": { "b": 1 } },
            doc! { "_id": 1, "a": { "b": 2 } },
            doc! { "_id": 1, "a": { "b": 3 } },
        ],
        "{resp:?}"
    );
}

/// H4: `$set` on a dotted path writes a nested field, not a literal key.
#[test]
fn set_dotted_path_writes_nested() {
    let r = router_with(vec![doc! { "_id": 1, "a": { "b": [1, 2, 3] } }]);
    let resp = agg(&r, vec![doc! { "$set": { "a.b": 1_i32 } }]);
    assert_eq!(
        batch(&resp),
        vec![doc! { "_id": 1, "a": { "b": 1 } }],
        "{resp:?}"
    );

    // A path whose parent does not exist yet creates the parents.
    let resp = agg(&r, vec![doc! { "$set": { "x.y.z": 2_i32 } }]);
    assert_eq!(
        batch(&resp),
        vec![doc! { "_id": 1, "a": { "b": [1, 2, 3] }, "x": { "y": { "z": 2 } } }],
        "{resp:?}"
    );
}

/// H4: two paths that cannot both be written are refused (Location31310),
/// including when one is an ancestor of the other.
#[test]
fn path_collisions_are_refused() {
    let r = router_with(vec![doc! { "_id": 1, "a": { "b": 1_i32 } }]);
    for pipeline in [
        vec![doc! { "$set": { "a": 1_i32, "a.b": 1_i32 } }],
        vec![doc! { "$set": { "a.b": 1_i32, "a": 1_i32 } }],
        vec![doc! { "$project": { "a": 1_i32, "a.b": 1_i32 } }],
    ] {
        let resp = agg(&r, pipeline.clone());
        assert_eq!(
            resp.get_i32("code").unwrap(),
            31310,
            "{pipeline:?} must be a path collision: {resp:?}"
        );
    }
    // `ab` and `a.b` do NOT collide: the prefix must break on a dot.
    let resp = agg(&r, vec![doc! { "$set": { "ab": 1_i32, "a.b": 1_i32 } }]);
    assert_eq!(resp.get_f64("ok").unwrap(), 1.0, "{resp:?}");
}

/// A projection may not mix inclusion and exclusion, and the refusal names
/// the field that contradicted the mode, with a code per direction.
#[test]
fn mixed_projection_names_the_field() {
    let r = router_with(vec![doc! { "_id": 1, "a": 1_i32, "b": 2_i32 }]);
    let resp = r
        .handle(op(doc! {
            "find": "c", "projection": { "a": 1_i32, "b": 0_i32 }, "$db": "t",
        }))
        .body;
    assert_eq!(resp.get_i32("code").unwrap(), 31254, "{resp:?}");
    assert_eq!(
        resp.get_str("errmsg").unwrap(),
        "Cannot do exclusion on field b in inclusion projection"
    );

    let resp = r
        .handle(op(doc! {
            "find": "c", "projection": { "a": 0_i32, "b": 1_i32 }, "$db": "t",
        }))
        .body;
    assert_eq!(resp.get_i32("code").unwrap(), 31253, "{resp:?}");
    assert_eq!(
        resp.get_str("errmsg").unwrap(),
        "Cannot do inclusion on field b in exclusion projection"
    );

    // `_id` never sets or breaks the mode.
    let resp = r
        .handle(op(doc! {
            "find": "c", "projection": { "_id": 0_i32, "a": 1_i32 }, "$db": "t",
        }))
        .body;
    assert_eq!(resp.get_f64("ok").unwrap(), 1.0, "{resp:?}");
}

/// `$switch` with no matching branch and no default is Location40066.
#[test]
fn switch_without_default_is_40066() {
    let r = router_with(vec![doc! { "_id": 1, "n": 5_i32 }]);
    let resp = agg(
        &r,
        vec![doc! { "$project": { "s": { "$switch": { "branches": [
            { "case": { "$eq": ["$n", 1_i32] }, "then": "one" },
        ] } } } }],
    );
    assert_eq!(resp.get_i32("code").unwrap(), 40066, "{resp:?}");
    assert_eq!(resp.get_str("codeName").unwrap(), "Location40066");
}

/// `renameCollection` validates required `to` (40414) before checking the
/// admin-database authorization gate (13).
#[test]
fn rename_without_to_is_40414() {
    let r = router_with(vec![doc! { "_id": 1 }]);
    for db in ["admin", "t"] {
        let resp = r
            .handle(op(doc! { "renameCollection": "t.c", "$db": db }))
            .body;
        assert_eq!(resp.get_i32("code").unwrap(), 40414, "db={db}: {resp:?}");
        assert_eq!(resp.get_str("codeName").unwrap(), "IDLFailedToParse");
    }
    let resp = r
        .handle(op(
            doc! { "renameCollection": "t.c", "to": "t.d", "$db": "t" },
        ))
        .body;
    assert_eq!(resp.get_i32("code").unwrap(), 13, "{resp:?}");
    assert_eq!(resp.get_str("codeName").unwrap(), "Unauthorized");
}

/// The sort ladder: a MISSING field ties with an explicit null (breaking ties
/// by natural order), an array sorts where its extreme element sits, and two
/// documents order field by field rather than by their raw bytes.
#[test]
fn sort_ladder_and_dotted_arrays() {
    let r = router_with(vec![
        doc! { "_id": 1, "a": 1.5 },
        doc! { "_id": 2, "a": [1, 2] },
        doc! { "_id": 3, "a": "x" },
        doc! { "_id": 4, "a": 1 },
        doc! { "_id": 5, "a": [10, 20] },
        doc! { "_id": 6, "a": null },
        doc! { "_id": 7 },
    ]);
    let ids = |sort: i32| -> Vec<i32> {
        let resp = r
            .handle(op(doc! { "find": "c", "sort": { "a": sort }, "$db": "t" }))
            .body;
        batch(&resp)
            .iter()
            .filter_map(|d| d.get_i32("_id").ok())
            .collect()
    };
    assert_eq!(
        ids(1),
        vec![6, 7, 2, 4, 1, 5, 3],
        "ascending: null and missing tie in natural order, then array minimums"
    );
    assert_eq!(
        ids(-1),
        vec![3, 5, 2, 1, 4, 6, 7],
        "descending: array maximums first, null and missing tie in natural order"
    );

    // Opposite insertion order (missing before null) keeps [1, 2] in both directions.
    let r2 = router_with(vec![doc! { "_id": 1 }, doc! { "_id": 2, "a": null }]);
    for dir in [1_i32, -1_i32] {
        let resp = r2
            .handle(op(doc! { "find": "c", "sort": { "a": dir }, "$db": "t" }))
            .body;
        let got: Vec<i32> = batch(&resp)
            .iter()
            .filter_map(|d| d.get_i32("_id").ok())
            .collect();
        assert_eq!(got, vec![1, 2], "dir={dir}");
    }
}

/// Binary data as a sort value orders by LENGTH first, then subtype, then
/// bytes; a shorter value sorts before a longer one whatever its subtype.
#[test]
fn binary_sort_order_is_length_first() {
    // Binary compares by LENGTH first, then subtype. A 1-byte value of
    // subtype 0 sorts before a 4-byte value of subtype 0, and a 4-byte
    // subtype-1 value sorts after it.
    let r = router_with(vec![
        doc! { "_id": 1, "b": Bson::Binary(bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![0xff, 0xff, 0xff, 0xff] }) },
        doc! { "_id": 2, "b": Bson::Binary(bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![0x01] }) },
        doc! { "_id": 3, "b": Bson::Binary(bson::Binary { subtype: bson::spec::BinarySubtype::Uuid, bytes: vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] }) },
    ]);
    let resp = r
        .handle(op(doc! { "find": "c", "sort": { "b": 1 }, "$db": "t" }))
        .body;
    let order: Vec<i32> = batch(&resp)
        .iter()
        .filter_map(|d| d.get_i32("_id").ok())
        .collect();
    assert_eq!(order, vec![2, 1, 3], "length first, then subtype");
}

/// `find` accepts aggregation EXPRESSIONS in its projection and computes
/// them per document (it used to refuse anything that was not 0/1).
#[test]
fn find_projection_expressions() {
    let r = router_with(vec![
        doc! { "_id": 1, "a": 2_i32, "b": 3_i32 },
        doc! { "_id": 2, "a": 10_i32, "b": -1_i32 },
    ]);
    let resp = r
        .handle(op(doc! {
            "find": "c", "sort": { "_id": 1 },
            "projection": { "s": { "$add": ["$a", "$b"] }, "_id": 0_i32 },
            "$db": "t",
        }))
        .body;
    assert_eq!(
        batch(&resp),
        vec![doc! { "s": 5_i32 }, doc! { "s": 9_i32 }],
        "{resp:?}"
    );

    // A computed field beside a plain inclusion keeps both, and a dotted
    // path writes nested. `_id` still rides along unless excluded.
    let resp = r
        .handle(op(doc! {
            "find": "c", "sort": { "_id": 1 },
            "projection": { "a": 1_i32, "n": { "$multiply": ["$b", 2_i32] }, "deep.x": { "$literal": 7_i32 } },
            "$db": "t",
        }))
        .body;
    assert_eq!(
        batch(&resp),
        vec![
            doc! { "_id": 1, "a": 2_i32, "n": 6_i32, "deep": { "x": 7_i32 } },
            doc! { "_id": 2, "a": 10_i32, "n": -2_i32, "deep": { "x": 7_i32 } },
        ],
        "{resp:?}"
    );
}

/// The date parity fixes: `$dateToString`'s default format keeps the
/// milliseconds, `$dateFromParts` CARRIES out-of-range parts, its ISO form
/// honours the time parts, and `$dateFromString` reads a `format`.
#[test]
fn date_expression_parity() {
    let r = router_with(vec![doc! { "_id": 1 }]);
    let one = |pipeline: Vec<Document>| -> Vec<Document> { batch(&agg(&r, pipeline)) };

    // A default-format `$dateToString` embeds the milliseconds.
    let out = one(vec![doc! { "$project": { "s": { "$dateToString": {
        "date": { "$dateFromParts": { "year": 2020_i32, "month": 1_i32, "day": 2_i32, "hour": 3_i32, "minute": 4_i32, "second": 5_i32, "millisecond": 6_i32 } },
    } } } }]);
    assert_eq!(out[0].get_str("s").unwrap(), "2020-01-02T03:04:05.006Z");

    // Month 13 is January of the next year; day 0 is the last day of the
    // previous month; hour 25 carries into the next day.
    let out = one(vec![doc! { "$project": {
        "a": { "$dateToString": { "date": { "$dateFromParts": { "year": 2020_i32, "month": 13_i32 } } } },
        "b": { "$dateToString": { "date": { "$dateFromParts": { "year": 2020_i32, "month": 3_i32, "day": 0_i32 } } } },
        "c": { "$dateToString": { "date": { "$dateFromParts": { "year": 2020_i32, "month": 1_i32, "day": 1_i32, "hour": 25_i32 } } } },
    } }]);
    assert_eq!(out[0].get_str("a").unwrap(), "2021-01-01T00:00:00.000Z");
    assert_eq!(out[0].get_str("b").unwrap(), "2020-02-29T00:00:00.000Z");
    assert_eq!(out[0].get_str("c").unwrap(), "2020-01-02T01:00:00.000Z");

    // The ISO form takes the time parts too.
    let out = one(vec![doc! { "$project": {
        "i": { "$dateToString": { "date": { "$dateFromParts": {
            "isoWeekYear": 2020_i32, "isoWeek": 10_i32, "isoDayOfWeek": 2_i32,
            "hour": 12_i32, "minute": 30_i32,
        } } } },
    } }]);
    assert_eq!(out[0].get_str("i").unwrap(), "2020-03-03T12:30:00.000Z");

    // `format` drives the reading: 2021-07-04 with a %d/%m/%Y format is
    // April 7th, and an offset in the string wins over `timezone`.
    let out = one(vec![doc! { "$project": {
        "d": { "$dateToString": {
            "date": { "$dateFromString": { "dateString": "04-07-2021", "format": "%d-%m-%Y" } },
        } },
        "e": { "$dateToString": {
            "date": { "$dateFromString": { "dateString": "2021-01-01T00:00:00+02:00", "format": "%Y-%m-%dT%H:%M:%S%z" } },
            "format": "%Y-%m-%dT%H:%M:%S.%LZ",
        } },
    } }]);
    assert_eq!(
        out[0].get_str("d").unwrap(),
        "2021-07-04T00:00:00.000Z",
        "the format's field order is what reads the string"
    );
    assert_eq!(out[0].get_str("e").unwrap(), "2020-12-31T22:00:00.000Z");

    // A string that does not fit the format is the date-string refusal.
    let resp = agg(
        &r,
        vec![doc! { "$project": {
            "x": { "$dateFromString": { "dateString": "nope", "format": "%Y-%m-%d" } },
        } }],
    );
    assert_eq!(resp.get_i32("code").unwrap(), 241, "{resp:?}");
}

/// `$regexFind`/`$regexFindAll` report the match offset in UTF-16 code
/// units, which is what a driver's string indexing uses -- not UTF-8 bytes.
#[test]
fn regex_offsets_are_utf16_units() {
    let r = router_with(vec![doc! { "_id": 1 }]);
    let out = agg(
        &r,
        vec![doc! { "$project": {
            "f": { "$regexFind": { "input": "héllo wörld", "regex": "wörld" } },
        } }],
    )
    .get_document("cursor")
    .ok()
    .and_then(|c| c.get_array("firstBatch").ok())
    .and_then(|a| a.first().and_then(|d| d.as_document().cloned()))
    .unwrap();
    let found = out.get_document("f").unwrap();
    // "héllo " is h(1) é(1) l l o space = 6 UTF-16 units, though it is 7
    // UTF-8 bytes: the byte offset would have said 7.
    assert_eq!(found.get_i32("idx").unwrap(), 6, "{found:?}");
    assert_eq!(found.get_str("match").unwrap(), "wörld");
}

/// Pinned window/score surfaces the probe pass exercised: `$derivative`,
/// `$integral` and `$locf` over a sorted window, and a DESCENDING
/// `textScore` sort.
#[test]
fn window_derivative_integral_locf_are_pinned() {
    let r = router_with(vec![
        doc! { "_id": 1, "g": "a", "t": 1_i32, "v": 10_i32 },
        doc! { "_id": 2, "g": "a", "t": 2_i32, "v": 20_i32 },
        doc! { "_id": 3, "g": "a", "t": 4_i32, "v": 40_i32 },
        doc! { "_id": 4, "g": "a", "t": 5_i32, "v": 80_i32 },
    ]);
    let windowed = |output: Document| -> Vec<Bson> {
        let resp = agg(
            &r,
            vec![doc! { "$setWindowFields": {
                "partitionBy": "$g", "sortBy": { "t": 1 }, "output": output,
            }}],
        );
        batch(&resp)
            .iter()
            .map(|d| {
                let (k, _) = d
                    .iter()
                    .find(|(k, _)| {
                        k.as_str() != "_id"
                            && k.as_str() != "g"
                            && k.as_str() != "t"
                            && k.as_str() != "v"
                    })
                    .unwrap();
                d.get(k).cloned().unwrap_or(Bson::Null)
            })
            .collect()
    };

    // `$derivative` is the change between consecutive sortBy rows divided by
    // their distance on that axis: t = 1,2,4,5 with v = 10,20,40,80 gives
    // 10/1, 20/2 and 40/1.
    assert_eq!(
        windowed(doc! { "e": { "$derivative": { "input": "$v" } } }),
        vec![
            Bson::Null,
            Bson::Double(10.0),
            Bson::Double(10.0),
            Bson::Double(40.0),
        ]
    );
    // `$integral` accumulates the trapezoids of the running window, each
    // weighted by the distance between ITS two rows: 15, then 15 + 60, then
    // 75 + 60 (the 20-to-40 pair spans two units, the others one).
    assert_eq!(
        windowed(doc! { "e": { "$integral": { "input": "$v" } } }),
        vec![
            Bson::Double(0.0),
            Bson::Double(15.0),
            Bson::Double(75.0),
            Bson::Double(135.0),
        ]
    );
    // `$locf` carries the last observed value over a null, and leaves a
    // leading null alone (nothing has been observed yet).
    let r = router_with(vec![
        doc! { "_id": 1, "g": "a", "t": 1_i32, "v": Bson::Null },
        doc! { "_id": 2, "g": "a", "t": 2_i32, "v": 20_i32 },
        doc! { "_id": 3, "g": "a", "t": 3_i32, "v": Bson::Null },
        doc! { "_id": 4, "g": "a", "t": 4_i32, "v": 40_i32 },
        doc! { "_id": 5, "g": "a", "t": 5_i32, "v": Bson::Null },
    ]);
    let resp = agg(
        &r,
        vec![doc! { "$setWindowFields": {
            "partitionBy": "$g", "sortBy": { "t": 1 },
            "output": { "e": { "$locf": "$v" } },
        }}],
    );
    let got: Vec<Bson> = batch(&resp)
        .iter()
        .map(|d| d.get("e").cloned().unwrap_or(Bson::Null))
        .collect();
    assert_eq!(
        got,
        vec![
            Bson::Null,
            Bson::Int32(20),
            Bson::Int32(20),
            Bson::Int32(40),
            Bson::Int32(40),
        ],
        "the nulls are filled from the last observed value"
    );
}

#[test]
fn window_omitted_bounds_defaults_to_whole_partition() {
    let r = router_with(vec![
        doc! { "_id": 1, "g": "a", "t": 1_i32, "v": 10_i32 },
        doc! { "_id": 2, "g": "a", "t": 2_i32, "v": 20_i32 },
        doc! { "_id": 3, "g": "a", "t": 3_i32, "v": 30_i32 },
        doc! { "_id": 4, "g": "b", "t": 1_i32, "v": 5_i32 },
        doc! { "_id": 5, "g": "b", "t": 2_i32, "v": 15_i32 },
    ]);
    let resp = agg(
        &r,
        vec![
            doc! { "$setWindowFields": {
                "partitionBy": "$g",
                "sortBy": { "t": 1 },
                "output": {
                    "total": { "$sum": "$v" },
                    "running": {
                        "$sum": "$v",
                        "window": { "documents": ["unbounded", "current"] },
                    },
                    "mn": { "$min": "$v" },
                    "mx": { "$max": "$v" },
                    "cnt": { "$count": {} },
                    "fst": { "$first": "$v" },
                    "lst": { "$last": "$v" },
                    "all": { "$push": "$v" },
                },
            }},
            doc! { "$sort": { "_id": 1 } },
        ],
    );
    let rows = batch(&resp);
    assert_eq!(rows.len(), 5);
    // Partition "a": whole-partition sum=60, min=10, max=30, count=3, first=10, last=30.
    // Explicit running window stays [10, 30, 60].
    let expected_running_a = [10, 30, 60];
    for (idx, exp_run) in expected_running_a.iter().enumerate() {
        let row = &rows[idx];
        assert_eq!(row.get_i32("total").unwrap(), 60, "row {idx}: {row:?}");
        assert_eq!(
            row.get_i32("running").unwrap(),
            *exp_run,
            "row {idx}: {row:?}"
        );
        assert_eq!(row.get_i32("mn").unwrap(), 10);
        assert_eq!(row.get_i32("mx").unwrap(), 30);
        assert_eq!(row.get_i32("cnt").unwrap(), 3);
        assert_eq!(row.get_i32("fst").unwrap(), 10);
        assert_eq!(row.get_i32("lst").unwrap(), 30);
        assert_eq!(
            row.get_array("all").unwrap(),
            &vec![Bson::Int32(10), Bson::Int32(20), Bson::Int32(30)]
        );
    }
    // Partition "b": whole-partition sum=20, explicit running [5, 20].
    assert_eq!(rows[3].get_i32("total").unwrap(), 20);
    assert_eq!(rows[3].get_i32("running").unwrap(), 5);
    assert_eq!(rows[4].get_i32("total").unwrap(), 20);
    assert_eq!(rows[4].get_i32("running").unwrap(), 20);
}

/// A `textScore` sort DESCENDING puts the best match first, the order every
/// relevance-ranked driver query relies on.
#[test]
fn descending_text_score_sorts_best_first() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": 1, "body": "rust database engine" },
                doc! { "_id": 2, "body": "database database database" },
                doc! { "_id": 3, "body": "unrelated text" },
            ],
        )
        .unwrap();
    engine
        .create_index("t", "c", &doc! { "body": "text" })
        .unwrap();
    let r = Router::new(engine);
    let resp = r
        .handle(op(doc! {
            "find": "c",
            "filter": { "$text": { "$search": "database" } },
            "projection": { "body": 1_i32, "score": { "$meta": "textScore" } },
            "sort": { "score": { "$meta": "textScore" } },
            "$db": "t",
        }))
        .body;
    let docs = batch(&resp);
    assert_eq!(docs.len(), 2, "only the two matching documents: {resp:?}");
    let scores: Vec<f64> = docs
        .iter()
        .map(|d| d.get_f64("score").unwrap_or(f64::NEG_INFINITY))
        .collect();
    assert!(
        scores[0] >= scores[1],
        "a textScore sort puts the best match first: {scores:?}"
    );
    assert_eq!(docs[0].get_i32("_id").unwrap(), 2, "the denser match wins");
}

/// `aggregate`'s INLINE `explain: true` answers a plan and runs no stage.
#[test]
fn aggregate_inline_explain_answers_a_plan() {
    let r = router_with(vec![doc! { "_id": 1, "a": 1_i32 }]);
    let resp = r
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$match": { "a": 1_i32 } }, { "$project": { "a": 1_i32 } }],
            "explain": true,
            "cursor": {},
            "$db": "t",
        }))
        .body;
    assert_eq!(resp.get_f64("ok").unwrap(), 1.0, "{resp:?}");
    assert!(
        resp.contains_key("stages") || resp.contains_key("queryPlanner"),
        "the reply is a plan, not a batch: {resp:?}"
    );
    assert!(
        !resp.contains_key("cursor"),
        "an explain runs no pipeline: {resp:?}"
    );

    // A stage whose SPECIFICATION is malformed is still refused, explain or
    // not: the pipeline is parsed and validated before it is planned.
    let bad = r
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$limit": "x" }],
            "explain": true,
            "cursor": {},
            "$db": "t",
        }))
        .body;
    assert_eq!(bad.get_f64("ok").unwrap(), 0.0, "{bad:?}");
}

/// `$merge` identifies target documents by its `on` fields, so those fields
/// must be backed by a UNIQUE index; `_id` always is. A merge on an
/// unindexed field is refused instead of silently merging onto whichever
/// duplicate it finds.
#[test]
fn merge_on_requires_a_unique_index() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1 }])
        .unwrap();
    engine
        .insert_documents("t", "dst", vec![doc! { "_id": 1, "email": "a@b" }])
        .unwrap();
    let r = Router::new(engine);

    // `$documents` needs a database-level aggregate, which is also where a
    // `$merge` into a named collection runs.
    let merge = |on: &str| -> Document {
        r.handle(op(doc! {
            "aggregate": 1_i32,
            "pipeline": [
                { "$documents": [{ "_id": 1, "email": "a@b" }] },
                { "$merge": { "into": "dst", "on": on } },
            ],
            "cursor": {},
            "$db": "t",
        }))
        .body
    };
    // No unique index on `email`: refused.
    let resp = merge("email");
    assert_eq!(resp.get_f64("ok").unwrap(), 0.0, "{resp:?}");
    assert_eq!(resp.get_i32("code").unwrap(), 51183, "{resp:?}");

    // A non-unique index is not enough: the constraint is the point.
    let plain = r
        .handle(op(doc! {
            "createIndexes": "dst",
            "indexes": [{ "key": { "email": 1_i32 }, "name": "email_1" }],
            "$db": "t",
        }))
        .body;
    assert_eq!(plain.get_f64("ok").unwrap(), 1.0, "{plain:?}");
    let resp = merge("email");
    assert_eq!(resp.get_i32("code").unwrap(), 51183, "{resp:?}");

    // With the unique index the same merge runs.
    let unique = r
        .handle(op(doc! {
            "createIndexes": "dst",
            "indexes": [{ "key": { "email": 1_i32 }, "name": "email_unique", "unique": true }],
            "$db": "t",
        }))
        .body;
    assert_eq!(unique.get_f64("ok").unwrap(), 1.0, "{unique:?}");
    let resp = merge("email");
    assert_eq!(resp.get_f64("ok").unwrap(), 1.0, "{resp:?}");

    // `_id` needs no extra index.
    let resp = merge("_id");
    assert_eq!(resp.get_f64("ok").unwrap(), 1.0, "{resp:?}");
}
