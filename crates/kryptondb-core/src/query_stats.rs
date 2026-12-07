//! The query analyzer behind MongoDB 9.0's `$queryStats`.
//!
//! MongoDB 9.0 answers `$queryStats` with one document per QUERY SHAPE:
//! the shape is the command, the namespace and the query's own parts with
//! every VALUE replaced by its type placeholder, and the metrics are the
//! counters the analyzer kept for that shape (probed 9.0.8).
//!
//! KryptonDB keeps the same registry: the shapes it has served and the
//! counters it computed for them. The analyzer SAMPLES, like mongod: the
//! default share is one query in a hundred, so the counters are the
//! sampled ones.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use bson::{doc, Bson, Document};
use sha2::Digest;

/// The share of the queries the analyzer records: one in a hundred,
/// mongod 9.0's default (probed 9.0.8: 1000 identical finds are counted
/// far below a hundred times).
pub const SAMPLE_ONE_IN: u64 = 100;

/// One counter group, mongod's `{sum, max, min, sumOfSquares}`.
#[derive(Clone, Copy, Default, Debug)]
pub struct Counters {
    pub sum: u64,
    pub max: u64,
    pub min: u64,
    pub sum_squares: u128,
    /// How many values were counted (the group is empty until the first).
    pub count: u64,
}

impl Counters {
    /// Count one value into the group.
    pub fn add(&mut self, value: u64) {
        if self.count == 0 {
            self.min = value;
            self.max = value;
        } else {
            if value > self.max {
                self.max = value;
            }
            if value < self.min {
                self.min = value;
            }
        }
        self.count += 1;
        self.sum = self.sum.saturating_add(value);
        self.sum_squares = self
            .sum_squares
            .saturating_add((value as u128).saturating_mul(value as u128));
    }

    /// The group as mongod renders it.
    pub fn to_doc(&self) -> Document {
        doc! {
            "sum": Bson::Int64(self.sum as i64),
            "max": Bson::Int64(self.max as i64),
            "min": Bson::Int64(self.min as i64),
            "sumOfSquares": Bson::Decimal128(decimal_of(self.sum_squares)),
        }
    }
}

/// A whole number as a decimal128, the type mongod uses for the sum of
/// squares (it does not fit an i64 once the counters grow).
fn decimal_of(value: u128) -> bson::Decimal128 {
    let view = crate::dec128::Dec128 {
        neg: false,
        nan: false,
        inf: false,
        coeff: value,
        exp: 0,
    };
    crate::dec128::encode(&view).unwrap_or_else(|| bson::Decimal128::from_bytes([0u8; 16]))
}

/// What one execution contributes to its shape.
#[derive(Clone, Copy, Default, Debug)]
pub struct Sample {
    pub exec_micros: u64,
    pub working_millis: u64,
    pub docs_returned: u64,
    pub keys_examined: u64,
    pub docs_examined: u64,
    pub bytes_read: u64,
    pub planning_micros: u64,
    pub has_sort_stage: bool,
    pub n_inserted: u64,
    pub n_matched: u64,
    pub n_modified: u64,
    pub n_deleted: u64,
    pub n_upserted: u64,
    pub n_update_ops: u64,
    pub n_delete_ops: u64,
    pub keys_inserted: u64,
    pub keys_deleted: u64,
}

/// The counters kept for one shape.
#[derive(Clone, Debug, Default)]
pub struct ShapeStats {
    pub shape: Document,
    pub exec_count: u64,
    pub last_exec_micros: u64,
    pub total_exec_micros: Counters,
    pub working_millis: Counters,
    pub docs_returned: Counters,
    pub keys_examined: Counters,
    pub docs_examined: Counters,
    pub bytes_read: Counters,
    pub planning_micros: Counters,
    pub n_inserted: Counters,
    pub n_matched: Counters,
    pub n_modified: Counters,
    pub n_deleted: Counters,
    pub n_upserted: Counters,
    pub n_update_ops: Counters,
    pub n_delete_ops: Counters,
    pub keys_inserted: Counters,
    pub keys_deleted: Counters,
    pub has_sort_stage: bool,
    pub first_seen: Option<i64>,
    pub latest_seen: Option<i64>,
}

