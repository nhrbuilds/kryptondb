//! Change-stream startup and batching.
//!
//! A change stream is an aggregation cursor over the engine's watch ring. This
//! module owns both ends: opening the tailable cursor and producing each batch
//! for `aggregate` / `getMore`.

use bson::{doc, Bson, Document};

use kryptondb_core::Engine;

use super::common::get_batch_size;
use crate::cursors::{ChangeCursor, CursorStore, MAX_BATCH};

/// Open a tailable change-stream cursor when `pipeline` starts with
/// `$changeStream`. Returns `None` for an ordinary aggregation pipeline.
pub fn start_change_stream(
    engine: &Engine,
    store: &CursorStore,
    body: &Document,
    ns: &str,
    pipeline: &[Document],
) -> Option<Document> {
    // $changeStream must be the first stage. Only future events are delivered;
    // `resumeAfter` (the `_id` of a prior event) reopens after that sequence.
    if !pipeline
        .first()
        .is_some_and(|s| s.contains_key("$changeStream"))
    {
        return None;
    }
    let spec = pipeline[0]
        .get_document("$changeStream")
        .cloned()
        .unwrap_or_default();
    // A watch on a VIEW is mongod's 166 (replica-set probe: "Namespace
    // <ns> is a view, not a collection"). A TIME-SERIES collection gets the
    // same 166, mongod 8.3 treats it as a view over its buckets, on a
    // standalone AND a replica set (probes 14/14c).
    {
        let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
        if !coll.is_empty() && coll != "$cmd.aggregate" {
            if engine.is_view(db, coll) || engine.timeseries_options(db, coll).is_some() {
                return Some(super::views::change_stream_on_view(db, coll));
            }
        }
    }
    // mongod's enumeration validation, with its exact text.
    let full_document = match spec.get_str("fullDocument") {
        Ok("updateLookup") => Some(FullDocumentMode::UpdateLookup),
        Ok("whenAvailable") => Some(FullDocumentMode::WhenAvailable),
        Ok("required") => Some(FullDocumentMode::Required),
        // mongod's "default" is the same as omitting the option.
        Ok("default") => None,
        Ok(other) => {
            return Some(doc! {
                "ok": 0.0,
                "errmsg": format!("Enumeration value '{other}' for field '$changeStream.fullDocument' is not a valid value."),
                "code": 2_i32, "codeName": "BadValue",
            })
        }
        Err(_) => None,
    };
    let full_document_before_change = match spec.get_str("fullDocumentBeforeChange") {
        Ok("whenAvailable") => Some(BeforeChangeMode::WhenAvailable),
        Ok("required") => Some(BeforeChangeMode::Required),
        Ok(other) => {
            return Some(doc! {
                "ok": 0.0,
                "errmsg": format!("Enumeration value '{other}' for field '$changeStream.fullDocumentBeforeChange' is not a valid value."),
                "code": 2_i32, "codeName": "BadValue",
            })
        }
        Err(_) => None,
    };
    let show_expanded_events = match spec.get("showExpandedEvents") {
        None => false,
        Some(Bson::Boolean(b)) => *b,
        Some(_) => {
            return Some(doc! {
                "ok": 0.0,
                "errmsg": "BSON field '$changeStream.showExpandedEvents' is the wrong type, expected type 'bool'",
                "code": 14_i32, "codeName": "TypeMismatch",
            })
        }
    };
    let bool_option = |name: &str| match spec.get(name) {
        None => Ok(false),
        Some(Bson::Boolean(b)) => Ok(*b),
        Some(v) => Err(doc! {
            "ok": 0.0,
            "errmsg": format!(
                "Field '{}' should be a boolean value, but found: {}",
                name,
                match v {
                    Bson::String(_) => "string",
                    Bson::Int32(_) | Bson::Int64(_) => "number",
                    Bson::Double(_) => "double",
                    Bson::Document(_) => "object",
                    Bson::Array(_) => "array",
                    Bson::Null => "null",
                    _ => "value",
                }
            ),
            "code": 14_i32,
            "codeName": "TypeMismatch",
        }),
    };
    let show_raw_update_description = match bool_option("showRawUpdateDescription") {
        Ok(b) => b,
        Err(reply) => return Some(reply),
    };
    let show_system_events = match bool_option("showSystemEvents") {
        Ok(b) => b,
        Err(reply) => return Some(reply),
    };
    let collection_less = ns.ends_with(".$cmd.aggregate");
    let stream_db = ns
        .strip_suffix(".$cmd.aggregate")
        .unwrap_or(ns.split_once('.').map(|(d, _)| d).unwrap_or(ns));
    let cluster = matches!(spec.get("allChangesForCluster"), Some(Bson::Boolean(true)));
    if cluster {
        // mongod: a cluster stream is admin-only and collection-less.
        if stream_db != "admin" || !collection_less {
            return Some(doc! {
                "ok": 0.0,
                "errmsg": format!("A $changeStream with 'allChangesForCluster:true' may only be opened on the 'admin' database, and with no collection name; found {ns}"),
                "code": 72_i32, "codeName": "InvalidOptions",
            });
        }
    } else if stream_db == "admin" && collection_less {
        // A database-level watch on the internal admin database.
        return Some(doc! {
            "ok": 0.0,
            "errmsg": "$changeStream may not be opened on the internal admin database",
            "code": 2_i32, "codeName": "BadValue",
        });
    }
    let resume_token = body
        .get("resumeAfter")
        .or_else(|| spec.get("resumeAfter"))
        .or_else(|| body.get("startAfter"))
        .or_else(|| spec.get("startAfter"));
    // A token from a fragment of a split event reopens at that event and
    // delivers the fragments after it, like mongod (probe: resuming from
    // fragment 1 delivered fragments 2 and 3).
    let after_fragment = resume_token
        .map(kryptondb_core::watch::fragment_from_token)
        .unwrap_or(0);
    let resume = resume_token
        .and_then(kryptondb_core::watch::seq_from_token)
        .filter(|v| *v > 0);
    // startAtOperationTime: only events written at or after the timestamp
    // are delivered (the sequence still advances past the skipped ones).
    let start_at = spec.get("startAtOperationTime").and_then(|v| match v {
        Bson::Timestamp(ts) => Some(ts.time as i64 * 1000 + (ts.increment % 1000) as i64),
        Bson::DateTime(dt) => Some(dt.timestamp_millis()),
        _ => None,
    });
    // A past operation time REPLAYS the ring's retained history (probe 18:
    // a watch started at T-100s received every event since T-100s), so the
    // stream begins at the ring's oldest event and the per-event boundary
    // filter skips the ones older than the op time. A resume token wins over
    // it (probe 18: both together open without error; the token pins the spot).
    let after_seq = match resume {
        Some(v) => v,
        None => {
            let reg = engine.watch_registry();
            match start_at {
                // oldest_seq is INCLUSIVE: the resume point is one below it so
                // the oldest retained event is delivered.
                Some(_) => reg.oldest_seq().saturating_sub(1).min(reg.latest_seq()),
                None => reg.latest_seq(),
            }
        }
    };
    // The stages mongod permits after $changeStream (probe 18: $match,
    // $project, $addFields, $set, $unset, $replaceRoot, $replaceWith, $redact
    // open; everything else is rejected). A known-but-forbidden stage is
    // IllegalOperation (20), $count reports its internal $group, while an
    // unknown name is the aggregation's 40324.
    const CHANGE_STREAM_STAGES: &[&str] = &[
        "$addFields",
        "$changeStreamSplitLargeEvent",
        "$match",
        "$project",
        "$redact",
        "$replaceRoot",
        "$replaceWith",
        "$set",
        "$unset",
    ];
    const KNOWN_AGG_STAGES: &[&str] = &[
        "$addFields",
        "$bucket",
        "$bucketAuto",
        "$changeStream",
        "$collStats",
        "$count",
        "$densify",
        "$documents",
        "$facet",
        "$fill",
        "$geoNear",
        "$graphLookup",
        "$group",
        "$indexStats",
        "$limit",
        "$listCatalog",
        "$listLocalSessions",
        "$listSampledQueries",
        "$listSearchIndexes",
        "$listSessions",
        "$lookup",
        "$match",
        "$merge",
        "$out",
        "$planCacheStats",
        "$project",
        "$rankFusion",
        "$score",
        "$scoreFusion",
        "$redact",
        "$replaceRoot",
        "$replaceWith",
        "$sample",
        "$search",
        "$set",
        "$setWindowFields",
        "$shardedDataDistribution",
        "$skip",
        "$sort",
        "$sortByCount",
        "$unionWith",
        "$unset",
        "$unwind",
        "$vectorSearch",
    ];
    // mongod: `$changeStreamSplitLargeEvent` must be the last stage, exactly
    // once (probe: a following $match or a second split stage is code
    // 7182802 Location7182802).
    let mut split_large_events = false;
    for (offset, stage) in pipeline.iter().skip(1).enumerate() {
        if stage.contains_key("$changeStreamSplitLargeEvent") && offset + 2 != pipeline.len() {
            return Some(doc! {
                "ok": 0.0,
                "errmsg": "$changeStreamSplitLargeEvent must be the last stage in the pipeline",
                "code": 7_182_802_i32,
                "codeName": "Location7182802",
            });
        }
    }
    let mut stages: Vec<Document> = Vec::new();
    for stage in pipeline.iter().skip(1) {
        let Some((name, value)) = stage.iter().next() else {
            continue;
        };
        if !CHANGE_STREAM_STAGES.contains(&name.as_str()) {
            // $count is $group + $project under the hood (probe 18: the
            // rejection names $group).
            let reported = if name == "$count" {
                "$group"
            } else {
                name.as_str()
            };
            if KNOWN_AGG_STAGES.contains(&reported) {
                return Some(doc! {
                    "ok": 0.0,
                    "errmsg": format!("{reported} is not permitted in a $changeStream pipeline"),
                    "code": 20_i32,
                    "codeName": "IllegalOperation",
                });
            }
            return Some(doc! {
                "ok": 0.0,
                "errmsg": format!("Unrecognized pipeline stage name: '{}'", name),
                "code": 40324_i32,
                "codeName": "Location40324",
            });
        }
        // The split stage fragments events larger than 16 MiB at delivery
        // time; it is recorded on the cursor, not run as a per-document stage.
        if name == "$changeStreamSplitLargeEvent" {
            if !matches!(value, Bson::Document(_)) {
                return Some(doc! {
                    "ok": 0.0,
                    "errmsg": "$changeStreamSplitLargeEvent requires a document",
                    "code": 40323_i32,
                });
            }
            split_large_events = true;
            continue;
        }
        // $match and $project need document specs; the other permitted stages
        // take mongod's own forms ($unset a string/array, $redact a string
        // expression, both probed) and run_pipeline validates them.
        if name == "$match" || name == "$project" {
            let Bson::Document(spec) = value else {
                return Some(
                    doc! { "ok": 0.0, "errmsg": format!("stage {} requires a document", name), "code": 40323_i32 },
                );
            };
            let validation = if name == "$match" {
                kryptondb_core::document::validate_filter(spec)
            } else {
                kryptondb_core::document::validate_projection(spec)
            };
            if let Err(e) = validation {
                return Some(crate::commands::common::filter_error_reply(e));
            }
        }
        stages.push(stage.clone());
    }
    let Some(id) = store.store_change(
        ns,
        after_seq,
        after_fragment,
        stages.clone(),
        full_document,
        full_document_before_change,
        cluster,
        start_at,
        show_expanded_events,
        split_large_events,
        show_raw_update_description,
        show_system_events,
    ) else {
        return Some(crate::commands::common::cursor_limit_reply());
    };
    let cc = ChangeCursor {
        after_seq,
        after_fragment,
        ns: ns.to_string(),
        stages,
        full_document,
        full_document_before_change,
        cluster,
        start_at,
        show_expanded_events,
        split_large_events,
        show_raw_update_description,
        show_system_events,
    };
    Some(change_stream_batch(
        engine,
        store,
        id,
        &cc,
        get_batch_size(body),
        "firstBatch",
    ))
}

