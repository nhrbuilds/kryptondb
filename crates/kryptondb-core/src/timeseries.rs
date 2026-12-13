//! Time-series collections: mongod stores measurements in
//! `system.buckets.<coll>` and presents them as a view of individual
//! documents. kryptondb packs **uncompressed v1** buckets (`control.version: 1`,
//! `data.<field>` as a document of `"0"/"1"/…` columns) and unpacks on
//! find/count/aggregate. Bucket grouping, min/max, meta, count and OID
//! timestamps follow live mongod 9.0.9. BSON Column (v2, subtype 07) is not
//! written.

use std::cmp::Ordering;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::Arc;

use bson::oid::ObjectId;
use bson::{Bson, Document};

use crate::collation::MongodCollator;
use crate::collection::{CollectionState, TimeSeriesSpec};
use crate::database::DatabaseState;
use crate::document::{matches, matches_collated, validate_filter};
use crate::engine::{Engine, EngineError, InsertOutcome};
use crate::idkey::IdKey;

/// Prefix mongod uses for the backing buckets collection.
pub const BUCKETS_PREFIX: &str = "system.buckets.";

/// mongod's default cap on measurements per bucket.
const MAX_MEASUREMENTS_PER_BUCKET: i32 = 1000;

static BUCKET_SEQ: AtomicU32 = AtomicU32::new(1);

/// `system.buckets.<user>`.
pub fn buckets_coll_name(user: &str) -> String {
    format!("{BUCKETS_PREFIX}{user}")
}

/// True when `name` is a buckets backing collection.
pub fn is_buckets_coll(name: &str) -> bool {
    name.starts_with(BUCKETS_PREFIX)
}

/// `(bucketRoundingSeconds, bucketMaxSpanSeconds)` for a granularity.
///
/// mongod 9.0.9: seconds 60/3600, minutes
/// 3600/86400, hours 86400/2592000.
pub fn granularity_seconds(granularity: &str) -> (i64, i64) {
    match granularity {
        "minutes" => (3600, 86_400),
        "hours" => (86_400, 2_592_000),
        _ => (60, 3600),
    }
}

/// The collection's effective bucket span: explicit create-time overrides
/// win over the granularity table (mongod echoes and uses them, probed
/// `bucketMaxSpanSeconds: 100` on a custom create).
pub fn bucket_span_seconds(spec: &TimeSeriesSpec) -> (i64, i64) {
    let (rounding, max_span) = granularity_seconds(&spec.granularity);
    (
        spec.bucket_rounding_seconds.unwrap_or(rounding),
        spec.bucket_max_span_seconds.unwrap_or(max_span),
    )
}

/// Floor `time_ms` to `rounding_s` seconds, like mongod's bucket start.
pub fn bucket_start_ms(time_ms: i64, rounding_s: i64) -> i64 {
    let r = rounding_s.saturating_mul(1000);
    if r <= 0 {
        return time_ms;
    }
    time_ms.div_euclid(r).saturating_mul(r)
}

/// Milliseconds from a time-series timeField value. Only BSON Date is valid.
pub fn measurement_time_ms(value: &Bson) -> Option<i64> {
    match value {
        Bson::DateTime(dt) => Some(dt.timestamp_millis()),
        _ => None,
    }
}

fn control_count(bucket: &Document) -> i32 {
    bucket
        .get_document("control")
        .ok()
        .and_then(|c| match c.get("count") {
            Some(Bson::Int32(n)) => Some(*n),
            Some(Bson::Int64(n)) => Some(*n as i32),
            Some(Bson::Double(n)) => Some(*n as i32),
            _ => None,
        })
        .unwrap_or(0)
}

fn oid_start_ms(bucket: &Document) -> Option<i64> {
    bucket
        .get_object_id("_id")
        .ok()
        .map(|oid| oid.timestamp().timestamp_millis())
}

fn meta_of(bucket: &Document) -> Option<&Bson> {
    bucket.get("meta")
}