impl ShapeStats {
    /// Fold one execution into the shape's counters.
    fn apply(&mut self, sample: Sample, now_ms: i64) {
        self.exec_count += 1;
        self.last_exec_micros = sample.exec_micros;
        self.total_exec_micros.add(sample.exec_micros);
        self.working_millis.add(sample.working_millis);
        self.docs_returned.add(sample.docs_returned);
        self.keys_examined.add(sample.keys_examined);
        self.docs_examined.add(sample.docs_examined);
        self.bytes_read.add(sample.bytes_read);
        self.planning_micros.add(sample.planning_micros);
        self.n_inserted.add(sample.n_inserted);
        self.n_matched.add(sample.n_matched);
        self.n_modified.add(sample.n_modified);
        self.n_deleted.add(sample.n_deleted);
        self.n_upserted.add(sample.n_upserted);
        self.n_update_ops.add(sample.n_update_ops);
        self.n_delete_ops.add(sample.n_delete_ops);
        self.keys_inserted.add(sample.keys_inserted);
        self.keys_deleted.add(sample.keys_deleted);
        self.has_sort_stage |= sample.has_sort_stage;
        if self.first_seen.is_none() {
            self.first_seen = Some(now_ms);
        }
        self.latest_seen = Some(now_ms);
    }

    /// The document mongod answers for this shape.
    pub fn to_doc(&self) -> Document {
        let millis = |v: Option<i64>| match v {
            Some(ms) => Bson::DateTime(bson::DateTime::from_millis(ms)),
            None => Bson::Null,
        };
        doc! {
            "key": {
                "queryShape": self.shape.clone(),
                "collectionType": "collection",
            },
            "keyHash": Bson::String(key_hash(&self.shape)),
            "queryShapeHash": Bson::String(shape_hash(&self.shape)),
            "metrics": {
                "lastExecutionMicros": Bson::Int64(self.last_exec_micros as i64),
                "execCount": Bson::Int64(self.exec_count as i64),
                "totalExecMicros": self.total_exec_micros.to_doc(),
                "cpuNanos": Counters::default().to_doc(),
                "workingTimeMillis": self.working_millis.to_doc(),
                "cursor": { "firstResponseExecMicros": self.total_exec_micros.to_doc() },
                "queryExec": {
                    "docsReturned": self.docs_returned.to_doc(),
                    "keysExamined": self.keys_examined.to_doc(),
                    "docsExamined": self.docs_examined.to_doc(),
                    "bytesRead": self.bytes_read.to_doc(),
                    "readTimeMicros": Counters::default().to_doc(),
                    "delinquentAcquisitions": Counters::default().to_doc(),
                    "totalAcquisitionDelinquencyMillis": Counters::default().to_doc(),
                    "maxAcquisitionDelinquencyMillis": Counters::default().to_doc(),
                    "totalTimeQueuedMicros": Counters::default().to_doc(),
                    "totalAdmissions": Counters::default().to_doc(),
                    "wasLoadShed": { "true": Bson::Int64(0), "false": Bson::Int64(self.exec_count as i64) },
                    "wasDeprioritized": { "true": Bson::Int64(0), "false": Bson::Int64(self.exec_count as i64) },
                    "wasMarkedNonDeprioritizable": { "true": Bson::Int64(0), "false": Bson::Int64(self.exec_count as i64) },
                    "numInterruptChecksPerSec": Counters::default().to_doc(),
                    "overdueInterruptApproxMaxMillis": Counters::default().to_doc(),
                    "peakTrackedMemBytes": Counters::default().to_doc(),
                    "clusterPeakTrackedMemBytes": Counters::default().to_doc(),
                },
                "queryPlanner": {
                    "hasSortStage": { "true": Bson::Int64(self.has_sort_stage as i64), "false": Bson::Int64((self.exec_count - self.has_sort_stage as u64) as i64) },
                    "usedDisk": { "true": Bson::Int64(0), "false": Bson::Int64(self.exec_count as i64) },
                    "fromMultiPlanner": { "true": Bson::Int64(0), "false": Bson::Int64(self.exec_count as i64) },
                    "fromPlanCache": { "true": Bson::Int64(0), "false": Bson::Int64(self.exec_count as i64) },
                    "planningTimeMicros": self.planning_micros.to_doc(),
                    "costBasedRanker": {
                        "cardinalityEstimationMethods": { "Histogram": Bson::Int64(0), "Sampling": Bson::Int64(0), "Heuristics": Bson::Int64(self.exec_count as i64), "Mixed": Bson::Int64(0), "Metadata": Bson::Int64(0), "Code": Bson::Int64(0) },
                        "nDocsSampled": Counters::default().to_doc(),
                    },
                },
                "writes": {
                    "nMatched": self.n_matched.to_doc(),
                    "nUpserted": self.n_upserted.to_doc(),
                    "nModified": self.n_modified.to_doc(),
                    "nDeleted": self.n_deleted.to_doc(),
                    "nInserted": self.n_inserted.to_doc(),
                    "nUpdateOps": self.n_update_ops.to_doc(),
                    "nDeleteOps": self.n_delete_ops.to_doc(),
                    "keysInserted": self.keys_inserted.to_doc(),
                    "keysDeleted": self.keys_deleted.to_doc(),
                },
                "firstSeenTimestamp": millis(self.first_seen),
                "latestSeenTimestamp": millis(self.latest_seen),
            },
            "asOf": Bson::DateTime(bson::DateTime::now()),
        }
    }
}