/// The `$changeStream fullDocument` modes, mongod's enumeration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullDocumentMode {
    /// Resolve the document's CURRENT state at delivery time.
    UpdateLookup,
    /// Attach the recorded post-image, or null when the collection records
    /// none.
    WhenAvailable,
    /// Attach the recorded post-image; a missing one fails the batch with
    /// mongod's code 47.
    Required,
}

/// The `$changeStream fullDocumentBeforeChange` modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeforeChangeMode {
    WhenAvailable,
    Required,
}

/// mongod's change-stream event size limit: 16 MiB.
const MAX_EVENT_SIZE: usize = 16 * 1024 * 1024;

/// `$changeStreamSplitLargeEvent`: fragment an oversized event exactly like
/// mongod 9.0.9. The first fragment keeps the event metadata and
/// `fullDocument`; `fullDocumentBeforeChange` and `updateDescription` move to
/// their own fragments (probed: a 3-fragment update carried them in that
/// order, each fragment under 16 MiB, each with its own resume token). An
/// event with neither optional field is delivered unsplit even when it is
/// close to the limit, matching the probe where a full-size insert event was
/// not fragmented.
/// A section of mongod's raw update diff, created on first use.
fn raw_section<'a>(parent: &'a mut Document, key: &str) -> &'a mut Document {
    if !parent.contains_key(key) {
        parent.insert(key.to_string(), Bson::Document(Document::new()));
    }
    match parent.get_mut(key) {
        Some(Bson::Document(d)) => d,
        _ => unreachable!("raw_section always inserts a document"),
    }
}