fn measurement_meta<'a>(spec: &TimeSeriesSpec, doc: &'a Document) -> Option<&'a Bson> {
    spec.meta_field.as_ref().and_then(|f| doc.get(f.as_str()))
}

fn meta_eq(a: Option<&Bson>, b: Option<&Bson>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Bson::Null), None) | (None, Some(Bson::Null)) => true,
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn column_get(col: &Bson, index: &str) -> Option<Bson> {
    match col {
        Bson::Document(d) => d.get(index).cloned(),
        Bson::Array(arr) => index
            .parse::<usize>()
            .ok()
            .and_then(|i| arr.get(i).cloned()),
        _ => None,
    }
}

/// Unpack one v1 (or mixed) bucket into measurements.
///
/// The measurement carries its OWN `_id`: mongod returns it (probed
/// 9.0.9), and it is one of the bucket's columns.
///
/// The FIELD ORDER is mongod's: the time field first and the meta field
/// second (probed 9.0.9),
/// then the other columns in the bucket's order. That order is mongod's
/// own hashed column order, so that order is not compared: it is not part
/// of the contract a client can rely on.
///
/// Measurements come back in TIME order within the bucket (mongod sorts
/// the columns on unpack; probed: out-of-order inserts read time-sorted).
pub fn unpack_bucket(bucket: &Document, spec: &TimeSeriesSpec) -> Vec<Document> {
    let count = control_count(bucket).max(0) as usize;
    let data = match bucket.get_document("data") {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let key = i.to_string();
        let mut m = Document::new();
        // The time field first, then the meta field, then the other
        // columns in the bucket's order (mongod's own order, probed
        // 9.0.9).
        if let Some(col) = data.get(spec.time_field.as_str()) {
            if let Some(v) = column_get(col, &key) {
                m.insert(spec.time_field.clone(), v);
            }
        }
        if let Some(field) = &spec.meta_field {
            if let Some(v) = meta_of(bucket) {
                if !matches!(v, Bson::Null) {
                    m.insert(field.clone(), v.clone());
                }
            }
        }
        for (field, col) in data {
            if field == spec.time_field.as_str() {
                continue;
            }
            if let Some(v) = column_get(col, &key) {
                m.insert(field.clone(), v);
            }
        }
        out.push(m);
    }
    // Time order, stable so non-Date/missing timeFields keep column order.
    let tf = &spec.time_field;
    out.sort_by_key(|m| m.get(tf).and_then(measurement_time_ms).unwrap_or(i64::MAX));
    out
}

fn new_bucket_id(start_ms: i64) -> ObjectId {
    let secs = u32::try_from((start_ms / 1000).max(0)).unwrap_or(0);
    let n = BUCKET_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut bytes = [0u8; 12];
    bytes[0..4].copy_from_slice(&secs.to_be_bytes());
    bytes[4..8].copy_from_slice(&n.to_be_bytes());
    ObjectId::from_bytes(bytes)
}

fn min_bson(a: &Bson, b: &Bson) -> Bson {
    if crate::document::cmp_values_total(a, b) == Ordering::Less {
        a.clone()
    } else {
        b.clone()
    }
}

fn max_bson(a: &Bson, b: &Bson) -> Bson {
    if crate::document::cmp_values_total(a, b) == Ordering::Greater {
        a.clone()
    } else {
        b.clone()
    }
}

fn column_insert(data: &mut Document, field: &str, index: &str, value: Bson) {
    match data.get_mut(field) {
        Some(Bson::Document(col)) => {
            col.insert(index, value);
        }
        _ => {
            let mut col = Document::new();
            col.insert(index, value);
            data.insert(field, Bson::Document(col));
        }
    }
}