/// The registry: the shapes the analyzer has seen and their counters.
#[derive(Debug, Default)]
pub struct QueryStats {
    shapes: Mutex<HashMap<String, ShapeStats>>,
    seen: AtomicU64,
}

impl QueryStats {
    /// Whether this execution is sampled. The analyzer keeps a share of
    /// the queries, not all of them (mongod 9.0's default is one in a
    /// hundred).
    pub fn should_sample(&self) -> bool {
        self.seen
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(SAMPLE_ONE_IN)
    }

    /// Fold one execution into the shape's counters.
    pub fn record(&self, shape: Document, sample: Sample) {
        let key = shape_key(&shape);
        let now_ms = bson::DateTime::now().timestamp_millis();
        let mut shapes = self.shapes.lock().unwrap_or_else(|e| e.into_inner());
        let entry = shapes.entry(key).or_insert_with(|| ShapeStats {
            shape,
            ..Default::default()
        });
        entry.apply(sample, now_ms);
    }

    /// The documents mongod answers for the shapes the analyzer holds.
    pub fn documents(&self) -> Vec<Document> {
        let shapes = self.shapes.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<Document> = shapes.values().map(|s| s.to_doc()).collect();
        out.sort_by_key(|d| d.get_str("queryShapeHash").unwrap_or_default().to_string());
        out
    }