/// Apply one changed path to the raw diff: `s<path>` sections, `a: true` +
/// `u<index>` for arrays, and `u`/`i`/`d` at the leaf.
fn raw_apply(diff: &mut Document, path: &str, kind: &str, value: Bson) {
    let segs: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return;
    }
    let mut cur = diff;
    for i in 0..segs.len() - 1 {
        let section_key = format!("s{}", segs[i]);
        let next_is_index = segs[i + 1].parse::<usize>().is_ok();
        let section = raw_section(cur, &section_key);
        if next_is_index {
            section.insert("a", Bson::Boolean(true));
        }
        cur = section;
    }
    let last = segs[segs.len() - 1];
    if last.parse::<usize>().is_ok() {
        cur.insert(format!("u{last}"), value);
    } else {
        raw_section(cur, kind).insert(last.to_string(), value);
    }
}

/// mongod's `rawUpdateDescription`: `{$v: 2, diff: …}` built from the
/// change event's `updatedFields`/`removedFields`.
fn raw_update_description(ud: &Document) -> Bson {
    let mut diff = Document::new();
    if let Ok(removed) = ud.get_array("removedFields") {
        for field in removed {
            if let Bson::String(path) = field {
                raw_apply(&mut diff, path, "d", Bson::Boolean(false));
            }
        }
    }
    if let Ok(updated) = ud.get_document("updatedFields") {
        for (path, value) in updated {
            raw_apply(&mut diff, path, "u", value.clone());
        }
    }
    Bson::Document(doc! { "$v": 2_i32, "diff": diff })
}