fn fold_minmax(control: &mut Document, field: &str, value: &Bson) {
    for (key, fold) in [
        ("min", min_bson as fn(&Bson, &Bson) -> Bson),
        ("max", max_bson),
    ] {
        let slot = match control.get_mut(key) {
            Some(Bson::Document(d)) => d,
            _ => {
                control.insert(key, Bson::Document(Document::new()));
                match control.get_mut(key) {
                    Some(Bson::Document(d)) => d,
                    _ => continue,
                }
            }
        };
        match slot.get(field) {
            Some(prev) => {
                let next = fold(prev, value);
                slot.insert(field, next);
            }
            None => {
                slot.insert(field, value.clone());
            }
        }
    }
}

fn time_field_error(spec: &TimeSeriesSpec) -> EngineError {
    // mongod's insert-time shape (probed 14b): a missing or non-Date
    // timeField is a per-document code 2 with this message.
    EngineError::QueryPlan {
        code: 2,
        message: format!(
            "'{}' must be present and contain a valid BSON UTC datetime value",
            spec.time_field
        ),
    }
}

/// Append one measurement to `buckets`, creating a v1 bucket when needed.
pub fn append_measurement(
    buckets: &mut CollectionState,
    spec: &TimeSeriesSpec,
    doc: &Document,
) -> Result<(), EngineError> {
    let time_v = doc
        .get(&spec.time_field)
        .ok_or_else(|| time_field_error(spec))?;
    let time_ms = measurement_time_ms(time_v).ok_or_else(|| time_field_error(spec))?;
    let (rounding_s, max_span_s) = bucket_span_seconds(spec);
    let max_span_ms = max_span_s.saturating_mul(1000);
    let meta = measurement_meta(spec, doc);

    let mut found: Option<Bson> = None;
    for bucket in buckets.values() {
        if !meta_eq(meta_of(bucket), meta) {
            continue;
        }
        let Some(start) = oid_start_ms(bucket) else {
            continue;
        };
        if time_ms < start || time_ms >= start.saturating_add(max_span_ms) {
            continue;
        }
        if control_count(bucket) >= MAX_MEASUREMENTS_PER_BUCKET {
            continue;
        }
        if let Some(id) = bucket.get("_id").cloned() {
            found = Some(id);
            break;
        }
    }

    if let Some(id) = found {
        let dk = IdKey::of(&id);
        let mut bucket = buckets
            .get_by_dk(dk.as_bytes())
            .cloned()
            .ok_or_else(|| EngineError::InvalidQuery("missing timeseries bucket".into()))?;
        write_measurement_into(&mut bucket, spec, doc)?;
        let bytes = crate::collection::doc_bytes(&bucket);
        buckets.remove_by_dk(dk.as_bytes());
        let stored = crate::raw::StoredDoc::from_document(bucket)
            .ok_or_else(|| crate::engine::EngineError::DocTooLargeUpsert)?;
        buckets.insert_prepared_batch(vec![(dk, id, stored, bytes)]);
        return Ok(());
    }

    let start_ms = bucket_start_ms(time_ms, rounding_s);
    let id = Bson::ObjectId(new_bucket_id(start_ms));
    let mut bucket = Document::new();
    bucket.insert("_id", id.clone());
    let mut control = Document::new();
    control.insert("version", 1_i32);
    control.insert("count", 0_i32);
    control.insert("min", Bson::Document(Document::new()));
    control.insert("max", Bson::Document(Document::new()));
    bucket.insert("control", Bson::Document(control));
    if let Some(v) = meta {
        bucket.insert("meta", v.clone());
    }
    bucket.insert("data", Bson::Document(Document::new()));
    write_measurement_into(&mut bucket, spec, doc)?;
    let bytes = crate::collection::doc_bytes(&bucket);
    let dk = IdKey::of(&id);
    let stored = crate::raw::StoredDoc::from_document(bucket)
        .ok_or_else(|| crate::engine::EngineError::DocTooLargeUpsert)?;
    buckets.insert_prepared_batch(vec![(dk, id, stored, bytes)]);
    Ok(())
}