    /// How many shapes the analyzer holds.
    pub fn len(&self) -> usize {
        self.shapes.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The shape's key: the shape's own bytes, hashed.
fn shape_key(shape: &Document) -> String {
    let bytes = bson::to_vec(shape).unwrap_or_default();
    format!("{:x}", sha2::Sha256::digest(&bytes))
}

/// The shape's hash, mongod's way: the hex of the shape's SHA-256.
fn shape_hash(shape: &Document) -> String {
    let bytes = bson::to_vec(shape).unwrap_or_default();
    sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The key's hash, mongod's way: the base64 of the shape's SHA-256.
fn key_hash(shape: &Document) -> String {
    let bytes = bson::to_vec(shape).unwrap_or_default();
    let digest = sha2::Sha256::digest(&bytes);
    // mongod's keyHash is the base64 of the digest.
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in digest.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// The shape mongod builds for a command: the namespace, the command's
/// name and the query's own parts.
pub fn shape(db: &str, coll: &str, command: &str, parts: Document) -> Document {
    let mut out = Document::new();
    out.insert(
        "cmdNs",
        doc! { "db": db.to_string(), "coll": coll.to_string() },
    );
    out.insert("command", command.to_string());
    for (k, v) in parts {
        out.insert(k, v);
    }
    out
}

/// The filter in mongod's own shape (probed 9.0.8): a bare equality
/// becomes an explicit `$eq`, several predicates are joined with `$and`,
/// and every value is replaced by its type placeholder.
pub fn shape_filter(filter: &Document) -> Document {
    if filter.is_empty() {
        return Document::new();
    }
    let mut predicates: Vec<Document> = Vec::new();
    for (field, value) in filter {
        let mut one = Document::new();
        match value {
            Bson::Document(inner) if inner.keys().all(|k| k.starts_with('$')) => {
                let mut ops = Document::new();
                for (op, arg) in inner {
                    ops.insert(op.clone(), placeholder_value(arg));
                }
                one.insert(field.clone(), Bson::Document(ops));
            }
            other => {
                let mut eq = Document::new();
                eq.insert("$eq", placeholder_value(other));
                one.insert(field.clone(), Bson::Document(eq));
            }
        }
        predicates.push(one);
    }
    if predicates.len() == 1 {
        return predicates.pop().unwrap_or_default();
    }
    let mut out = Document::new();
    out.insert(
        "$and",
        Bson::Array(predicates.into_iter().map(Bson::Document).collect()),
    );
    out
}

/// The projection in mongod's own shape: an inclusion projection
/// carries the `_id` it implies and its values are booleans (probed
/// 9.0.8: a projection of `{a: 1}` is reported as `{a: true, _id:
/// true}`).
pub fn shape_projection(projection: &Document) -> Document {
    let mut out = Document::new();
    let mut inclusion = true;
    for (k, v) in projection {
        let value = match v {
            Bson::Int32(1) | Bson::Int64(1) | Bson::Double(1.0) => Bson::Boolean(true),
            Bson::Int32(0) | Bson::Int64(0) | Bson::Double(0.0) => Bson::Boolean(false),
            other => {
                inclusion = false;
                other.clone()
            }
        };
        out.insert(k.clone(), value);
    }
    if inclusion && !out.contains_key("_id") {
        out.insert("_id", Bson::Boolean(true));
    }
    out
}

/// The pipeline in mongod's own shape: every value is replaced by its
/// type placeholder and a `$match`'s filter is normalized like a
/// find's (probed 9.0.8).
pub fn shape_pipeline(pipeline: &[Bson]) -> Bson {
    let mut out: Vec<Bson> = Vec::with_capacity(pipeline.len());
    for stage in pipeline {
        match stage {
            Bson::Document(d) => {
                let mut shaped = Document::new();
                for (k, v) in d {
                    if k == "$match" {
                        if let Bson::Document(f) = v {
                            shaped.insert(k.clone(), Bson::Document(shape_filter(f)));
                            continue;
                        }
                    }
                    shaped.insert(k.clone(), placeholder_value(v));
                }
                out.push(Bson::Document(shaped));
            }
            other => out.push(placeholder_value(other)),
        }
    }
    Bson::Array(out)
}

/// A document with every value replaced by its type placeholder.
pub fn placeholder_document(doc: &Document) -> Document {
    let mut out = Document::new();
    for (k, v) in doc {
        out.insert(k.clone(), placeholder_value(v));
    }
    out
}

/// A value in mongod's own shape: its type's placeholder (probed 9.0.8:
/// a number is `?number`, a string `?string`, a date `?date`, an object
/// `?object`, an array `?array<?number>`, a null `?null`).
pub fn placeholder_value(value: &Bson) -> Bson {
    match value {
        Bson::Double(_) | Bson::Int32(_) | Bson::Int64(_) | Bson::Decimal128(_) => {
            Bson::String("?number".into())
        }
        Bson::String(_) => Bson::String("?string".into()),
        Bson::DateTime(_) => Bson::String("?date".into()),
        Bson::Boolean(_) => Bson::String("?bool".into()),
        Bson::Null => Bson::String("?null".into()),
        Bson::ObjectId(_) => Bson::String("?objectId".into()),
        Bson::Document(d) => {
            let mut out = Document::new();
            for (k, v) in d {
                out.insert(k.clone(), placeholder_value(v));
            }
            Bson::Document(out)
        }
        Bson::Array(items) => {
            let inner = items
                .first()
                .map(|v| match placeholder_value(v) {
                    Bson::String(s) => s,
                    _ => "?object".to_string(),
                })
                .unwrap_or_else(|| "?object".to_string());
            Bson::String(format!("?array<{inner}>"))
        }
        _ => Bson::String("?unknown".into()),
    }
}