fn split_large_event(mut event: Document) -> Vec<Document> {
    let before = event.remove("fullDocumentBeforeChange");
    let update = event.remove("updateDescription");
    let fragments = 1 + usize::from(before.is_some()) + usize::from(update.is_some());
    if fragments == 1 {
        return vec![event];
    }
    let size = bson::to_vec(&event).map(|bytes| bytes.len()).unwrap_or(0)
        + before
            .as_ref()
            .and_then(|b| bson::to_vec(b).ok())
            .map(|b| b.len())
            .unwrap_or(0)
        + update
            .as_ref()
            .and_then(|u| bson::to_vec(u).ok())
            .map(|u| u.len())
            .unwrap_or(0);
    if size <= MAX_EVENT_SIZE {
        // Put the fields back: the event fits, so it is delivered whole.
        if let Some(before) = before {
            event.insert("fullDocumentBeforeChange", before);
        }
        if let Some(update) = update {
            event.insert("updateDescription", update);
        }
        return vec![event];
    }
    let seq = event
        .get("_id")
        .and_then(kryptondb_core::watch::seq_from_token);
    let token = |fragment: u32| match seq {
        Some(seq) => kryptondb_core::watch::resume_token_fragment(seq, fragment),
        None => event.get("_id").cloned().unwrap_or(Bson::Null),
    };
    let mut out = Vec::with_capacity(fragments);
    // Fragment 1: everything except the optional payload fields.
    let mut first = Document::new();
    first.insert("_id", token(1));
    first.insert(
        "splitEvent",
        doc! { "fragment": 1_i32, "of": fragments as i32 },
    );
    for (key, value) in &event {
        if key == "_id" {
            continue;
        }
        first.insert(key.clone(), value.clone());
    }
    out.push(first);
    let mut n = 2_i32;
    if let Some(before) = before {
        out.push(doc! {
            "_id": token(n as u32),
            "splitEvent": { "fragment": n, "of": fragments as i32 },
            "fullDocumentBeforeChange": before,
        });
        n += 1;
    }
    if let Some(update) = update {
        out.push(doc! {
            "_id": token(n as u32),
            "splitEvent": { "fragment": n, "of": fragments as i32 },
            "updateDescription": update,
        });
    }
    out
}