fn write_measurement_into(
    bucket: &mut Document,
    spec: &TimeSeriesSpec,
    doc: &Document,
) -> Result<(), EngineError> {
    let count = control_count(bucket);
    let index = count.to_string();
    match bucket.get_mut("control") {
        Some(Bson::Document(c)) => {
            c.insert("count", count + 1);
        }
        _ => {
            return Err(EngineError::InvalidQuery(
                "timeseries bucket missing control".into(),
            ))
        }
    }
    if !matches!(bucket.get("data"), Some(Bson::Document(_))) {
        bucket.insert("data", Bson::Document(Document::new()));
    }
    let data = match bucket.get_mut("data") {
        Some(Bson::Document(d)) => d,
        _ => {
            return Err(EngineError::InvalidQuery(
                "timeseries bucket missing data".into(),
            ))
        }
    };
    for (field, value) in doc {
        // The measurement's own `_id` is a column of its own: mongod
        // returns it with the measurement (probed 9.0.9).
        if spec.meta_field.as_deref() == Some(field.as_str()) {
            continue;
        }
        column_insert(data, field, &index, value.clone());
    }
    let fields: Vec<(String, Bson)> = doc
        .iter()
        .filter(|(f, _)| *f != "_id" && spec.meta_field.as_deref() != Some(f.as_str()))
        .map(|(f, v)| (f.clone(), v.clone()))
        .collect();
    let control = match bucket.get_mut("control") {
        Some(Bson::Document(c)) => c,
        _ => return Ok(()),
    };
    for (field, value) in fields {
        fold_minmax(control, &field, &value);
    }
    Ok(())
}

fn pack_measurements(
    spec: &TimeSeriesSpec,
    docs: Vec<Document>,
) -> Result<CollectionState, EngineError> {
    let mut buckets = CollectionState::new();
    for doc in docs {
        append_measurement(&mut buckets, spec, &doc)?;
    }
    Ok(buckets)
}

fn unpack_all(buckets: &CollectionState, spec: &TimeSeriesSpec) -> Vec<Document> {
    let mut out = Vec::new();
    // Buckets read in `_id` order: kryptondb's bucket ids derive from the bucket
    // start time, so this is time order (the record store's own order is
    // insertion order, which is not, for out-of-order inserts).
    for (dk, _) in buckets.id_index.iter() {
        if let Some(bucket) = buckets.get_by_dk(dk.as_bytes()) {
            out.extend(unpack_bucket(bucket, spec));
        }
    }
    out
}

fn virtual_from_measurements(docs: Vec<Document>) -> CollectionState {
    let mut virt = CollectionState::new();
    let mut seq = 0_i64;
    let mut batch = Vec::with_capacity(docs.len());
    for doc in docs {
        seq += 1;
        let id = Bson::Int64(seq);
        let bytes = crate::collection::doc_bytes(&doc);
        let dk = IdKey::of(&id);
        // A measurement over the BSON window cannot exist (the wire cap is
        // 16MiB); an unencodable one is skipped rather than failing the
        // whole virtual view.
        if let Some(stored) = crate::raw::StoredDoc::from_document(doc) {
            batch.push((dk, id, stored, bytes));
        }
    }
    virt.insert_prepared_batch(batch);
    virt
}

fn ts_update_forbidden(message: &str) -> EngineError {
    EngineError::QueryPlan {
        code: 72,
        message: message.to_string(),
    }
}

/// mongod runs every direct write to `system.buckets.*` through bucket
/// validation (probes 14b/14c: even a well-formed hand-built v1 bucket
/// fails the `_id`-embedded-timestamp vs `control.min` match). kryptondb rejects
/// direct bucket INSERTS with the same two observed shapes: the timestamp
/// mismatch when one is computable, the bucket-schema failure otherwise.
pub fn direct_bucket_write_error(doc: &Document) -> EngineError {
    let oid_ms = doc
        .get_object_id("_id")
        .ok()
        .map(|o| o.timestamp().timestamp_millis());
    let min_ms = doc
        .get_document("control")
        .ok()
        .and_then(|c| c.get_document("min").ok())
        .and_then(|m| m.iter().find_map(|(_, v)| measurement_time_ms(v)));
    if let (Some(oid), Some(min)) = (oid_ms, min_ms) {
        if oid / 1000 != min / 1000 {
            return EngineError::QueryPlan {
                code: 121,
                message: format!(
                    "BadValue: Bucket _id: {} :: caused by :: Mismatch between the embedded timestamp {} in the time-series bucket '_id' field and the timestamp {} in 'control.min' field.",
                    doc.get_object_id("_id").map(|o| o.to_string()).unwrap_or_default(),
                    render_utc(oid),
                    render_utc(min),
                ),
            };
        }
    }
    let id = doc
        .get("_id")
        .map(|v| v.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    EngineError::QueryPlan {
        code: 121,
        message: format!(
            "Location10065: Bucket _id: {id} :: caused by :: invalid parameter: expected an object ()"
        ),
    }
}

/// `2026-11-11T19:23:20.000+06:00`-shaped rendering (kryptondb renders UTC).
fn render_utc(ms: i64) -> String {
    use chrono::TimeZone;
    let dt = chrono::Utc
        .timestamp_millis_opt(ms)
        .single()
        .unwrap_or_default();
    dt.format("%Y-%m-%dT%H:%M:%S%.3f+00:00").to_string()
}

fn meta_only_set(update: &Document, meta: &str) -> bool {
    if update.len() != 1 {
        return false;
    }
    let Some(Bson::Document(set)) = update.get("$set") else {
        return false;
    };
    set.len() == 1 && set.keys().next().map(|k| k.as_str()) == Some(meta)
}

/// mongod's update rejections for time-series collections, in its check
/// order, with the exact probed messages (probe 14b/14c on 9.0.9).
fn ts_update_check(
    spec: &TimeSeriesSpec,
    update: &Document,
    pipeline: Option<&[Document]>,
    multi: bool,
    upsert: bool,
) -> Result<(), EngineError> {
    if upsert {
        return Err(ts_update_forbidden(
            "Cannot perform an upsert on a time-series collection",
        ));
    }
    if !multi {
        return Err(ts_update_forbidden(
            "Cannot perform a non-multi update on a time-series collection",
        ));
    }
    if pipeline.is_some() {
        return Err(ts_update_forbidden(
            "Cannot perform an update on a time-series collection using a pipeline update",
        ));
    }
    // A document without any $-operator is a replacement update.
    let is_replacement = update.keys().all(|k| !k.starts_with('$'));
    if is_replacement {
        return Err(ts_update_forbidden(
            "Cannot perform an update on a time-series collection using a replacement document",
        ));
    }
    match spec.meta_field.as_deref().filter(|s| !s.is_empty()) {
        None => Err(ts_update_forbidden(
            "Cannot perform an update on a time-series collection that does not have a metaField",
        )),
        Some(meta) => {
            if !meta_only_set(update, meta) {
                return Err(ts_update_forbidden(&format!(
                    "Cannot perform an update on a time-series collection which updates a field that is not the metaField '{meta}'"
                )));
            }
            Ok(())
        }
    }
}

impl Engine {
    /// Time-series spec on the live database or a snapshot.
    pub fn timeseries_spec_in(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
    ) -> Option<TimeSeriesSpec> {
        match snapshot {
            Some(db) => db.get_collection(coll_name)?.options.timeseries.clone(),
            None => {
                let h = self.get_handle(db_name)?;
                let db = h.read();
                db.get_collection(coll_name)?.options.timeseries.clone()
            }
        }
    }

    /// Unpacked measurements as a throwaway collection (no `_id`, no indexes).
    pub fn unpack_timeseries_state(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
        spec: &TimeSeriesSpec,
    ) -> CollectionState {
        let bname = buckets_coll_name(coll_name);
        let buckets = match snapshot {
            Some(db) => db.get_collection(&bname),
            None => {
                let h = self.get_handle(db_name);
                h.and_then(|h| {
                    let db = h.read();
                    db.get_collection(&bname)
                })
            }
        };
        match buckets {
            Some(b) => virtual_from_measurements(unpack_all(&b, spec)),
            None => CollectionState::new(),
        }
    }

    pub(crate) fn insert_timeseries(
        &self,
        db_name: &str,
        coll_name: &str,
        spec: &TimeSeriesSpec,
        docs: Vec<Document>,
        ordered: bool,
    ) -> Result<InsertOutcome, EngineError> {
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let bname = buckets_coll_name(coll_name);
        let mut buckets = db
            .get_collection(&bname)
            .map(|c| (*c).clone())
            .unwrap_or_else(CollectionState::new);
        // The buckets collection's size before the batch, so the memory check
        // can charge an exact delta rather than an estimate.
        let before = buckets.estimated_bytes();
        // The geospatial indexes of the time-series collection: a
        // measurement the index cannot key is refused, PER DOCUMENT, the
        // way mongod refuses it (mongod 9.0: code 511 on the data path,
        // 510 on the meta path).
        let geo_specs: Vec<crate::engine::geowrite::GeoSpec> = db
            .get_collection(coll_name)
            .map(|c| {
                Engine::geo_specs_timeseries(&c, spec.meta_field.as_deref().unwrap_or_default())
            })
            .unwrap_or_default();
        let mut outcome = InsertOutcome::default();
        for (index, doc) in docs.into_iter().enumerate() {
            // mongod gives every measurement an `_id` when the client sends
            // none, and returns it with the measurement (probed 9.0.9 and
            // 9.0.9). The generated id goes LAST, so it is the last column
            // of the bucket.
            let mut doc = doc;
            if !doc.contains_key("_id") {
                doc.insert("_id", Bson::ObjectId(crate::document::fast_object_id()));
            }
            if !geo_specs.is_empty() {
                // The measurement's own id, mongod's generated one when the
                // client sends none.
                let id = doc
                    .get("_id")
                    .cloned()
                    .unwrap_or_else(|| Bson::ObjectId(crate::document::fast_object_id()));
                // The time-series write goes through the update path once the
                // collection holds a bucket, and mongod names the plan
                // executor then (probed 9.0.9).
                let bucket_exists = !buckets.documents.is_empty();
                if let Err(e) = Engine::check_geo_write(&geo_specs, &doc, &id, bucket_exists, None)
                {
                    outcome.errors.push((index, e));
                    if ordered {
                        break;
                    }
                    continue;
                }
            }
            match append_measurement(&mut buckets, spec, &doc) {
                Ok(()) => outcome.inserted += 1,
                Err(e) => {
                    outcome.errors.push((index, e));
                    if ordered {
                        break;
                    }
                }
            }
        }
        // Memory ceilings, checked BEFORE publishing. `buckets` is a local
        // clone that only reaches the database through `set_collection` below,
        // so refusing here leaves the state exactly as it was — no rollback.
        //
        // The write lock is already held, so this must not call `get_handle`;
        // `check_timeseries_memory` works on the `db` borrow instead.
        self.check_timeseries_memory(db_name, &bname, &db, before, buckets.estimated_bytes())?;
        db.set_collection(&bname, Arc::new(buckets));
        Ok(outcome)
    }

    pub(crate) fn update_timeseries(
        &self,
        db_name: &str,
        coll_name: &str,
        spec: &TimeSeriesSpec,
        filter: &Document,
        update: &Document,
        pipeline: Option<&[Document]>,
        multi: bool,
        upsert: bool,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(usize, usize, Option<Bson>), EngineError> {
        ts_update_check(spec, update, pipeline, multi, upsert)?;
        let meta = spec
            .meta_field
            .as_deref()
            .filter(|s| !s.is_empty())
            .expect("ts_update_check guarantees a metaField");
        let new_meta = match update.get_document("$set").ok().and_then(|s| s.get(meta)) {
            Some(v) => v.clone(),
            None => {
                return Err(ts_update_forbidden(&format!(
                    "Cannot perform an update on a time-series collection which updates a field that is not the metaField '{meta}'"
                )))
            }
        };
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let bname = buckets_coll_name(coll_name);
        let buckets = db
            .get_collection(&bname)
            .ok_or_else(|| EngineError::CollectionNotFound(db_name.to_string(), bname.clone()))?;
        let collator = collation.map(|c| c.as_ref());
        let mut measurements = unpack_all(&buckets, spec);
        let mut matched = 0usize;
        let mut modified = 0usize;
        for m in &mut measurements {
            let hit = match collator {
                Some(c) => matches_collated(m, filter, Some(c)),
                None => matches(m, filter),
            };
            if !hit {
                continue;
            }
            matched += 1;
            let changed = m.get(meta) != Some(&new_meta);
            m.insert(meta, new_meta.clone());
            if changed {
                modified += 1;
            }
        }
        if matched > 0 {
            let packed = pack_measurements(spec, measurements)?;
            db.set_collection(&bname, Arc::new(packed));
        }
        Ok((matched, modified, None))
    }

    pub(crate) fn delete_timeseries(
        &self,
        db_name: &str,
        coll_name: &str,
        spec: &TimeSeriesSpec,
        filter: &Document,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<usize, EngineError> {
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let bname = buckets_coll_name(coll_name);
        let buckets = db
            .get_collection(&bname)
            .ok_or_else(|| EngineError::CollectionNotFound(db_name.to_string(), bname.clone()))?;
        let collator = collation.map(|c| c.as_ref());
        let measurements = unpack_all(&buckets, spec);
        let lim = limit.unwrap_or(0);
        let mut kept = Vec::with_capacity(measurements.len());
        let mut deleted = 0usize;
        for m in measurements {
            let hit = match collator {
                Some(c) => matches_collated(&m, filter, Some(c)),
                None => matches(&m, filter),
            };
            if hit && (lim != 1 || deleted < 1) {
                deleted += 1;
                continue;
            }
            kept.push(m);
        }
        if deleted > 0 {
            let packed = pack_measurements(spec, kept)?;
            db.set_collection(&bname, Arc::new(packed));
        }
        Ok(deleted)
    }

    /// Expire whole buckets whose `control.max[timeField]` is older than
    /// `now - expireAfterSeconds`. Returns the number of measurements dropped.
    pub(crate) fn reap_timeseries_collection(
        &self,
        db_name: &str,
        coll_name: &str,
        spec: &TimeSeriesSpec,
        now_ms: i64,
    ) -> usize {
        let Some(secs) = spec.expire_after_seconds else {
            return 0;
        };
        let cutoff = now_ms.saturating_sub(secs.saturating_mul(1000));
        let Some(handle) = self.get_handle(db_name) else {
            return 0;
        };
        let mut db = handle.write();
        let bname = buckets_coll_name(coll_name);
        let Some(old) = db.get_collection(&bname) else {
            return 0;
        };
        let mut new_state = (*old).clone();
        // The expiry deletes bucket documents, so the log has to record
        // them: a restart must not bring back a measurement the expiry
        // removed.
        new_state.log = self.log.as_ref().map(|log| log.collection(db_name, &bname));
        let mut expired: Vec<Vec<u8>> = Vec::new();
        let mut measurements = 0usize;
        for bucket in old.values() {
            let max_time = bucket
                .get_document("control")
                .ok()
                .and_then(|c| c.get_document("max").ok())
                .and_then(|m| m.get(&spec.time_field));
            let Some(Bson::DateTime(dt)) = max_time else {
                continue;
            };
            if dt.timestamp_millis() < cutoff {
                if let Some(id) = bucket.get("_id") {
                    expired.push(crate::document::id_key(id));
                    measurements += control_count(bucket).max(0) as usize;
                }
            }
        }
        if expired.is_empty() {
            return 0;
        }
        for dk in expired {
            let _ = new_state.remove_by_dk(&dk);
        }
        db.set_collection(&bname, Arc::new(new_state));
        measurements
    }
}

impl TimeSeriesSpec {
    /// User-facing auto-index key `{meta:1, time:1}` when a metaField exists.
    pub fn user_auto_index_key(&self) -> Option<Document> {
        let meta = self.meta_field.as_ref().filter(|s| !s.is_empty())?;
        let mut key = Document::new();
        key.insert(meta.clone(), 1_i32);
        key.insert(self.time_field.clone(), 1_i32);
        Some(key)
    }

    /// Buckets auto-index `{meta:1, control.min.time:1, control.max.time:1}`.
    pub fn buckets_auto_index_key(&self) -> Option<Document> {
        let _meta = self.meta_field.as_ref().filter(|s| !s.is_empty())?;
        let mut key = Document::new();
        key.insert("meta", 1_i32);
        key.insert(format!("control.min.{}", self.time_field), 1_i32);
        key.insert(format!("control.max.{}", self.time_field), 1_i32);
        Some(key)
    }

    /// mongod names both auto-indexes `{meta}_1_{time}_1`.
    pub fn auto_index_name(&self) -> Option<String> {
        let meta = self.meta_field.as_ref().filter(|s| !s.is_empty())?;
        Some(format!("{}_1_{}_1", meta, self.time_field))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::{doc, DateTime};

    fn spec() -> TimeSeriesSpec {
        TimeSeriesSpec {
            time_field: "timestamp".into(),
            meta_field: Some("sensorId".into()),
            granularity: "seconds".into(),
            expire_after_seconds: None,
            bucket_rounding_seconds: None,
            bucket_max_span_seconds: None,
        }
    }

    #[test]
    fn granularity_tables() {
        assert_eq!(granularity_seconds("seconds"), (60, 3600));
        assert_eq!(granularity_seconds("minutes"), (3600, 86_400));
        assert_eq!(granularity_seconds("hours"), (86_400, 2_592_000));
    }

    #[test]
    fn bucket_start_floors_to_rounding() {
        let t = 1_700_000_123_000;
        assert_eq!(bucket_start_ms(t, 60), 1_700_000_100_000);
    }

    #[test]
    fn pack_unpack_roundtrip_same_meta_same_bucket() {
        let spec = spec();
        let mut buckets = CollectionState::new();
        let t0 = DateTime::from_millis(1_700_000_000_000);
        let t1 = DateTime::from_millis(1_700_000_000_000 + 60_000);
        append_measurement(
            &mut buckets,
            &spec,
            &doc! { "timestamp": t0, "sensorId": "a", "temp": 21 },
        )
        .unwrap();
        append_measurement(
            &mut buckets,
            &spec,
            &doc! { "timestamp": t1, "sensorId": "a", "temp": 22 },
        )
        .unwrap();
        assert_eq!(buckets.len(), 1, "same meta + span share a bucket");
        let bucket = buckets.values().next().unwrap();
        assert_eq!(
            bucket.get_document("control").unwrap().get_i32("version"),
            Ok(1)
        );
        assert_eq!(
            bucket.get_document("control").unwrap().get_i32("count"),
            Ok(2)
        );
        assert!(bucket
            .get_document("data")
            .unwrap()
            .get_document("temp")
            .is_ok());
        let got = unpack_all(&buckets, &spec);
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|d| d.get("_id").is_none()));
        assert_eq!(got[0].get_str("sensorId").unwrap(), "a");
        assert_eq!(got[0].get_i32("temp").unwrap(), 21);
        assert_eq!(got[1].get_i32("temp").unwrap(), 22);
    }

    #[test]
    fn different_meta_different_buckets() {
        let spec = spec();
        let mut buckets = CollectionState::new();
        let t0 = DateTime::from_millis(1_700_000_000_000);
        append_measurement(
            &mut buckets,
            &spec,
            &doc! { "timestamp": t0, "sensorId": "a", "temp": 1 },
        )
        .unwrap();
        append_measurement(
            &mut buckets,
            &spec,
            &doc! { "timestamp": t0, "sensorId": "b", "temp": 2 },
        )
        .unwrap();
        assert_eq!(buckets.len(), 2);
    }
}