/// Build one change-stream batch at `cc.after_seq`, advancing the cursor. When
/// the ring has already evicted the resume point, deliver `invalidate` and close.
pub fn change_stream_batch(
    engine: &Engine,
    store: &CursorStore,
    id: i64,
    cc: &ChangeCursor,
    batch_size: usize,
    batch_field: &str,
) -> Document {
    let registry = engine.watch_registry();
    // Inclusive: a resume token from a split event points at the event that
    // owns the remaining fragments.
    let (events, lagged) = if cc.after_fragment > 0 {
        registry.events_from(cc.after_seq, true, MAX_BATCH)
    } else {
        registry.events_after(cc.after_seq, MAX_BATCH)
    };
    let pbrt = kryptondb_core::watch::resume_token(registry.latest_seq());
    if lagged {
        store.kill(id);
        let invalidate = Bson::Document(doc! {
            "_id": kryptondb_core::watch::resume_token(registry.latest_seq()),
            "operationType": "invalidate",
        });
        let mut cursor = Document::new();
        cursor.insert("id", 0_i64);
        cursor.insert("ns", cc.ns.clone());
        cursor.insert(batch_field, Bson::Array(vec![invalidate]));
        cursor.insert("postBatchResumeToken", pbrt);
        return doc! { "cursor": cursor, "ok": 1.0 };
    }
    let mut next = cc.after_seq;
    let mut next_fragment = cc.after_fragment;
    let mut docs = Vec::new();
    let mut closed = false;
    // A change stream only sees events in its own namespace: a stream on
    // `db.a` must not observe `db.b`, and a drop in `db.b` must not close it.
    // A cluster stream (allChangesForCluster on admin) sees everything.
    let scope = kryptondb_core::watch::NamespaceScope::from_ns(&cc.ns);
    // A resume token can point into the middle of a split event. `already`
    // is the number of that event's fragments the client has seen; they are
    // regenerated and skipped, so the remaining fragments are delivered
    // exactly once (`events_from` includes the anchor event for this case).
    let mut already = if cc.after_fragment > 0 {
        cc.after_fragment
    } else {
        0
    };
    'events: for ev in events {
        if ev.seq < cc.after_seq {
            continue;
        }
        if ev.seq == cc.after_seq && already == 0 {
            // The anchor was fully delivered before the resume.
            continue;
        }
        // The four expanded kinds only exist for showExpandedEvents streams.
        if !cc.show_expanded_events
            && matches!(ev.op, "create" | "createIndexes" | "dropIndexes" | "modify")
        {
            next = ev.seq;
            next_fragment = 0;
            continue;
        }
        // A collection drop invalidates only the stream ON that collection;
        // database- and cluster-scoped streams keep running past it.
        if ev.op == "invalidate"
            && ev.invalidate_coll_only
            && scope.coll.is_none()
            && !scope.cluster
        {
            next = ev.seq;
            next_fragment = 0;
            continue;
        }
        // startAtOperationTime: events written before the timestamp are
        // skipped.
        if let Some(start_ms) = cc.start_at {
            if ev.wall_time.timestamp_millis() < start_ms {
                next = ev.seq;
                next_fragment = 0;
                continue;
            }
        }
        if !scope.matches(&ev.ns) {
            next = ev.seq;
            next_fragment = 0;
            continue;
        }
        let mut d = kryptondb_core::watch::event_to_doc(&ev);
        // collectionUUID and operationDescription exist only on
        // showExpandedEvents streams; rename keeps its top-level `to`.
        if !cc.show_expanded_events {
            d.remove("collectionUUID");
            d.remove("operationDescription");
            d.remove("stateBeforeChange");
        } else if d.get("collectionUUID").is_none() && ev.op != "invalidate" {
            if let Some((db, coll)) = ev.ns.split_once('.') {
                if let Some(uuid) = engine.collection_uuid(db, coll) {
                    if let Some(bin) = kryptondb_core::watch::uuid_to_bson(&uuid) {
                        d.insert("collectionUUID", bin);
                    }
                }
            }
        }
        // showRawUpdateDescription replaces updateDescription with mongod's
        // BSON diff view (`$v: 2`): `u` updates, `i` inserts, `d` removals,
        // and `s<path>` sections (with `a: true` + `u<index>` for arrays).
        if cc.show_raw_update_description {
            if let Some(Bson::Document(ud)) = d.remove("updateDescription") {
                d.insert("rawUpdateDescription", raw_update_description(&ud));
            }
        }
        if ev.op == "invalidate" {
            closed = true;
            docs.push(d);
            next = ev.seq;
            next_fragment = 0;
            break;
        }
        // The image modes apply to update, delete and replace events.
        if matches!(ev.op, "update" | "delete" | "replace") {
            match cc.full_document_before_change {
                Some(BeforeChangeMode::Required) => {
                    let Some(pre) = &ev.pre_image else {
                        return doc! {
                            "ok": 0.0,
                            "errmsg": format!(
                                "Change stream was configured to require a pre-image for all update, delete and replace events, but the pre-image was not found for event: {{operationType: \"{}\"}}",
                                ev.op
                            ),
                            "code": 47_i32,
                            "codeName": "NodeNotFound",
                        };
                    };
                    d.insert(
                        "fullDocumentBeforeChange",
                        Bson::Document(pre.parse().clone()),
                    );
                }
                Some(BeforeChangeMode::WhenAvailable) => {
                    // mongod delivers null when the collection records no
                    // images.
                    d.insert(
                        "fullDocumentBeforeChange",
                        match &ev.pre_image {
                            Some(pre) => Bson::Document(pre.parse().clone()),
                            None => Bson::Null,
                        },
                    );
                }
                None => {
                    if let Some(pre) = &ev.pre_image {
                        d.insert(
                            "fullDocumentBeforeChange",
                            Bson::Document(pre.parse().clone()),
                        );
                    }
                }
            }
            // fullDocument: the post-image for update/replace, nothing for
            // delete (mongod: a delete event has no post-image field).
            if ev.op != "delete" {
                match cc.full_document {
                    Some(FullDocumentMode::Required) => {
                        let Some(post) = &ev.post_image else {
                            return doc! {
                                "ok": 0.0,
                                "errmsg": format!(
                                    "Change stream was configured to require a post-image for all update events, but the post-image was not found for event: {{operationType: \"{}\"}}",
                                    ev.op
                                ),
                                "code": 47_i32,
                                "codeName": "NodeNotFound",
                            };
                        };
                        d.insert("fullDocument", Bson::Document(post.parse().clone()));
                    }
                    Some(FullDocumentMode::WhenAvailable) => {
                        d.insert(
                            "fullDocument",
                            match &ev.post_image {
                                Some(post) => Bson::Document(post.parse().clone()),
                                None => Bson::Null,
                            },
                        );
                    }
                    Some(FullDocumentMode::UpdateLookup) => {
                        // Resolve the document's CURRENT state. A dropped or
                        // deleted document contributes nothing.
                        if let Some((db, coll)) = ev.ns.split_once('.') {
                            if let Some(current) = engine
                                .find_all_documents_in(db, coll, None, None)
                                .ok()
                                .and_then(|docs| {
                                    let id = match &ev.document_key {
                                        kryptondb_core::watch::DocumentKey::Id(v) => Some(v),
                                        _ => None,
                                    };
                                    docs.into_iter().find(|doc| doc.get("_id") == id)
                                })
                            {
                                d.insert("fullDocument", Bson::Document(current));
                            }
                        }
                    }
                    None => {
                        // mongod's default: no fullDocument on update events
                        // (the recorded post-image still surfaces when the
                        // collection records images).
                        if let Some(post) = &ev.post_image {
                            d.insert("fullDocument", Bson::Document(post.parse().clone()));
                        }
                    }
                }
            }
        }
        // The user stages run per event, in order. Every one of them is a
        // per-document stage (probed whitelist: $match, $project, $addFields,
        // $set, $unset, $replaceRoot, $replaceWith, $redact), so a one-doc
        // pipeline call is exact, including mongod's rule that a filtered
        // event is consumed (the cursor advances past it) while batch-cut
        // events are redelivered.
        let out = if cc.stages.is_empty() {
            vec![d]
        } else {
            let (db, coll) = match cc.ns.split_once('.') {
                Some((db, coll)) => (db, coll),
                None => (cc.ns.as_str(), ""),
            };
            match super::aggregation::run_pipeline(
                engine,
                db,
                coll,
                &cc.stages,
                Some(vec![d]),
                None,
                None,
            ) {
                Ok(out) => out,
                Err(e) => return e,
            }
        };
        let mut fragment_index = 0_u32;
        for out_doc in out {
            let fragments = if cc.split_large_events {
                split_large_event(out_doc)
            } else {
                vec![out_doc]
            };
            for fragment in fragments {
                fragment_index += 1;
                if ev.seq == cc.after_seq && fragment_index <= already {
                    continue;
                }
                if docs.len() >= batch_size {
                    // The batch ends before this fragment is delivered. If
                    // earlier fragments of this same event were returned,
                    // keep this event as the anchor. Otherwise preserve the
                    // previous event's position so getMore retries `ev`;
                    // advancing to its seq here skipped one event at every
                    // batch boundary.
                    if fragment_index == 1 {
                        next = ev.seq.saturating_sub(1);
                        next_fragment = 0;
                    } else {
                        next = ev.seq;
                        next_fragment = fragment_index - 1;
                    }
                    break 'events;
                }
                docs.push(fragment);
            }
        }
        next = ev.seq;
        next_fragment = 0;
        already = 0;
    }
    if closed {
        store.kill(id);
    } else {
        store.set_change_position(id, next, next_fragment);
    }
    let batch: Vec<Bson> = docs.into_iter().map(Bson::Document).collect();
    let cursor_id = if closed { 0_i64 } else { id };
    let mut cursor = Document::new();
    cursor.insert("id", cursor_id);
    cursor.insert("ns", cc.ns.clone());
    cursor.insert(batch_field, Bson::Array(batch));
    cursor.insert("postBatchResumeToken", pbrt);
    cursor.insert("tailable", true);
    doc! { "cursor": cursor, "ok": 1.0 }
}
