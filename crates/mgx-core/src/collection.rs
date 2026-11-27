//! CoW collection state with structural sharing + secondary indexes.
//!
//! Index semantics follow MongoDB closely enough that a query must return the
//! same documents whether or not an index exists on the field:
//!
//! * arrays are indexed per element (multikey), so `{tags: "rust"}` finds
//!   `tags: ["rust", "db"]`;
//! * every indexed candidate is re-checked with [`matches()`](crate::document::matches), so index and
//!   collection scan agree on array/scalar transparency;
//! * `count` uses the same candidate set, never raw bucket sizes.

use std::collections::HashSet;
use std::ops::Bound;
use std::sync::Arc;

use bson::{Bson, Document};
use im::OrdMap;

use crate::collation::{CollationSpec, MongodCollator};
use crate::document::{
    cmp_values_total, encoded_key, get_path_values, id_key, is_operator_doc, matches,
    matches_collated, value_matches,
};
use crate::geo::{GeoIndexType, GeoShape};
use crate::idkey::IdKey;
use crate::text::{TextIndexSpec, TextQuery};

#[derive(Clone, Default, Debug, PartialEq)]
pub struct CollectionOptions {
    pub capped: Option<CappedSpec>,
    /// mongod's `changeStreamPreAndPostImages`: the engine records a
    /// pre-image of every changed/deleted document and a post-image of every
    /// written one, which `fullDocument: whenAvailable/required` streams
    /// deliver.
    pub change_stream_pre_and_post_images: bool,
    pub validator: Option<Document>,
    /// mongod's validationLevel: `strict` (default) validates every insert
    /// and update; `moderate` lets updates to already-invalid documents
    /// through; `off` disables the validator.
    pub validation_level: ValidationLevel,
    /// mongod's validationAction: `error` (default) rejects invalid
    /// documents; `warn` accepts them (a standalone has no log surface, so
    /// `warn` is observably identical to accepting — the documents mongod
    /// would flag are exactly the ones that fail the validator, which the
    /// `validate` command reports).
    pub validation_action: ValidationAction,
    /// Time-series collection options (`create {timeseries: {...}}`).
    pub timeseries: Option<TimeSeriesSpec>,
}

/// mongod's `validationLevel` for schema validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ValidationLevel {
    /// Skip validation entirely.
    Off,
    /// Updates to documents that were already invalid skip re-validation;
    /// everything else is validated.
    Moderate,
    /// Validate every insert and update (mongod default).
    #[default]
    Strict,
}

/// mongod's `validationAction` for schema validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ValidationAction {
    /// Accept invalid documents, recording nothing (no log surface in a
    /// standalone).
    Warn,
    /// Reject invalid documents (mongod default).
    #[default]
    Error,
}

/// Time-series collection options as mongod stores them on the collection.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeSeriesSpec {
    pub time_field: String,
    pub meta_field: Option<String>,
    /// "seconds" | "minutes" | "hours" — mongod's bucket-pack granularity.
    /// Drives `bucketRoundingSeconds` / `bucketMaxSpanSeconds` when packing
    /// `system.buckets.<coll>` (unless the explicit overrides below are set).
    pub granularity: String,
    /// Collection-level TTL against the timeField, in seconds.
    pub expire_after_seconds: Option<i64>,
    /// Create-time `bucketRoundingSeconds` override (mongod echoes it and
    /// buckets by it instead of the granularity table).
    pub bucket_rounding_seconds: Option<i64>,
    /// Create-time `bucketMaxSpanSeconds` override.
    pub bucket_max_span_seconds: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CappedSpec {
    pub max_bytes: usize,
    pub max_docs: Option<usize>,
}

/// A secondary index's key specification.
///
/// `fields` is the key pattern in order: each entry is the field name and
/// whether that component sorts ascending. A single-field index has one
/// entry; a compound index has several and gives the joint ordering MongoDB
/// describes.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexSpec {
    pub name: String,
    pub fields: Vec<(String, bool)>,
    /// TTL expiry, in seconds. Only valid for single-field indexes.
    pub expire_after_seconds: Option<i64>,
    /// Locale-aware collation for the index's string components. `None` =
    /// simple byte order (the `_id` index and every index created without a
    /// collation). mongod's rule: a query rides this index only when the
    /// query's collation equals it.
    pub collation: Option<Arc<MongodCollator>>,
    /// Reject writes whose key combination already exists (E11000).
    pub unique: bool,
    /// Documents missing any indexed field stay out of the index — and out
    /// of its uniqueness.
    pub sparse: bool,
    /// Only documents matching this filter are indexed (mongod's allowed
    /// predicate set: equality, $exists, ranges, $in/$and of those).
    pub partial_filter: Option<Document>,
    /// `Some("")` for `{"$**": 1}`, `Some(prefix)` for `{"prefix.$**": 1}`:
    /// the index covers every scalar leaf under the prefix.
    pub wildcard_prefix: Option<String>,
    /// A geospatial index: `2d` (planar, coordinate units) or `2dsphere`
    /// (WGS84 sphere, meters).
    pub geo: Option<GeoIndexType>,
    /// A text index: the indexed fields, their weights and the language
    /// configuration.
    pub text: Option<TextIndexSpec>,
    /// The index key document as the client wrote it. Plugin indexes (`2d`,
    /// `2dsphere`, `text`, `hashed`) carry string values that the direction
    /// map cannot represent, so the original key is kept and echoed by
    /// `listIndexes`.
    pub plugin_key: Option<Document>,
    /// The single hashed component of a hashed index (`{a: "hashed"}` or the
    /// hashed field of a compound key). mongod allows at most one per index.
    pub hashed_field: Option<String>,
    /// A hidden index: the planner never selects it (mongod's `hidden`).
    pub hidden: bool,
    /// mongod's multikey flag: some document has contributed more than one
    /// key path to this index (an array at any indexed component). Sticky —
    /// mongod never un-multipkeys an index without a rebuild — and it gates
    /// entry-exact operations (COUNT_SCAN deduplicates per record id when
    /// set, and trusts one-entry-per-document when clear).
    pub multikey: bool,
    /// The indexed fields that expanded (mongod's `multiKeyPaths`): the
    /// components an array value contributed more than one key to.
    pub multikey_paths: Vec<String>,
    /// Every component key in this index is a directly tagged encoding
    /// (numeric/string/ObjectId/boolean/date/null). A fallback-encoded value
    /// (a document, array, binary, …) serializes as raw BSON bytes that can
    /// begin with any byte — including another type's tag — so a byte range
    /// over children is only entry-exact while this flag is clear. Sticky,
    /// like `multikey`.
    pub fallback_keys: bool,
}

/// The options a `createIndexes` request carries for a text index.
#[derive(Clone, Debug)]
pub struct TextIndexOptions {
    /// Per-field weights. A field without an explicit weight weighs 1.0.
    pub weights: Vec<(String, f64)>,
    /// The language of documents without a language override.
    pub default_language: String,
    /// The document field holding a per-document language, if any.
    pub language_override: Option<String>,
}

impl Default for TextIndexOptions {
    fn default() -> Self {
        TextIndexOptions {
            weights: Vec::new(),
            default_language: "english".to_string(),
            language_override: Some("language".to_string()),
        }
    }
}

impl IndexSpec {
    /// Build a spec from a key document, deriving the default index name the
    /// way mongod does (`field_1`, `a_1_b_-1`). Simple (byte-order) keys.
    pub fn new(
        key: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
    ) -> Option<Self> {
        Self::new_collated(key, name, expire_after_seconds, None)
    }

    /// Build a spec with a collation for its string components. String index
    /// keys are encoded with the collator's UCA sort key, so collated indexes
    /// stay byte-ordered walks.
    pub fn new_collated(
        key: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
        collation: Option<Arc<MongodCollator>>,
    ) -> Option<Self> {
        Self::new_full(
            key,
            name,
            expire_after_seconds,
            collation,
            false,
            false,
            None,
        )
    }

    /// The full `createIndexes` surface: key pattern, TTL, collation,
    /// unique/sparse, and a partial filter. Returns `None` for an empty key.
    #[allow(clippy::too_many_arguments)]
    pub fn new_full(
        key: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
    ) -> Option<Self> {
        Self::new_full_with_text(
            key,
            name,
            expire_after_seconds,
            collation,
            unique,
            sparse,
            partial_filter,
            None,
        )
    }

    /// [`IndexSpec::new_full`] with the text-index options. A key whose values
    /// are `"2d"`, `"2dsphere"` or `"text"` selects a plugin index; mongod
    /// allows at most one plugin per index.
    #[allow(clippy::too_many_arguments)]
    pub fn new_full_with_text(
        key: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
        text_options: Option<TextIndexOptions>,
    ) -> Option<Self> {
        if key.is_empty() {
            return None;
        }
        let mut fields = Vec::with_capacity(key.len());
        let mut wildcard_prefix = None;
        let mut geo: Option<GeoIndexType> = None;
        let mut text_fields: Vec<String> = Vec::new();
        let mut hashed_field: Option<String> = None;
        for (field, dir) in key.iter() {
            // A plugin key: "2d", "2dsphere", "text" or "hashed".
            if let Bson::String(kind) = dir {
                match kind.as_str() {
                    "2d" | "2dsphere" => {
                        if geo.is_some() {
                            // mongod: one index plugin per index.
                            return None;
                        }
                        geo = Some(if kind == "2d" {
                            GeoIndexType::TwoD
                        } else {
                            GeoIndexType::TwoDSphere
                        });
                        fields.push((field.clone(), true));
                        continue;
                    }
                    "text" => {
                        text_fields.push(field.clone());
                        fields.push((field.clone(), true));
                        continue;
                    }
                    "hashed" => {
                        // mongod: at most one hashed field per index
                        // (its 31303 check; the engine raises it).
                        if hashed_field.is_some() {
                            return None;
                        }
                        hashed_field = Some(field.clone());
                        fields.push((field.clone(), true));
                        continue;
                    }
                    _ => {}
                }
            }
            // A wildcard component is "$**" or "prefix.$**"; every other
            // "$"-component is not a real index key.
            if field == "$**" {
                wildcard_prefix = Some(String::new());
                fields.push(("$**".to_string(), is_ascending(dir)));
            } else if let Some(prefix) = field.strip_suffix(".$**") {
                wildcard_prefix = Some(prefix.to_string());
                fields.push((field.clone(), is_ascending(dir)));
            } else if field.starts_with('$') {
                return None;
            } else {
                fields.push((field.clone(), is_ascending(dir)));
            }
        }
        // A text index covers every field of the key with the "text" plugin;
        // mongod rejects a key that mixes it with other components.
        let text = if text_fields.is_empty() {
            None
        } else {
            let options = text_options.unwrap_or_default();
            let weights = if options.weights.is_empty() {
                text_fields
                    .iter()
                    .map(|f| (f.clone(), 1.0))
                    .collect::<Vec<(String, f64)>>()
            } else {
                options.weights.clone()
            };
            Some(TextIndexSpec {
                fields: text_fields.clone(),
                weights,
                default_language: options.default_language,
                language_override: options.language_override,
            })
        };
        let plugin_key = if geo.is_some() || text.is_some() || hashed_field.is_some() {
            Some(key.clone())
        } else {
            None
        };
        // A plugin index's default name renders the key's own values
        // ("g_2dsphere", "a_text_b_text"), like mongod.
        let name = name.unwrap_or_else(|| match &plugin_key {
            Some(key) => key
                .iter()
                .map(|(f, v)| match v {
                    Bson::String(s) => format!("{f}_{s}"),
                    other => format!(
                        "{f}_{}",
                        match other {
                            Bson::Int32(n) if *n < 0 => "-1".to_string(),
                            Bson::Int64(n) if *n < 0 => "-1".to_string(),
                            Bson::Double(n) if *n < 0.0 => "-1".to_string(),
                            _ => "1".to_string(),
                        }
                    ),
                })
                .collect::<Vec<_>>()
                .join("_"),
            None => default_index_name(&fields),
        });
        Some(IndexSpec {
            name,
            fields,
            expire_after_seconds,
            collation,
            unique,
            sparse,
            partial_filter,
            wildcard_prefix,
            geo,
            text,
            plugin_key,
            hashed_field,
            hidden: false,
            multikey: false,
            multikey_paths: Vec::new(),
            fallback_keys: false,
        })
    }

    /// True when this index has exactly one key component.
    pub fn is_single_field(&self) -> bool {
        self.fields.len() == 1
    }

    /// The index's shape, as mongod's explain reports it beside the index's
    /// name: the multikey flag and the paths that expanded, and the unique,
    /// sparse and partial flags.
    pub fn shape(&self) -> IndexShape {
        let mut multikey_paths = Document::new();
        for (field, _) in &self.fields {
            let expanded = self.multikey && self.multikey_paths.iter().any(|f| f == field);
            let paths = if expanded {
                vec![Bson::String(field.clone())]
            } else {
                Vec::new()
            };
            multikey_paths.insert(field.clone(), Bson::Array(paths));
        }
        IndexShape {
            multikey: self.multikey,
            multikey_paths,
            unique: self.unique,
            sparse: self.sparse,
            partial: self.partial_filter.is_some(),
        }
    }

    /// The index key document, as `listIndexes` reports it: the field names
    /// in key order with their direction. Plugin indexes keep the key the
    /// client wrote (`{"loc": "2dsphere"}`).
    pub fn key_document(&self) -> Document {
        if let Some(key) = &self.plugin_key {
            return key.clone();
        }
        let mut key = Document::new();
        for (field, ascending) in &self.fields {
            key.insert(field.clone(), if *ascending { 1_i32 } else { -1_i32 });
        }
        key
    }
}

/// One entry of `listIndexes`: the index as the client created it.
#[derive(Clone, Debug)]
pub struct IndexInfo {
    pub name: String,
    pub key: Document,
    pub expire_after_seconds: Option<i64>,
    /// The index's collation spec, echoed back by `listIndexes` like mongod.
    pub collation: Option<CollationSpec>,
    /// mongod echoes `unique: true` for a unique index.
    pub unique: bool,
    /// mongod echoes `sparse: true` for a sparse index.
    pub sparse: bool,
    /// mongod echoes the partial filter expression it was created with.
    pub partial_filter_expression: Option<Document>,
    /// A geospatial index's type, echoed by `listIndexes`.
    pub geo: Option<GeoIndexType>,
    /// A text index's configuration, echoed by `listIndexes`.
    pub text: Option<TextIndexSpec>,
    /// mongod echoes `hidden: true` for a hidden index.
    pub hidden: bool,
}

/// The plan a `find` would follow, as `explain` reports it.
#[derive(Clone, Debug)]
pub struct FindPlan {
    /// Index used to narrow the query, if any. `None` = collection scan.
    pub index_name: Option<String>,
    /// The winning index's key pattern, when `index_name` is set.
    pub index_key: Option<Document>,
    /// The winning index's bounds, as mongod's explain renders them. Only a
    /// hashed index reports bounds (`{"a": ["[12345, 12345]"]}`); other
    /// index types leave this empty.
    pub index_bounds: Option<Document>,
    /// The winning index's shape — the flags mongod's explain reports
    /// beside the index's name.
    pub index_shape: Option<IndexShape>,
    /// Index entries the plan reads (all documents for a collection scan).
    pub keys_examined: usize,
    /// Documents the plan fetches and matches against.
    pub docs_examined: usize,
    /// Documents the plan returns before limit/skip/projection.
    pub n_returned: usize,
    /// Documents in the collection.
    pub total_docs: usize,
    /// The part of the filter the chosen plan does not answer — mongod's
    /// FETCH (or COLLSCAN) `filter`, in the matcher's normalized form. `None`
    /// when the plan answers the whole predicate.
    pub residual_filter: Option<Document>,
}

/// The index walk a sorted find rides, as mongod's plan names it: the sort
/// IS the index's own order, so the plan is the walk — backwards through
/// the index for a descending sort.
#[derive(Clone, Debug)]
pub struct SortPlan {
    /// The index the walk reads.
    pub name: String,
    /// The index's key pattern.
    pub key: Document,
    /// The walk goes backwards through the index.
    pub backward: bool,
    /// mongod's bounds for the walk, when the engine can render them.
    pub bounds: Option<Document>,
    /// The index's shape — the flags mongod's explain reports beside the
    /// index's name.
    pub shape: Option<IndexShape>,
    /// Index entries the walk read (executionStats).
    pub keys_examined: Option<usize>,
    /// Documents the walk fetched.
    pub docs_examined: Option<usize>,
    /// Documents the walk returned.
    pub n_returned: Option<usize>,
    /// The part of the filter the walk's bounds do not answer — mongod's
    /// FETCH `filter`, normalized.
    pub residual_filter: Option<Document>,
}

/// What an ordered walk read, fetched and returned — the counts mongod's
/// `executionStats` report for the plan.
#[derive(Clone, Copy, Debug, Default)]
pub struct WalkCounts {
    /// The index entries the walk read.
    pub keys_examined: usize,
    /// The documents the walk fetched.
    pub docs_examined: usize,
    /// The documents the walk returned.
    pub n_returned: usize,
}

/// The winning index's shape, as mongod's explain reports it: the flags
/// beside the index's name.
#[derive(Clone, Debug)]
pub struct IndexShape {
    /// The index is multikey: some document contributed more than one key.
    pub multikey: bool,
    /// The paths that expanded, per indexed field (mongod's
    /// `multiKeyPaths`).
    pub multikey_paths: Document,
    /// The index rejects a duplicate key.
    pub unique: bool,
    /// Documents without the indexed field stay out of the index.
    pub sparse: bool,
    /// Only documents matching the partial filter are indexed.
    pub partial: bool,
}

/// mongod's explain bounds for the `_id_` index answering `filter`, if it
/// would: `{"_id": ["(5, inf]"]}` per probed mongod output. A range names
/// the interval the predicate asks for; a range that can hold no value
/// names no bounds at all, and an equality names none either — mongod
/// answers that one with its express plan, which carries no bounds.
pub fn id_index_explain_bounds(filter: &Document) -> Option<Document> {
    let Bson::Document(ops) = filter.get("_id")? else {
        return None;
    };
    // Equality uses mongod's EXPRESS_IXSCAN and has no indexBounds. `$in`
    // is an ordered set of point intervals; `$ne`/`$nin` are the gaps around
    // the excluded points in the full primary-key domain.
    if ops.len() == 1 {
        if let Some(Bson::Array(values)) = ops.get("$in") {
            let mut values = values.iter().collect::<Vec<_>>();
            values.sort_by_key(|v| crate::idkey::IdKey::of(v));
            values.dedup_by(|a, b| crate::idkey::IdKey::of(a) == crate::idkey::IdKey::of(b));
            let mut out = Document::new();
            out.insert(
                "_id",
                Bson::Array(
                    values
                        .into_iter()
                        .map(|v| {
                            let value = render_bound_value(v);
                            Bson::String(format!("[{value}, {value}]"))
                        })
                        .collect(),
                ),
            );
            return Some(out);
        }
        let excluded = match ops.iter().next()? {
            (op, value) if op == "$ne" => vec![value],
            (op, Bson::Array(values)) if op == "$nin" => values.iter().collect(),
            _ => Vec::new(),
        };
        if !excluded.is_empty() {
            let mut excluded = excluded;
            excluded.sort_by_key(|v| crate::idkey::IdKey::of(v));
            excluded.dedup_by(|a, b| crate::idkey::IdKey::of(a) == crate::idkey::IdKey::of(b));
            let mut bounds = Vec::with_capacity(excluded.len() + 1);
            let mut previous: Option<String> = None;
            for value in excluded {
                let value = render_bound_value(value);
                let interval = previous
                    .as_ref()
                    .map(|v| format!("({v}, {value})"))
                    .unwrap_or_else(|| format!("[MinKey, {value})"));
                bounds.push(Bson::String(interval));
                previous = Some(value);
            }
            let lower = previous
                .map(|v| format!("({v}"))
                .unwrap_or_else(|| "MinKey".to_string());
            bounds.push(Bson::String(format!("{lower}, MaxKey]")));
            let mut out = Document::new();
            out.insert("_id", Bson::Array(bounds));
            return Some(out);
        }
    }
    let range = crate::id_range::parse(ops)?;
    let intervals = crate::id_range::intervals(&range);
    let mut out = Document::new();
    out.insert(
        "_id",
        Bson::Array(intervals.into_iter().map(Bson::String).collect()),
    );
    Some(out)
}

/// mongod's explain bounds for a hashed index answering `filter`, if it
/// would: `{"a": ["[12345, 12345]"]}` per probed mongod output. Equality
/// values hash to point bounds, `$in` to one bound per element, an array
/// value to mongod's raw unhashed bounds, `$exists: false` to the null
/// bucket and `$exists: true` to the full `[MinKey, MaxKey]` range.
fn hashed_explain_bounds(spec: &IndexSpec, filter: &Document) -> Option<Document> {
    let field = spec.hashed_field.as_deref()?;
    let predicate = filter.get(field)?;
    let coll = spec.collation.as_deref();
    fn point(v: &Bson, coll: Option<&MongodCollator>) -> String {
        let n = match (v, coll) {
            (Bson::String(s), Some(c)) => crate::hashed::hash_collated_string(&c.sort_key(s)),
            _ => crate::hashed::hash_value(v),
        };
        format!("[{n}, {n}]")
    }
    let raw = |v: &Bson| format!("[{}, {}]", render_bound_value(v), render_bound_value(v));
    let mut entries: Vec<Bson> = Vec::new();
    match predicate {
        Bson::Document(d) if !d.keys().any(|k| k.starts_with('$')) => {}
        Bson::Array(_) => entries.push(Bson::String(raw(predicate))),
        Bson::Document(ops) => {
            for (op, val) in ops.iter() {
                match op.as_str() {
                    "$eq" => match val {
                        Bson::Null | Bson::Undefined => {
                            entries.push(Bson::String(point(&Bson::Null, None)))
                        }
                        Bson::Array(_) => entries.push(Bson::String(raw(val))),
                        Bson::Document(_) => return None,
                        v => entries.push(Bson::String(point(v, coll))),
                    },
                    "$in" => match val {
                        Bson::Array(arr) => {
                            for item in arr.iter() {
                                match item {
                                    Bson::Null | Bson::Undefined => {
                                        entries.push(Bson::String(point(&Bson::Null, None)))
                                    }
                                    Bson::Array(_) => entries.push(Bson::String(raw(item))),
                                    Bson::Document(_) => return None,
                                    v => entries.push(Bson::String(point(v, coll))),
                                }
                            }
                        }
                        _ => return None,
                    },
                    "$exists" => match val {
                        Bson::Boolean(false) => {
                            entries.push(Bson::String(point(&Bson::Null, None)))
                        }
                        Bson::Boolean(true) => {
                            entries.push(Bson::String("[MinKey, MaxKey]".to_string()))
                        }
                        _ => return None,
                    },
                    _ => return None,
                }
            }
        }
        scalar => entries.push(Bson::String(point(scalar, coll))),
    }
    if entries.is_empty() {
        return None;
    }
    let mut bounds = Document::new();
    bounds.insert(field.to_string(), Bson::Array(entries));
    Some(bounds)
}

/// One raw value in mongod's bounds rendering (unhashed array bounds).
/// Public alias for explain renderers outside this module (the time-series
/// buckets-plan bounds use mongod's value rendering).
pub fn render_bound_value_for_explain(v: &Bson) -> String {
    render_bound_value(v)
}

fn render_bound_value(v: &Bson) -> String {
    match v {
        Bson::Array(items) => {
            let inner = items
                .iter()
                .map(render_bound_value)
                .collect::<Vec<_>>()
                .join(", ");
            format!("[ {inner} ]")
        }
        other => render_bson_value(other),
    }
}

/// mongod's default index name for a key pattern.
pub fn default_index_name(fields: &[(String, bool)]) -> String {
    fields
        .iter()
        .map(|(f, asc)| format!("{f}_{}", if *asc { 1 } else { -1 }))
        .collect::<Vec<_>>()
        .join("_")
}

/// True when a key direction sorts ascending. Anything that is not a negative
/// number sorts ascending, which is how mongod reads `1`, `2` or `"text"`.
fn is_ascending(dir: &Bson) -> bool {
    match dir {
        Bson::Int32(v) => *v >= 0,
        Bson::Int64(v) => *v >= 0,
        Bson::Double(v) => *v >= 0.0,
        _ => true,
    }
}

/// A secondary index stored as a tree of key components.
///
/// The tree has one level per key component: level 0 maps an encoded
/// first-field value to the next level, and the level after the last
/// component holds the matching document ids. Storing it this way (rather
/// than as one flattened byte string) keeps prefix lookups exact, keeps each
/// component's own value ordering intact for range scans, and lets an
/// array-valued field contribute several entries the way MongoDB's multikey
/// indexes do.
/// One index leaf's record ids: mongod's WiredTiger leaf-page shape.
///
/// Most leaves hold a HANDFUL of record ids (a unique index: exactly one;
/// a low-cardinality key: a few hundred). A small sorted Vec serves those
/// with a memmove — measured ~20ns — where an `OrdMap` insert costs ~2µs of
/// chunk bookkeeping. Leaves over `INLINE_MAX_RIDS` spill to an `OrdMap`
/// (O(log n) inserts/removes), keeping the worst case bounded. An `OrdMap`
/// (not `OrdSet`) in the spilled arm keeps the deep type shallower: an
/// `OrdSet` field pushed trait solving past the recursion limit when `Sync`
/// was proven for the `Arc`'d state downstream.
#[derive(Clone, Debug, Default)]
pub enum LeafIds {
    #[default]
    Empty,
    /// Sorted ascending; no duplicates.
    Inline(Vec<u64>),
    /// Spilled: `Inline` grew past `INLINE_MAX_RIDS`.
    Tree(OrdMap<u64, ()>),
}

/// Inline leaves hold at most this many record ids.
const INLINE_MAX_RIDS: usize = 12;

impl LeafIds {
    pub fn insert(&mut self, rid: u64) {
        match self {
            LeafIds::Empty => *self = LeafIds::Inline(vec![rid]),
            LeafIds::Inline(v) => {
                let pos = v.partition_point(|r| *r < rid);
                if v.get(pos) == Some(&rid) {
                    return;
                }
                v.insert(pos, rid);
                if v.len() > INLINE_MAX_RIDS {
                    let mut m = OrdMap::new();
                    for r in v.drain(..) {
                        m.insert(r, ());
                    }
                    *self = LeafIds::Tree(m);
                }
            }
            LeafIds::Tree(m) => {
                m.insert(rid, ());
            }
        }
    }

    pub fn remove(&mut self, rid: u64) {
        match self {
            LeafIds::Empty => {}
            LeafIds::Inline(v) => {
                let pos = v.partition_point(|r| *r < rid);
                if v.get(pos) == Some(&rid) {
                    v.remove(pos);
                }
                if v.is_empty() {
                    *self = LeafIds::Empty;
                }
            }
            LeafIds::Tree(m) => {
                m.remove(&rid);
            }
        }
    }

    /// Build a leaf from an ASCENDING run of record ids — the Sorter-ordered
    /// bulk load's leaf constructor. One copy for the common inline case, no
    /// per-insert binary search.
    fn from_sorted_rids(rids: &[u64]) -> LeafIds {
        if rids.is_empty() {
            return LeafIds::Empty;
        }
        if rids.len() <= INLINE_MAX_RIDS {
            return LeafIds::Inline(rids.to_vec());
        }
        let mut m = OrdMap::new();
        for r in rids {
            m.insert(*r, ());
        }
        LeafIds::Tree(m)
    }

    /// Absorb another leaf's ids (the bulk-load merge at an empty path).
    fn merge(&mut self, other: LeafIds) {
        match (&mut *self, other) {
            (LeafIds::Tree(m), LeafIds::Tree(o)) => {
                for r in o.keys() {
                    m.insert(*r, ());
                }
            }

            (_, LeafIds::Empty) => {}
            (this, other) => {
                for r in other.keys() {
                    this.insert(r);
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        match self {
            LeafIds::Empty => 0,
            LeafIds::Inline(v) => v.len(),
            LeafIds::Tree(m) => m.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Record ids in ascending order.
    pub fn keys(&self) -> impl Iterator<Item = u64> + '_ {
        match self {
            LeafIds::Empty => Box::new(std::iter::empty()) as Box<dyn Iterator<Item = u64>>,
            LeafIds::Inline(v) => Box::new(v.iter().copied()),
            LeafIds::Tree(m) => Box::new(m.keys().copied()),
        }
    }

    /// Record ids in ascending or descending order. mongod walks a btree
    /// backward for a descending sort, which returns an equal-key leaf's
    /// records in REVERSE record order (probed 8.3.9: an indexed
    /// `sort {a:-1}` ties rid-descending, while the unindexed sort ties
    /// rid-ascending) — so an ordered walk must ask its leaves for direction.
    pub fn keys_directed(&self, ascending: bool) -> impl Iterator<Item = u64> + '_ {
        match (self, ascending) {
            (LeafIds::Empty, _) => Box::new(std::iter::empty()) as Box<dyn Iterator<Item = u64>>,
            (LeafIds::Inline(v), true) => Box::new(v.iter().copied()),
            (LeafIds::Inline(v), false) => Box::new(v.iter().rev().copied()),
            (LeafIds::Tree(m), true) => Box::new(m.keys().copied()),
            (LeafIds::Tree(m), false) => Box::new(m.keys().rev().copied()),
        }
    }

    /// In-memory footprint: 8 bytes per record id plus small-node overhead
    /// (mongod reports WiredTiger page sizes instead, so only the shape and
    /// ordering are comparable).
    fn bytes(&self) -> usize {
        match self {
            LeafIds::Empty => 8,
            LeafIds::Inline(v) => v.len() * 8 + 24,
            LeafIds::Tree(m) => m.len() * 16,
        }
    }
}

#[derive(Clone, Default)]
pub struct IndexTree {
    /// Encoded value at this level -> next level.
    pub children: OrdMap<Vec<u8>, IndexTree>,
    /// Record ids stored at this node (populated at the leaf level). mongod
    /// keys its index entries by RecordId; so does this tree — an 8-byte
    /// integer where a 45-byte encoded `_id` copy used to be.
    pub ids: LeafIds,
}

// Manual thread-safety impls. Deriving them makes the compiler walk the
// deeply nested `im` chunk types (`SizeEven`/`SizeOdd` chains), which
// overflows the trait-solver recursion limit with E0275 in every downstream
// crate that proves `Send`/`Sync` for `Engine`. The structures genuinely are
// thread-safe: `im::OrdMap` is `Send`/`Sync` whenever its keys and values
// are, and every field here holds only `Vec<u8>`, `()` and other
// `IndexTree`s, all plain owned data.
unsafe impl Send for IndexTree {}
unsafe impl Sync for IndexTree {}

/// One stored secondary index.
///
/// mongod's single-field btree has exactly ONE key level: encoded key ->
/// leaf page of record ids. The nested [`IndexTree`] kept that shape's
/// one-component levels as full tree nodes, and an `im` chunk copy costs by
/// VALUE size: the measured sorted-insert floors at 500k entries are
/// ~1.7-2.5 us/doc for the flat map against ~2.7-3.8 us/doc for
/// `OrdMap<Vec<u8>, IndexTree>` — the gap that kept single-field index
/// builds behind mongod. Compound, wildcard and text specs keep the nested
/// tree: their entries are genuinely multi-component.
#[derive(Clone)]
pub enum IndexEntry {
    /// Single-field shape: encoded key -> leaf page of record ids.
    Flat(OrdMap<Vec<u8>, LeafIds>),
    /// Multi-component shape: one nested level per key component.
    Tree(IndexTree),
}

// Manual thread-safety impls, for the same reason as `IndexTree`'s: the
// derived bounds walk the `im` chunk types into a trait-solver overflow.
// Both arms hold only plain owned data (`Vec<u8>`, `u64`, `()`), so the
// structures genuinely are `Send`/`Sync`.
unsafe impl Send for IndexEntry {}
unsafe impl Sync for IndexEntry {}

/// True when a spec's entries are single-component keys, stored in the
/// flat [`IndexEntry::Flat`] shape. One predicate for the build branch, the
/// incremental write path and every consumer dispatch — the three must
/// never disagree about how an index is stored.
pub fn index_entry_is_flat(spec: &IndexSpec) -> bool {
    spec.fields.len() == 1
        && spec.wildcard_prefix.is_none()
        && spec.text.is_none()
        && !spec.fields[0].0.contains('.')
}

impl IndexEntry {
    /// Insert a record id at one single-component path (flat) or any path
    /// (tree). See [`IndexTree::insert_path`].
    pub fn insert_path(&mut self, path: &[Vec<u8>], rid: u64) {
        match self {
            IndexEntry::Flat(map) => {
                let Some(key) = path.first() else {
                    return;
                };
                match map.get_mut(key) {
                    Some(leaf) => leaf.insert(rid),
                    None => {
                        map.insert(key.clone(), LeafIds::Inline(vec![rid]));
                    }
                }
            }
            IndexEntry::Tree(tree) => tree.insert_path(path, rid),
        }
    }

    /// Remove a record id at one path; empty leaves/nodes are pruned.
    pub fn remove_path(&mut self, path: &[Vec<u8>], rid: u64) {
        match self {
            IndexEntry::Flat(map) => {
                let Some(key) = path.first() else {
                    return;
                };
                let empty_after = {
                    let Some(leaf) = map.get_mut(key) else {
                        return;
                    };
                    leaf.remove(rid);
                    leaf.is_empty()
                };
                if empty_after {
                    map.remove(key);
                }
            }
            IndexEntry::Tree(tree) => tree.remove_path(path, rid),
        }
    }

    /// Record ids at an exact key path (ascending).
    pub fn ids_at_path(&self, path: &[Vec<u8>]) -> Vec<u64> {
        match self {
            IndexEntry::Flat(map) => match path.first().and_then(|k| map.get(k)) {
                Some(leaf) => leaf.keys().collect(),
                None => Vec::new(),
            },
            IndexEntry::Tree(tree) => tree.ids_at_path(path),
        }
    }

    /// Every record id in the index.
    pub fn collect_ids(&self, out: &mut Vec<u64>) {
        match self {
            IndexEntry::Flat(map) => {
                for leaf in map.values() {
                    out.extend(leaf.keys());
                }
            }
            IndexEntry::Tree(tree) => tree.collect_ids(out),
        }
    }

    /// Number of record ids stored (O(entries)).
    pub fn total_ids(&self) -> usize {
        match self {
            IndexEntry::Flat(map) => map.values().map(LeafIds::len).sum(),
            IndexEntry::Tree(tree) => tree.total_ids(),
        }
    }

    /// The index's own key bytes plus small per-entry overhead.
    pub fn estimated_bytes(&self) -> usize {
        match self {
            IndexEntry::Flat(map) => map.iter().map(|(k, leaf)| k.len() + 8 + leaf.bytes()).sum(),
            IndexEntry::Tree(tree) => tree.estimated_bytes(),
        }
    }

    /// One record id from anywhere in the index, for representative-document
    /// lookups such as `distinct`.
    pub fn representative_id(&self) -> Option<u64> {
        match self {
            IndexEntry::Flat(map) => map.values().find_map(|l| l.keys().next()),
            IndexEntry::Tree(tree) => tree.representative_id(),
        }
    }

    /// The top level as (encoded key, leaf) pairs in key order. The flat
    /// shape's level IS the whole index; a tree exposes its direct children
    /// (for single-field trees, those children are the leaves).
    pub fn level_iter(&self) -> Box<dyn Iterator<Item = (&Vec<u8>, &LeafIds)> + '_> {
        match self {
            IndexEntry::Flat(map) => Box::new(map.iter()),
            IndexEntry::Tree(tree) => Box::new(tree.children.iter().map(|(k, c)| (k, &c.ids))),
        }
    }

    /// [`IndexEntry::level_iter`] bounded to a key range.
    pub fn level_range<'a>(
        &'a self,
        lo: Bound<Vec<u8>>,
        hi: Bound<Vec<u8>>,
    ) -> Box<dyn Iterator<Item = (&'a Vec<u8>, &'a LeafIds)> + 'a> {
        match self {
            IndexEntry::Flat(map) => Box::new(map.range((lo, hi))),
            IndexEntry::Tree(tree) => {
                Box::new(tree.children.range((lo, hi)).map(|(k, c)| (k, &c.ids)))
            }
        }
    }
}

impl IndexTree {
    /// The tree's own key bytes plus a small per-entry overhead. This is the
    /// honest in-memory footprint of the index (mongod reports WiredTiger
    /// page sizes instead, so only the shape and ordering are comparable).
    pub fn estimated_bytes(&self) -> usize {
        let mut bytes: usize = self.ids.bytes();
        for (key, child) in &self.children {
            bytes += key.len() + 8 + child.estimated_bytes();
        }
        bytes
    }

    /// Insert a document id at the given path of encoded component values.
    ///
    /// WiredTiger mutates B-tree pages in place; the `im` equivalent is
    /// `OrdMap::get_mut` (copy-on-write at the chunk level). The previous
    /// get-clone-modify-reinsert round trip cloned the entire child subtree
    /// on every write (~270µs per single-doc insert at 500k docs, P0).
    pub fn insert_path(&mut self, path: &[Vec<u8>], rid: u64) {
        let Some((head, rest)) = path.split_first() else {
            self.ids.insert(rid);
            return;
        };
        match self.children.get_mut(head) {
            Some(child) => child.insert_path(rest, rid),
            None => {
                let mut child = IndexTree::default();
                child.insert_path(rest, rid);
                self.children.insert(head.clone(), child);
            }
        }
    }

    /// Bulk-load one sorted run: the leaf's record ids arrive pre-grouped,
    /// so the walk happens once per DISTINCT key path, never once per entry.
    /// The Sorter-ordered build feeds this; the incremental [`insert_path`]
    /// would pay a lookup-then-insert double walk for every unique key.
    fn insert_path_bulk(&mut self, path: &[Vec<u8>], leaf: LeafIds) {
        let Some((head, rest)) = path.split_first() else {
            self.ids.merge(leaf);
            return;
        };
        match self.children.get_mut(head) {
            Some(child) => child.insert_path_bulk(rest, leaf),
            None => {
                let mut child = IndexTree::default();
                child.insert_path_bulk(rest, leaf);
                self.children.insert(head.clone(), child);
            }
        }
    }

    /// Remove a record id at the given path. Empty nodes are pruned.
    fn remove_path(&mut self, path: &[Vec<u8>], rid: u64) {
        let Some((head, rest)) = path.split_first() else {
            self.ids.remove(rid);
            return;
        };
        let empty_after;
        {
            let Some(child) = self.children.get_mut(head) else {
                return;
            };
            child.remove_path(rest, rid);
            empty_after = child.ids.is_empty() && child.children.is_empty();
        }
        if empty_after {
            self.children.remove(head);
        }
    }

    /// Number of ids stored at or below this node (O(subtree); a clean leaf
    /// level makes it O(1) per visited node — `im` OrdMap size is O(1)).
    pub fn total_ids(&self) -> usize {
        self.ids.len() + self.children.values().map(Self::total_ids).sum::<usize>()
    }

    /// Every record id stored at or below this node.
    fn collect_ids(&self, out: &mut Vec<u64>) {
        out.extend(self.ids.keys());
        for child in self.children.values() {
            child.collect_ids(out);
        }
    }

    /// The record ids stored at exactly this path.
    ///
    /// A unique index uses this to ask "does any OTHER document already hold
    /// this key?" — the answer decides whether a write is a duplicate.
    pub fn ids_at_path(&self, path: &[Vec<u8>]) -> Vec<u64> {
        let mut node = self;
        for component in path {
            match node.children.get(component) {
                Some(child) => node = child,
                None => return Vec::new(),
            }
        }
        node.ids.keys().collect::<Vec<u64>>()
    }

    /// One record id from this subtree, for "give me a representative
    /// document" lookups such as `distinct`.
    pub fn representative_id(&self) -> Option<u64> {
        self.ids.keys().next().or_else(|| {
            self.children
                .values()
                .find_map(|child| child.representative_id())
        })
    }
}

/// How a filter constrains one index component.
#[derive(Clone, Debug)]
enum ComponentConstraint {
    /// Equality on one value.
    Exact(Vec<u8>),
    /// Membership in a set of values.
    OneOf(Vec<Vec<u8>>),
    /// A range over encoded values.
    Range {
        lower: Bound<Vec<u8>>,
        upper: Bound<Vec<u8>>,
    },
}

/// Upper bound on the number of index entries one document may contribute to
/// one index. A document that would exceed it cannot be indexed completely,
/// so the index is marked incomplete and never used to narrow a query — a
/// missing candidate would silently drop a matching document.
const MAX_INDEX_PATHS_PER_DOC: usize = 10_000;

/// Translate a filter predicate into an index constraint.
///
/// `None` means the predicate cannot be answered from an index: `$ne`,
/// `$nin`, `$exists`, `$not` and `$regex` all need the whole index; a
/// whole-array equality is not a multikey lookup; and an embedded-document
/// equality is not encodable, because document equality ignores field order
/// while the index key does not.
/// The index key encoding for one query/index value, honoring an index
/// collation: strings encode as `[TAG_STRING] + collation sort key` so a
/// collated index's byte order is the collation's order (the type tag keeps
/// the cross-type canonical order intact). Non-string values and simple
/// indexes keep the plain [`encoded_key`]. Also the equality grouping key
/// for collated aggregation ($group/$lookup).
pub fn encoded_key_collated(v: &Bson, coll: Option<&MongodCollator>) -> Vec<u8> {
    match (v, coll) {
        (Bson::String(s), Some(c)) => {
            let sk = c.sort_key(s);
            let mut k = Vec::with_capacity(1 + sk.len());
            k.push(crate::document::TAG_STRING);
            k.extend_from_slice(&sk);
            k
        }
        _ => encoded_key(v),
    }
}

/// The key a spilled numeric bucket falls back to: the encoded key with the
/// sign of a zero folded away, so -0.0 and 0.0 — the same number to mongod
/// (probed 8.3.9: a `$lookup` joins them, a `$group` merges them) — stay
/// one key.
fn spilled_key(v: &Bson, coll: Option<&MongodCollator>) -> Vec<u8> {
    match v {
        Bson::Double(d) if *d == 0.0 => encoded_key_collated(&Bson::Double(0.0), coll),
        other => encoded_key_collated(other, coll),
    }
}

/// The equality index a `$lookup`/`$graphLookup` joins on: a value -> the
/// foreign documents that carry it.
///
/// A number's encoded key is a 45-byte canonical decimal, and the join pays
/// that on BOTH sides — once per foreign document to build the index, once
/// per local document to probe it. Numbers therefore bucket by the cheap f64
/// window (the same window the `$group` key uses) and a window hit is
/// resolved by the exact numeric comparison against the bucket's
/// representatives: equal numbers always share a window, so the comparison
/// decides the rest. Every other value keys on the full encoded key, so the
/// type tags and a collation's string order stay untouched.
///
/// A bucket holds one representative per DISTINCT value, and only a handful
/// of values share a window (the integers that round to one double, the
/// decimals that round to it). A bucket that grows past
/// `JoinIndex::MAX_BUCKET` spills into the encoded-key map, so a
/// pathological set of near-identical decimals cannot turn the join into a
/// scan.
pub struct JoinIndex {
    /// Window -> the bucket's representatives, each with the foreign
    /// positions that carry it.
    by_window: std::collections::HashMap<u64, WindowBucket>,
    /// Encoded key -> the foreign positions carrying it. Holds every
    /// non-numeric value, and the numeric ones whose window spilled.
    by_key: std::collections::HashMap<Vec<u8>, Vec<usize>>,
}

/// One numeric window's bucket: the distinct values seen in it, and the
/// foreign positions carrying each.
struct WindowBucket {
    reps: Vec<(Bson, Vec<usize>)>,
    /// The bucket overflowed: its values live in the encoded-key map.
    spilled: bool,
}

impl JoinIndex {
    /// How many distinct values may share one window before the bucket
    /// falls back to the encoded key.
    const MAX_BUCKET: usize = 8;

    pub fn new() -> Self {
        JoinIndex {
            by_window: std::collections::HashMap::new(),
            by_key: std::collections::HashMap::new(),
        }
    }

    /// Record that the foreign document at `position` carries `value`.
    pub fn insert(&mut self, value: &Bson, position: usize, coll: Option<&MongodCollator>) {
        if !crate::document::is_numeric(value) {
            let ek = encoded_key_collated(value, coll);
            self.by_key.entry(ek).or_default().push(position);
            return;
        }
        let w = crate::document::numeric_window(value);
        let bucket = self.by_window.entry(w).or_insert_with(|| WindowBucket {
            reps: Vec::new(),
            spilled: false,
        });
        if bucket.spilled {
            let ek = spilled_key(value, coll);
            self.by_key.entry(ek).or_default().push(position);
            return;
        }
        // The bucket's representative that is the same number as this value
        // (equal numbers are one value, whatever their BSON type).
        if let Some((_, positions)) = bucket
            .reps
            .iter_mut()
            .find(|(rep, _)| crate::document::cmp_values_total(rep, value).is_eq())
        {
            positions.push(position);
            return;
        }
        if bucket.reps.len() >= Self::MAX_BUCKET {
            // The bucket overflowed: every value in it moves to the encoded
            // key map, which is exact per value.
            bucket.spilled = true;
            let reps = std::mem::take(&mut bucket.reps);
            for (rep, positions) in reps {
                let ek = spilled_key(&rep, coll);
                self.by_key.entry(ek).or_default().extend(positions);
            }
            let ek = spilled_key(value, coll);
            self.by_key.entry(ek).or_default().push(position);
            return;
        }
        bucket.reps.push((value.clone(), vec![position]));
    }

    /// The foreign positions whose value is the same value as `value` —
    /// the join's answer for one local document.
    pub fn positions(&self, value: &Bson, coll: Option<&MongodCollator>) -> Option<&[usize]> {
        if !crate::document::is_numeric(value) {
            let ek = encoded_key_collated(value, coll);
            return self.by_key.get(&ek).map(|v| v.as_slice());
        }
        let w = crate::document::numeric_window(value);
        let bucket = self.by_window.get(&w)?;
        if bucket.spilled {
            let ek = spilled_key(value, coll);
            return self.by_key.get(&ek).map(|v| v.as_slice());
        }
        // The representatives are distinct values, so at most one of them is
        // this value.
        bucket
            .reps
            .iter()
            .find(|(rep, _)| crate::document::cmp_values_total(rep, value).is_eq())
            .map(|(_, positions)| positions.as_slice())
    }
}

impl Default for JoinIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// [`component_constraint`] with the index's collator: string query values
/// must encode exactly the way the index encoded its string keys.
fn component_constraint_collated(
    predicate: &Bson,
    coll: Option<&MongodCollator>,
) -> Option<ComponentConstraint> {
    // Scalar or embedded-document equality.
    if !matches!(predicate, Bson::Document(_)) {
        // A whole-array equality compares the array as one value, while a
        // multikey index stores one entry per element: the index cannot
        // answer it, so the caller falls back to a scan.
        if matches!(predicate, Bson::Array(_)) {
            return None;
        }
        // {a: null} and {a: undefined} match null AND undefined values
        // (probed: both queries return the undefined, null and missing
        // documents), which the index holds under two distinct keys.
        if matches!(predicate, Bson::Null | Bson::Undefined) {
            let keys = null_undef_keys();
            return Some(ComponentConstraint::OneOf(vec![keys.0, keys.1]));
        }
        return Some(ComponentConstraint::Exact(encoded_key_collated(
            predicate, coll,
        )));
    }
    let ops = match predicate {
        Bson::Document(d) => d,
        _ => return None,
    };
    if !ops.keys().any(|k| k.starts_with('$')) {
        // An embedded document compared for equality. Field order does not
        // affect document equality, so no encoded key can express it.
        return None;
    }
    let mut lower: Option<(Vec<u8>, bool)> = None;
    let mut upper: Option<(Vec<u8>, bool)> = None;
    let mut in_list: Option<Vec<Vec<u8>>> = None;
    for (op, val) in ops.iter() {
        match op.as_str() {
            "$eq" => {
                if matches!(val, Bson::Array(_) | Bson::Document(_)) {
                    return None;
                }
                let ek = encoded_key_collated(val, coll);
                lower = Some((ek.clone(), true));
                upper = Some((ek, true));
            }
            "$gt" => lower = Some((encoded_key_collated(val, coll), false)),
            "$gte" => lower = Some((encoded_key_collated(val, coll), true)),
            "$lt" => upper = Some((encoded_key_collated(val, coll), false)),
            "$lte" => upper = Some((encoded_key_collated(val, coll), true)),
            "$in" => match val {
                Bson::Array(arr) => {
                    // Whole-array equality inside $in is not a multikey lookup,
                    // and an embedded document is not encodable.
                    if arr
                        .iter()
                        .any(|v| matches!(v, Bson::Array(_) | Bson::Document(_)))
                    {
                        return None;
                    }
                    // A nullish $in element admits BOTH keys (undefined
                    // sorts below null; the matcher re-checks each
                    // candidate), like the bare-equality arm.
                    let mut keys = Vec::new();
                    for v in arr {
                        if matches!(v, Bson::Null | Bson::Undefined) {
                            let (u, n) = null_undef_keys();
                            keys.push(u);
                            keys.push(n);
                        } else {
                            keys.push(encoded_key_collated(v, coll));
                        }
                    }
                    in_list = Some(keys);
                }
                _ => return None,
            },
            // $ne/$nin/$exists/$not/$regex cannot be answered from a
            // single bucket without walking the whole index anyway.
            _ => return None,
        }
    }
    if let Some(keys) = in_list {
        return Some(ComponentConstraint::OneOf(keys));
    }
    let lower_bound: Bound<Vec<u8>> = match &lower {
        Some((k, true)) => Bound::Included(k.clone()),
        Some((k, false)) => Bound::Excluded(k.clone()),
        None => Bound::Unbounded,
    };
    let upper_bound: Bound<Vec<u8>> = match &upper {
        Some((k, true)) => Bound::Included(k.clone()),
        Some((k, false)) => Bound::Excluded(k.clone()),
        None => Bound::Unbounded,
    };
    Some(ComponentConstraint::Range {
        lower: lower_bound,
        upper: upper_bound,
    })
}

/// True when an index's bounds answer this predicate exactly, so mongod's
/// FETCH carries no residual for it.
///
/// Probed on 8.3.9: equality, ranges and `$in`/`$ne`/`$nin` of scalars are
/// exact, and so is an embedded-document equality; but a nullish equality
/// (an index holds null, undefined and missing apart from each other), a
/// whole-array equality (the index stores one entry per element), an `$in`
/// naming either, and `$exists`/`$type`/`$mod`/`$elemMatch`/`$all` all leave
/// the predicate in the filter.
fn predicate_fully_answered(predicate: &Bson) -> bool {
    match predicate {
        Bson::Null | Bson::Undefined | Bson::Array(_) => false,
        Bson::Document(ops) => {
            if !ops.keys().any(|k| k.starts_with('$')) {
                // Embedded-document equality: the bounds name it exactly.
                return true;
            }
            ops.iter().all(|(op, value)| match op.as_str() {
                "$eq" | "$ne" => !matches!(value, Bson::Null | Bson::Undefined | Bson::Array(_)),
                "$gt" | "$gte" | "$lt" | "$lte" => true,
                "$in" | "$nin" => match value {
                    Bson::Array(items) => items.iter().all(|v| {
                        !matches!(
                            v,
                            Bson::Null | Bson::Undefined | Bson::Array(_) | Bson::Document(_)
                        )
                    }),
                    _ => false,
                },
                _ => false,
            })
        }
        _ => true,
    }
}

/// The encoded index key a hashed index holds for a query value — the query
/// side of [`hashed_component_key`]. A collated hashed index hashes strings
/// through the collator's sort key, exactly as it did on insert.
fn hashed_query_key(v: &Bson, coll: Option<&MongodCollator>) -> Vec<u8> {
    let hashed = match (v, coll) {
        (Bson::String(s), Some(c)) => crate::hashed::hash_collated_string(&c.sort_key(s)),
        _ => crate::hashed::hash_value(v),
    };
    encoded_key(&Bson::Int64(hashed))
}

/// The null and undefined hash buckets: a null-equality query matches both
/// (the matcher treats null, undefined and missing alike, so the index must
/// surface both buckets — mongod's own bounds are hash(null) only, which
/// would silently drop explicit `undefined` values).
/// The two index keys a nullish equality admits: undefined sorts below
/// null (mongod's KeyString kUndefined < kNullish).
fn null_undef_keys() -> (Vec<u8>, Vec<u8>) {
    (encoded_key(&Bson::Undefined), encoded_key(&Bson::Null))
}

fn hashed_null_keys() -> Vec<Vec<u8>> {
    vec![
        encoded_key(&Bson::Int64(crate::hashed::hash_value(&Bson::Null))),
        encoded_key(&Bson::Int64(crate::hashed::hash_value(&Bson::Undefined))),
    ]
}

/// [`component_constraint_collated`] for a hashed index component.
///
/// A hashed index only answers equality: scalars hash to one bucket, `$in`
/// to one bucket per element, `$exists: false` is the null bucket, and
/// `$exists: true` is a full scan of the component. Ranges, `$ne`, regexes
/// and the rest cannot be answered (mongod falls back to a scan). An array
/// query value produces mongod's raw unhashed bounds — which match nothing,
/// because a hashed index never holds array keys.
fn component_constraint_hashed(
    predicate: &Bson,
    coll: Option<&MongodCollator>,
) -> Option<ComponentConstraint> {
    match predicate {
        Bson::Document(d) if !d.keys().any(|k| k.starts_with('$')) => {
            // Embedded-document equality: mongod hashes the document with
            // its field order, but the matcher compares documents
            // order-insensitively, so no index constraint can be exact.
            return None;
        }
        Bson::Array(_) => {
            // mongod's hashed bounds for an array equality are the raw,
            // unhashed values — a hashed index never stores array keys, so
            // the scan matches nothing.
            return Some(ComponentConstraint::Exact(encoded_key(predicate)));
        }
        Bson::Document(_) => {}
        scalar => {
            if matches!(scalar, Bson::Null | Bson::Undefined) {
                return Some(ComponentConstraint::OneOf(hashed_null_keys()));
            }
            return Some(ComponentConstraint::Exact(hashed_query_key(scalar, coll)));
        }
    }
    let ops = match predicate {
        Bson::Document(d) => d,
        _ => return None,
    };
    let mut buckets: Vec<Vec<u8>> = Vec::new();
    let mut full_scan = false;
    for (op, val) in ops.iter() {
        match op.as_str() {
            "$eq" => match val {
                Bson::Null | Bson::Undefined => buckets.extend(hashed_null_keys()),
                Bson::Array(_) => buckets.push(encoded_key(val)),
                Bson::Document(_) => return None,
                scalar => buckets.push(hashed_query_key(scalar, coll)),
            },
            "$in" => match val {
                Bson::Array(arr) => {
                    for item in arr.iter() {
                        match item {
                            Bson::Null | Bson::Undefined => buckets.extend(hashed_null_keys()),
                            Bson::Array(_) => buckets.push(encoded_key(item)),
                            Bson::Document(_) => return None,
                            scalar => buckets.push(hashed_query_key(scalar, coll)),
                        }
                    }
                }
                _ => return None,
            },
            "$exists" => match val {
                Bson::Boolean(false) => buckets.extend(hashed_null_keys()),
                Bson::Boolean(true) => full_scan = true,
                _ => return None,
            },
            _ => return None,
        }
    }
    if full_scan {
        return Some(ComponentConstraint::Range {
            lower: std::ops::Bound::Unbounded,
            upper: std::ops::Bound::Unbounded,
        });
    }
    if buckets.is_empty() {
        return None;
    }
    Some(ComponentConstraint::OneOf(buckets))
}

/// Walk an index tree along a constrained prefix, collecting the ids of every
/// document the prefix admits.
///
/// The constraints must cover a *prefix* of the index key: a constraint on a
/// later component alone cannot be answered, because the index is ordered by
/// the components before it. A prefix shorter than the whole key is fine —
/// it selects every document under that prefix, exactly as a range scan over
/// the leading components does.
fn walk_index(tree: &IndexTree, constraints: &[ComponentConstraint]) -> Vec<u64> {
    let mut current: Vec<&IndexTree> = vec![tree];
    for constraint in constraints {
        let mut next: Vec<&IndexTree> = Vec::new();
        match constraint {
            ComponentConstraint::Exact(key) => {
                for node in &current {
                    if let Some(child) = node.children.get(key) {
                        next.push(child);
                    }
                }
            }
            ComponentConstraint::OneOf(keys) => {
                for node in &current {
                    for key in keys {
                        if let Some(child) = node.children.get(key) {
                            next.push(child);
                        }
                    }
                }
            }
            ComponentConstraint::Range { lower, upper } => {
                for node in &current {
                    for (_key, child) in node.children.range((lower.clone(), upper.clone())) {
                        next.push(child);
                    }
                }
            }
        }
        current = next;
        if current.is_empty() {
            return Vec::new();
        }
    }
    let mut out = Vec::new();
    for node in &current {
        node.collect_ids(&mut out);
    }
    out
}

/// [`walk_index`] over the flat shape: one component level, leaf pages
/// directly under the keys. Ordering/semantics mirror the tree walk.
fn walk_flat_index(
    map: &OrdMap<Vec<u8>, LeafIds>,
    constraints: &[ComponentConstraint],
) -> Vec<u64> {
    let mut out = Vec::new();
    match constraints.first() {
        None => {
            for leaf in map.values() {
                out.extend(leaf.keys());
            }
        }
        Some(ComponentConstraint::Exact(key)) => {
            if let Some(leaf) = map.get(key) {
                out.extend(leaf.keys());
            }
        }
        Some(ComponentConstraint::OneOf(keys)) => {
            for key in keys {
                if let Some(leaf) = map.get(key) {
                    out.extend(leaf.keys());
                }
            }
        }
        Some(ComponentConstraint::Range { lower, upper }) => {
            for (_key, leaf) in map.range((lower.clone(), upper.clone())) {
                out.extend(leaf.keys());
            }
        }
    }
    out
}

/// COUNT_SCAN's entry count over a clean (non-multikey) index: sum the ids
/// under the constrained prefix without materializing a single id. A clean
/// index holds every document id exactly once, so the subtree sums are the
/// match count — mongod counts index entries the same way, never fetching.
fn count_entries_at(node: &IndexTree, constraints: &[ComponentConstraint]) -> usize {
    match constraints.split_first() {
        None => node.total_ids(),
        Some((constraint, rest)) => match constraint {
            ComponentConstraint::Exact(key) => node
                .children
                .get(key)
                .map(|child| count_entries_at(child, rest))
                .unwrap_or(0),
            ComponentConstraint::OneOf(keys) => keys
                .iter()
                .filter_map(|k| node.children.get(k))
                .map(|child| count_entries_at(child, rest))
                .sum(),
            ComponentConstraint::Range { lower, upper } => node
                .children
                .range((lower.clone(), upper.clone()))
                .map(|(_, child)| count_entries_at(child, rest))
                .sum(),
        },
    }
}

/// [`count_entries_at`] over the flat shape — one level of leaf sums.
fn count_entries_flat(
    map: &OrdMap<Vec<u8>, LeafIds>,
    constraints: &[ComponentConstraint],
) -> usize {
    match constraints.first() {
        None => map.values().map(LeafIds::len).sum(),
        Some(ComponentConstraint::Exact(key)) => map.get(key).map(LeafIds::len).unwrap_or(0),
        Some(ComponentConstraint::OneOf(keys)) => keys
            .iter()
            .filter_map(|k| map.get(k))
            .map(LeafIds::len)
            .sum(),
        Some(ComponentConstraint::Range { lower, upper }) => map
            .range((lower.clone(), upper.clone()))
            .map(|(_, leaf)| leaf.len())
            .sum(),
    }
}

/// Canonical (BSON sort-order) ordering over encoded index keys.
///
/// The type tag byte IS the type's place in the canonical order (mongod's
/// KeyString type bytes), so the byte order of the keys IS the canonical
/// order of the values: a plain byte comparison is the canonical
/// comparison.
fn encoded_canonical_cmp(a: &Vec<u8>, b: &Vec<u8>) -> std::cmp::Ordering {
    a.cmp(b)
}

/// The value a range bound carries, when it is not unbounded.
fn bound_key(bound: &Bound<Vec<u8>>) -> Option<&Vec<u8>> {
    match bound {
        Bound::Included(v) | Bound::Excluded(v) => Some(v),
        Bound::Unbounded => None,
    }
}

/// A byte bound, borrowed: the `_id` index's range walks over borrowed
/// key bytes, and the index holds the keys inline.
fn bound_ref(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
    match bound {
        Bound::Included(v) => Bound::Included(v.as_slice()),
        Bound::Excluded(v) => Bound::Excluded(v.as_slice()),
        Bound::Unbounded => Bound::Unbounded,
    }
}

/// True when the key carries one of the direct type tags. Every BSON type has
/// one now, so the flag that guards the fallback encodings never trips.
fn has_simple_tag(key: &[u8]) -> bool {
    matches!(
        key.first(),
        Some(&t) if (crate::document::TAG_MIN_KEY..=crate::document::TAG_MAX_KEY).contains(&t)
    )
}

/// Walk an index tree in its joint key order, honoring per-component
/// directions, collecting the ids of every document the constrained prefix
/// admits — up to `cap` ids. Returns true when the cap stopped the walk.
///
/// Every level's children are visited in canonical (BSON sort) order, so the
/// ids arrive already in the order an equal-key sort requests — the base of
/// the index-ordered top-N path, which stops at skip+limit instead of
/// materializing and sorting every match. Unconstrained levels are walked
/// lazily (tag groups in canonical rank order, byte order within a tag), so a
/// top-N query never pays for the tail of the level it does not read.
/// How an ordered walk ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WalkEnd {
    /// The walk read every entry it could reach.
    Complete,
    /// The walk stopped at its cap: more entries exist beyond it.
    Stopped,
    /// The walk met a key order that is not the canonical one (a
    /// cross-type range): the caller must fall back to sorting in memory.
    Incomplete,
}

fn walk_index_ordered(
    entry: &IndexEntry,
    constraints: &[ComponentConstraint],
    dirs: &[bool],
    cap: usize,
    out: &mut Vec<u64>,
) -> WalkEnd {
    if dirs.is_empty() {
        return WalkEnd::Complete;
    }
    match entry {
        IndexEntry::Tree(tree) => walk_ordered_level(tree, 0, constraints, dirs, cap, out),
        IndexEntry::Flat(map) => walk_flat_ordered(map, constraints, dirs, cap, out),
    }
}

/// The flat twin of [`walk_ordered_level`]: one component level with leaf
/// pages directly under the keys. Ordering rules mirror the tree walk —
/// byte order within one directly-encoded tag group, canonical tag order
/// across groups, canonical sort for constrained key sets, fallback-encoded
/// keys sorted among themselves. Returns `true` when the walk stopped at
/// `cap` (incomplete — the caller must fall back), exactly like the tree
/// walk.
fn walk_flat_ordered(
    map: &OrdMap<Vec<u8>, LeafIds>,
    constraints: &[ComponentConstraint],
    dirs: &[bool],
    cap: usize,
    out: &mut Vec<u64>,
) -> WalkEnd {
    fn emit_leaf(leaf: &LeafIds, ascending: bool, cap: usize, out: &mut Vec<u64>) -> bool {
        for rid in leaf.keys_directed(ascending) {
            if out.len() >= cap {
                return true;
            }
            out.push(rid);
        }
        false
    }
    let ascending = dirs[0];
    match constraints.first() {
        Some(ComponentConstraint::Exact(k)) => match map.get(k) {
            Some(leaf) => {
                if emit_leaf(leaf, ascending, cap, out) {
                    return WalkEnd::Stopped;
                }
                WalkEnd::Complete
            }
            None => WalkEnd::Complete,
        },
        // A constrained level admits a bounded key set: materialize it, then
        // visit it in canonical order.
        Some(constraint) => {
            // A range is walked lazily: the map's byte order IS the
            // canonical order, so the range's keys come out in the order a
            // sort expects.
            if let ComponentConstraint::Range { lower, upper } = constraint {
                let range = map.range((lower.clone(), upper.clone()));
                let iter: Box<dyn Iterator<Item = (&Vec<u8>, &LeafIds)>> = if ascending {
                    Box::new(range)
                } else {
                    Box::new(range.rev())
                };
                for (_key, leaf) in iter {
                    if emit_leaf(leaf, ascending, cap, out) {
                        return WalkEnd::Stopped;
                    }
                }
                return WalkEnd::Complete;
            }
            let mut keys: Vec<Vec<u8>> = match constraint {
                ComponentConstraint::OneOf(ks) => ks
                    .iter()
                    .filter(|k| map.contains_key(*k))
                    .cloned()
                    .collect(),
                ComponentConstraint::Range { lower, upper } => map
                    .range((lower.clone(), upper.clone()))
                    .map(|(k, _)| k.clone())
                    .collect(),
                ComponentConstraint::Exact(_) => Vec::new(),
            };
            keys.sort_by(encoded_canonical_cmp);
            keys.dedup();
            let iter: Box<dyn Iterator<Item = Vec<u8>>> = if ascending {
                Box::new(keys.into_iter())
            } else {
                Box::new(keys.into_iter().rev())
            };
            for ek in iter {
                if let Some(leaf) = map.get(&ek) {
                    if emit_leaf(leaf, ascending, cap, out) {
                        return WalkEnd::Stopped;
                    }
                }
            }
            WalkEnd::Complete
        }
        // Unconstrained: canonical order without materializing the level —
        // tag groups in canonical rank order, byte order within a tag.
        None => walk_flat_level_canonical(map, cap, out, ascending),
    }
}

fn walk_flat_level_canonical(
    map: &OrdMap<Vec<u8>, LeafIds>,
    cap: usize,
    out: &mut Vec<u64>,
    ascending: bool,
) -> WalkEnd {
    fn emit_leaf(leaf: &LeafIds, ascending: bool, cap: usize, out: &mut Vec<u64>) -> bool {
        for rid in leaf.keys_directed(ascending) {
            if out.len() >= cap {
                return true;
            }
            out.push(rid);
        }
        false
    }
    // The key's type tag IS its place in the canonical order (mongod's
    // KeyString type bytes), so the map's own byte order IS the canonical
    // order — no type-group probing, no second sort.
    if ascending {
        for (_key, leaf) in map.iter() {
            if emit_leaf(leaf, ascending, cap, out) {
                return WalkEnd::Stopped;
            }
        }
    } else {
        for (_key, leaf) in map.iter().rev() {
            if emit_leaf(leaf, ascending, cap, out) {
                return WalkEnd::Stopped;
            }
        }
    }
    WalkEnd::Complete
}

fn walk_ordered_level(
    node: &IndexTree,
    depth: usize,
    constraints: &[ComponentConstraint],
    dirs: &[bool],
    cap: usize,
    out: &mut Vec<u64>,
) -> WalkEnd {
    if depth == dirs.len() {
        // The leaf's direction is the walk's: `index_matching_sort` admits
        // only all-match or all-invert walks, and a backward scan reverses
        // the equal-key leaf's records with it.
        let leaf_asc = dirs.last().copied().unwrap_or(true);
        for rid in node.ids.keys_directed(leaf_asc) {
            if out.len() >= cap {
                return WalkEnd::Stopped;
            }
            out.push(rid);
        }
        return WalkEnd::Complete;
    }
    let ascending = dirs[depth];
    match constraints.get(depth) {
        Some(ComponentConstraint::Exact(k)) => match node.children.get(k) {
            Some(child) => walk_ordered_level(child, depth + 1, constraints, dirs, cap, out),
            None => WalkEnd::Complete,
        },
        // A constrained level admits a bounded key set: materialize it, then
        // visit it in canonical order.
        Some(constraint) => {
            // A range whose bounds share one directly-encoded type is ordered
            // by its bytes, so it can be walked lazily — materializing every
            // key below the lower bound turned an index-ordered top-N into a
            // scan of the whole range (103 ms at 500k docs). Cross-type and
            // fallback-encoded ranges still take the canonical sort below.
            if let ComponentConstraint::Range { lower, upper } = constraint {
                let lazy_ok = match (bound_key(lower), bound_key(upper)) {
                    (Some(a), Some(b)) => a.first() == b.first() && has_simple_tag(a),
                    (Some(a), None) | (None, Some(a)) => has_simple_tag(a),
                    (None, None) => false,
                };
                if lazy_ok {
                    // One directly-encoded tag is byte-ordered, so its group
                    // can be walked lazily. A different tag means byte order
                    // stops matching canonical BSON order: stop and let the
                    // caller fall back to a full sort (`true` = incomplete).
                    let range = node.children.range((lower.clone(), upper.clone()));
                    let mut tag: Option<u8> = None;
                    if ascending {
                        for (key, child) in range {
                            match tag {
                                None => tag = key.first().copied(),
                                Some(t) if key.first().copied() != Some(t) => {
                                    return WalkEnd::Incomplete
                                }
                                _ => {}
                            }
                            let end =
                                walk_ordered_level(child, depth + 1, constraints, dirs, cap, out);
                            if end != WalkEnd::Complete {
                                return end;
                            }
                        }
                    } else {
                        for (key, child) in range.rev() {
                            match tag {
                                None => tag = key.first().copied(),
                                Some(t) if key.first().copied() != Some(t) => {
                                    return WalkEnd::Incomplete
                                }
                                _ => {}
                            }
                            let end =
                                walk_ordered_level(child, depth + 1, constraints, dirs, cap, out);
                            if end != WalkEnd::Complete {
                                return end;
                            }
                        }
                    }
                    return WalkEnd::Complete;
                }
            }
            let mut keys: Vec<Vec<u8>> = match constraint {
                ComponentConstraint::OneOf(ks) => ks
                    .iter()
                    .filter(|k| node.children.contains_key(*k))
                    .cloned()
                    .collect(),
                ComponentConstraint::Range { lower, upper } => node
                    .children
                    .range((lower.clone(), upper.clone()))
                    .map(|(k, _)| k.clone())
                    .collect(),
                ComponentConstraint::Exact(_) => Vec::new(),
            };
            keys.sort_by(encoded_canonical_cmp);
            keys.dedup();
            let iter: Box<dyn Iterator<Item = Vec<u8>>> = if ascending {
                Box::new(keys.into_iter())
            } else {
                Box::new(keys.into_iter().rev())
            };
            for ek in iter {
                if let Some(child) = node.children.get(&ek) {
                    let end = walk_ordered_level(child, depth + 1, constraints, dirs, cap, out);
                    if end != WalkEnd::Complete {
                        return end;
                    }
                }
            }
            WalkEnd::Complete
        }
        // Unconstrained: canonical order without materializing the level —
        // tag groups in canonical rank order, byte order within a tag.
        None => walk_level_canonical(node, depth, constraints, dirs, cap, out, ascending),
    }
}

fn walk_level_canonical(
    node: &IndexTree,
    depth: usize,
    constraints: &[ComponentConstraint],
    dirs: &[bool],
    cap: usize,
    out: &mut Vec<u64>,
    ascending: bool,
) -> WalkEnd {
    // The key's type tag IS its place in the canonical order (mongod's
    // KeyString type bytes), so the children map's own byte order IS the
    // canonical order: the walk reads it in order and stops at the cap,
    // instead of sorting the level (which made every unconstrained sorted
    // top-N O(n) at each index level — 10 ms per descending top-100 at 50k
    // docs — defeating the point of walking the index).
    if ascending {
        for (_key, child) in node.children.iter() {
            let end = walk_ordered_level(child, depth + 1, constraints, dirs, cap, out);
            if end != WalkEnd::Complete {
                return end;
            }
        }
    } else {
        for (_key, child) in node.children.iter().rev() {
            let end = walk_ordered_level(child, depth + 1, constraints, dirs, cap, out);
            if end != WalkEnd::Complete {
                return end;
            }
        }
    }
    WalkEnd::Complete
}

/// BSON size + per-document bookkeeping overhead, used for every memory
/// estimate so accounting is consistent between insert, update and eviction.
pub fn doc_bytes(doc: &Document) -> u64 {
    // The exact serialized length — mongod's per-document cap and every
    // reported size measure the same number (probed 8.3.9: a
    // {_id: Int32, s: string} doc is 22 bytes + string length). Computed by
    // walking the value tree, not serializing: one pass, no allocation.
    crate::document::bson_encoded_len(doc).unwrap_or(200)
}

/// Key(s) a document contributes to a secondary index. Arrays are multikey:
/// each element becomes its own entry, like MongoDB. Path resolution descends
/// into arrays along the way, so an index on `items.price` holds one entry per
/// element's price — the same values the matcher resolves for `items.price`,
/// which is what keeps indexed and scanned queries in agreement.
/// Key(s) a document contributes to a secondary index, collation-aware:
/// strings carry the index collator's sort key when the index has one; the
/// `_id` index and simple indexes keep the plain byte keys. Arrays are
/// multikey: each element becomes its own entry, like MongoDB. Path
/// resolution descends into arrays along the way, so an index on `items.price`
/// holds one entry per element's price — the same values the matcher resolves
/// for `items.price`, which is what keeps indexed and scanned queries in
/// agreement.
fn index_keys_collated(field: &str, doc: &Document, coll: Option<&MongodCollator>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    for value in get_path_values(doc, field) {
        // A final array expands one entry per element (multikey), including
        // the top-level arrays this used to handle directly. An EMPTY array
        // contributes the UNDEFINED key — mongod's key generator (probed:
        // indexed distinct on {a: []} yields undefined, and the sparse index
        // still holds {a: []} because the field exists).
        let expanded: Vec<&Bson> = match value {
            Bson::Array(items) if items.is_empty() => {
                out.push(encoded_key_collated(&Bson::Undefined, coll));
                continue;
            }
            Bson::Array(items) => items.iter().collect(),
            other => vec![other],
        };
        for item in expanded {
            let ek = encoded_key_collated(item, coll);
            if seen.insert(ek.clone()) {
                out.push(ek);
            }
        }
    }
    out
}

/// The index keys one stored document contributes to a single index field —
/// the raw twin of [`index_keys_collated`]: the same path resolution and the
/// same multikey expansion, read off the record's bytes.
fn index_keys_collated_raw(
    field: &str,
    bytes: &[u8],
    coll: Option<&MongodCollator>,
) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    for el in crate::raw::get_path_values_raw(bytes, field) {
        // A final array expands one entry per element (multikey); an EMPTY
        // array contributes the UNDEFINED key — the parsed path's probed
        // rule, kept byte-identical.
        let expanded: Vec<crate::raw::Element<'_>> = match el.ty() {
            0x04 if crate::raw::RawIter::new(el.raw_value()).next().is_none() => {
                out.push(encoded_key_collated(&Bson::Undefined, coll));
                continue;
            }
            0x04 => crate::raw::RawIter::new(el.raw_value()).collect(),
            _ => vec![el],
        };
        for item in expanded {
            let Some(owned) = item.to_bson() else {
                continue;
            };
            let ek = encoded_key_collated(&owned, coll);
            if seen.insert(ek.clone()) {
                out.push(ek);
            }
        }
    }
    out
}

/// A stored document holds an ARRAY under one of the index's fields — the
/// raw twin of [`doc_holds_indexed_array`].
fn doc_holds_indexed_array_raw(spec: &IndexSpec, bytes: &[u8]) -> bool {
    if spec.fields.len() == 1 && !spec.fields[0].0.contains('.') {
        return crate::raw::find_element(bytes, &spec.fields[0].0)
            .is_some_and(|element| element.ty() == 0x04);
    }
    spec.fields.iter().any(|(field, _)| {
        crate::raw::get_path_values_raw(bytes, field)
            .into_iter()
            .any(|el| el.ty() == 0x04)
    })
}

/// The indexed field an array value expanded, if any: mongod's
/// `multiKeyPaths` names the component that contributed more than one key.
fn multikey_field_raw(spec: &IndexSpec, bytes: &[u8]) -> Option<String> {
    spec.fields.iter().find_map(|(field, _)| {
        let holds_array = crate::raw::get_path_values_raw(bytes, field)
            .into_iter()
            .any(|el| el.ty() == 0x04);
        holds_array.then(|| field.clone())
    })
}

/// Resolve a hashed-index path over stored bytes — the raw twin of
/// [`resolve_hashed_path`]: arrays are never traversed (mongod's 16766), a
/// missing leaf is None, an embedded document is the value itself.
fn resolve_hashed_path_raw(bytes: &[u8], path: &str) -> Result<Option<Bson>, (i32, String)> {
    let mut cursor: &[u8] = bytes;
    let mut consumed = String::new();
    let mut first = true;
    for component in path.split('.') {
        if !first {
            consumed.push('.');
        }
        first = false;
        consumed.push_str(component);
        match crate::raw::find_element(cursor, component) {
            None => return Ok(None),
            Some(el) => match el.ty() {
                0x03 => cursor = el.raw_value(),
                0x04 => {
                    return Err((
                        16766,
                        format!(
                            "Error: hashed indexes do not currently support array values. Found array at path: {consumed}"
                        ),
                    ))
                }
                _ => return el.to_bson().map(Some).ok_or((0, "element undecodable".into())),
            },
        }
    }
    // The path ended on an embedded document: it is the value.
    crate::raw::materialize_document(cursor)
        .map(|d| Some(Bson::Document(d)))
        .ok_or((0, "element undecodable".into()))
}

/// The encoded key of a hashed component, off the bytes.
fn hashed_component_key_raw(
    bytes: &[u8],
    field: &str,
    coll: Option<&MongodCollator>,
) -> Result<Vec<u8>, (i32, String)> {
    let value = resolve_hashed_path_raw(bytes, field)?;
    let hashed = match (&value, coll) {
        (Some(Bson::String(sv)), Some(c)) => crate::hashed::hash_collated_string(&c.sort_key(sv)),
        (Some(v), _) => crate::hashed::hash_value(v),
        (None, _) => crate::hashed::hash_value(&Bson::Null),
    };
    Ok(encoded_key(&Bson::Int64(hashed)))
}

/// A stored document's scalar leaves, keyed by path — the raw twin of
/// [`wildcard_leaves`]. Only leaves materialize (scalars are cheap).
fn wildcard_leaves_raw(bytes: &[u8], prefix: &str) -> Vec<(String, Bson)> {
    fn collect(el: crate::raw::Element<'_>, path: &str, out: &mut Vec<(String, Bson)>) {
        match el.ty() {
            0x03 => {
                for item in crate::raw::RawIter::new(el.raw_value()) {
                    let child = if path.is_empty() {
                        item.name().to_string()
                    } else {
                        format!("{path}.{}", item.name())
                    };
                    collect(item, &child, out);
                }
            }
            0x04 => {
                // An array's elements are leaves of the array's own path.
                for item in crate::raw::RawIter::new(el.raw_value()) {
                    if item.ty() == 0x03 || item.ty() == 0x04 {
                        collect(item, path, out);
                    } else if let Some(v) = item.to_bson() {
                        out.push((path.to_string(), v));
                    }
                }
            }
            _ => {
                if let Some(v) = el.to_bson() {
                    out.push((path.to_string(), v));
                }
            }
        }
    }
    let mut out = Vec::new();
    if prefix.is_empty() {
        for el in crate::raw::RawIter::new(bytes) {
            collect(el, el.name(), &mut out);
        }
    } else {
        for el in crate::raw::get_path_values_raw(bytes, prefix) {
            collect(el, prefix, &mut out);
        }
    }
    out
}

/// The index paths a STORED document contributes — the raw twin of
/// [`index_paths_checked`]: the same shapes, with partial filters answered
/// by the byte matcher and every value read off the record's bytes.
pub(crate) fn index_paths_checked_raw(
    spec: &IndexSpec,
    bytes: &[u8],
) -> Result<Option<IndexKeyPaths>, (i32, String)> {
    if let Some(pf) = &spec.partial_filter {
        if !crate::document::matches_raw(bytes, pf) {
            return Ok(Some(Vec::new()));
        }
    }
    if let Some(prefix) = &spec.wildcard_prefix {
        let coll = spec.collation.as_deref();
        let mut paths: Vec<Vec<Vec<u8>>> = Vec::new();
        for (path, value) in wildcard_leaves_raw(bytes, prefix) {
            paths.push(vec![
                encoded_key_collated(&Bson::String(path), coll),
                encoded_key_collated(&value, coll),
            ]);
            if paths.len() > MAX_INDEX_PATHS_PER_DOC {
                return Ok(None);
            }
        }
        return Ok(Some(paths));
    }
    let coll = spec.collation.as_deref();
    if spec.fields.len() == 1
        && spec.wildcard_prefix.is_none()
        && spec.hashed_field.is_none()
        && !spec.fields[0].0.contains('.')
    {
        let (field, _) = &spec.fields[0];
        let key = match crate::raw::find_element(bytes, field) {
            Some(el)
                if el.ty() == 0x04 && crate::raw::RawIter::new(el.raw_value()).next().is_none() =>
            {
                vec![vec![encoded_key(&Bson::Undefined)]]
            }
            Some(el) if el.ty() == 0x04 => {
                let keys = index_keys_collated_raw(field, bytes, coll);
                if keys.len() > MAX_INDEX_PATHS_PER_DOC {
                    return Ok(None);
                }
                keys.into_iter().map(|k| vec![k]).collect()
            }
            Some(el) => {
                let owned = el.to_bson().ok_or((0, "element undecodable".into()))?;
                vec![vec![encoded_key_collated(&owned, coll)]]
            }
            None => {
                if spec.sparse {
                    return Ok(Some(Vec::new()));
                }
                vec![vec![encoded_key(&Bson::Null)]]
            }
        };
        return Ok(Some(key));
    }
    let mut per_component: Vec<Vec<Vec<u8>>> = Vec::with_capacity(spec.fields.len());
    for (field, _) in &spec.fields {
        let keys = if spec.hashed_field.as_deref() == Some(field.as_str()) {
            vec![hashed_component_key_raw(bytes, field, coll)?]
        } else {
            index_keys_collated_raw(field, bytes, coll)
        };
        if keys.is_empty() {
            if spec.sparse {
                return Ok(Some(Vec::new()));
            }
            let null_key = if spec.hashed_field.as_deref() == Some(field.as_str()) {
                encoded_key(&Bson::Int64(crate::hashed::hash_value(&Bson::Null)))
            } else {
                encoded_key(&Bson::Null)
            };
            per_component.push(vec![null_key]);
            continue;
        }
        per_component.push(keys);
    }
    let total: usize = per_component.iter().map(|k| k.len()).product();
    if total > MAX_INDEX_PATHS_PER_DOC {
        return Ok(None);
    }
    let mut paths: Vec<Vec<Vec<u8>>> = Vec::with_capacity(total);
    build_paths(&per_component, 0, &mut Vec::new(), &mut paths);
    Ok(Some(paths))
}

/// Lossy raw twin of [`index_paths`].
pub(crate) fn index_paths_raw(spec: &IndexSpec, bytes: &[u8]) -> Option<IndexKeyPaths> {
    index_paths_checked_raw(spec, bytes).ok().flatten()
}

/// Resolve a single value along an index path the way mongod's hashed-index
/// key generator does: arrays are never traversed or expanded — an array at
/// any point of the path is mongod's 16766 error, a missing leaf is `None`,
/// and a leaf that is an embedded document is the hashed value itself.
fn resolve_hashed_path(doc: &Document, path: &str) -> Result<Option<Bson>, (i32, String)> {
    let mut doc_cursor: &Document = doc;
    let mut consumed = String::new();
    let mut first = true;
    for component in path.split('.') {
        if !first {
            consumed.push('.');
        }
        first = false;
        consumed.push_str(component);
        match doc_cursor.get(component) {
            Some(Bson::Document(inner)) => doc_cursor = inner,
            Some(Bson::Array(_)) => {
                return Err((
                    16766,
                    format!(
                        "Error: hashed indexes do not currently support array values. Found array at path: {consumed}"
                    ),
                ))
            }
            Some(v) => return Ok(Some(v.clone())),
            None => return Ok(None),
        }
    }
    Ok(Some(Bson::Document(doc_cursor.clone())))
}

/// The encoded index key of a hashed component: the hash of the single value
/// at `field`, encoded as an Int64 key. Missing fields hash as null.
fn hashed_component_key(
    doc: &Document,
    field: &str,
    coll: Option<&MongodCollator>,
) -> Result<Vec<u8>, (i32, String)> {
    let value = resolve_hashed_path(doc, field)?;
    let hashed = match (&value, coll) {
        (Some(Bson::String(s)), Some(c)) => crate::hashed::hash_collated_string(&c.sort_key(s)),
        (Some(v), _) => crate::hashed::hash_value(v),
        (None, _) => crate::hashed::hash_value(&Bson::Null),
    };
    Ok(encoded_key(&Bson::Int64(hashed)))
}

/// One index's keys for a document: one byte-string per key component.
pub type IndexKeyPaths = Vec<Vec<Vec<u8>>>;

/// The `$text` score of a scanned document: from the postings when the
/// query is phrase-less (the candidate set already decided the match), or
/// mongod's per-document computation otherwise.
pub fn score_for(plan: &TextPlan, doc: &Document) -> f64 {
    if let (Some(scoring), Some(_)) = (&plan.scoring, &plan.candidates) {
        let dk = crate::document::id_key(doc.get("_id").unwrap_or(&Bson::Null));
        return crate::text::score_from_postings(scoring, &dk, &plan.query);
    }
    crate::text::score(doc, &plan.spec, &plan.query)
}

/// The index paths a document contributes to an index with the given key
/// specification.
///
/// A single-field index contributes one path per indexed value. A compound
/// index contributes the cartesian product of its components' values, which is
/// how MongoDB builds multikey compound entries: an array in any component
/// multiplies the paths.
///
/// Three index options change what a document contributes:
///
/// - **sparse**: a document missing the indexed field is not in the index at
///   all (mongod), instead of being indexed under a null key.
/// - **partialFilterExpression**: only documents matching the filter are
///   indexed.
/// - **wildcard `$**`**: every scalar leaf path of the document contributes
///   an entry, keyed by the path itself, so a query on any field can use it.
///
/// Returns `None` when the document would contribute more paths than
/// `MAX_INDEX_PATHS_PER_DOC`, in which case the index must not be used to
/// narrow queries.
pub fn index_paths(spec: &IndexSpec, doc: &Document) -> Option<IndexKeyPaths> {
    index_paths_checked(spec, doc).ok().flatten()
}

/// [`index_paths`] with mongod's hashed-index error: an array value anywhere
/// along a hashed component's path fails key generation (16766). Lossy
/// callers (updates, unordered batches, unique scans) use [`index_paths`].
pub(crate) fn index_paths_checked(
    spec: &IndexSpec,
    doc: &Document,
) -> Result<Option<IndexKeyPaths>, (i32, String)> {
    // A partial index holds only the documents its filter accepts.
    if let Some(pf) = &spec.partial_filter {
        if !crate::document::matches(doc, pf) {
            return Ok(Some(Vec::new()));
        }
    }
    // A wildcard index keys every scalar leaf of the document by its path.
    if let Some(prefix) = &spec.wildcard_prefix {
        let coll = spec.collation.as_deref();
        let mut paths: Vec<Vec<Vec<u8>>> = Vec::new();
        for (path, value) in wildcard_leaves(doc, prefix) {
            paths.push(vec![
                encoded_key_collated(&Bson::String(path), coll),
                encoded_key_collated(&value, coll),
            ]);
            if paths.len() > MAX_INDEX_PATHS_PER_DOC {
                return Ok(None);
            }
        }
        return Ok(Some(paths));
    }
    // A single top-level component (the overwhelmingly common index shape —
    // and the _id index) resolves its one value straight off the document:
    // no dotted-path frontier walk, no per-document dedupe set, no nested
    // Vec allocations. mongod's key generation reads the field off the
    // parsed record the same way.
    let coll = spec.collation.as_deref();
    if spec.fields.len() == 1
        && spec.wildcard_prefix.is_none()
        && spec.hashed_field.is_none()
        && !spec.fields[0].0.contains('.')
    {
        let (field, _) = &spec.fields[0];
        // A path holds ONE component per index field; a single-field index
        // over an array value therefore contributes one SEPARATE path per
        // element key, never a joint path of every element.
        let key = match doc.get(field) {
            Some(Bson::Array(items)) if items.is_empty() => {
                // An empty array contributes the UNDEFINED key, sparse
                // included — mongod keeps {a: []} in a sparse index because
                // the field exists (probed).
                vec![vec![encoded_key(&Bson::Undefined)]]
            }
            Some(Bson::Array(_)) => {
                let keys = index_keys_collated(field, doc, coll);
                if keys.len() > MAX_INDEX_PATHS_PER_DOC {
                    // An oversized array exceeds what the index may hold for
                    // one document: the index stops narrowing queries until
                    // rebuilt, exactly like the generic path.
                    return Ok(None);
                }
                keys.into_iter().map(|k| vec![k]).collect()
            }
            Some(v) => vec![vec![encoded_key_collated(v, coll)]],
            None => {
                if spec.sparse {
                    return Ok(Some(Vec::new()));
                }
                vec![vec![encoded_key(&Bson::Null)]]
            }
        };
        return Ok(Some(key));
    }
    let mut per_component: Vec<Vec<Vec<u8>>> = Vec::with_capacity(spec.fields.len());
    for (field, _) in &spec.fields {
        let keys = if spec.hashed_field.as_deref() == Some(field.as_str()) {
            // A hashed component holds exactly one entry: the hash of the
            // single value at the path. Arrays never expand.
            vec![hashed_component_key(doc, field, coll)?]
        } else {
            index_keys_collated(field, doc, coll)
        };
        // A missing component is indexed as null, like MongoDB: `{a: null}`
        // must find a document that has no `a` at all. A SPARSE index does
        // the opposite: the document stays out of the index.
        if keys.is_empty() {
            if spec.sparse {
                return Ok(Some(Vec::new()));
            }
            let null_key = if spec.hashed_field.as_deref() == Some(field.as_str()) {
                // A hashed index keys a missing field as hash(null).
                encoded_key(&Bson::Int64(crate::hashed::hash_value(&Bson::Null)))
            } else {
                encoded_key(&Bson::Null)
            };
            per_component.push(vec![null_key]);
            continue;
        }
        per_component.push(keys);
    }
    let total: usize = per_component.iter().map(|k| k.len()).product();
    if total > MAX_INDEX_PATHS_PER_DOC {
        return Ok(None);
    }
    let mut paths: Vec<Vec<Vec<u8>>> = Vec::with_capacity(total);
    build_paths(&per_component, 0, &mut Vec::new(), &mut paths);
    Ok(Some(paths))
}

/// The index key of a document, as mongod's `dup key` payload reports it:
/// `{field: value}` per index component.
pub(crate) fn dup_key_document(spec: &IndexSpec, doc: &Document) -> Document {
    let mut out = Document::new();
    for (field, _) in &spec.fields {
        let value = crate::document::get_path_values(doc, field)
            .into_iter()
            .next()
            .cloned()
            .unwrap_or(Bson::Null);
        out.insert(field.clone(), value);
    }
    out
}

/// Render a key document the way mongod prints it in an E11000 message:
/// `{ email: "a@x.io" }` — unquoted field names, double-quoted strings.
pub fn render_dup_key(key: &Document) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(key.len());
    for (k, v) in key {
        parts.push(format!("{}: {}", k, render_bson_value(v)));
    }
    format!("{{ {} }}", parts.join(", "))
}

/// Render a document the way mongod prints an index SPEC in error messages:
/// `{ key: { a: 1 }, name: "x" }` — unquoted field names, double-quoted
/// strings, lowercase `nan`/`inf`, recursive documents and arrays.
pub fn render_mongod_spec(doc: &Document) -> String {
    let parts: Vec<String> = doc
        .iter()
        .map(|(k, v)| format!("{}: {}", k, render_spec_value(v)))
        .collect();
    format!("{{ {} }}", parts.join(", "))
}

/// One BSON value in mongod's spec-echo rendering.
fn render_spec_value(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("{s:?}"),
        Bson::Double(d) if d.is_nan() => "nan".to_string(),
        Bson::Double(d) if d.is_infinite() => {
            if *d > 0.0 {
                "inf".to_string()
            } else {
                "-inf".to_string()
            }
        }
        Bson::Document(d) => render_mongod_spec(d),
        Bson::Array(items) => {
            let inner = items
                .iter()
                .map(render_spec_value)
                .collect::<Vec<_>>()
                .join(", ");
            format!("[ {inner} ]")
        }
        other => render_bson_value(other),
    }
}

/// One BSON value in mongod's E11000 rendering.
fn render_bson_value(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("{s:?}"),
        Bson::Int32(n) => n.to_string(),
        Bson::Int64(n) => n.to_string(),
        Bson::Double(n) => n.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".to_string(),
        Bson::DateTime(dt) => format!("new Date({})", dt.timestamp_millis()),
        Bson::ObjectId(oid) => format!("ObjectId('{}')", oid.to_hex()),
        Bson::Decimal128(d) => d.to_string(),
        other => other.to_string(),
    }
}

/// One BSON value as mongod renders an index bound, or `None` for a type
/// mongod renders in a shape the engine has not pinned (binary, regex):
/// a bound the engine cannot write exactly is no bound at all.
fn render_bound_value_checked(v: &Bson) -> Option<String> {
    match v {
        Bson::String(_)
        | Bson::Int32(_)
        | Bson::Int64(_)
        | Bson::Double(_)
        | Bson::Boolean(_)
        | Bson::Null
        | Bson::DateTime(_)
        | Bson::ObjectId(_)
        | Bson::Decimal128(_) => Some(render_bson_value(v)),
        _ => None,
    }
}

/// Whether a query on `field` requires the field to be present.
///
/// A sparse index holds only documents that have the field, so it may answer
/// a query only when every document without the field is excluded by the
/// query itself.
fn requires_field(filter: &Document, field: &str) -> bool {
    let Some(predicate) = filter.get(field) else {
        return false;
    };
    match predicate {
        // `{field: null}` also matches a missing field.
        Bson::Null => false,
        Bson::Document(ops) => ops.iter().all(|(op, val)| match op.as_str() {
            // A comparison against a value never matches a missing field.
            "$eq" => !matches!(val, Bson::Null),
            "$gt" | "$gte" | "$lt" | "$lte" => true,
            // `$in` matches missing fields when null is among the values.
            "$in" => match val {
                Bson::Array(list) => !list.iter().any(|v| matches!(v, Bson::Null)),
                _ => false,
            },
            // `$exists: true` asks for the field; `$ne`/`$nin`/`$not` match
            // documents that lack it.
            "$exists" => matches!(val, Bson::Boolean(true)),
            _ => false,
        }),
        _ => true,
    }
}

/// Whether a query implies a partial filter expression.
///
/// The partial index holds only documents matching `partial`, so it may
/// answer a query only when the query itself excludes every document the
/// partial filter excludes. The supported shape is a conjunction of
/// equalities and `$eq`/`$exists` clauses over the same fields.
fn query_implies(filter: &Document, partial: &Document) -> bool {
    for (field, cond) in partial {
        let Some(predicate) = filter.get(field) else {
            return false;
        };
        match (cond, predicate) {
            (Bson::Document(cops), Bson::Document(pops)) => {
                for (op, cval) in cops {
                    match op.as_str() {
                        "$eq" => {
                            if !pops.contains_key("$eq") && !pops.contains_key("$in") {
                                return false;
                            }
                            let ok = match pops.get("$eq") {
                                Some(v) => v == cval,
                                None => match pops.get("$in") {
                                    Some(Bson::Array(list)) => list.contains(cval),
                                    _ => false,
                                },
                            };
                            if !ok {
                                return false;
                            }
                        }
                        "$exists" => {
                            if !matches!(cval, Bson::Boolean(true)) {
                                return false;
                            }
                            if !matches!(pops.get("$exists"), Some(Bson::Boolean(true))) {
                                return false;
                            }
                        }
                        _ => return false,
                    }
                }
            }
            (Bson::Document(_), _) => return false,
            (value, Bson::Document(pops)) => {
                // The query must pin the same value.
                let ok = match pops.get("$eq") {
                    Some(v) => v == value,
                    None => match pops.get("$in") {
                        Some(Bson::Array(list)) => list.contains(value),
                        _ => false,
                    },
                };
                if !ok {
                    return false;
                }
            }
            (value, other) => {
                if other != value {
                    return false;
                }
            }
        }
    }
    true
}

/// Whether a wildcard index with the given prefix covers a query's path.
fn path_covered_by_wildcard(prefix: &str, path: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    path == prefix || path.starts_with(&format!("{prefix}."))
}

/// Every scalar leaf of `doc` under `prefix`, as `(path, value)` pairs.
///
/// The path is the dotted field path ("" = the whole document), the value the
/// scalar leaf. An array's elements are leaves of the array's own path, like
/// mongod's wildcard index (which indexes array elements as multikey entries
/// of the array's path).
fn wildcard_leaves(doc: &Document, prefix: &str) -> Vec<(String, Bson)> {
    let mut out = Vec::new();
    if prefix.is_empty() {
        // Top-level fields keep their names: `{"tag": "t3"}` leaf path is
        // "tag", not "" (a `$**` index keyed every top-level scalar under
        // the empty path could never answer a field query).
        for (k, v) in doc.iter() {
            collect_leaves(v, k.as_str(), &mut out);
        }
    } else {
        for value in crate::document::get_path_values(doc, prefix) {
            collect_leaves(value, prefix, &mut out);
        }
    }
    out
}

/// Walk one value, collecting its scalar leaves.
fn collect_leaves(value: &Bson, path: &str, out: &mut Vec<(String, Bson)>) {
    match value {
        Bson::Document(d) => {
            for (k, v) in d {
                let child = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                collect_leaves(v, &child, out);
            }
        }
        Bson::Array(items) => {
            // An array's elements are leaves of the array's own path.
            for item in items {
                match item {
                    Bson::Document(_) | Bson::Array(_) => {
                        collect_leaves(item, path, out);
                    }
                    scalar => out.push((path.to_string(), scalar.clone())),
                }
            }
        }
        scalar => out.push((path.to_string(), scalar.clone())),
    }
}

/// Expand the per-component value sets into full index paths.
fn build_paths(
    per_component: &[Vec<Vec<u8>>],
    depth: usize,
    prefix: &mut Vec<Vec<u8>>,
    out: &mut Vec<Vec<Vec<u8>>>,
) {
    if depth == per_component.len() {
        out.push(prefix.clone());
        return;
    }
    for key in &per_component[depth] {
        prefix.push(key.clone());
        build_paths(per_component, depth + 1, prefix, out);
        prefix.pop();
    }
}

#[derive(Clone)]
pub struct CollectionState {
    /// A stable UUID, like mongod's collection UUIDs (`info.uuid` in
    /// `listCollections`, and the identity tailable cursors die with).
    pub uuid: String,
    /// Primary record store: mongod's shape — RecordId -> document. The
    /// RecordId is assigned monotonically at insert time (never reused), so
    /// natural order IS insertion order, exactly like a WiredTiger record
    /// store. Values are `Arc`d so a fork's first write copies chunks of
    /// Arcs, never documents, and scans borrow without cloning.
    pub documents: OrdMap<u64, Arc<crate::raw::StoredDoc>>,
    /// The implicit `_id_` index: encoded `_id` -> RecordId. mongod keeps
    /// the record store keyed by RecordId and the `_id` values in a btree;
    /// the separation is what makes an insert one integer assignment plus
    /// one index entry instead of a 45-byte keyed map write.
    ///
    /// The key is an [`IdKey`] — the same encoded bytes, held inline when
    /// they fit. `im`'s B-tree clones the key at every level it descends,
    /// so a `Vec<u8>` key paid a heap allocation per level; the inline key
    /// is a copy.
    pub id_index: OrdMap<IdKey, u64>,
    /// Secondary indexes, by index name.
    pub indexes: OrdMap<String, IndexEntry>,
    /// Key specifications for the indexes above, by index name.
    pub index_specs: OrdMap<String, IndexSpec>,
    /// Indexes that may be missing entries for some documents.
    ///
    /// A document whose multikey expansion is too large cannot be indexed
    /// completely. Such an index must never narrow a query, because a
    /// missing entry would silently drop a matching document, so it is
    /// recorded here and the planner skips it.
    pub incomplete_indexes: OrdMap<String, ()>,
    pub options: CollectionOptions,
    /// Text-index postings: index name -> stemmed term -> encoded _id -> the
    /// term's total score contribution for that document (mongod's
    /// `score_field` per indexed field, aggregated per term, precomputed at
    /// write time so a `$text` query touches only candidate documents).
    /// Text is the one structure left keyed by encoded `_id`: its readers
    /// (`score_for`, the `$text` matcher arm) hold only the document, and a
    /// text index is never on the bulk-write hot path.
    pub text_postings: OrdMap<String, OrdMap<String, OrdMap<Vec<u8>, f64>>>,
    /// Next RecordId to hand out. Monotonic per collection; never reused
    /// (mongod's rule — a freed RecordId could alias a stale cursor). Also
    /// the insert high-water the tailable cursors tail: RecordId order IS
    /// insertion order, so there is no separate sequence to track.
    pub next_rid: u64,
    /// Exact size of the live documents (BSON + overhead). O(1) reads.
    pub total_bytes: u64,
    /// The collection's default collation, set at create time. Queries that
    /// pass no collation of their own inherit it; `None` = simple byte order.
    pub default_collation: Option<Arc<MongodCollator>>,
    /// Every `_id` key in the store is a directly tagged encoding. A
    /// fallback-encoded `_id` (a document, array, binary, …) serializes as
    /// raw BSON bytes that can begin with any byte, so a byte range over the
    /// store is only entry-exact while this flag holds. Sticky.
    pub id_keys_simple: bool,
    /// Where this collection's writes are recorded, when the engine has a
    /// durable log. `None` in the disposable mode, and the whole point of
    /// the `Option` is that the in-memory path pays one branch and nothing
    /// else.
    ///
    /// It is an `Arc` because the state is cloned on every write (the
    /// copy-on-write of a shared collection), and the clone must not cost
    /// an allocation.
    pub log: Option<std::sync::Arc<dyn crate::journal::CollectionLog>>,
}

impl Default for CollectionState {
    fn default() -> Self {
        Self {
            uuid: new_collection_uuid(),
            documents: Default::default(),
            id_index: Default::default(),
            indexes: Default::default(),
            index_specs: Default::default(),
            incomplete_indexes: Default::default(),
            options: Default::default(),
            next_rid: Default::default(),
            total_bytes: Default::default(),
            text_postings: Default::default(),
            default_collation: None,
            id_keys_simple: true,
            log: None,
        }
    }
}

/// A random-shaped UUID v4 string. mongod hands every collection one
/// (`info.uuid`); mgx generates it at collection creation from the wall
/// clock plus a per-process counter.
fn new_collection_uuid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed) ^ 0x9E37_79B9_7F4A_7C15;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&((nanos << 24) ^ (n >> 32)).to_le_bytes());
    let mut x = n | 1;
    for byte in b[8..].iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *byte = x as u8;
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        hex[0..4].join(""),
        hex[4..6].join(""),
        hex[6..8].join(""),
        hex[8..10].join(""),
        hex[10..16].join("")
    )
}

impl crate::database::FreeInBatches for CollectionState {
    /// Release a retired collection in bounded batches.
    ///
    /// The records carry the expensive part of the free: a record's parsed
    /// copy costs ~1.4µs to release against ~0.15µs for its bytes alone,
    /// and a read fills that copy in. mongod hands the freed pages to the
    /// storage engine's eviction thread, which reclaims them in bounded
    /// batches and yields between them — the foreground is never held off
    /// for a whole collection's worth. The same rule applies here: the
    /// records are taken out of the store (the store's own nodes are cheap
    /// to release) and then freed in bounded batches.
    fn free_in_batches(self) {
        let Self {
            documents,
            id_index,
            indexes,
            ..
        } = self;
        // Take the records out first. The walk clones the store's nodes, so
        // it yields between batches too — the reply of the command that
        // retired this collection is still on its way out.
        let mut records = Vec::with_capacity(documents.len());
        for (_, record) in documents.iter() {
            records.push(std::sync::Arc::clone(record));
            if records.len() % crate::database::FREE_BATCH == 0 {
                std::thread::yield_now();
            }
        }
        // The store's nodes go now; the records themselves live on in the
        // vector above.
        drop(documents);
        crate::database::free_records_in_batches(records);
        // The indexes are keyed the same way, but their entries are cheap:
        // the `_id` index holds one encoded key per record, and a flat
        // secondary index one leaf page per record. By now the reply is
        // out, so their release does not hold the foreground off.
        drop(id_index);
        drop(indexes);
    }
}

/// One prepared document of a fresh batch: its position in the batch, its
/// encoded `_id` key, the `_id` value, the stored record and its size.
pub(crate) type FreshDoc = (usize, IdKey, Bson, crate::raw::StoredDoc, u64);

/// What a fresh batch wrote: the records it stored, and the documents whose
/// `_id` was already taken — the document's position in the batch and the
/// record id that holds the duplicate.
pub(crate) struct FreshBatch {
    pub written: Vec<(Bson, u64, Arc<crate::raw::StoredDoc>)>,
    pub conflicts: Vec<(usize, u64)>,
}

impl CollectionState {
    pub fn new() -> Self {
        Self::default()
    }

    // ---------------------------------------------------------------------
    // The durable log
    //
    // The three helpers below are the ONLY place a write is recorded. Every
    // mutation of the record store funnels through one of them, so the log
    // is a mirror of the store: it can only ever contain writes the store
    // really performed. That is why each helper records AFTER the store
    // write — the store write cannot fail (the `_id` duplicate check runs
    // before it), so "recorded" always means "really happened".
    //
    // With no log attached — the disposable mode, and every transaction's
    // private engine — each helper is ONE branch and nothing else: no
    // allocation, no copy, no call. The in-memory write path stays
    // byte-identical to what it was before the durable mode existed.
    // ---------------------------------------------------------------------

    /// A record was written into the store under a new record id.
    ///
    /// The `_id` key rides along because the `_id` index maps that key to
    /// the record id, and a replay has to rebuild it.
    fn record_insert(&self, rid: u64, id_key: &[u8], bytes: &[u8]) {
        let Some(log) = &self.log else {
            return;
        };
        log.append(&crate::journal::JournalOp::Insert {
            rid,
            id_key: id_key.to_vec(),
            bytes: bytes.to_vec(),
        });
    }

    /// A record was replaced in place: the same record id, new bytes.
    ///
    /// The `_id` is immutable, so the `_id` index entry did not change and
    /// the key does not ride along.
    fn record_replace(&self, rid: u64, bytes: &[u8]) {
        let Some(log) = &self.log else {
            return;
        };
        log.append(&crate::journal::JournalOp::Replace {
            rid,
            bytes: bytes.to_vec(),
        });
    }

    /// A record was removed. The `_id` key rides along so the replay can
    /// drop the `_id` index entry too.
    fn record_delete(&self, rid: u64, id_key: &[u8]) {
        let Some(log) = &self.log else {
            return;
        };
        log.append(&crate::journal::JournalOp::Delete {
            rid,
            id_key: id_key.to_vec(),
        });
    }

    pub fn len(&self) -> usize {
        self.documents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// Exact live bytes for this collection. O(1).
    pub fn estimated_bytes(&self) -> usize {
        self.total_bytes as usize
    }

    // ---------------------------------------------------------------------
    // The replay
    //
    // The recovery puts the records back exactly where they were: the
    // record id the log holds is the record id the store uses, so a
    // restored collection is the same collection, not merely a collection
    // with the same documents in a different order.
    //
    // Only the record store and the `_id` index are maintained here. The
    // secondary indexes are rebuilt in bulk when the recovery is done (a
    // bulk load is far faster than indexing every document as it arrives),
    // and the log does not carry the catalog that would say which indexes
    // exist.
    // ---------------------------------------------------------------------

    /// Put a record into the store under the record id the log holds.
    pub(crate) fn replay_insert(&mut self, rid: u64, id_key: &[u8], stored: crate::raw::StoredDoc) {
        if !has_simple_tag(id_key) {
            // A fallback-encoded `_id`: byte ranges over the store stop
            // being entry-exact, so the flag is set the same way the
            // insert path sets it.
            self.id_keys_simple = false;
        }
        let bytes = stored.wire_len() as u64;
        self.id_index.insert(IdKey::from_bytes(id_key), rid);
        if let Some(old) = self.documents.insert(rid, Arc::new(stored)) {
            self.total_bytes = self.total_bytes.saturating_sub(old.wire_len() as u64);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        // The record ids are handed out in order, so the next one is
        // past the highest the log holds.
        self.next_rid = self.next_rid.max(rid);
    }

    /// Replace a record's bytes, at the record id the log holds.
    pub(crate) fn replay_replace(&mut self, rid: u64, stored: crate::raw::StoredDoc) {
        let bytes = stored.wire_len() as u64;
        if let Some(old) = self.documents.insert(rid, Arc::new(stored)) {
            self.total_bytes = self.total_bytes.saturating_sub(old.wire_len() as u64);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.next_rid = self.next_rid.max(rid);
    }

    /// Remove a record, at the record id and `_id` key the log holds.
    pub(crate) fn replay_delete(&mut self, rid: u64, id_key: &[u8]) {
        if let Some(old) = self.documents.remove(&rid) {
            self.total_bytes = self.total_bytes.saturating_sub(old.wire_len() as u64);
        }
        self.id_index.remove(id_key);
    }
    pub fn contains_id(&self, id: &Bson) -> bool {
        self.id_index.contains_key(&IdKey::of(id))
    }

    /// The text-term score map of one document for one text index: mongod's
    /// `score_field` over every indexed field value with the scoring options
    /// (case and diacritic insensitive, the document's language), summed per
    /// term. The same map `text::score` builds per query — here it is built
    /// once per write instead of per query per document.
    pub(crate) fn text_term_scores(
        tspec: &crate::text::TextIndexSpec,
        doc: &Document,
    ) -> std::collections::HashMap<String, f64> {
        let language = crate::text::document_language(doc, tspec);
        let scoring = crate::text::TextOptions {
            case_sensitive: false,
            diacritic_sensitive: false,
            language: None,
        };
        let mut scores: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
        for field in &tspec.fields {
            let weight = tspec.weight_for(field);
            for value in crate::text::field_values(doc, field) {
                for (term, contribution) in
                    crate::text::score_field(&value, &language, weight, scoring.clone())
                {
                    *scores.entry(term).or_insert(0.0) += contribution;
                }
            }
        }
        scores
    }

    /// Add one document's text postings under a text index.
    ///
    /// In-place mutation (`OrdMap::get_mut`), like `add_index_entry` — a
    /// cloned postings tree would pay copy-on-write on every chunk touched.
    pub(crate) fn add_text_postings(
        &mut self,
        name: &str,
        tspec: &crate::text::TextIndexSpec,
        dk: &[u8],
        doc: &Document,
    ) {
        match self.text_postings.get_mut(name) {
            Some(terms) => {
                for (term, score) in Self::text_term_scores(tspec, doc) {
                    match terms.get_mut(&term) {
                        Some(posting) => {
                            posting.insert(dk.to_vec(), score);
                        }
                        None => {
                            let mut posting = OrdMap::new();
                            posting.insert(dk.to_vec(), score);
                            terms.insert(term, posting);
                        }
                    }
                }
            }
            None => {
                let mut terms = OrdMap::new();
                for (term, score) in Self::text_term_scores(tspec, doc) {
                    let mut posting = OrdMap::new();
                    posting.insert(dk.to_vec(), score);
                    terms.insert(term, posting);
                }
                self.text_postings.insert(name.to_string(), terms);
            }
        }
    }

    /// Remove one document's text postings from a text index (the OLD
    /// document's terms — its language at removal time).
    /// Remove one document's postings for the given terms — the diff path
    /// already computed the old scores, so no old-document read is needed.
    pub(crate) fn remove_text_posting_terms(
        &mut self,
        name: &str,
        terms: impl Iterator<Item = String>,
        dk: &[u8],
    ) {
        let Some(terms_map) = self.text_postings.get_mut(name) else {
            return;
        };
        for term in terms {
            let empty = match terms_map.get_mut(&term) {
                Some(posting) => {
                    posting.remove(dk);
                    posting.is_empty()
                }
                None => false,
            };
            if empty {
                terms_map.remove(&term);
            }
        }
    }

    /// Add a document to an index at the given path.
    ///
    /// Mutates the live tree in place (`OrdMap::get_mut`): cloning the tree
    /// first would share every chunk with the stored copy, and `insert_path`
    /// would pay copy-on-write on each chunk the path touches — measured
    /// ~36µs per document on batch inserts at 500k (mongod mutates its btree
    /// in place, touching only the affected pages).
    fn add_index_entry(&mut self, name: &str, path: &[Vec<u8>], rid: u64) {
        if self.indexes.contains_key(name) {
            if let Some(entry) = self.indexes.get_mut(name) {
                entry.insert_path(path, rid);
            }
            return;
        }
        // A fresh index entry: the shape its spec dictates (an index exists
        // in the specs map before its tree exists — the build or a write
        // racing the build lands here).
        let mut entry = match self.index_specs.get(name).map(index_entry_is_flat) {
            Some(true) => IndexEntry::Flat(OrdMap::new()),
            _ => IndexEntry::Tree(IndexTree::default()),
        };
        entry.insert_path(path, rid);
        self.indexes.insert(name.to_string(), entry);
    }

    /// Remove a document from an index at the given path.
    fn remove_index_entry(&mut self, name: &str, path: &[Vec<u8>], rid: u64) {
        if let Some(entry) = self.indexes.get_mut(name) {
            entry.remove_path(path, rid);
        }
    }

    /// Insert or replace a document, maintaining indexes, FIFO order and size.
    pub fn insert(&mut self, id: Bson, doc: Document) {
        let dk = IdKey::of(&id);
        let bytes = doc_bytes(&doc);
        let Some(stored) = crate::raw::StoredDoc::from_document(doc) else {
            return;
        };
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        self.insert_inner(dk, id, stored, bytes, &specs);
    }

    /// Bulk insert with precomputed encoded `_id` keys, BSON sizes and one
    /// index-field snapshot. This is the engine's hot path: the caller pays
    /// for each document's encoding and size ONCE (at parse time), the store
    /// never re-serializes or re-encodes — mongod's insert path works the
    /// same way off the parsed BSON buffer.
    pub fn insert_prepared_batch(
        &mut self,
        docs: Vec<(IdKey, Bson, crate::raw::StoredDoc, u64)>,
    ) -> usize {
        let n = docs.len();
        if n == 0 {
            return 0;
        }
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        for (dk, id, stored, bytes) in docs {
            self.insert_inner(dk, id, stored, bytes, &specs);
        }
        n
    }

    /// The reporting bulk insert (mongod's write path): every document takes
    /// the NEXT record id and is written straight into the store — no
    /// `id_index` lookup, no old-record read.
    ///
    /// The insert into the `_id` index IS the duplicate check, the way
    /// mongod's unique index does it: ONE index operation per document, and
    /// the operation itself reports the conflict. `im::OrdMap::insert`
    /// returns the value the key already had, so a duplicate `_id` comes
    /// back as the record id that holds it. The mapping is put back and the
    /// document is not written.
    ///
    /// The documents carry their position in the batch, so the caller can
    /// report the conflict with the right index — mongod's writeErrors name
    /// the document that failed.
    ///
    /// The stored `(id, Arc)` pairs come back so the caller can emit watch
    /// events from the records themselves instead of re-walking `id_index`.
    ///
    /// The caller MUST filter evicted records before emitting: capped
    /// eviction after the batch can retire the front of the store, and an
    /// evicted record emits no event (the old path saw that as a missing
    /// `id_index` entry).
    pub(crate) fn insert_fresh_batch(&mut self, docs: Vec<FreshDoc>, ordered: bool) -> FreshBatch {
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        let mut out = Vec::with_capacity(docs.len());
        let mut conflicts: Vec<(usize, u64)> = Vec::new();
        for (batch_index, dk, id, stored, bytes) in docs {
            self.next_rid += 1;
            let rid = self.next_rid;
            // The unique index insert is the duplicate check (mongod). It
            // runs FIRST: a conflict must be known before anything else is
            // touched.
            if let Some(existing) = self.id_index.insert(dk.clone(), rid) {
                // The key is already in the index: put the mapping back and
                // leave the document unwritten.
                self.id_index.insert(dk, existing);
                conflicts.push((batch_index, existing));
                if ordered {
                    // mongod stops at the first failure.
                    break;
                }
                continue;
            }
            if !has_simple_tag(dk.as_bytes()) {
                // Same fallback-key guard the incremental insert applies.
                self.id_keys_simple = false;
            }
            let arc = Arc::new(stored);
            self.index_insert_fresh(rid, dk.as_bytes(), &arc, &specs);
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            self.documents.insert(rid, Arc::clone(&arc));
            // The log records the DOCUMENT, not the batch (mongod's journal is
            // per-document — probed). The bytes are the record's own, so a
            // replay restores exactly what the store holds.
            self.record_insert(rid, dk.as_bytes(), arc.as_bytes());
            out.push((id, rid, arc));
        }
        FreshBatch {
            written: out,
            conflicts,
        }
    }

    pub(crate) fn insert_inner(
        &mut self,
        dk: IdKey,
        _id: Bson,
        stored: crate::raw::StoredDoc,
        bytes: u64,
        specs: &[IndexSpec],
    ) {
        if !has_simple_tag(dk.as_bytes()) {
            // A fallback-encoded `_id`: byte ranges over the store stop being
            // entry-exact (the serialized key can start with any byte), so
            // COUNT_SCAN ranges over `_id` stand down from here on.
            self.id_keys_simple = false;
        }
        // mongod's record store: an existing `_id` re-uses its RecordId (an
        // update replaces in place); a new `_id` gets the next one. The
        // `_id_` index carries the encoded key; the record store only the
        // integer.
        let rid = match self.id_index.get(&dk) {
            Some(&r) => r,
            None => {
                self.next_rid += 1;
                let r = self.next_rid;
                self.id_index.insert(dk.clone(), r);
                r
            }
        };
        self.insert_at_rid(rid, dk.as_bytes(), stored, bytes, specs);
    }

    /// Replace the document at `rid` with `doc` (same `_id`), preserving the
    /// record id and the FIFO position — the transaction commit's update
    /// replaces a record in place, like mongod.
    pub(crate) fn replace_at_rid(&mut self, rid: u64, doc: Document) {
        let bytes = doc_bytes(&doc);
        let dk = IdKey::of(doc.get("_id").unwrap_or(&Bson::Null));
        let Some(stored) = crate::raw::StoredDoc::from_document(doc) else {
            return;
        };
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        self.insert_at_rid(rid, dk.as_bytes(), stored, bytes, &specs);
    }

    /// Write a document at a KNOWN record id, maintaining indexes, FIFO order
    /// and size. The record id is never changed and the FIFO position kept —
    /// mongod's update replaces a record in place. `dk` must be the encoded
    /// `_id` of `doc` (the `_id` is immutable, so it also matches the entry
    /// already in `id_index` for an existing `rid`).
    fn insert_at_rid(
        &mut self,
        rid: u64,
        dk: &[u8],
        stored: crate::raw::StoredDoc,
        bytes: u64,
        specs: &[IndexSpec],
    ) {
        // Whether the record is new decides the log's shape: a new record is
        // an INSERT (it needs its `_id` key), a replaced one is a REPLACE
        // (the `_id` is immutable, so the key does not change).
        let existed = self.documents.contains_key(&rid);
        self.index_diff_at_rid(rid, dk, &stored, bytes, specs);
        let old_bytes = self.documents.get(&rid).map(|o| o.wire_len() as u64);
        if let Some(b) = old_bytes {
            self.total_bytes = self.total_bytes.saturating_sub(b);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        let arc = Arc::new(stored);
        self.documents.insert(rid, Arc::clone(&arc));
        if existed {
            self.record_replace(rid, arc.as_bytes());
        } else {
            self.record_insert(rid, dk, arc.as_bytes());
        }
    }

    /// [`Self::insert_at_rid`] for an already-shared record: the SAME `Arc`
    /// lands in the record store, so a watch event holding the updated
    /// document costs nothing extra (mongod's update points the record at
    /// the already-built doc).
    pub(crate) fn store_arc_at_rid(
        &mut self,
        rid: u64,
        dk: &[u8],
        stored: Arc<crate::raw::StoredDoc>,
        bytes: u64,
        specs: &[IndexSpec],
    ) {
        self.index_diff_at_rid(rid, dk, &stored, bytes, specs);
        let old_bytes = self.documents.get(&rid).map(|o| o.wire_len() as u64);
        if let Some(b) = old_bytes {
            self.total_bytes = self.total_bytes.saturating_sub(b);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.documents.insert(rid, stored);
        // The update path always replaces an existing record (the record id
        // came out of the store), so this is a REPLACE: the `_id` index entry
        // did not change, so the key does not ride along.
        if let Some(doc) = self.documents.get(&rid) {
            self.record_replace(rid, doc.as_bytes());
        }
    }

    /// The index half of a record-store write: diff the old and new key
    /// paths (mongod's setDifference) and touch only the entries that
    /// changed. The OLD document is read under one borrow — its key paths,
    /// text-term scores and byte size are computed against the borrowed
    /// record, and nothing clones it. `self.total_bytes` is NOT adjusted
    /// here; the callers do that around their own store.
    fn index_diff_at_rid(
        &mut self,
        rid: u64,
        dk: &[u8],
        stored: &crate::raw::StoredDoc,
        bytes: u64,
        specs: &[IndexSpec],
    ) {
        // Only a TEXT index needs the parsed document — its postings are
        // term scores, not key paths. Every other index keys off the
        // record's bytes, so a write never parses what it stores
        // (mongod's index insert reads the record's key fields, not a
        // parsed copy of it).
        let parsed = specs
            .iter()
            .any(|spec| spec.text.is_some())
            .then(|| stored.parse());
        struct OldState {
            paths: IndexKeyPaths,
            scores: Option<std::collections::HashMap<String, f64>>,
        }
        // One entry PER SPEC — `None` when the record is fresh, so the diff
        // loop below always runs for every index (a fresh insert's entries
        // are pure additions).
        let old_states: Vec<Option<OldState>> = match self.documents.get(&rid) {
            Some(o) => specs
                .iter()
                .map(|spec| {
                    Some(OldState {
                        paths: if spec.text.is_none() {
                            index_paths_raw(spec, o.as_bytes()).unwrap_or_default()
                        } else {
                            Vec::new()
                        },
                        scores: spec
                            .text
                            .as_ref()
                            .map(|ts| Self::text_term_scores(ts, o.parse())),
                    })
                })
                .collect(),
            None => specs.iter().map(|_| None).collect(),
        };
        let _ = bytes;
        for (spec, old) in specs.iter().zip(old_states) {
            // mongod's update key-diff (index_access_method's setDifference):
            // generate the old and new key paths, and touch ONLY the entries
            // that differ — an update that leaves an indexed field alone
            // costs the index nothing, where the rewrite-all pattern removed
            // and re-added every entry of every index on every write.
            let old_paths = old.as_ref().map(|o| o.paths.clone()).unwrap_or_default();
            if let Some(tspec) = &spec.text {
                // Text postings diff by their term/score map: an update that
                // leaves the indexed text unchanged rewrites nothing. The
                // old scores were computed under the borrow — no old clone.
                let doc = parsed.expect("a text index parses the document");
                let old_scores = old.and_then(|o| o.scores).unwrap_or_default();
                let new_scores = Self::text_term_scores(tspec, doc);
                if old_scores != new_scores {
                    self.remove_text_posting_terms(&spec.name, old_scores.into_keys(), dk);
                    self.add_text_postings(&spec.name, tspec, dk, doc);
                }
            }
            match index_paths_checked_raw(spec, stored.as_bytes()) {
                Ok(Some(new_paths)) => {
                    // mongod's multikey transition: a document contributing
                    // more than one key path flips the index's multikey bit,
                    // permanently. Same for the fallback-key guard — one
                    // document/array/binary value poisons byte ranges. Both
                    // flags are read by entry-exact operations (COUNT_SCAN),
                    // so they must be set before the next query can observe
                    // the new entries. (The old document's transitions were
                    // applied when it was written; only new paths can flip.)
                    let multikey =
                        new_paths.len() > 1 || doc_holds_indexed_array_raw(spec, stored.as_bytes());
                    let fallback = new_paths.iter().flatten().any(|k| !has_simple_tag(k));
                    if multikey || fallback {
                        if let Some(s) = self.index_specs.get_mut(&spec.name) {
                            if multikey {
                                s.multikey = true;
                                // mongod names the component that expanded.
                                if let Some(field) = multikey_field_raw(spec, stored.as_bytes()) {
                                    if !s.multikey_paths.contains(&field) {
                                        s.multikey_paths.push(field);
                                    }
                                }
                            }
                            if fallback {
                                s.fallback_keys = true;
                            }
                        }
                    }
                    // Key paths are short (one per key combination); a linear
                    // membership test beats hashing them.
                    for path in &old_paths {
                        if !new_paths.contains(path) {
                            self.remove_index_entry(&spec.name, path, rid);
                        }
                    }
                    for path in &new_paths {
                        if !old_paths.contains(path) {
                            self.add_index_entry(&spec.name, path, rid);
                        }
                    }
                }
                // A hashed index cannot key array values: the document
                // simply holds no entry, which no hashed-equality query can
                // observe (an array query matches nothing regardless).
                Err(_) if spec.hashed_field.is_some() => {}
                _ => {
                    // This document cannot be fully represented in the index.
                    // The index may now be missing matching entries, so it
                    // must stop narrowing queries — and the old entries come
                    // out (they no longer belong to the stored document).
                    for path in &old_paths {
                        self.remove_index_entry(&spec.name, path, rid);
                    }
                    self.incomplete_indexes.insert(spec.name.clone(), ());
                }
            }
        }
    }

    /// Insert a fresh record's secondary index entries without constructing
    /// the old-state vector used by updates. A bulk insert always has a new
    /// RecordId, so there is no prior key set to diff against.
    fn index_insert_fresh(
        &mut self,
        rid: u64,
        dk: &[u8],
        stored: &crate::raw::StoredDoc,
        specs: &[IndexSpec],
    ) {
        let parsed = specs
            .iter()
            .any(|spec| spec.text.is_some())
            .then(|| stored.parse());
        for spec in specs {
            if let Some(text) = &spec.text {
                let doc = parsed.expect("a text index parses the document");
                self.add_text_postings(&spec.name, text, dk, doc);
            }
            match index_paths_checked_raw(spec, stored.as_bytes()) {
                Ok(Some(new_paths)) => {
                    let multikey =
                        new_paths.len() > 1 || doc_holds_indexed_array_raw(spec, stored.as_bytes());
                    let fallback = new_paths.iter().flatten().any(|key| !has_simple_tag(key));
                    if multikey || fallback {
                        if let Some(index_spec) = self.index_specs.get_mut(&spec.name) {
                            if multikey {
                                index_spec.multikey = true;
                                if let Some(field) = multikey_field_raw(spec, stored.as_bytes()) {
                                    if !index_spec.multikey_paths.contains(&field) {
                                        index_spec.multikey_paths.push(field);
                                    }
                                }
                            }
                            if fallback {
                                index_spec.fallback_keys = true;
                            }
                        }
                    }
                    for path in &new_paths {
                        self.add_index_entry(&spec.name, path, rid);
                    }
                }
                Err(_) if spec.hashed_field.is_some() => {}
                _ => {
                    self.incomplete_indexes.insert(spec.name.clone(), ());
                }
            }
        }
    }

    /// Enforce capped limits after insert (synchronous). Returns number evicted.
    pub fn enforce_capped(&mut self) -> usize {
        let Some(capped) = self.options.capped.clone() else {
            return 0;
        };
        let mut evicted = 0usize;
        // Oldest-first is RecordId order — the record store IS the insertion
        // order (mongod's capped record stores evict from the front the same
        // way). No side FIFO, no scan of dead ids.
        let victims: Vec<u64> = self.documents.keys().copied().collect();
        for rid in victims {
            let over_bytes = self.total_bytes as usize > capped.max_bytes;
            let over_docs = capped
                .max_docs
                .map(|m| self.documents.len() > m)
                .unwrap_or(false);
            if !over_bytes && !over_docs {
                break;
            }
            self.remove_by_rid(rid);
            evicted += 1;
        }
        evicted
    }

    pub fn remove(&mut self, id: &Bson) {
        let dk = IdKey::of(id);
        let Some(&rid) = self.id_index.get(&dk) else {
            return;
        };
        self.remove_by_rid(rid);
    }

    /// Remove the document at one record id: its index entries, FIFO slot and
    /// byte accounting leave with it. Returns whether the record existed.
    pub(crate) fn remove_by_rid(&mut self, rid: u64) -> bool {
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        self.remove_by_rid_with(rid, &specs)
    }

    /// Remove a document by its record id against the statement's index
    /// catalogue. The catalogue cannot change while a statement holds the
    /// collection, so a statement that removes many records reads it once
    /// — mongod's delete executor walks the catalogue it planned with,
    /// not a fresh copy per record.
    pub(crate) fn remove_by_rid_with(&mut self, rid: u64, specs: &[IndexSpec]) -> bool {
        let Some(stored) = self.documents.get(&rid).cloned() else {
            return false;
        };
        for spec in specs {
            if let Some(paths) = index_paths_raw(spec, stored.as_bytes()) {
                for path in &paths {
                    self.remove_index_entry(&spec.name, path, rid);
                }
            }
        }
        self.total_bytes = self.total_bytes.saturating_sub(stored.wire_len() as u64);
        self.documents.remove(&rid);
        if let Some(id) = stored.id_element().and_then(|e| e.to_bson()) {
            // The same key the `_id` index holds: it is computed the same
            // way the insert path computes it, so the replay drops exactly
            // the entry the insert added.
            let dk = IdKey::of(&id);
            self.id_index.remove(&dk);
            self.record_delete(rid, dk.as_bytes());
        } else {
            // A stored document always carries an `_id` (mgx stamps one on
            // insert), so this is unreachable in practice. The delete is
            // still recorded: the record id alone is enough to remove the
            // record from the store on replay.
            self.record_delete(rid, &[]);
        }
        true
    }

    pub fn get(&self, id: &Bson) -> Option<&Document> {
        let rid = self.id_index.get(&IdKey::of(id))?;
        self.documents.get(rid).map(|d| d.parse())
    }

    /// A document by its encoded `_id` key — the `_id_` index's own lookup.
    pub(crate) fn get_by_dk(&self, dk: &[u8]) -> Option<&Document> {
        let rid = self.id_index.get(dk)?;
        self.documents.get(rid).map(|d| d.parse())
    }

    /// Remove a document by its encoded `_id` key. Returns true if it existed.
    pub(crate) fn remove_by_dk(&mut self, dk: &[u8]) -> bool {
        let Some(&rid) = self.id_index.get(dk) else {
            return false;
        };
        self.remove_by_rid(rid);
        true
    }

    /// Record ids of documents whose TTL-indexed field value expired before
    /// `cutoff_ms`, read straight off the TTL index: O(expired), not
    /// O(collection).
    ///
    /// Date keys encode with tag 0x09 and order-preserving milliseconds, and
    /// every other type's tag falls outside the date span, so one byte range
    /// selects exactly the expired dates — missing fields (null) and mixed
    /// types cannot leak in. `None` = no usable TTL index; the caller falls
    /// back to a scan.
    pub fn expired_ids_via_index(&self, spec: &IndexSpec, cutoff_ms: i64) -> Option<Vec<u64>> {
        if spec.fields.len() != 1 || self.incomplete_indexes.contains_key(&spec.name) {
            return None;
        }
        let entry = self.indexes.get(&spec.name)?;
        let cutoff = encoded_key(&Bson::DateTime(bson::DateTime::from_millis(cutoff_ms)));
        let earliest: Vec<u8> = vec![0x09, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut ids = Vec::new();
        for (_ek, leaf) in entry.level_range(Bound::Included(earliest), Bound::Excluded(cutoff)) {
            ids.extend(leaf.keys());
        }
        Some(ids)
    }

    /// Set/change collection options (create, capped).
    pub fn set_capped(&mut self, max_bytes: usize, max_docs: Option<usize>) {
        self.options.capped = Some(CappedSpec {
            max_bytes,
            max_docs,
        });
    }

    /// Set the collection's default collation (the `create` command's
    /// `collation` document, parsed by the caller). Queries inherit it when
    /// they pass none of their own.
    pub fn set_default_collation(&mut self, collation: Option<Arc<MongodCollator>>) {
        self.default_collation = collation;
    }

    /// Create a single-field secondary index (built from current docs).
    pub fn create_index(&mut self, field: &str, ascending: bool) {
        let mut key = Document::new();
        key.insert(field, if ascending { 1 } else { -1 });
        if let Some(spec) = IndexSpec::new(&key, None, None) {
            self.create_index_with_options(&spec);
        }
    }

    /// Create an index from its key specification (built from current docs).
    ///
    /// Rebuilding an existing index with the same name is a no-op, matching
    /// mongod. A different key under an existing name is rejected by the
    /// caller before it gets here.
    pub fn create_index_with_options(&mut self, spec: &IndexSpec) {
        if self.index_specs.contains_key(&spec.name) {
            return;
        }
        // mongod's build shape: generate every (key, record id) pair, SORT
        // the pairs (the Sorter stage), then bulk-load: each maximal run of
        // equal keys becomes ONE tree insertion with a bulk-built leaf. One
        // walk per distinct key, never the lookup-then-insert double walk
        // the incremental path pays on every unique key.
        let mut complete = true;
        let mut multikey = spec.multikey;
        let mut multikey_paths = spec.multikey_paths.clone();
        let mut fallback_keys = spec.fallback_keys;
        let single = index_entry_is_flat(spec);
        let entry = if single {
            // The overwhelmingly common shape (and the _id index): keys are
            // the whole path, so pairs collect FLAT — one allocation per
            // key, and the sort compares keys directly instead of chasing
            // an arena of nested paths.
            let mut pairs: Vec<(Vec<u8>, u64)> = Vec::with_capacity(self.documents.len());
            for (rid, doc) in self.documents.iter() {
                match index_paths_raw(spec, doc.as_bytes()) {
                    Some(paths) => {
                        if paths.len() > 1 || doc_holds_indexed_array_raw(spec, doc.as_bytes()) {
                            multikey = true;
                            // mongod names the component that expanded.
                            if let Some(field) = multikey_field_raw(spec, doc.as_bytes()) {
                                if !multikey_paths.contains(&field) {
                                    multikey_paths.push(field);
                                }
                            }
                        }
                        if paths.iter().flatten().any(|k| !has_simple_tag(k)) {
                            fallback_keys = true;
                        }
                        for path in paths {
                            debug_assert_eq!(path.len(), 1);
                            if let Some(key) = path.into_iter().next() {
                                pairs.push((key, *rid));
                            }
                        }
                    }
                    None => complete = false,
                }
            }
            pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut map: OrdMap<Vec<u8>, LeafIds> = OrdMap::new();
            let mut i = 0;
            while i < pairs.len() {
                let mut j = i + 1;
                while j < pairs.len() && pairs[j].0 == pairs[i].0 {
                    j += 1;
                }
                let rids: Vec<u64> = pairs[i..j].iter().map(|(_, r)| *r).collect();
                let key = std::mem::take(&mut pairs[i].0);
                map.insert(key, LeafIds::from_sorted_rids(&rids));
                i = j;
            }
            IndexEntry::Flat(map)
        } else {
            // Compound / wildcard / text builds: the generated key paths
            // live in one arena Vec so the sort borrows them — no per-pair
            // clone.
            let mut tree = IndexTree::default();
            let mut arena: Vec<Vec<Vec<u8>>> = Vec::with_capacity(self.documents.len());
            let mut flat: Vec<(u32, u64)> = Vec::with_capacity(self.documents.len());
            for (rid, doc) in self.documents.iter() {
                match index_paths_raw(spec, doc.as_bytes()) {
                    Some(paths) => {
                        if paths.len() > 1 || doc_holds_indexed_array_raw(spec, doc.as_bytes()) {
                            multikey = true;
                            // mongod names the component that expanded.
                            if let Some(field) = multikey_field_raw(spec, doc.as_bytes()) {
                                if !multikey_paths.contains(&field) {
                                    multikey_paths.push(field);
                                }
                            }
                        }
                        if paths.iter().flatten().any(|k| !has_simple_tag(k)) {
                            fallback_keys = true;
                        }
                        for path in paths {
                            flat.push((arena.len() as u32, *rid));
                            arena.push(path);
                        }
                    }
                    None => complete = false,
                }
            }
            flat.sort_by(|a, b| arena[a.0 as usize].cmp(&arena[b.0 as usize]));
            let mut i = 0;
            while i < flat.len() {
                let mut j = i + 1;
                while j < flat.len() && arena[flat[j].0 as usize] == arena[flat[i].0 as usize] {
                    j += 1;
                }
                let mut leaf = LeafIds::default();
                for &(_, rid) in &flat[i..j] {
                    leaf.insert(rid);
                }
                tree.insert_path_bulk(&arena[flat[i].0 as usize], leaf);
                i = j;
            }
            IndexEntry::Tree(tree)
        };
        if !complete {
            // The initial build could not hold every document: the planner
            // must not narrow queries with it until it is rebuilt whole.
            self.incomplete_indexes.insert(spec.name.clone(), ());
        } else {
            self.incomplete_indexes.remove(&spec.name);
        }
        self.indexes.insert(spec.name.clone(), entry);
        let mut spec = spec.clone();
        spec.multikey = multikey;
        spec.multikey_paths = multikey_paths;
        spec.fallback_keys = fallback_keys;
        let tspec = spec.text.clone();
        let spec_name = spec.name.clone();
        self.index_specs.insert(spec.name.clone(), spec);
        // Text postings: the inverted term index the `$text` queries ride.
        if let Some(tspec) = &tspec {
            let mut terms: OrdMap<String, OrdMap<Vec<u8>, f64>> = Default::default();
            for (_, doc) in self.documents.iter() {
                let dk = id_key(
                    &doc.id_element()
                        .and_then(|e| e.to_bson())
                        .unwrap_or(Bson::Null),
                );
                for (term, score) in Self::text_term_scores(tspec, doc.parse()) {
                    let mut posting = terms.get(&term).cloned().unwrap_or_default();
                    posting.insert(dk.clone(), score);
                    terms.insert(term, posting);
                }
            }
            self.text_postings.insert(spec_name, terms);
        }
    }

    /// The unique-index conflict a document would cause, if any.
    ///
    /// `exclude` is the encoded `_id` of the document being replaced (an
    /// update re-indexes the same document, which must not conflict with
    /// itself). `None` for a fresh insert.
    ///
    /// The returned document is the mongod `dup key` payload: the index key
    /// of the offending entry.
    pub fn unique_conflict(
        &self,
        spec: &IndexSpec,
        doc: &Document,
        exclude: Option<u64>,
    ) -> Option<Document> {
        if !spec.unique {
            return None;
        }
        let paths = index_paths(spec, doc)?;
        let entry = self.indexes.get(&spec.name)?;
        for path in &paths {
            for rid in entry.ids_at_path(path) {
                if Some(rid) == exclude {
                    continue;
                }
                // The conflicting entry's key, as mongod reports it.
                return Some(dup_key_document(spec, doc));
            }
        }
        None
    }

    /// The raw twin of `unique_conflict`: key paths read off the record's
    /// bytes. The conflict document materializes only on the error path.
    pub fn unique_conflict_raw(
        &self,
        spec: &IndexSpec,
        bytes: &[u8],
        exclude: Option<u64>,
    ) -> Option<Document> {
        if !spec.unique {
            return None;
        }
        let paths = index_paths_raw(spec, bytes)?;
        let entry = self.indexes.get(&spec.name)?;
        for path in &paths {
            for rid in entry.ids_at_path(path) {
                if Some(rid) == exclude {
                    continue;
                }
                let doc = crate::raw::materialize_document(bytes).unwrap_or_default();
                return Some(dup_key_document(spec, &doc));
            }
        }
        None
    }

    /// True when an index exists whose key starts with this field.
    pub fn has_index(&self, field: &str) -> bool {
        self.index_specs
            .values()
            .any(|s| s.fields.first().map(|(f, _)| f == field).unwrap_or(false))
    }

    /// The single-field index on `field`, if there is one.
    ///
    /// A compound index is not a substitute: `distinct` over a compound key
    /// cannot read one component out of the joint ordering, so it falls back
    /// to a scan, exactly like mongod.
    pub fn single_field_index(&self, field: &str) -> Option<&IndexSpec> {
        self.index_specs
            .values()
            .find(|s| s.fields.len() == 1 && s.fields[0].0 == field)
    }

    /// Candidate encoded `_id` keys for a filter, using the best available
    /// index.
    ///
    /// Returns `None` when no index can narrow the result without changing
    /// semantics — the caller then falls back to a collection scan.
    ///
    /// An index is usable when the filter constrains a *prefix* of its key:
    /// equality (or a range) on the leading components. The prefix must be
    /// contiguous — a filter on the second component alone cannot use an
    /// index whose first component is unconstrained, because the index is
    /// ordered by the first component.
    fn index_candidates(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<u64>> {
        self.plan_best(filter, collation).map(|(_, _, ids)| ids)
    }

    /// De-duplicated candidate document keys for a filter, when an index can
    /// narrow it. `None` means the caller must scan. Used by the update and
    /// delete paths, which would otherwise walk every document per statement.
    pub(crate) fn candidate_keys(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<u64>> {
        let mut ids = self.index_candidates(filter, collation)?;
        let mut seen: HashSet<u64> = HashSet::new();
        ids.retain(|k| seen.insert(*k));
        Some(ids)
    }

    /// The index that would win this filter, chosen by constrained depth
    /// alone — [`Self::plan_best`]'s decision WITHOUT enumerating any
    /// candidate (the enumeration is the expensive byproduct the streaming
    /// range lane exists to avoid). Same admission rules, same preference:
    /// the deepest constraining index, an exact-path index over a wildcard
    /// fallback at equal depth.
    fn best_spec_depth(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(usize, &IndexSpec)> {
        let mut best: Option<(usize, &IndexSpec)> = None;
        for spec in self.index_specs.values() {
            // An index that could not hold every document is never used to
            // narrow a query: a missing entry would silently drop a match.
            if self.incomplete_indexes.contains_key(&spec.name) {
                continue;
            }
            // A hidden index is invisible to the planner (mongod's rule).
            if spec.hidden {
                continue;
            }
            // A collated index only serves a query carrying the SAME collation
            // (and a simple index only a collation-less query).
            if spec.collation.as_ref() != collation {
                continue;
            }
            let Some(depth) = self.plan_depth(spec, filter) else {
                continue;
            };
            let better = match &best {
                None => true,
                Some((d, s)) => {
                    depth > *d
                        || (depth == *d
                            && s.wildcard_prefix.is_some()
                            && spec.wildcard_prefix.is_none())
                }
            };
            if better {
                best = Some((depth, spec));
            }
        }
        best
    }

    /// The winning index for a filter: `(name, key document, candidate rids)`.
    ///
    /// `None` means no index can narrow the result. Among usable indexes the
    /// one constraining the most key components wins. An index whose collation
    /// differs from the query's is never usable — mongod's rule.
    /// Candidates from the implicit `_id` primary key: top-level `_id`
    /// equality or `$in`, over the scalar types (sub-document equality is
    /// order-sensitive and the matcher owns it — no fast path for those).
    fn primary_key_candidates(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<u64>> {
        fn collation_safe(v: &Bson) -> bool {
            !matches!(v, Bson::String(_))
        }
        match filter.get("_id")? {
            v @ (Bson::String(_)
            | Bson::Int32(_)
            | Bson::Int64(_)
            | Bson::Double(_)
            | Bson::ObjectId(_)
            | Bson::Boolean(_)
            | Bson::DateTime(_)
            | Bson::Null) => {
                if collation.is_some() && !collation_safe(v) {
                    return None;
                }
                let key = IdKey::of(v);
                Some(
                    self.id_index
                        .get(&key)
                        .map(|r| vec![*r])
                        .unwrap_or_default(),
                )
            }
            Bson::Document(d) if d.len() == 1 && d.contains_key("$in") => {
                let Bson::Array(items) = d.get("$in")? else {
                    return None;
                };
                if collation.is_some() && items.iter().any(|v| !collation_safe(v)) {
                    return None;
                }
                let mut keys = items.iter().map(IdKey::of).collect::<Vec<_>>();
                keys.sort();
                keys.dedup();
                // Walk in index order: MongoDB's `$in` IXSCAN returns keys
                // in `_id` order regardless of the order of the input list.
                let out = self
                    .id_index
                    .iter()
                    .filter(|(key, _)| keys.binary_search(key).is_ok())
                    .map(|(_, rid)| *rid)
                    .collect();
                Some(out)
            }
            // `{$eq: v}` is an equality, and the `_id_` index serves it
            // like the bare value (mongod's express plan, probed 8.3.9).
            Bson::Document(d) if d.len() == 1 && d.contains_key("$eq") => {
                let v = d.get("$eq")?;
                if collation.is_some() && !collation_safe(v) {
                    return None;
                }
                let key = IdKey::of(v);
                Some(
                    self.id_index
                        .get(&key)
                        .map(|r| vec![*r])
                        .unwrap_or_default(),
                )
            }
            // A range over the `_id`: mongod rides the `_id_` index for it
            // (probed 8.3.9), and the walk's order is the `_id` order.
            Bson::Document(d) => {
                if collation.is_some() {
                    // A collated comparison is the collator's, not the
                    // encoding's: the `_id_` index cannot answer it.
                    return None;
                }
                if d.len() == 1 && (d.contains_key("$ne") || d.contains_key("$nin")) {
                    let excluded = match d.iter().next()? {
                        (op, value) if op == "$ne" => vec![value],
                        (op, Bson::Array(values)) if op == "$nin" => values.iter().collect(),
                        _ => return None,
                    };
                    let mut keys = excluded.iter().map(|v| IdKey::of(v)).collect::<Vec<_>>();
                    keys.sort();
                    keys.dedup();
                    Some(
                        self.id_index
                            .iter()
                            .filter(|(key, _)| keys.binary_search(key).is_err())
                            .map(|(_, rid)| *rid)
                            .collect(),
                    )
                } else {
                    self.id_range_candidates(d)
                }
            }
            _ => None,
        }
    }

    /// The `_id` index's answer to a range predicate: the record ids of the
    /// documents whose `_id` falls in the range, in the `_id` order.
    ///
    /// The walk is over the ordered key store, so it reads the range and
    /// nothing else — a range over a large collection costs a seek and the
    /// keys in the range, not a scan of the collection (probed 8.3.9: the
    /// plan is an IXSCAN over the range's bounds).
    fn id_range_candidates(&self, ops: &Document) -> Option<Vec<u64>> {
        let range = crate::id_range::parse(ops)?;
        // A range that holds no value has no bounds and no keys.
        if crate::id_range::is_empty(&range) {
            return Some(Vec::new());
        }
        let keys = crate::id_range::key_bounds(&range);
        let start: Bound<&[u8]> = match &keys.lower {
            Some((key, true)) => Bound::Included(key),
            Some((key, false)) => Bound::Excluded(key),
            None => Bound::Unbounded,
        };
        let end: Bound<&[u8]> = match &keys.upper {
            Some((key, true)) => Bound::Included(key),
            Some((key, false)) => Bound::Excluded(key),
            None => Bound::Unbounded,
        };
        let mut out = Vec::new();
        for (key, rid) in self
            .id_index
            .range::<(Bound<&[u8]>, Bound<&[u8]>), [u8]>((start, end))
        {
            // A comparison is bracketed by type: the range covers one
            // type's keys only.
            if let Some(tag) = keys.tag {
                if key.as_bytes().first() != Some(&tag) {
                    continue;
                }
            }
            out.push(*rid);
        }
        Some(out)
    }

    /// Stream an `_id` range directly from the primary index, stopping once
    /// skip and limit have been satisfied. A residual predicate is checked
    /// on each fetched record, as it is for a secondary-index scan.
    fn find_id_range_arcs(
        &self,
        filter: &Document,
        limit: Option<i64>,
        skip: Option<i64>,
    ) -> Option<Vec<Arc<crate::raw::StoredDoc>>> {
        if !self.id_keys_simple {
            return None;
        }
        let Bson::Document(ops) = filter.get("_id")? else {
            return None;
        };
        let range = crate::id_range::parse(ops)?;
        let mut out = Vec::new();
        if crate::id_range::is_empty(&range) {
            return Some(out);
        }
        let keys = crate::id_range::key_bounds(&range);
        let start: Bound<&[u8]> = match &keys.lower {
            Some((key, true)) => Bound::Included(key),
            Some((key, false)) => Bound::Excluded(key),
            None => Bound::Unbounded,
        };
        let end: Bound<&[u8]> = match &keys.upper {
            Some((key, true)) => Bound::Included(key),
            Some((key, false)) => Bound::Excluded(key),
            None => Bound::Unbounded,
        };
        let skip = skip_n(skip);
        let limit = want_count(limit);
        let mut matched = 0usize;
        for (key, rid) in self.id_index.range::<_, [u8]>((start, end)) {
            if crate::deadline::exceeded() {
                break;
            }
            if keys
                .tag
                .is_some_and(|tag| key.as_bytes().first() != Some(&tag))
            {
                break;
            }
            let Some(doc) = self.documents.get(rid) else {
                continue;
            };
            if !filter_matches_bytes(doc.as_bytes(), filter, None) {
                continue;
            }
            if matched >= skip {
                out.push(Arc::clone(doc));
                if limit.is_some_and(|n| out.len() >= n) {
                    break;
                }
            }
            matched += 1;
        }
        Some(out)
    }

    fn plan_best(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(String, Document, Vec<u64>)> {
        // The implicit primary key: the store IS the `_id` index (mongod's
        // auto-created `_id_`), so `_id` equality/`$in` rides it directly —
        // an O(log n) point lookup where a full scan stood before. The
        // candidates are a superset of the matches (the caller re-checks
        // every candidate with the full matcher). Collation-affecting string
        // values stay off the fast path: their equality is the collator's,
        // not the encoding's.
        if let Some(ids) = self.primary_key_candidates(filter, collation) {
            let mut key_doc = Document::new();
            key_doc.insert("_id", Bson::Int32(1));
            return Some(("_id_".to_string(), key_doc, ids));
        }
        let mut best: Option<(usize, &IndexSpec, Vec<u64>)> = None;
        for spec in self.index_specs.values() {
            // An index that could not hold every document is never used to
            // narrow a query: a missing entry would silently drop a match.
            if self.incomplete_indexes.contains_key(&spec.name) {
                continue;
            }
            // A hidden index is invisible to the planner (mongod's rule).
            if spec.hidden {
                continue;
            }
            // A collated index only serves a query carrying the SAME collation
            // (and a simple index only a collation-less query).
            if spec.collation.as_ref() != collation {
                continue;
            }
            let Some((depth, ids)) = self.plan_for_spec(spec, filter) else {
                continue;
            };
            // mongod prefers an exact-path index over the wildcard fallback
            // when both can answer the query equally well.
            let better = match &best {
                None => true,
                Some((d, s, _)) => {
                    depth > *d
                        || (depth == *d
                            && s.wildcard_prefix.is_some()
                            && spec.wildcard_prefix.is_none())
                }
            };
            if better {
                best = Some((depth, spec, ids));
            }
        }
        best.map(|(_, spec, ids)| (spec.name.clone(), spec.key_document(), ids))
    }

    /// The plan `find` would follow for this filter, without executing it.
    ///
    /// Mirrors the decision `find_filtered` makes, so an
    /// explain never disagrees with what a query actually does.
    pub fn find_plan(&self, filter: Option<&Document>) -> FindPlan {
        let total = self.documents.len();
        let mut plan = FindPlan {
            index_name: None,
            index_key: None,
            index_bounds: None,
            index_shape: None,
            keys_examined: total,
            docs_examined: total,
            n_returned: 0,
            total_docs: total,
            residual_filter: None,
        };
        if let Some(f) = filter {
            // Plans describe collation-less queries: a collated index is
            // invisible to `explain` unless it also answers the simple query.
            if let Some((name, key, ids)) = self.plan_best(f, None) {
                let spec = self.index_specs.get(&name);
                // A wildcard index is keyed by (path, value): its key
                // pattern names the queried path beside `$_path`, and its
                // bounds name both intervals (probed 8.3.9).
                let wildcard = spec
                    .filter(|s| s.wildcard_prefix.is_some())
                    .and_then(|s| self.wildcard_plan_parts(s, f));
                plan.index_bounds = match &wildcard {
                    Some((_key, bounds, _shape)) => Some(bounds.clone()),
                    // The `_id_` index reports the bounds of the range the
                    // predicate names (probed 8.3.9).
                    None if name == "_id_" => id_index_explain_bounds(f),
                    None => spec.and_then(|s| {
                        // A hashed index reports its hash bounds; a plain
                        // single-field index reports the range the filter asks
                        // for, in the scan's order.
                        hashed_explain_bounds(s, f).or_else(|| self.explain_index_bounds(s, f))
                    }),
                };
                let mut seen: HashSet<u64> = HashSet::new();
                let mut docs_examined = 0usize;
                let mut n_returned = 0usize;
                for rid in &ids {
                    if !seen.insert(*rid) {
                        continue;
                    }
                    if let Some(doc) = self.documents.get(rid) {
                        docs_examined += 1;
                        if filter_matches_bytes(doc.as_bytes(), f, None) {
                            n_returned += 1;
                        }
                    }
                }
                plan.index_name = Some(name.clone());
                plan.index_key = Some(match &wildcard {
                    Some((key, _bounds, _shape)) => key.clone(),
                    None => key,
                });
                plan.index_shape = match (&wildcard, spec) {
                    (Some((_key, _bounds, shape)), _) => Some(shape.clone()),
                    (None, Some(s)) => Some(s.shape()),
                    // The `_id_` index mongod creates for every collection:
                    // unique, and never multikey.
                    (None, None) => Some(IndexShape {
                        multikey: false,
                        multikey_paths: {
                            let mut paths = Document::new();
                            paths.insert("_id", Bson::Array(Vec::new()));
                            paths
                        },
                        unique: true,
                        sparse: false,
                        partial: false,
                    }),
                };
                plan.keys_examined = ids.len();
                plan.docs_examined = docs_examined;
                plan.n_returned = n_returned;
                // The FETCH stage names what the bounds leave unanswered.
                let answered = match (name.as_str(), spec) {
                    ("_id_", _) => match f.get("_id") {
                        Some(v) if predicate_fully_answered(v) => vec!["_id".to_string()],
                        _ => Vec::new(),
                    },
                    (_, Some(spec)) => self.explained_answered_fields(spec, f),
                    _ => Vec::new(),
                };
                plan.residual_filter = crate::explain_filter::residual_filter(
                    f,
                    &answered,
                    spec.and_then(|s| s.hashed_field.as_deref()),
                );
                return plan;
            }
            plan.n_returned = self
                .documents
                .values()
                .filter(|doc| filter_matches_bytes(doc.as_bytes(), f, None))
                .count();
            // A collection scan runs the whole predicate as its filter.
            plan.residual_filter = crate::explain_filter::normalize_filter(f);
        }
        plan
    }

    /// The fields whose predicates the winning index answers exactly — the
    /// ones mongod leaves out of the plan's `filter`.
    ///
    /// A hashed component never answers its predicate (the hash collides, so
    /// the matcher re-checks); a plain component answers one while the
    /// predicate is exactly what the bounds express — an equality, a range,
    /// or an `$in` of scalars. A null, an array or an operator the bounds
    /// only approximate keeps the predicate in the filter (probed 8.3.9).
    fn explained_answered_fields(&self, spec: &IndexSpec, filter: &Document) -> Vec<String> {
        if spec.wildcard_prefix.is_some() {
            // A wildcard index answers the ONE path it walked; every other
            // path stays in the residual filter (probed 8.3.9).
            let Some(path) = self.wildcard_query_path(spec, filter) else {
                return Vec::new();
            };
            return match filter.get(&path) {
                Some(predicate) if predicate_fully_answered(predicate) => vec![path],
                _ => Vec::new(),
            };
        }
        let coll = spec.collation.as_deref();
        let mut out = Vec::new();
        for (field, _) in &spec.fields {
            let Some(predicate) = filter.get(field) else {
                break;
            };
            let hashed = spec.hashed_field.as_deref() == Some(field.as_str());
            let constraint = if hashed {
                component_constraint_hashed(predicate, coll)
            } else {
                component_constraint_collated(predicate, coll)
            };
            // The walk stops at the first component the filter cannot
            // constrain; nothing after it is answered either.
            if constraint.is_none() {
                break;
            }
            if !hashed && predicate_fully_answered(predicate) {
                out.push(field.clone());
            }
        }
        out
    }

    /// The candidate ids a single index yields for a filter, and how many key
    /// components the plan constrains.
    ///
    /// `None` means this index cannot be used. `Some((depth, ids))` means it
    /// can: `ids` is every document the constrained prefix admits.
    fn plan_for_spec(&self, spec: &IndexSpec, filter: &Document) -> Option<(usize, Vec<u64>)> {
        let entry = self.indexes.get(&spec.name)?;
        let coll = spec.collation.as_deref();
        // A wildcard index is keyed by (path, value): the query's field name
        // selects the path, the predicate the value. Wildcards are always
        // stored as trees (their entries are two-component).
        if spec.wildcard_prefix.is_some() {
            return match entry {
                IndexEntry::Tree(tree) => self.plan_for_wildcard(spec, tree, filter, coll),
                IndexEntry::Flat(_) => None,
            };
        }
        let depth = self.plan_depth(spec, filter)?;
        let constraints = self.walk_constraints(spec, filter)?;
        let ids = match entry {
            IndexEntry::Tree(tree) => walk_index(tree, &constraints),
            IndexEntry::Flat(map) => walk_flat_index(map, &constraints),
        };
        Some((depth, ids))
    }

    /// Whether an index may answer this filter at all, and how many key
    /// components the filter constrains — the planner's choice, made
    /// WITHOUT enumerating candidates (the enumeration is the byproduct
    /// [`Self::plan_for_spec`] carries for the lanes that want it).
    fn plan_depth(&self, spec: &IndexSpec, filter: &Document) -> Option<usize> {
        self.indexes.get(&spec.name)?;
        // Wildcards keep the candidates lane (their two-component keys walk
        // differently); the depth question only concerns plain indexes.
        if spec.wildcard_prefix.is_some() {
            return None;
        }
        // A sparse index holds only documents that HAVE the indexed field, so
        // it may only answer a query that requires the field to exist.
        if spec.sparse && !spec.fields.iter().all(|(f, _)| requires_field(filter, f)) {
            return None;
        }
        // A partial index holds only documents matching its filter, so it may
        // only answer a query that implies that filter.
        if let Some(pf) = &spec.partial_filter {
            if !query_implies(filter, pf) {
                return None;
            }
        }
        Some(self.walk_constraints(spec, filter)?.len())
    }

    /// One constraint per key component, up to the first component the
    /// filter does not constrain (or cannot constrain) — the bounds the
    /// index walks ride.
    fn walk_constraints(
        &self,
        spec: &IndexSpec,
        filter: &Document,
    ) -> Option<Vec<ComponentConstraint>> {
        let coll = spec.collation.as_deref();
        let mut constraints: Vec<ComponentConstraint> = Vec::new();
        for (field, _) in &spec.fields {
            let Some(predicate) = filter.get(field) else {
                break;
            };
            let constraint = if spec.hashed_field.as_deref() == Some(field.as_str()) {
                component_constraint_hashed(predicate, coll)
            } else {
                component_constraint_collated(predicate, coll)
            };
            let Some(constraint) = constraint else {
                break;
            };
            constraints.push(constraint);
        }
        if constraints.is_empty() {
            return None;
        }
        Some(constraints)
    }

    /// Plan for a wildcard index: the filter's field name is the indexed
    /// path, its predicate the indexed value.
    ///
    /// The wildcard index holds every leaf path of every document, so a
    /// query on one path can be answered exactly — but only when the query
    /// constrains that path alone (a second, unrelated predicate would need
    /// its own index entry to be answered from the wildcard tree).
    fn plan_for_wildcard(
        &self,
        spec: &IndexSpec,
        tree: &IndexTree,
        filter: &Document,
        coll: Option<&MongodCollator>,
    ) -> Option<(usize, Vec<u64>)> {
        let field = self.wildcard_query_path(spec, filter)?;
        let predicate = filter.get(&field)?;
        let constraint = component_constraint_collated(predicate, coll)?;
        let path_key = encoded_key_collated(&Bson::String(field.clone()), coll);
        let ids = walk_index(tree, &[ComponentConstraint::Exact(path_key), constraint]);
        Some((1, ids))
    }

    /// The path a wildcard index answers for this filter: the first field
    /// the filter constrains on a path the wildcard covers. A query with
    /// a logical operator beside it is not answered from a wildcard index
    /// (probed 8.3.9).
    fn wildcard_query_path(&self, spec: &IndexSpec, filter: &Document) -> Option<String> {
        let prefix = spec.wildcard_prefix.as_deref().unwrap_or("");
        for (field, _predicate) in filter {
            if field.starts_with('$') {
                // $and/$or/$nor trees are not answered from a wildcard index.
                return None;
            }
            if path_covered_by_wildcard(prefix, field) {
                return Some(field.clone());
            }
        }
        None
    }

    /// mongod's wildcard plan (probed 8.3.9): the index is keyed by
    /// (path, value), so the key pattern names `$_path` beside the
    /// queried path, the bounds name the path's point interval and the
    /// value's interval, and the index is never multikey.
    fn wildcard_plan_parts(
        &self,
        spec: &IndexSpec,
        filter: &Document,
    ) -> Option<(Document, Document, IndexShape)> {
        let path = self.wildcard_query_path(spec, filter)?;
        let mut key = Document::new();
        key.insert("$_path", Bson::Int32(1));
        key.insert(path.clone(), Bson::Int32(1));
        let mut bounds = Document::new();
        bounds.insert(
            "$_path",
            Bson::Array(vec![Bson::String(format!("[\"{path}\", \"{path}\"]"))]),
        );
        if let Some(value_bounds) = self.explain_field_bounds(Some(filter), &path, false) {
            bounds.insert(path.clone(), Bson::Array(value_bounds));
        }
        let mut multikey_paths = Document::new();
        multikey_paths.insert("$_path", Bson::Array(Vec::new()));
        multikey_paths.insert(path.clone(), Bson::Array(Vec::new()));
        let shape = IndexShape {
            multikey: false,
            multikey_paths,
            unique: false,
            sparse: false,
            partial: false,
        };
        Some((key, bounds, shape))
    }

    /// The index whose key is exactly this sort pattern (same fields in the
    /// same order with the same directions) and whose collation the query
    /// accepts. Walking that index yields the requested order directly.
    fn index_matching_sort(
        &self,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<&IndexSpec> {
        self.index_specs.values().find(|spec| {
            if spec.collation.as_ref() != collation
                || spec.fields.len() != sort.len()
                || spec
                    .fields
                    .iter()
                    .zip(sort.iter())
                    .any(|((sf, _), (k, _))| {
                        // A hashed component's key order is the hash space, not the
                        // value space: it can never serve a sort.
                        sf != k || spec.hashed_field.as_deref() == Some(sf)
                    })
            {
                return false;
            }
            // mongod walks an index backwards for a fully inverted sort
            // (`{i:-1}` over an `{i:1}` index); mixed directions need an index
            // whose components run that way. The walk direction is the sort's.
            let dirs: Vec<bool> = spec.fields.iter().map(|(_, a)| *a).collect();
            let want: Vec<bool> = sort.iter().map(|(_, v)| is_ascending(v)).collect();
            dirs.iter().zip(want.iter()).all(|(a, b)| a == b)
                || dirs.iter().zip(want.iter()).all(|(a, b)| a != b)
        })
    }

    /// The index that answers `sort`, and the walk it would take: mongod
    /// plans a sorted find as the index's own order, so the plan IS the
    /// walk — backwards for a descending sort. `None` when no index can
    /// serve the sort (mongod then sorts in memory).
    ///
    /// The admission is the ordered walk's own, so the plan never names a
    /// walk the engine would not take.
    pub fn sort_plan(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<SortPlan> {
        let spec = self.ordered_walk_spec(filter, sort, collation)?;
        let dirs: Vec<bool> = sort.iter().map(|(_, v)| is_ascending(v)).collect();
        let index_dirs: Vec<bool> = spec.fields.iter().map(|(_, a)| *a).collect();
        // mongod walks the index backwards when the sort is the index's
        // reverse. A point bound is scanned forwards (probed 8.3.9: an
        // equality on the indexed field plans a forward scan even for a
        // descending sort).
        let inverted = index_dirs.iter().zip(dirs.iter()).all(|(a, b)| a != b);
        let point = self.walk_is_point_bound(filter, spec);
        let backward = inverted && !point;
        // The walk's own counts — what mongod's executionStats report for
        // the plan. A walk that cannot fill the page (it falls back to
        // sorting in memory) has no counts to report.
        let counts = self
            .find_via_ordered_index_arcs(filter, spec, Some(sort), limit, skip, collation)
            .map(|(_, c)| c);
        Some(SortPlan {
            name: spec.name.clone(),
            key: spec.key_document(),
            backward,
            bounds: self.explain_walk_bounds(filter, spec, backward),
            shape: Some(spec.shape()),
            keys_examined: counts.map(|c| c.keys_examined),
            docs_examined: counts.map(|c| c.docs_examined),
            n_returned: counts.map(|c| c.n_returned),
            residual_filter: filter.and_then(|f| {
                crate::explain_filter::residual_filter(
                    f,
                    &self.explained_answered_fields(spec, f),
                    spec.hashed_field.as_deref(),
                )
            }),
        })
    }

    /// The index whose own order answers `sort`, with the same admission the
    /// ordered walk makes: an incomplete index, a multikey index whose
    /// indexed field the query constrains, and a collation the query does
    /// not share all keep the walk off the path.
    fn ordered_walk_spec(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<&IndexSpec> {
        // Distance and full-text predicates order results themselves — mongod
        // serves those from geo/text plans, never a btree walk.
        if let Some(f) = filter {
            if f.keys()
                .any(|k| matches!(k.as_str(), "$near" | "$nearSphere" | "$text" | "$geoWithin"))
            {
                return None;
            }
        }
        let spec = self.index_matching_sort(sort, collation)?;
        if self.incomplete_indexes.contains_key(&spec.name) {
            return None;
        }
        if spec.multikey {
            let constrained = filter
                .map(|f| spec.fields.iter().any(|(field, _)| f.contains_key(field)))
                .unwrap_or(false);
            if constrained {
                return None;
            }
        }
        Some(spec)
    }

    /// True when the filter pins the index's first component to one value:
    /// the walk then covers a single key, and mongod scans it forwards.
    fn walk_is_point_bound(&self, filter: Option<&Document>, spec: &IndexSpec) -> bool {
        let Some(f) = filter else { return false };
        let Some((field, _)) = spec.fields.first() else {
            return false;
        };
        match f.get(field) {
            Some(Bson::Document(ops)) => ops.contains_key("$eq"),
            Some(Bson::Array(_)) => false,
            Some(_) => true,
            None => false,
        }
    }

    /// mongod's index bounds for the walk, as its explain renders them: the
    /// scan's own order (a backwards scan starts at the top), with
    /// "MinKey"/"MaxKey" for an index nothing constrains and "inf"/"-inf"
    /// for the half-open end a filter asked for.
    ///
    /// Only a single-component index renders bounds here: a compound index's
    /// bounds are per component in the index's own order, which is not the
    /// walk's, so the engine leaves them out rather than guess.
    fn explain_walk_bounds(
        &self,
        filter: Option<&Document>,
        spec: &IndexSpec,
        backward: bool,
    ) -> Option<Document> {
        if spec.fields.len() != 1 {
            return None;
        }
        let (field, _) = &spec.fields[0];
        let bounds = self.explain_field_bounds(filter, field, backward)?;
        let mut out = Document::new();
        out.insert(field.clone(), Bson::Array(bounds));
        Some(out)
    }

    /// mongod's bounds for an index answering a filter: the range the
    /// filter asks for, in the scan's order. A compound index's bounds are
    /// per component in the index's own order, which the engine leaves out
    /// rather than guess.
    fn explain_index_bounds(&self, spec: &IndexSpec, filter: &Document) -> Option<Document> {
        if spec.fields.len() != 1 {
            return None;
        }
        let (field, _) = &spec.fields[0];
        let bounds = self.explain_field_bounds(Some(filter), field, false)?;
        let mut out = Document::new();
        out.insert(field.clone(), Bson::Array(bounds));
        Some(out)
    }

    /// mongod's bounds for one index field: one string per interval the
    /// filter asks for, in the scan's order.
    fn explain_field_bounds(
        &self,
        filter: Option<&Document>,
        field: &str,
        backward: bool,
    ) -> Option<Vec<Bson>> {
        let unbounded = || {
            let text = if backward {
                "[MaxKey, MinKey]"
            } else {
                "[MinKey, MaxKey]"
            };
            Some(vec![Bson::String(text.to_string())])
        };
        let Some(f) = filter else { return unbounded() };
        let Some(predicate) = f.get(field) else {
            return unbounded();
        };
        let one = |text: String| Some(vec![Bson::String(text)]);
        match predicate {
            // A plain value is an equality: mongod's bounds are the point.
            Bson::Document(ops) => {
                if ops.len() != 1 {
                    return None;
                }
                let (op, value) = ops.iter().next()?;
                let rendered = render_bound_value_checked(value)?;
                match op.as_str() {
                    "$eq" => one(format!("[{rendered}, {rendered}]")),
                    "$gte" => one(if backward {
                        format!("[inf, {rendered}]")
                    } else {
                        format!("[{rendered}, inf]")
                    }),
                    "$gt" => one(if backward {
                        format!("[inf, {rendered})")
                    } else {
                        format!("({rendered}, inf]")
                    }),
                    "$lte" => one(if backward {
                        format!("[{rendered}, -inf]")
                    } else {
                        format!("[-inf, {rendered}]")
                    }),
                    "$lt" => one(if backward {
                        format!("({rendered}, -inf]")
                    } else {
                        format!("[-inf, {rendered})")
                    }),
                    "$in" => {
                        let Bson::Array(items) = value else {
                            return None;
                        };
                        let mut points: Vec<String> = items
                            .iter()
                            .map(|v| {
                                let r = render_bound_value_checked(v)?;
                                Some(format!("[{r}, {r}]"))
                            })
                            .collect::<Option<Vec<String>>>()?;
                        // The scan visits the points in its own order.
                        if backward {
                            points.reverse();
                        }
                        Some(points.into_iter().map(Bson::String).collect())
                    }
                    _ => None,
                }
            }
            value => {
                let rendered = render_bound_value_checked(value)?;
                one(format!("[{rendered}, {rendered}]"))
            }
        }
    }

    /// A sorted find served entirely by the sort-matching index's own order
    /// (mongod's index scan, backward for a descending sort — the tie order
    /// is the walk's, not a stable sort's). Unlimited: the walk re-verifies
    /// every candidate, so the result is complete, not a capped first batch.
    /// `None` when no index can serve this sort — the caller materializes
    /// and sorts instead.
    pub fn find_via_sort_index(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<Document>> {
        // Distance and full-text predicates order results themselves —
        // mongod serves those from geo/text plans, never a btree walk.
        if let Some(f) = filter {
            if f.keys()
                .any(|k| matches!(k.as_str(), "$near" | "$nearSphere" | "$text" | "$geoWithin"))
            {
                return None;
            }
        }
        let spec = self.index_matching_sort(sort, collation)?;
        self.find_via_ordered_index(filter, spec, sort, None, skip, collation, None)
    }

    /// Index-ordered top-N: walk the sort-matching index in its joint key
    /// order, re-verify each candidate with the full matcher, and stop once
    /// skip+limit matches are collected — no materializing or sorting of the
    /// remaining matches.
    ///
    /// Returns `None` to signal the caller must fall back to the generic path:
    /// a candidate sorts on an array field, where the index's per-element
    /// entries and the canonical sort of the array value itself disagree.
    fn find_via_ordered_index(
        &self,
        filter: Option<&Document>,
        spec: &IndexSpec,
        sort: &Document,
        limit: Option<i64>,
        skip: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        proj: Option<&ParsedProjection>,
    ) -> Option<Vec<Document>> {
        // One walk, two materializations: the parsed lane clones each match's
        // parse out of the record arc, exactly as it did when it collected
        // parsed documents directly. A pure projection lifts the kept
        // paths off the bytes instead.
        self.find_via_ordered_index_arcs(filter, spec, Some(sort), limit, skip, collation)
            .map(|(arcs, _)| arcs.iter().map(|a| materialize_stored(a, proj)).collect())
    }

    /// [`Self::find_via_ordered_index`] handing back record arcs — the byte
    /// lane's ordered walk. Same admission gates, same order, same cap.
    /// The counts are what the walk read, fetched and returned — the numbers
    /// mongod's `executionStats` report for the plan.
    fn find_via_ordered_index_arcs(
        &self,
        filter: Option<&Document>,
        spec: &IndexSpec,
        sort: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(Vec<Arc<crate::raw::StoredDoc>>, WalkCounts)> {
        if self.incomplete_indexes.contains_key(&spec.name) {
            return None;
        }
        // A multikey index serves a SORTED walk only while the query does
        // not constrain the indexed field: mongod's planner then rides the
        // index (probed 8.3.9 — `sort {a: 1}` over a multikey index plans
        // as a backward or forward IXSCAN with no SORT stage), and the walk
        // reproduces mongod's order because the first key a document is met
        // under IS its extreme element: the smallest for ascending, the
        // largest for descending. Once the query constrains the indexed
        // field, mongod plans a SORT stage over the index (probed: a filter
        // on `a` turns it into a SORT + IXSCAN), because the per-element
        // entries and the canonical sort of the array value itself
        // disagree. An UNSORTED walk has no canonical order to disagree
        // with: the entries stream in the index's own order and the
        // matcher re-checks every fetch.
        if spec.multikey && sort.is_some() {
            let constrained = filter
                .map(|f| spec.fields.iter().any(|(field, _)| f.contains_key(field)))
                .unwrap_or(false);
            if constrained {
                return None;
            }
        }
        // Collation gating: only a query whose collation equals the index's
        // may ride it (find_filtered skips this whole path for collated
        // queries anyway; the check keeps the contract local and exact).
        if spec.collation.as_ref() != collation {
            return None;
        }
        let entry = self.indexes.get(&spec.name)?;
        // Walk in the requested sort order; `index_matching_sort` already
        // admitted the index only when its components all match or all
        // invert. A filter-only range walks the index in its own stored
        // order — the candidates lane's enumeration order.
        let dirs: Vec<bool> = match sort {
            Some(s) => s.iter().map(|(_, v)| is_ascending(v)).collect(),
            None => vec![true; spec.fields.len()],
        };
        let mut constraints: Vec<ComponentConstraint> = Vec::new();
        if let Some(f) = filter {
            for (field, _) in &spec.fields {
                let Some(predicate) = f.get(field) else {
                    break;
                };
                let constraint = if spec.hashed_field.as_deref() == Some(field.as_str()) {
                    component_constraint_hashed(predicate, spec.collation.as_deref())
                } else {
                    component_constraint_collated(predicate, spec.collation.as_deref())
                };
                let Some(constraint) = constraint else {
                    break;
                };
                constraints.push(constraint);
            }
        }
        let mut ids: Vec<u64> = Vec::new();
        let skip_n = skip_n(skip);
        let want = want_count(limit);
        // The walk reads the index until the PAGE is full — mongod's plan
        // for a sorted find: the limit caps the documents the walk
        // returns, not the entries it reads (probed 8.3.9: a find with a
        // filter on another field reads 9997 index entries to return 100
        // documents). So the walk's cap is on the entries read, and when
        // the page is not full the walk reads on.
        let mut cap = match want {
            Some(w) => skip_n.saturating_add(w),
            None => usize::MAX,
        };
        let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
        let mut seen: HashSet<u64> = HashSet::new();
        let mut matched = 0usize;
        let mut fetched = 0usize;
        let mut checked = 0usize;
        loop {
            ids.clear();
            let end = walk_index_ordered(entry, &constraints, &dirs, cap, &mut ids);
            // Only the entries this round adds are checked: the walk always
            // starts at the top of the index, so the ones before are the
            // ones already checked.
            for rid in ids[checked.min(ids.len())..].iter().copied() {
                if !seen.insert(rid) {
                    continue;
                }
                let Some(doc) = self.documents.get(&rid) else {
                    continue;
                };
                fetched += 1;
                if let Some(f) = filter {
                    if !filter_matches_bytes(doc.as_bytes(), f, spec.collation.as_deref()) {
                        continue;
                    }
                }
                if matched >= skip_n {
                    out.push(doc.clone());
                    if let Some(w) = want {
                        if out.len() >= w {
                            let counts = WalkCounts {
                                keys_examined: seen.len(),
                                docs_examined: fetched,
                                n_returned: out.len(),
                            };
                            return Some((out, counts));
                        }
                    }
                }
                matched += 1;
            }
            checked = ids.len();
            match end {
                // The index ended: the result is complete, not a short
                // page — mongod returns what matched, too.
                WalkEnd::Complete => {
                    let counts = WalkCounts {
                        keys_examined: seen.len(),
                        docs_examined: fetched,
                        n_returned: out.len(),
                    };
                    return Some((out, counts));
                }
                // The order the walk read is not the canonical one: the
                // caller must sort in memory instead.
                WalkEnd::Incomplete => return None,
                // The cap stopped the walk: read on.
                WalkEnd::Stopped => {
                    cap = cap.saturating_mul(4).max(skip_n.saturating_add(1));
                }
            }
        }
    }

    pub fn find(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
    ) -> Vec<Document> {
        self.find_with_opts(filter, limit, skip, None, None, None)
    }

    /// Find with sort/projection and the query's collation. When `collation`
    /// is `Some`, matching and in-memory sorting are locale-aware: string
    /// comparisons go through the collator, the index-ordered top-N path is
    /// skipped, and only indexes whose collation equals the query's may
    /// narrow or order the result.
    pub fn find_with_opts(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Vec<Document> {
        self.find_with_opts_extras(
            filter,
            limit,
            skip,
            sort,
            projection,
            collation,
            &QueryExtras::default(),
        )
    }

    /// [`CollectionState::find_with_opts`] with the collection's full-text and
    /// geospatial predicates.
    #[allow(clippy::too_many_arguments)]
    pub fn find_with_opts_extras(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
    ) -> Vec<Document> {
        // A pure include/exclude projection lifts the kept paths off the
        // record bytes as each lane materializes, so a document the
        // projection trims never parses whole. A `$slice`/`$elemMatch`/
        // positional/`$meta` term keeps the parsed lane below.
        let parsed_proj = projection.map(parse_projection);
        let pure = parsed_proj
            .as_ref()
            .filter(|p| p.specials.is_empty() && !p.has_positional);
        let mut out = self.find_filtered(filter, limit, skip, sort, collation, extras, pure);
        if let Some(p) = projection {
            let metas = projection_metas(p);
            if metas.has_sort_key {
                let fields: Vec<String> = sort
                    .map(|s| s.keys().cloned().collect())
                    .unwrap_or_default();
                for doc in out.iter_mut() {
                    let key: Vec<Bson> = fields
                        .iter()
                        .map(|f| doc.get(f).cloned().unwrap_or(Bson::Null))
                        .collect();
                    doc.insert(SORT_KEY_FIELD, Bson::Array(key));
                }
            }
            if metas.has_index_key {
                if let Some(key) = self.meta_index_key(filter, sort, collation) {
                    for doc in out.iter_mut() {
                        let mut ik = Document::new();
                        for (field, _) in &key {
                            ik.insert(field.clone(), doc.get(field).cloned().unwrap_or(Bson::Null));
                        }
                        doc.insert(INDEX_KEY_FIELD, Bson::Document(ik));
                    }
                }
            }
            if pure.is_none() {
                out = project_docs_with_filter(out, p, filter);
            }
        }
        out
    }

    /// The index key document a find would have used, for `$meta: "indexKey"`.
    fn meta_index_key(
        &self,
        filter: Option<&Document>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Document> {
        if let Some(sort) = sort {
            if let Some(spec) = self.index_matching_sort(sort, collation) {
                return Some(spec.key_document());
            }
        }
        if collation.is_none() {
            if let Some(f) = filter {
                if let Some((name, key, _)) = self.plan_best(f, None) {
                    let _ = name;
                    return Some(key);
                }
            }
        }
        None
    }

    /// The byte lane for finds: `Some(arcs)` when the query is served
    /// without materializing a single match — the index-ordered walk, index
    /// candidates, or a plain collection scan, each handing back the record
    /// store's own arcs (mongod's FETCH stage passes `BSONObj`s straight to
    /// the reply). `None` sends the caller to the parsed lanes: collated
    /// queries, `$natural` order, in-memory sorts (the top-k keys are parsed
    /// values), text/geo predicates, anything the byte views don't cover.
    /// An absent limit means every match — the materialized lane's contract.
    pub(crate) fn find_arcs(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<Arc<crate::raw::StoredDoc>>> {
        if collation.is_some() {
            return None;
        }
        let natural = sort.and_then(|s| {
            (s.len() == 1 && s.contains_key("$natural"))
                .then(|| natural_dir_is_negative(s.get("$natural")))
        });
        if natural.is_some() {
            return None;
        }
        // Text and geo predicates plan against indexes and score parsed
        // documents — their lanes stay parsed.
        let extras = self.plan_extras(filter).ok()?;
        if extras.text.is_some() || extras.geo.is_some() {
            return None;
        }
        if sort.is_none() {
            if let Some(f) = filter {
                if let Some(arcs) = self.find_id_range_arcs(f, limit, skip) {
                    return Some(arcs);
                }
            }
        }
        let skip_count = skip_n(skip);
        let want = match limit {
            Some(l) if l > 0 => Some(l as usize),
            _ => None,
        };
        // 1) A sort an index can serve IS the walk (find_filtered's first
        // gate). A sort nothing serves orders the record handles by their
        // encoded keys — the cursor pages the ordered handles, so a no-limit
        // sort never materializes the whole result set before paging.
        if let Some(sort_doc) = sort {
            return match self.index_matching_sort(sort_doc, None) {
                Some(spec) => self
                    .find_via_ordered_index_arcs(filter, &spec, Some(sort_doc), limit, skip, None)
                    .map(|(arcs, _)| arcs),
                None => self.page_sorted_handles(filter, sort_doc, &extras, skip_count, want),
            };
        }
        // 2) The streaming range lane: a filter an index constrains,
        // without a sort, reads the index in its own order and fetches as
        // it goes — stopping once the page is full, so a range over 250k
        // keys that wants 10k documents reads 10k entries, not the whole
        // index (the candidates lane below enumerates every candidate
        // before the first document materializes). Same re-verify
        // contract: the matcher answers every fetch, so the result set is
        // the candidates lane's.
        if let Some(f) = filter {
            if let Some((_depth, spec)) = self.best_spec_depth(f, None) {
                if let Some((arcs, _)) =
                    self.find_via_ordered_index_arcs(Some(f), &spec, None, limit, skip, None)
                {
                    return Some(arcs);
                }
            }
        }
        // 3) Index candidates: every candidate is re-checked with the full
        // matcher, exactly like the parsed lane, but a match pushes the
        // record's arc instead of a clone.
        if let Some(f) = filter {
            if let Some(mut ids) = self.index_candidates(f, None) {
                let mut seen: HashSet<u64> = HashSet::new();
                ids.retain(|k| seen.insert(*k));
                let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
                let mut matched = 0usize;
                for rid in ids {
                    if crate::deadline::exceeded() {
                        break;
                    }
                    let Some(doc) = self.documents.get(&rid) else {
                        continue;
                    };
                    if !filter_matches_bytes(doc.as_bytes(), f, None) {
                        continue;
                    }
                    matched += 1;
                    if matched > skip_count {
                        out.push(doc.clone());
                        if let Some(w) = want {
                            if out.len() >= w {
                                break;
                            }
                        }
                    }
                }
                return Some(out);
            }
        }
        // 3) The plain collection scan, in record order.
        let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
        let mut skipped = 0usize;
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, None, &extras) {
                    continue;
                }
            }
            if skipped < skip_count {
                skipped += 1;
                continue;
            }
            out.push(doc.clone());
            if let Some(w) = want {
                if out.len() >= w {
                    break;
                }
            }
        }
        Some(out)
    }

    fn find_filtered(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
        proj: Option<&ParsedProjection>,
    ) -> Vec<Document> {
        // `{$natural: 1|-1}` orders by the insertion sequence (or its
        // reverse). No index can serve it, so it is resolved from sequence
        // numbers after filtering; the command layer rejects it combined
        // with other sort fields, like mongod.
        let natural = sort.and_then(|s| {
            if s.len() == 1 && s.contains_key("$natural") {
                Some(natural_dir_is_negative(s.get("$natural")))
            } else {
                None
            }
        });
        // The byte projector answers plain queries only: a `$natural` sort
        // keys off the record's `_id` (a projection may drop it), and
        // text/geo carry score fields beside the parsed document.
        let proj = if natural.is_some() || extras.text.is_some() || extras.geo.is_some() {
            None
        } else {
            proj
        };
        let sort = match natural {
            Some(_) => None,
            None => sort,
        };
        // `$near` orders the results by distance; a requested sort cannot
        // override it (mongod sorts a `$near` query by distance).
        let near = match &extras.geo {
            Some(plan) => matches!(plan.op, GeoOp::Near { .. }),
            None => false,
        };
        let coll = collation.map(|c| c.as_ref());
        // One collation normalization per query, not per document.
        let normalized;
        let filter = match (filter, coll) {
            (Some(f), Some(_)) => {
                normalized = collated_filter_form(f);
                Some(&normalized)
            }
            (f, _) => f,
        };
        // Index-ordered top-N: when the requested sort is exactly an index's
        // key pattern, the index walk IS the sort — stop at skip+limit
        // instead of materializing and sorting every match. A collated query
        // sorts in memory instead: the walk order is the index's collation,
        // and staying off the path keeps every collated sort in one place.
        // Full-text and geospatial predicates are not btree predicates, so
        // they never take the index paths.
        let plain = extras.text.is_none() && extras.geo.is_none();
        if collation.is_none() && plain {
            if let Some(sort) = sort {
                if let Some(spec) = self.index_matching_sort(sort, None) {
                    if let Some(ordered) =
                        self.find_via_ordered_index(filter, spec, sort, limit, skip, None, proj)
                    {
                        return ordered;
                    }
                }
            }
        }
        // The streaming range lane: a filter an index constrains, without a
        // sort, reads the index in its own order and fetches as it goes —
        // stopping once the page is full, so a range over 250k keys that
        // wants 10k documents reads 10k entries, not the whole index (the
        // candidates lane below enumerates every candidate before the first
        // document materializes). Same re-verify contract: the matcher
        // answers every fetch, so the result set is the candidates lane's.
        if plain && coll.is_none() && sort.is_none() && !near && natural.is_none() {
            if let Some(f) = filter {
                if let Some(arcs) = self.find_id_range_arcs(f, limit, skip) {
                    return arcs.iter().map(|a| materialize_stored(a, proj)).collect();
                }
                if let Some((_depth, spec)) = self.best_spec_depth(f, collation) {
                    if let Some((arcs, _)) =
                        self.find_via_ordered_index_arcs(filter, spec, None, limit, skip, None)
                    {
                        return arcs.iter().map(|a| materialize_stored(a, proj)).collect();
                    }
                }
            }
        }
        // Index fast path: candidate generation only. Every candidate is
        // re-checked with the full matcher so indexed and non-indexed results
        // are identical (arrays, missing fields, cross-type numbers).
        if plain {
            if let Some(f) = filter {
                if let Some(mut ids) = self.index_candidates(f, collation) {
                    // De-duplicate multikey/$in candidates.
                    let mut seen: HashSet<u64> = HashSet::new();
                    ids.retain(|k| seen.insert(*k));
                    let mut docs = Vec::with_capacity(ids.len());
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            break;
                        }
                        if let Some(doc) = self.documents.get(&rid) {
                            if filter_matches_bytes(doc.as_bytes(), f, coll) {
                                docs.push(materialize_stored(doc, proj));
                            }
                        }
                    }
                    if let Some(desc) = natural {
                        let ordered = natural_order(self, docs, desc);
                        return page_docs(ordered, limit, skip, None, coll);
                    }
                    return page_docs(docs, limit, skip, sort, coll);
                }
            }
        }
        // Collection scan. A `$text` query with postings touches only the
        // candidate documents (a superset of the matches; the matcher
        // re-checks each one) — the whole-collection tokenization ran per
        // query before. The scan rides the stored records: a candidate the
        // filter rejects (or a pure projection drops) never parses.
        let scan: Box<dyn Iterator<Item = &Arc<crate::raw::StoredDoc>> + '_> = match &extras.text {
            Some(plan) if plan.candidates.is_some() => {
                let cands = plan.candidates.as_ref().expect("candidates");
                Box::new(cands.iter().filter_map(|dk| {
                    self.id_index
                        .get(dk.as_slice())
                        .and_then(|rid| self.documents.get(rid))
                }))
            }
            _ => Box::new(self.documents.values()),
        };
        let sorting = sort.is_some() || natural.is_some() || near;
        let skip_n = skip_n(skip);
        let want = want_n(limit);
        // The byte-lane sort: a collection scan that sorts rides the stored
        // bytes — the filter matches raw, every candidate's sort keys encode
        // once, and only the returned page materializes. Collated, `$meta`,
        // `$near` and `$natural` sorts keep the parsed lane (the collator
        // orders strings; the score and the distance live beside the parsed
        // document).
        if plain && coll.is_none() && !near {
            if let Some(s) = sort {
                let meta_sort = s
                    .iter()
                    .any(|(_, d)| matches!(d, Bson::Document(m) if m.contains_key("$meta")));
                if !meta_sort {
                    if let Some(docs) =
                        self.find_sorted_bytes(filter, s, extras, skip_n, want, proj)
                    {
                        return docs;
                    }
                }
                // A `$meta` term or a record the byte reader could not
                // encode falls through.
            }
        }
        // Top-k: with a sort and a small limit only skip+limit documents can
        // be returned — keep the k best by the sort key instead of
        // materializing and sorting every match (mongod's top-k sort; the
        // audit's 8x full-sort gap). `$near` orders by distance and a huge
        // k is just the full sort, so both stay on the old path.
        let topk_limit = if sorting && !near && limit.map(|l| l > 0).unwrap_or(false) {
            let k = skip_n + want;
            (k <= 4096).then_some(k)
        } else {
            None
        };
        let dirs: Vec<bool> = sort
            .map(|s| {
                s.iter()
                    .map(|(_, dir)| {
                        !matches!(dir, Bson::Document(meta) if meta.contains_key("$meta"))
                            && match dir {
                                Bson::Int32(v) => *v < 0,
                                Bson::Int64(v) => *v < 0,
                                Bson::Double(v) => *v < 0.0,
                                _ => false,
                            }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut topk: Vec<(Vec<(bool, Bson)>, Document)> = Vec::new();
        let mut out = Vec::new();
        let mut skipped = 0usize;
        for doc in scan {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, coll, extras) {
                    continue;
                }
            }
            if !sorting {
                if skipped < skip_n {
                    skipped += 1;
                    continue;
                }
            }
            if let Some(k) = topk_limit {
                // Key the BORROWED document — a clone is paid only for the
                // k survivors, never for a document the heap evicts.
                let held = doc.parse();
                let score = extras.text.as_ref().map(|plan| score_for(plan, held));
                let key = topk_key(held, sort.expect("sorting"), coll, score);
                if topk.len() == k {
                    // Drop the LAST occurrence of the maximum: a stable sort
                    // would place it beyond the cut.
                    let mut worst = topk.len() - 1;
                    for i in (0..worst).rev() {
                        if topk_cmp(
                            coll,
                            &dirs,
                            (&topk[i].0, &topk[i].1),
                            (&topk[worst].0, &topk[worst].1),
                        ) == std::cmp::Ordering::Greater
                        {
                            worst = i;
                        }
                    }
                    let (wk, wd) = &topk[worst];
                    if topk_cmp(coll, &dirs, (&key, held), (wk, wd)) != std::cmp::Ordering::Less {
                        // Not better than the worst kept entry: dropped.
                        // ("Better" always sorts before it; ties keep the
                        // earlier document, like the stable sort.)
                        continue;
                    }
                    topk.remove(worst);
                }
                let mut owned = held.clone();
                if let Some(score) = score {
                    owned.insert(TEXT_SCORE_FIELD, Bson::Double(score));
                }
                topk.push((key, owned));
                continue;
            }
            out.push(materialize_stored(doc, proj));
            if !sorting && out.len() >= want {
                break;
            }
        }
        if topk_limit.is_some() {
            topk.sort_by(|a, b| topk_cmp(coll, &dirs, (&a.0, &a.1), (&b.0, &b.1)));
            let docs: Vec<Document> = topk.into_iter().map(|(_, d)| d).collect();
            return page_docs(docs, limit, skip, None, None);
        }
        // The text score travels with the document so the projection and the
        // sort can use it (`$meta: "textScore"`).
        if let Some(plan) = &extras.text {
            for doc in out.iter_mut() {
                let score = score_for(plan, doc);
                doc.insert(TEXT_SCORE_FIELD, Bson::Double(score));
            }
        }
        if near {
            if let Some(plan) = &extras.geo {
                out.sort_by(|a, b| {
                    let da = geo_distance(a, plan).unwrap_or(f64::INFINITY);
                    let db = geo_distance(b, plan).unwrap_or(f64::INFINITY);
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            return page_docs(out, limit, skip, None, coll);
        }
        if let Some(desc) = natural {
            let ordered = natural_order(self, out, desc);
            page_docs(ordered, limit, skip, None, coll)
        } else if sort.is_some() {
            page_docs(out, limit, skip, sort, coll)
        } else {
            out
        }
    }

    /// Return all matching documents without the find batch cap (aggregation).
    pub fn find_all(
        &self,
        filter: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Vec<Document> {
        self.find_all_extras(filter, collation, &QueryExtras::default())
    }

    /// [`CollectionState::find_all`] with the collection's full-text and
    /// geospatial predicates.
    pub fn find_all_extras(
        &self,
        filter: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
    ) -> Vec<Document> {
        // The no-limit find path shares `find_filtered`'s indexed fast
        // path — an equality query rides the best index (a hashed index's
        // empty bounds then return nothing, exactly like mongod) — but it
        // is NOT capped at one batch: aggregation sources and distinct read
        // everything. Only text/geo queries keep the full scan.
        if extras.text.is_none() && extras.geo.is_none() {
            if let Some(f) = filter {
                if let Some(mut ids) = self.index_candidates(f, collation) {
                    let mut seen: HashSet<u64> = HashSet::new();
                    ids.retain(|k| seen.insert(*k));
                    let coll = collation.map(|c| c.as_ref());
                    let mut out = Vec::with_capacity(ids.len());
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            break;
                        }
                        if let Some(doc) = self.documents.get(&rid) {
                            if filter_matches_extras_bytes(doc.as_bytes(), f, coll, extras) {
                                out.push(doc.parse().clone());
                            }
                        }
                    }
                    return out;
                }
            }
        }
        let coll = collation.map(|c| c.as_ref());
        let normalized;
        let filter = match (filter, coll) {
            (Some(f), Some(_)) => {
                normalized = collated_filter_form(f);
                Some(&normalized)
            }
            (f, _) => f,
        };
        let mut out = Vec::new();
        let scan: Box<dyn Iterator<Item = &Document> + '_> = match &extras.text {
            Some(plan) if plan.candidates.is_some() => {
                let cands = plan.candidates.as_ref().expect("candidates");
                Box::new(cands.iter().filter_map(|dk| self.get_by_dk(dk)))
            }
            _ => Box::new(self.documents.values().map(|d| d.parse())),
        };
        for doc in scan {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras(doc, f, coll, extras) {
                    continue;
                }
            }
            out.push(doc.clone());
        }
        if let Some(plan) = &extras.text {
            for doc in out.iter_mut() {
                let score = score_for(plan, doc);
                doc.insert(TEXT_SCORE_FIELD, Bson::Double(score));
            }
        }
        out
    }

    /// The no-limit sorted scan over stored bytes: every match as a record
    /// handle, ordered by the encoded sort keys — the caller materializes
    /// (and pages) afterwards. `None` falls back to the parsed lane (a
    /// `$meta` term the encoded keys cannot carry, or a value the byte
    /// reader could not encode). Collation-free by construction, like
    /// [`Self::find_sorted_bytes`].
    pub(crate) fn scan_sorted_bytes(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        extras: &QueryExtras,
    ) -> Option<Vec<std::sync::Arc<crate::raw::StoredDoc>>> {
        let dirs: std::sync::Arc<[bool]> = sort
            .iter()
            .map(|(_, dir)| match dir {
                Bson::Int32(v) => Some(*v < 0),
                Bson::Int64(v) => Some(*v < 0),
                Bson::Double(v) => Some(*v < 0.0),
                _ => None, // a `$meta` term: the score lives beside the parsed document
            })
            .collect::<Option<Vec<bool>>>()?
            .into();
        let mut all: Vec<TopKEntry> = Vec::new();
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, None, extras) {
                    continue;
                }
            }
            let keys = sort_keys_bytes(doc.as_bytes(), sort, &dirs)?;
            all.push(TopKEntry {
                keys,
                doc: doc.clone(),
                seq: 0,
                dirs: dirs.clone(),
            });
        }
        all.sort();
        Some(all.into_iter().map(|e| e.doc).collect())
    }

    /// The collection scan's sort, as ordered record handles: candidates
    /// filtered raw, keyed once, and — when the caller wants a small page —
    /// a top-k of handles kept (keeping one is an `Arc` bump; the survivors
    /// are the only candidates a page can still name). A page past the top-k
    /// cut orders every match and trims afterwards, and the streaming cursor
    /// drains the ordered handles without a parse, so a no-limit sort never
    /// materializes the whole result set before paging. `None` falls back to
    /// the parsed lane, for a `$meta` term (the score lives beside the parsed
    /// document) or a value the byte reader could not encode.
    ///
    /// Collation-free by construction, like [`Self::find_sorted_bytes`].
    fn page_sorted_handles(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        extras: &QueryExtras,
        skip_count: usize,
        want: Option<usize>,
    ) -> Option<Vec<Arc<crate::raw::StoredDoc>>> {
        // Every sort value must be a plain direction: anything else (a
        // `$meta` term above all) stays on the parsed lane.
        let dirs: std::sync::Arc<[bool]> = sort
            .iter()
            .map(|(_, dir)| match dir {
                Bson::Int32(v) => Some(*v < 0),
                Bson::Int64(v) => Some(*v < 0),
                Bson::Double(v) => Some(*v < 0.0),
                _ => None,
            })
            .collect::<Option<Vec<bool>>>()?
            .into();
        let topk = want.map(|w| skip_count + w).filter(|k| *k <= 4096);
        let mut heap: std::collections::BinaryHeap<TopKEntry> = std::collections::BinaryHeap::new();
        let mut all: Vec<TopKEntry> = Vec::new();
        let mut seq: u64 = 0;
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, None, extras) {
                    continue;
                }
            }
            let keys = sort_keys_bytes(doc.as_bytes(), sort, &dirs)?;
            let entry = TopKEntry {
                keys,
                doc: doc.clone(),
                seq,
                dirs: dirs.clone(),
            };
            seq += 1;
            if let Some(k) = topk {
                if heap.len() == k {
                    // The root is the worst kept entry — the one a stable
                    // sort would place last (largest in sort order, and
                    // among equals the latest inserted). Anything that does
                    // not strictly beat it is dropped, so ties keep the
                    // earlier document, like the stable sort.
                    let worse = entry.cmp(heap.peek().expect("full"));
                    if worse != std::cmp::Ordering::Less {
                        continue;
                    }
                    heap.pop();
                }
                heap.push(entry);
            } else {
                all.push(entry);
            }
        }
        let mut ordered = if topk.is_some() {
            // Ascending in sort order, ties in insertion order — the
            // stable sort's output, straight out of the heap.
            heap.into_sorted_vec()
        } else {
            all.sort();
            all
        };
        Some(
            ordered
                .drain(..)
                .skip(skip_count)
                .take(want.unwrap_or(usize::MAX))
                .map(|e| e.doc)
                .collect(),
        )
    }

    /// The collection scan's sort, over stored bytes: candidates filtered
    /// raw, keyed once, ordered by the encoded keys — and only the returned
    /// page materialized, so a document the sort drops never becomes a
    /// `Document` at all. With a bounded limit the scan keeps a top-k of
    /// record handles (keeping one is an `Arc` bump; the survivors are the
    /// only parses). `None` falls back to the parsed lane, for a value the
    /// byte reader could not encode.
    ///
    /// Collation-free by construction (the collator orders strings the
    /// encoded keys cannot): the caller routes collated, `$meta`, `$near`
    /// and `$natural` sorts to the parsed lane.
    fn find_sorted_bytes(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        extras: &QueryExtras,
        skip_count: usize,
        want: usize,
        proj: Option<&ParsedProjection>,
    ) -> Option<Vec<Document>> {
        let dirs: std::sync::Arc<[bool]> = sort
            .iter()
            .map(|(_, dir)| match dir {
                Bson::Int32(v) => *v < 0,
                Bson::Int64(v) => *v < 0,
                Bson::Double(v) => *v < 0.0,
                _ => false,
            })
            .collect();
        let topk = (skip_count + want <= 4096).then_some(skip_count + want);
        let mut heap: std::collections::BinaryHeap<TopKEntry> = std::collections::BinaryHeap::new();
        let mut all: Vec<TopKEntry> = Vec::new();
        let mut seq: u64 = 0;
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, None, extras) {
                    continue;
                }
            }
            let keys = sort_keys_bytes(doc.as_bytes(), sort, &dirs)?;
            let entry = TopKEntry {
                keys,
                doc: doc.clone(),
                seq,
                dirs: dirs.clone(),
            };
            seq += 1;
            if let Some(k) = topk {
                if heap.len() == k {
                    // The root is the worst kept entry — the one a stable
                    // sort would place last (largest in sort order, and
                    // among equals the latest inserted). Anything that does
                    // not strictly beat it is dropped, so ties keep the
                    // earlier document, like the stable sort.
                    let worse = entry.cmp(heap.peek().expect("full"));
                    if worse != std::cmp::Ordering::Less {
                        continue;
                    }
                    heap.pop();
                }
                heap.push(entry);
            } else {
                all.push(entry);
            }
        }
        let mut ordered = if topk.is_some() {
            // Ascending in sort order, ties in insertion order — the
            // stable sort's output, straight out of the heap.
            heap.into_sorted_vec()
        } else {
            all.sort();
            all
        };
        ordered.shrink_to_fit();
        Some(
            ordered
                .into_iter()
                .skip(skip_count)
                .take(want)
                .map(|e| materialize_stored(&e.doc, proj))
                .collect(),
        )
    }

    /// mongod's COUNT_SCAN: the number of documents matching `filter` when
    /// one index's leading components fully cover it, or `None` when no
    /// index gives an entry-exact answer.
    ///
    /// Exactness contract — tighter than the find planner's, because a count
    /// cannot re-check candidates with the matcher without paying the very
    /// cost the scan avoids:
    /// - every filter field resolves to a count-safe constraint (scalar
    ///   equality, `$in` or a type-bracketed range — see
    ///   [`Self::count_constraint`]);
    /// - no filter field is left unconstrained, or a document could match
    ///   the remainder without sitting under the prefix;
    /// - sparse, partial, collated, hashed, wildcard, geo and text indexes
    ///   stay off the path: their entry sets answer a narrower question
    ///   than the filter asks (a sparse compound index drops documents
    ///   missing an unconstrained component; a partial index drops
    ///   non-matching ones);
    /// - a multikey index deduplicates entries per record id (mongod's
    ///   COUNT_SCAN RecordId dedupe); a clean index trusts one entry per
    ///   document;
    /// - range constraints stand down once the index ever held a
    ///   fallback-encoded key (raw BSON bytes that can start with any byte).
    fn count_via_index(&self, filter: &Document) -> Option<usize> {
        // The implicit `_id_` index — the store itself. Never multikey
        // (mongod rejects an array `_id`); ranges stand down once a
        // fallback-encoded `_id` entered the store.
        if filter.len() == 1 {
            if let Some(predicate) = filter.get("_id") {
                if let Some(constraint) = Self::count_constraint(predicate) {
                    match constraint {
                        ComponentConstraint::Exact(key) => {
                            return Some(usize::from(self.id_index.contains_key(key.as_slice())));
                        }
                        ComponentConstraint::OneOf(keys) => {
                            return Some(
                                keys.iter()
                                    .filter(|k| self.id_index.contains_key(k.as_slice()))
                                    .count(),
                            );
                        }
                        ComponentConstraint::Range { lower, upper } => {
                            if self.id_keys_simple {
                                let lo: Bound<&[u8]> = bound_ref(&lower);
                                let hi: Bound<&[u8]> = bound_ref(&upper);
                                return Some(self.id_index.range::<_, [u8]>((lo, hi)).count());
                            }
                        }
                    }
                }
            }
        }
        let mut best: Option<(usize, usize)> = None;
        for spec in self.index_specs.values() {
            if self.incomplete_indexes.contains_key(&spec.name)
                || spec.hidden
                || spec.collation.is_some()
                || spec.sparse
                || spec.partial_filter.is_some()
                || spec.wildcard_prefix.is_some()
                || spec.geo.is_some()
                || spec.text.is_some()
                || spec.hashed_field.is_some()
            {
                continue;
            }
            let Some(entry) = self.indexes.get(&spec.name) else {
                continue;
            };
            let mut constraints: Vec<ComponentConstraint> = Vec::new();
            for (field, _) in &spec.fields {
                let Some(predicate) = filter.get(field) else {
                    break;
                };
                let Some(constraint) = Self::count_constraint(predicate) else {
                    break;
                };
                constraints.push(constraint);
            }
            // Full coverage: every filter field must be a constrained
            // component, or a document could match the unconstrained
            // remainder without sitting under the prefix.
            if constraints.is_empty() || constraints.len() != filter.len() {
                continue;
            }
            if constraints
                .iter()
                .any(|c| matches!(c, ComponentConstraint::Range { .. }))
                && spec.fallback_keys
            {
                continue;
            }
            let n = if spec.multikey {
                // Repeated entries need the per-record-id dedupe, and dedupe
                // needs to see every id: materialize (mongod's COUNT_SCAN
                // RecordId dedupe), but never fetch a document.
                let ids = match entry {
                    IndexEntry::Tree(tree) => walk_index(tree, &constraints),
                    IndexEntry::Flat(map) => walk_flat_index(map, &constraints),
                };
                let mut seen: HashSet<u64> = HashSet::with_capacity(ids.len());
                ids.iter().filter(|k| seen.insert(**k)).count()
            } else {
                match entry {
                    IndexEntry::Tree(tree) => count_entries_at(tree, &constraints),
                    IndexEntry::Flat(map) => count_entries_flat(map, &constraints),
                }
            };
            if best
                .as_ref()
                .map(|(d, _)| constraints.len() > *d)
                .unwrap_or(true)
            {
                best = Some((constraints.len(), n));
            }
        }
        best.map(|(_, n)| n)
    }

    /// The COUNT_SCAN constraint for one filter predicate, or `None` when
    /// entry semantics could differ from matcher semantics.
    ///
    /// Exact shapes:
    /// - bare scalar equality — numeric (all numeric types encode to one
    ///   order-preserving key, cross-type equal), string, ObjectId, boolean,
    ///   date — in bare or `$eq` form;
    /// - `$in` over such scalars (keys deduplicated: equal values of
    ///   different numeric types encode identically);
    /// - `$gt`/`$gte`/`$lt`/`$lte` (and a mix, ANDed like the matcher) over
    ///   numeric/string/ObjectId/boolean/date bounds, byte-bracketed to the
    ///   bound's type tag so no other type leaks in — mongod's type
    ///   bracketing.
    ///
    /// `$exists`, null (a missing field and an explicit null are different
    /// questions through entries and the matcher), arrays and documents
    /// (whole-array/document equality has no entry), `$ne`/`$nin`, `$not`,
    /// regexes and type operators all return `None`, and the count falls
    /// back to candidates plus the matcher.
    fn count_constraint(predicate: &Bson) -> Option<ComponentConstraint> {
        fn count_scalar(v: &Bson) -> bool {
            matches!(
                v,
                Bson::Int32(_)
                    | Bson::Int64(_)
                    | Bson::Double(_)
                    | Bson::Decimal128(_)
                    | Bson::String(_)
                    | Bson::ObjectId(_)
                    | Bson::Boolean(_)
                    | Bson::DateTime(_)
            )
        }
        // The tag a range bound brackets to. NaN and Decimal128 bounds stay
        // off ranges (a NaN bound matches nothing in the matcher but would
        // bracket every numeric here; decimal NaN is not worth detecting).
        fn range_tag(v: &Bson) -> Option<u8> {
            match v {
                Bson::Double(d) if d.is_nan() => None,
                Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) => {
                    Some(crate::document::TAG_NUMBER)
                }
                Bson::String(_) => Some(crate::document::TAG_STRING),
                Bson::ObjectId(_) => Some(crate::document::TAG_OBJECT_ID),
                Bson::Boolean(_) => Some(crate::document::TAG_BOOLEAN),
                Bson::DateTime(_) => Some(crate::document::TAG_DATE),
                _ => None,
            }
        }
        match predicate {
            Bson::Document(d) => {
                if d.len() == 1 && d.contains_key("$in") {
                    let Some(Bson::Array(items)) = d.get("$in") else {
                        return None;
                    };
                    let mut keys: Vec<Vec<u8>> = items
                        .iter()
                        .filter(|v| count_scalar(v))
                        .map(crate::document::encoded_key)
                        .collect();
                    if keys.len() != items.len() {
                        return None;
                    }
                    keys.sort();
                    keys.dedup();
                    return Some(ComponentConstraint::OneOf(keys));
                }
                if !d.is_empty() && d.iter().all(|(k, _)| k.starts_with('$')) {
                    let mut lo: Option<(Vec<u8>, bool)> = None; // (key, inclusive)
                    let mut hi: Option<(Vec<u8>, bool)> = None;
                    let mut tag: Option<u8> = None;
                    for (op, v) in d.iter() {
                        match op.as_str() {
                            "$eq" => {
                                // Equality ANDed with anything else would
                                // need an intersection; the plain form is exact.
                                if d.len() == 1 && count_scalar(v) {
                                    return Some(ComponentConstraint::Exact(
                                        crate::document::encoded_key(v),
                                    ));
                                }
                                return None;
                            }
                            "$gt" | "$gte" | "$lt" | "$lte" => {
                                let t = range_tag(v)?;
                                // Bounds of different types AND to an empty
                                // match in the matcher (type bracketing);
                                // fall back rather than reason about it.
                                if let Some(prev) = tag {
                                    if prev != t {
                                        return None;
                                    }
                                } else {
                                    tag = Some(t);
                                }
                                let key = crate::document::encoded_key(v);
                                let inclusive = matches!(op.as_str(), "$gte" | "$lte");
                                let bound = (key, inclusive);
                                if matches!(op.as_str(), "$gt" | "$gte") {
                                    // Tighter lower = larger key; a tie is
                                    // won by Excluded.
                                    lo = Some(match lo {
                                        Some((k, inc)) if k > bound.0 || (k == bound.0 && inc) => {
                                            (k, inc)
                                        }
                                        _ => bound,
                                    });
                                } else {
                                    // Tighter upper = smaller key; a tie is
                                    // won by Excluded.
                                    hi = Some(match hi {
                                        Some((k, inc)) if k < bound.0 || (k == bound.0 && !inc) => {
                                            (k, inc)
                                        }
                                        _ => bound,
                                    });
                                }
                            }
                            _ => return None,
                        }
                    }
                    let tag = tag?;
                    // Any key of this tag sorts before `vec![tag + 1]` and
                    // after `vec![tag]`, so the tag itself brackets the
                    // unbounded side.
                    let lower = match lo {
                        Some((k, true)) => Bound::Included(k),
                        Some((k, false)) => Bound::Excluded(k),
                        None => Bound::Included(vec![tag]),
                    };
                    let upper = match hi {
                        Some((k, true)) => Bound::Included(k),
                        Some((k, false)) => Bound::Excluded(k),
                        None => Bound::Excluded(vec![tag + 1]),
                    };
                    return Some(ComponentConstraint::Range { lower, upper });
                }
                None
            }
            v if count_scalar(v) => {
                Some(ComponentConstraint::Exact(crate::document::encoded_key(v)))
            }
            _ => None,
        }
    }

    /// One candidate value of a distinct scan: under a collation, strings the
    /// collator considers equal merge into one entry (compared against the
    /// entries kept so far); numerics bucket by their encoded f64 window —
    /// mongod's SBE value-hash shape — with an exact comparison against the
    /// bucket's representatives (equal numbers share the window; different
    /// numbers that share one — a decimal against its double — are kept apart);
    /// everything else dedupes by encoded key.
    fn push_distinct(
        item: &Bson,
        coll: Option<&MongodCollator>,
        seen: &mut Vec<Bson>,
        seen_keys: &mut HashSet<Vec<u8>>,
        numeric_reps: &mut std::collections::HashMap<u64, Vec<Bson>>,
    ) {
        // A collection scan's distinct folds undefined into null (probed
        // 8.3.9: distinct over a field holding `undefined` yields null),
        // while the INDEXED distinct keeps undefined and null apart — the
        // index holds them under two different keys.
        let folded;
        let item = if matches!(item, Bson::Undefined) {
            folded = Bson::Null;
            &folded
        } else {
            item
        };
        if let (Some(c), Bson::String(s)) = (coll, item) {
            let dup = seen.iter().any(|prev| match prev {
                Bson::String(p) => c.compare_strs(p, s) == std::cmp::Ordering::Equal,
                _ => false,
            });
            if !dup {
                seen.push(item.clone());
            }
            return;
        }
        if matches!(
            item,
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
        ) {
            let bucket = crate::document::numeric_window(item);
            match numeric_reps.entry(bucket) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(vec![item.clone()]);
                    seen.push(item.clone());
                }
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    let reps = e.get_mut();
                    if reps.iter().any(|rep| {
                        // Same-representation duplicates (the overwhelmingly
                        // common shape) short-circuit; cross-type equal values
                        // fall to the exact numeric comparison.
                        rep == item
                            || crate::document::cmp_values(rep, item)
                                == Some(std::cmp::Ordering::Equal)
                    }) {
                        return;
                    }
                    reps.push(item.clone());
                    seen.push(item.clone());
                }
            }
            return;
        }
        if seen_keys.insert(crate::document::encoded_key(item)) {
            seen.push(item.clone());
        }
    }

    /// mongod's distinct stage over a collection scan: documents stream
    /// through the value extractor WITHOUT being copied — only the distinct
    /// values themselves are allocated. (The engine used to fetch a cloned
    /// `Vec<Document>` of every match first: 500k document clones before the
    /// first value was looked at.)
    ///
    /// The extractor reads the RAW document: mongod's distinct stage pulls
    /// the value out of the stored bytes, so a document is never
    /// materialized to read one field out of it.
    ///
    /// Arrays resolve per element (distinct on an array field yields its
    /// elements), dedupe is by encoded key, and under a collation strings the
    /// collator considers equal merge into one entry — the same semantics the
    /// engine's fetch-then-dedupe path had. `want_reads` collects the
    /// document ids seen, for transactional read tracking.
    pub fn distinct_scan_borrowed(
        &self,
        key: &str,
        filter: Option<&Document>,
        coll: Option<&MongodCollator>,
        extras: &QueryExtras,
        want_reads: bool,
    ) -> (Vec<Bson>, Vec<u64>) {
        let mut seen_keys: HashSet<Vec<u8>> = HashSet::new();
        let mut numeric_reps: std::collections::HashMap<u64, Vec<Bson>> =
            std::collections::HashMap::new();
        let mut seen: Vec<Bson> = Vec::new();
        let mut reads: Vec<u64> = Vec::new();
        // A top-level key resolves straight off the document — no per-doc
        // frontier Vec the dotted-path walker builds.
        let top_level = !key.contains('.');
        // The values of one document, read out of the stored bytes.
        let mut buf: Vec<Bson> = Vec::new();
        for (rid, doc) in self.documents.iter() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, coll, extras) {
                    continue;
                }
            }
            if want_reads {
                reads.push(*rid);
            }
            // The value is read out of the stored bytes: a top-level field
            // is one element scan, a dotted path resolves the same way the
            // parsed path does — the byte view and the parsed view agree
            // (the `raw_equiv` contract).
            buf.clear();
            let mut unreadable = false;
            if top_level {
                if let Some(el) = doc.get(key) {
                    match el.to_bson() {
                        Some(v) => buf.push(v),
                        None => unreadable = true,
                    }
                }
            } else {
                for el in crate::raw::get_path_values_raw(doc.as_bytes(), key) {
                    match el.to_bson() {
                        Some(v) => buf.push(v),
                        None => {
                            unreadable = true;
                            break;
                        }
                    }
                }
            }
            // A shape the byte decoder refuses falls back to the parsed
            // document — the same value, read the other way.
            if unreadable {
                buf.clear();
                buf.extend(get_path_values(doc.parse(), key).into_iter().cloned());
            }
            let values: &[Bson] = &buf;
            for v in values {
                match v {
                    Bson::Array(items) => {
                        // Elements borrow the array; the empty-array case
                        // contributes nothing (as the fetch path did).
                        for item in items.iter() {
                            Self::push_distinct(
                                item,
                                coll,
                                &mut seen,
                                &mut seen_keys,
                                &mut numeric_reps,
                            );
                        }
                    }
                    other => Self::push_distinct(
                        other,
                        coll,
                        &mut seen,
                        &mut seen_keys,
                        &mut numeric_reps,
                    ),
                }
            }
        }
        seen.sort_by(|a, b| cmp_values_collated(coll, a, b));
        (seen, reads)
    }

    pub fn count_matching(
        &self,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> usize {
        self.count_matching_extras(filter, skip, limit, collation, &QueryExtras::default())
    }

    /// [`CollectionState::count_matching`] with the collection's full-text and
    /// geospatial predicates.
    pub fn count_matching_extras(
        &self,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
    ) -> usize {
        let coll = collation.map(|c| c.as_ref());
        let normalized;
        let filter = match (filter, coll) {
            (Some(f), Some(_)) => {
                normalized = collated_filter_form(f);
                Some(&normalized)
            }
            (f, _) => f,
        };
        let skip_n = skip_n(skip);
        let want = want_count(limit);
        // mongod's COUNT_SCAN: a filter fully covered by one index's leading
        // components counts INDEX entries — no document fetches, no matcher
        // (the COUNT_SCAN stage of `count`). Entry semantics equal matcher
        // semantics only for the predicate shapes [`Self::count_constraint`]
        // accepts; a multikey index's repeated entries deduplicate per
        // record id.
        if collation.is_none() && extras.text.is_none() && extras.geo.is_none() {
            if let Some(f) = filter {
                if let Some(n) = self.count_via_index(f) {
                    let n = n.saturating_sub(skip_n);
                    return want.map_or(n, |l| n.min(l));
                }
            }
        }
        let mut count = 0usize;
        let mut skipped = 0usize;
        // Same candidate set as find; verify with the matcher so `$ne`, arrays
        // and multikey buckets cannot inflate or deflate the count.
        if extras.text.is_none() && extras.geo.is_none() {
            if let Some(f) = filter {
                if let Some(ids) = self.index_candidates(f, collation) {
                    let mut seen: HashSet<u64> = HashSet::new();
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            return count;
                        }
                        if !seen.insert(rid) {
                            continue;
                        }
                        let Some(doc) = self.documents.get(&rid) else {
                            continue;
                        };
                        if !filter_matches_bytes(doc.as_bytes(), f, coll) {
                            continue;
                        }
                        if skipped < skip_n {
                            skipped += 1;
                            continue;
                        }
                        count += 1;
                        if let Some(l) = want {
                            if count >= l {
                                return count;
                            }
                        }
                    }
                    return count;
                }
            }
        }
        let scan: Box<dyn Iterator<Item = &Document> + '_> = match &extras.text {
            Some(plan) if plan.candidates.is_some() => {
                let cands = plan.candidates.as_ref().expect("candidates");
                Box::new(cands.iter().filter_map(|dk| self.get_by_dk(dk)))
            }
            _ => Box::new(self.documents.values().map(|d| d.parse())),
        };
        for doc in scan {
            if crate::deadline::exceeded() {
                return count;
            }
            if let Some(f) = filter {
                if !filter_matches_extras(doc, f, coll, extras) {
                    continue;
                }
            }
            if skipped < skip_n {
                skipped += 1;
                continue;
            }
            count += 1;
            if let Some(l) = want {
                if count >= l {
                    break;
                }
            }
        }
        count
    }

    /// Record id + document, in RecordId (insertion) order.
    pub fn iter(&self) -> impl Iterator<Item = (u64, &Document)> {
        self.documents.iter().map(|(rid, d)| (*rid, d.parse()))
    }

    pub fn values(&self) -> impl Iterator<Item = &Document> {
        self.documents.values().map(|d| d.parse())
    }
}

fn skip_n(skip: Option<i64>) -> usize {
    skip.unwrap_or(0).clamp(0, 1_000_000) as usize
}

/// Mongo `limit: 0` and negative limits mean "no limit"; the transport still
/// caps a single find batch (see `MAX_BATCH`).
fn want_n(limit: Option<i64>) -> usize {
    const MAX_BATCH: usize = 10_000;
    match limit {
        Some(l) if l > 0 => (l as usize).min(MAX_BATCH),
        _ => MAX_BATCH,
    }
}

fn want_count(limit: Option<i64>) -> Option<usize> {
    match limit {
        Some(l) if l > 0 => Some(l as usize),
        _ => None,
    }
}

/// The composite sort key of one document for a top-k sort: one component
/// per sort field, in field order (a multi-pass stable sort over fields IS
/// the lexicographic order over these components). A `$meta: "textScore"`
/// field contributes the NEGATED score so the ascending comparison yields
/// mongod's descending score order.
fn topk_key(
    doc: &Document,
    sort: &Document,
    coll: Option<&MongodCollator>,
    score: Option<f64>,
) -> Vec<(bool, Bson)> {
    sort.iter()
        .map(|(field, dir)| {
            if let Bson::Document(meta) = dir {
                if meta.contains_key("$meta") {
                    // The score is computed once per scanned document; the
                    // stored field only exists on the kept clones.
                    return (
                        false,
                        Bson::Double(-score.unwrap_or_else(|| text_score_of(doc))),
                    );
                }
            }
            let desc = match dir {
                Bson::Int32(v) => *v < 0,
                Bson::Int64(v) => *v < 0,
                Bson::Double(v) => *v < 0.0,
                _ => false,
            };
            let (empty, value) = sort_key(doc, field, desc, coll).parts();
            (empty, value.clone())
        })
        .collect()
}

/// Compare two top-k entries by their key vectors: per field the same
/// comparison the in-memory sort applies, with the desc fields reversed.
fn topk_cmp(
    coll: Option<&MongodCollator>,
    dirs: &[bool],
    a: (&[(bool, Bson)], &Document),
    b: (&[(bool, Bson)], &Document),
) -> std::cmp::Ordering {
    for ((ka, kb), &desc) in a.0.iter().zip(b.0.iter()).zip(dirs) {
        let mut ord = cmp_sort_parts(coll, (ka.0, &ka.1), (kb.0, &kb.1));
        if desc {
            ord = ord.reverse();
        }
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

/// Sort, then skip, then limit — once. Used by every find path.
fn page_docs(
    docs: Vec<Document>,
    limit: Option<i64>,
    skip: Option<i64>,
    sort: Option<&Document>,
    coll: Option<&MongodCollator>,
) -> Vec<Document> {
    let sorted = apply_sort_collated(docs, sort, coll);
    let skip_n = skip_n(skip);
    match limit {
        Some(l) if l > 0 => sorted.into_iter().skip(skip_n).take(l as usize).collect(),
        _ => sorted.into_iter().skip(skip_n).collect(),
    }
}

/// The query collation's ordering over two values: strings compare through
/// the collator, everything else through the canonical total order (and
/// `None` collation is the plain byte order).
pub fn cmp_values_collated(
    coll: Option<&MongodCollator>,
    a: &Bson,
    b: &Bson,
) -> std::cmp::Ordering {
    match (a, b, coll) {
        (Bson::String(x), Bson::String(y), Some(c)) => c.compare_strs(x, y),
        _ => cmp_values_total(a, b),
    }
}

/// The full filter check for one candidate document, honoring the query
/// collation: collated queries match through `matches_collated`, simple
/// queries keep the plain matcher.
fn filter_matches(doc: &Document, filter: &Document, coll: Option<&MongodCollator>) -> bool {
    match coll {
        Some(c) => matches_collated(doc, filter, Some(c)),
        None => matches(doc, filter),
    }
}

/// The same filter check, over a stored record's bytes.
///
/// mongod's matcher reads the stored record — the `BSONObj` the scan hands
/// it — and never builds a document object graph to answer a predicate.
/// The byte matcher answers the same predicates over the same bytes, and
/// falls back to the parsed matcher for the few that need the whole
/// document at once.
///
/// A scan that filters therefore materializes only the documents it
/// returns: the ones the filter rejects never become a `Document` at all.
fn filter_matches_bytes(bytes: &[u8], filter: &Document, coll: Option<&MongodCollator>) -> bool {
    match coll {
        Some(c) => crate::document::matches_raw_collated(bytes, filter, Some(c)),
        None => crate::document::matches_raw(bytes, filter),
    }
}

/// A mongod-shaped query-planning failure: the code and message the server
/// reports when a query cannot be served (a missing text index, a missing
/// geospatial index, a malformed `$text`/`$near` clause).
#[derive(Clone, Debug)]
pub struct PlanError {
    pub code: i32,
    pub message: String,
}

impl PlanError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        PlanError {
            code,
            message: message.into(),
        }
    }
}

/// The geospatial predicate of a query, bound to the collection's indexes.
#[derive(Clone, Debug)]
pub struct GeoPlan {
    /// The index type that decides the distance unit and the geometry
    /// semantics (planar for `2d`, spherical for `2dsphere`).
    pub index_type: GeoIndexType,
    /// The indexed field the predicate reads.
    pub field: String,
    pub op: GeoOp,
}

/// A geospatial query operator.
#[derive(Clone, Debug)]
pub enum GeoOp {
    /// `$near` / `$nearSphere`: matches within the distance bounds and sorts
    /// the results by increasing distance.
    Near {
        shape: GeoShape,
        min_distance: Option<f64>,
        max_distance: Option<f64>,
        /// True for `$nearSphere` (great-circle distance).
        spherical: bool,
        /// True when the query point was a legacy coordinate pair, which
        /// only a `2d` index serves (mongod's plan rule).
        legacy: bool,
    },
    /// `$geoWithin`.
    Within(GeoShape),
    /// `$geoIntersects`.
    Intersects(GeoShape),
}

/// The full-text predicate of a query, bound to the collection's text index.
#[derive(Clone, Debug)]
pub struct TextPlan {
    pub spec: TextIndexSpec,
    pub query: TextQuery,
    /// The encoded `_id`s a `$text` query may match, from the text index's
    /// inverted postings — a SUPERSET of the matches (the matcher re-checks
    /// every candidate). The postings stay keyed by encoded `_id` (they are
    /// read through `score_for`/`filter_matches_extras`, which hold only the
    /// document); every OTHER structure keys by record id.
    /// `None` when the postings cannot narrow the scan
    /// (no postings for this index, or a case/diacritic-sensitive query:
    /// the postings are built with mongod's insensitive scoring options).
    pub candidates: Option<std::collections::HashSet<Vec<u8>>>,
    /// The term postings when the query is PHRASE-LESS and insensitive:
    /// presence and negation are then fully decided by the candidate set,
    /// so the candidates ARE the matches and the score comes from the
    /// postings — no per-document tokenization at all.
    pub scoring: Option<OrdMap<String, OrdMap<Vec<u8>, f64>>>,
}

/// The query predicates that need the collection's indexes: full-text search
/// and geospatial operators. The plain matcher cannot evaluate them (they
/// need an index type and an index configuration), so they are planned once
/// per query and carried through the scan.
#[derive(Clone, Debug, Default)]
pub struct QueryExtras {
    pub text: Option<TextPlan>,
    pub geo: Option<GeoPlan>,
}

/// The reserved document field that carries a document's text score from the
/// match stage to the projection and sort stages. It never reaches the
/// client: the server strips it before answering.
pub const TEXT_SCORE_FIELD: &str = "$__mgx_text_score";

/// Reserved fields carrying `$meta: "sortKey"` / `$meta: "indexKey"` from the
/// find stage to the projection stage. Stripped before the client sees them.
pub const SORT_KEY_FIELD: &str = "$__mgx_sort_key";
pub const INDEX_KEY_FIELD: &str = "$__mgx_index_key";

#[derive(Default)]
struct ProjectionMetas {
    has_sort_key: bool,
    has_index_key: bool,
}

fn projection_metas(proj: &Document) -> ProjectionMetas {
    fn walk(v: &Bson, out: &mut ProjectionMetas) {
        match v {
            Bson::Document(d) => {
                if d.len() == 1 {
                    if let Some(Bson::String(field)) = d.get("$meta") {
                        match field.as_str() {
                            "sortKey" => out.has_sort_key = true,
                            "indexKey" => out.has_index_key = true,
                            _ => {}
                        }
                    }
                }
                for (_, x) in d {
                    walk(x, out);
                }
            }
            Bson::Array(items) => {
                for x in items {
                    walk(x, out);
                }
            }
            _ => {}
        }
    }
    let mut out = ProjectionMetas::default();
    for (_, v) in proj {
        walk(v, &mut out);
    }
    out
}

/// The geospatial operators the plain matcher does not know.
fn is_geo_op(op: &str) -> bool {
    matches!(
        op,
        "$near" | "$nearSphere" | "$geoWithin" | "$geoIntersects"
    )
}

impl CollectionState {
    /// Tailable-cursor fetch: documents inserted strictly after the record
    /// `after` (an id from `next_rid` at cursor-open time), in insertion
    /// order — which is RecordId order, so this is one range scan over the
    /// record store. Returns them with the new high-water mark.
    pub fn documents_after_seq(&self, after: u64, max: usize) -> (Vec<(u64, &Document)>, u64) {
        let mut out = Vec::new();
        let mut hi = after;
        for (rid, d) in self
            .documents
            .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
        {
            if out.len() >= max {
                break;
            }
            out.push((*rid, d.parse()));
            hi = *rid;
        }
        (out, hi)
    }

    /// The collection's text index, if it has one. mongod allows at most one
    /// text index per collection.
    pub fn text_index(&self) -> Option<&IndexSpec> {
        self.index_specs.values().find(|spec| spec.text.is_some())
    }

    /// The geospatial index covering `field`, preferring `2dsphere` (mongod
    /// prefers the more precise index for GeoJSON shapes).
    pub fn geo_index(&self, field: &str) -> Option<(GeoIndexType, &IndexSpec)> {
        let mut found: Option<(GeoIndexType, &IndexSpec)> = None;
        for spec in self.index_specs.values() {
            let Some(geo) = spec.geo else { continue };
            if !spec.fields.iter().any(|(f, _)| f == field) {
                continue;
            }
            match found {
                Some((GeoIndexType::TwoDSphere, _)) => {}
                Some((GeoIndexType::TwoD, _)) if geo == GeoIndexType::TwoD => {}
                _ => found = Some((geo, spec)),
            }
        }
        found
    }

    /// Work out the full-text and geospatial predicates of a query and check
    /// them against the collection's indexes, mongod's rules: `$text` needs a
    /// text index, `$near`/`$nearSphere` need a matching geospatial index.
    pub fn plan_extras(&self, filter: Option<&Document>) -> Result<QueryExtras, PlanError> {
        let mut extras = QueryExtras::default();
        if let Some(f) = filter {
            self.plan_filter_extras(f, &mut extras)?;
        }
        Ok(extras)
    }

    fn plan_filter_extras(
        &self,
        filter: &Document,
        extras: &mut QueryExtras,
    ) -> Result<(), PlanError> {
        for (key, value) in filter {
            match key.as_str() {
                "$text" => self.plan_text(value, extras)?,
                "$and" | "$or" | "$nor" => {
                    if let Bson::Array(arr) = value {
                        for clause in arr {
                            if let Bson::Document(d) = clause {
                                self.plan_filter_extras(d, extras)?;
                            }
                        }
                    }
                }
                "$not" => {
                    if let Bson::Document(d) = value {
                        self.plan_filter_extras(d, extras)?;
                    }
                }
                field => {
                    if let Bson::Document(ops) = value {
                        if ops.keys().any(|k| is_geo_op(k)) {
                            self.plan_geo(field, ops, extras)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Plan a `$text` clause: validate its shape, find the text index and
    /// parse the search string.
    fn plan_text(&self, value: &Bson, extras: &mut QueryExtras) -> Result<(), PlanError> {
        let Bson::Document(spec) = value else {
            return Err(PlanError::new(
                2,
                "the $text operator requires an object as its argument",
            ));
        };
        let Some(search) = spec.get("$search") else {
            return Err(PlanError::new(4, "Missing expected field \"$search\""));
        };
        let Bson::String(search) = search else {
            return Err(PlanError::new(
                14,
                format!(
                    "\"$search\" had the wrong type. Expected string, found {}",
                    bson_type_name(search)
                ),
            ));
        };
        let index = self
            .text_index()
            .ok_or_else(|| PlanError::new(27, "text index required for $text query"))?;
        let text_spec = index.text.as_ref().expect("text index");
        let mut language = text_spec.default_language.clone();
        if let Some(Bson::String(lang)) = spec.get("$language") {
            language = lang.clone();
        }
        if !crate::text::is_supported_language(&language) {
            return Err(PlanError::new(
                2,
                format!("unsupported language: \"{language}\" for text index version 3"),
            ));
        }
        let options = crate::text::TextOptions {
            case_sensitive: matches!(spec.get("$caseSensitive"), Some(Bson::Boolean(true))),
            diacritic_sensitive: matches!(
                spec.get("$diacriticSensitive"),
                Some(Bson::Boolean(true))
            ),
            language: Some(language.clone()),
        };
        let query = crate::text::parse_query(search, &language, options);
        // The postings narrow the scan only for the insensitive options they
        // were built with (mongod's scoring mode).
        let sensitive = query.options.case_sensitive || query.options.diacritic_sensitive;
        let candidates = if sensitive {
            None
        } else {
            self.text_candidates(&index.name, &query)
        };
        // Phrase-less queries score straight from the postings.
        let scoring =
            if !sensitive && query.positive_phrases.is_empty() && query.negative_phrases.is_empty()
            {
                self.text_postings.get(&index.name).cloned()
            } else {
                None
            };
        extras.text = Some(TextPlan {
            spec: text_spec.clone(),
            query,
            candidates,
            scoring,
        });
        Ok(())
    }

    /// The candidate document keys of a parsed `$text` query, from the text
    /// index's inverted postings. The result is a SUPERSET of the matches:
    ///  - every document with a positive term is in that term's posting;
    ///  - every document matching a phrase holds ALL the phrase's tokens, so
    ///    it is in the union of them (and the intersection over phrases);
    ///  - no document carrying a negative term or phrase matches, so those
    ///    postings are subtracted.
    ///
    /// The postings are keyed by the document-side stemmed term — exactly
    /// what `text::matches` compares the query terms against.
    fn text_candidates(
        &self,
        index_name: &str,
        query: &crate::text::TextQuery,
    ) -> Option<std::collections::HashSet<Vec<u8>>> {
        let postings = self.text_postings.get(index_name)?;
        let posting = |term: &str| -> std::collections::HashSet<Vec<u8>> {
            postings
                .get(term)
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default()
        };
        let union =
            |sets: Vec<std::collections::HashSet<Vec<u8>>>| -> std::collections::HashSet<Vec<u8>> {
                let mut out = std::collections::HashSet::new();
                for s in sets {
                    out.extend(s);
                }
                out
            };
        // Base set: the positive terms, or (phrase-only queries) the phrase
        // token unions intersected over phrases.
        let phrase_sets: Vec<std::collections::HashSet<Vec<u8>>> = query
            .positive_phrases
            .iter()
            .map(|tokens| union(tokens.iter().map(|t| posting(t)).collect()))
            .collect();
        let mut candidates = if !query.positive_terms.is_empty() {
            union(query.positive_terms.iter().map(|t| posting(t)).collect())
        } else {
            let mut acc: Option<std::collections::HashSet<Vec<u8>>> = None;
            for set in &phrase_sets {
                acc = Some(match acc {
                    None => set.clone(),
                    Some(prev) => prev.intersection(set).cloned().collect(),
                });
            }
            acc.unwrap_or_default()
        };
        if !query.positive_terms.is_empty() {
            for set in &phrase_sets {
                candidates = candidates.intersection(set).cloned().collect();
            }
        }
        // Subtractions: no match carries a negative term or phrase.
        for term in &query.negative_terms {
            for dk in posting(term) {
                candidates.remove(&dk);
            }
        }
        for tokens in &query.negative_phrases {
            for dk in union(tokens.iter().map(|t| posting(t)).collect()) {
                candidates.remove(&dk);
            }
        }
        Some(candidates)
    }

    /// Plan a geospatial clause: `$near`/`$nearSphere` need a matching
    /// geospatial index; `$geoWithin`/`$geoIntersects` do not.
    fn plan_geo(
        &self,
        field: &str,
        ops: &Document,
        extras: &mut QueryExtras,
    ) -> Result<(), PlanError> {
        let mut op = None;
        for (name, value) in ops {
            match name.as_str() {
                "$near" | "$nearSphere" => {
                    let spherical = name == "$nearSphere";
                    // The legacy form carries its bounds as siblings
                    // ({loc: {$near: [0,0], $maxDistance: 5}}).
                    let sibling_min = ops.get("$minDistance").and_then(crate::document::as_f64);
                    let sibling_max = ops.get("$maxDistance").and_then(crate::document::as_f64);
                    let (shape, legacy, min_distance, max_distance) =
                        self.plan_near(value, spherical)?;
                    let min_distance = min_distance.or(sibling_min);
                    let max_distance = max_distance.or(sibling_max);
                    op = Some(GeoOp::Near {
                        shape,
                        min_distance,
                        max_distance,
                        spherical,
                        legacy,
                    });
                }
                "$geoWithin" => {
                    let shape = self.plan_shape(field, value)?;
                    op = Some(GeoOp::Within(shape));
                }
                "$geoIntersects" => {
                    let shape = self.plan_shape(field, value)?;
                    op = Some(GeoOp::Intersects(shape));
                }
                _ => {}
            }
        }
        let Some(op) = op else { return Ok(()) };
        let index_type = match &op {
            GeoOp::Near { legacy, .. } => match self.geo_index(field) {
                // A legacy pair rides a `2d` index, a GeoJSON shape a
                // `2dsphere` index — mongod's plan rule.
                Some((t, _)) if t == GeoIndexType::TwoD && !*legacy => {
                    return Err(PlanError::new(
                        291,
                        "unable to find index for $geoNear query",
                    ))
                }
                Some((t, _)) if t == GeoIndexType::TwoDSphere && *legacy => {
                    return Err(PlanError::new(
                        291,
                        "unable to find index for $geoNear query",
                    ))
                }
                Some((t, _)) => t,
                None => {
                    return Err(PlanError::new(
                        291,
                        "unable to find index for $geoNear query",
                    ))
                }
            },
            // `$geoWithin`/`$geoIntersects` work without an index: mongod
            // evaluates a GeoJSON shape spherically then, and planar only when
            // a 2d index covers the field.
            _ => match self.geo_index(field) {
                Some((GeoIndexType::TwoD, _)) => GeoIndexType::TwoD,
                _ => GeoIndexType::TwoDSphere,
            },
        };
        extras.geo = Some(GeoPlan {
            index_type,
            field: field.to_string(),
            op,
        });
        Ok(())
    }

    /// `$near`/`$nearSphere` accepts either a GeoJSON `$geometry` or a
    /// legacy coordinate pair, plus `$minDistance`/`$maxDistance`. The bool
    /// in the result marks a LEGACY pair, which only a `2d` index serves.
    fn plan_near(
        &self,
        value: &Bson,
        _spherical: bool,
    ) -> Result<(GeoShape, bool, Option<f64>, Option<f64>), PlanError> {
        let (shape, legacy, bounds) = match value {
            Bson::Document(d) => {
                let mut min_distance = None;
                let mut max_distance = None;
                if let Some(v) = d.get("$minDistance") {
                    min_distance = Some(
                        crate::document::as_f64(v)
                            .ok_or_else(|| PlanError::new(2, "$minDistance must be a number"))?,
                    );
                }
                if let Some(v) = d.get("$maxDistance") {
                    max_distance = Some(
                        crate::document::as_f64(v)
                            .ok_or_else(|| PlanError::new(2, "$maxDistance must be a number"))?,
                    );
                }
                let Some(Bson::Document(geom)) = d.get("$geometry") else {
                    return Err(PlanError::new(
                        2,
                        format!("invalid point provided to geo near query: {d:?}"),
                    ));
                };
                let shape = crate::geo::parse_shape(
                    &Bson::Document(geom.clone()),
                    GeoIndexType::TwoDSphere,
                )
                .map_err(PlanError::new_code2)?;
                (shape, false, (min_distance, max_distance))
            }
            other => {
                let shape = crate::geo::parse_shape(other, GeoIndexType::TwoD)
                    .map_err(PlanError::new_code2)?;
                (shape, true, (None, None))
            }
        };
        Ok((shape, legacy, bounds.0, bounds.1))
    }

    /// `$geoWithin`/`$geoIntersects` shape: `$geometry`, `$center`,
    /// `$centerSphere`, `$box` or `$polygon`.
    fn plan_shape(&self, field: &str, value: &Bson) -> Result<GeoShape, PlanError> {
        let index_type = match self.geo_index(field) {
            Some((GeoIndexType::TwoD, _)) => GeoIndexType::TwoD,
            _ => GeoIndexType::TwoDSphere,
        };
        crate::geo::parse_shape(value, index_type).map_err(PlanError::new_code2)
    }
}

impl PlanError {
    /// A malformed shape is a BadValue, like mongod's.
    fn new_code2(message: String) -> PlanError {
        PlanError::new(2, message)
    }
}

/// The distance from a document's geometry to a `$near` shape, in the unit
/// the query's index type implies: meters for `2dsphere`, coordinate units
/// for a planar `2d` index, radians for `$nearSphere` on a `2d` index.
fn geo_distance(doc: &Document, plan: &GeoPlan) -> Option<f64> {
    let GeoOp::Near {
        shape, spherical, ..
    } = &plan.op
    else {
        return None;
    };
    let geom = crate::geo::document_geometry(doc, &plan.field)?;
    let point = match &geom {
        crate::geo::Geometry::Point(p) => *p,
        _ => return None,
    };
    let target = match shape {
        GeoShape::Geometry(crate::geo::Geometry::Point(p)) => *p,
        _ => return None,
    };
    Some(match (plan.index_type, spherical) {
        (GeoIndexType::TwoDSphere, _) => crate::geo::spherical_distance_meters(point, target),
        (GeoIndexType::TwoD, true) => crate::geo::spherical_distance_rad(point, target),
        (GeoIndexType::TwoD, false) => crate::geo::planar_distance(point, target),
    })
}

/// Does the document satisfy the geospatial predicate?
fn geo_matches(doc: &Document, plan: &GeoPlan) -> bool {
    let Some(geom) = crate::geo::document_geometry(doc, &plan.field) else {
        return false;
    };
    match &plan.op {
        GeoOp::Within(shape) => crate::geo::geometry_within(&geom, shape, plan.index_type),
        GeoOp::Intersects(GeoShape::Geometry(other)) => {
            crate::geo::geometry_intersects(&geom, other)
        }
        GeoOp::Intersects(_) => false,
        GeoOp::Near {
            shape,
            min_distance,
            max_distance,
            spherical,
            ..
        } => {
            let Some(point) = (match &geom {
                crate::geo::Geometry::Point(p) => Some(*p),
                _ => None,
            }) else {
                return false;
            };
            let Some(target) = (match shape {
                GeoShape::Geometry(crate::geo::Geometry::Point(p)) => Some(*p),
                _ => None,
            }) else {
                return false;
            };
            let distance = match (plan.index_type, spherical) {
                (GeoIndexType::TwoDSphere, _) => {
                    crate::geo::spherical_distance_meters(point, target)
                }
                (GeoIndexType::TwoD, true) => crate::geo::spherical_distance_rad(point, target),
                (GeoIndexType::TwoD, false) => crate::geo::planar_distance(point, target),
            };
            if let Some(min) = min_distance {
                if distance < *min {
                    return false;
                }
            }
            if let Some(max) = max_distance {
                if distance > *max {
                    return false;
                }
            }
            true
        }
    }
}

/// The full filter check with the collection's full-text and geospatial
/// predicates — the same check, over a stored record's bytes.
///
/// The full-text and geospatial predicates need the document itself, so
/// the record is materialized for them; every other predicate is answered
/// by the byte matcher, and the record is never built.
pub fn filter_matches_extras_bytes(
    bytes: &[u8],
    filter: &Document,
    coll: Option<&MongodCollator>,
    extras: &QueryExtras,
) -> bool {
    // Deadline passed: stop matching (the router answers mongod's 50).
    if crate::deadline::exceeded() {
        return false;
    }
    if filter_needs_document(filter) {
        let Some(doc) = crate::raw::materialize_document(bytes) else {
            return false;
        };
        return filter_matches_extras(&doc, filter, coll, extras);
    }
    // No full-text or geospatial predicate: the plain matcher answers over
    // the record's bytes.
    filter_matches_bytes(bytes, filter, coll)
}

/// Whether the filter carries a predicate that reads the whole document —
/// `$text` or a geospatial operator. Those are answered by the parsed
/// matcher; everything else is answered by the byte matcher.
fn filter_needs_document(filter: &Document) -> bool {
    for (key, value) in filter {
        match key.as_str() {
            "$text" => return true,
            "$and" | "$or" | "$nor" => {
                if let Bson::Array(arr) = value {
                    for clause in arr {
                        if let Bson::Document(d) = clause {
                            if filter_needs_document(d) {
                                return true;
                            }
                        }
                    }
                }
            }
            _ => {
                if let Bson::Document(ops) = value {
                    if ops.keys().any(|k| is_geo_op(k)) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// The full filter check with the collection's full-text and geospatial
/// predicates. Those operators are not part of the plain matcher, so they
/// are evaluated here and removed from the filter the plain matcher sees.
pub fn filter_matches_extras(
    doc: &Document,
    filter: &Document,
    coll: Option<&MongodCollator>,
    extras: &QueryExtras,
) -> bool {
    // Deadline passed: stop matching (the router answers mongod's 50).
    if crate::deadline::exceeded() {
        return false;
    }
    let mut rest = Document::new();
    for (key, value) in filter {
        match key.as_str() {
            "$text" => {
                let Some(plan) = &extras.text else {
                    return false;
                };
                // The postings' candidates narrow the scan: a document that
                // is not a candidate cannot match (a superset was kept, the
                // matcher still verifies every candidate). For a PHRASE-LESS
                // query the candidate set already decides everything the
                // matcher would (presence of a positive term, absence of a
                // negative one) — the candidates ARE the matches.
                if let Some(cands) = &plan.candidates {
                    let dk = crate::document::id_key(doc.get("_id").unwrap_or(&Bson::Null));
                    if !cands.contains(&dk) {
                        return false;
                    }
                    if plan.scoring.is_some() {
                        return true;
                    }
                }
                if !crate::text::matches(doc, &plan.spec, &plan.query) {
                    return false;
                }
            }
            "$and" => {
                if let Bson::Array(arr) = value {
                    for clause in arr {
                        let Bson::Document(d) = clause else {
                            return false;
                        };
                        if !filter_matches_extras(doc, d, coll, extras) {
                            return false;
                        }
                    }
                }
            }
            "$or" => {
                if let Bson::Array(arr) = value {
                    let any = arr.iter().any(|clause| match clause {
                        Bson::Document(d) => filter_matches_extras(doc, d, coll, extras),
                        _ => false,
                    });
                    if !any {
                        return false;
                    }
                }
            }
            "$nor" => {
                if let Bson::Array(arr) = value {
                    let any = arr.iter().any(|clause| match clause {
                        Bson::Document(d) => filter_matches_extras(doc, d, coll, extras),
                        _ => false,
                    });
                    if any {
                        return false;
                    }
                }
            }
            field => {
                if let Bson::Document(ops) = value {
                    if ops.keys().any(|k| is_geo_op(k)) {
                        let Some(plan) = &extras.geo else {
                            return false;
                        };
                        if plan.field != field {
                            return false;
                        }
                        if !geo_matches(doc, plan) {
                            return false;
                        }
                        // The remaining operators of the same field are
                        // ordinary predicates; the distance bounds belong
                        // to the geo plan, not the plain matcher.
                        let mut remaining = ops.clone();
                        for op in [
                            "$near",
                            "$nearSphere",
                            "$geoWithin",
                            "$geoIntersects",
                            "$minDistance",
                            "$maxDistance",
                        ] {
                            remaining.remove(op);
                        }
                        if !remaining.is_empty() {
                            rest.insert(field.to_string(), Bson::Document(remaining));
                        }
                        continue;
                    }
                }
                rest.insert(key.clone(), value.clone());
            }
        }
    }
    if rest.is_empty() {
        true
    } else {
        filter_matches(doc, &rest, coll)
    }
}

/// The BSON type name of a value, as mongod names it in error messages.
fn bson_type_name(v: &Bson) -> &'static str {
    match v {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        Bson::Timestamp(_) => "timestamp",
        Bson::Symbol(_) => "symbol",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
        Bson::Undefined => "undefined",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::DbPointer(_) => "dbPointer",
    }
}

/// The collation's view of a query filter: plain string equalities
/// (`{field: "café"}`) are rewritten as `$eq` so the matcher's collated
/// operator branch compares them through the collator. mongod semantics are
/// identical (`{f: v}` and `{f: {$eq: v}}` are the same predicate), and every
/// other predicate — operator documents, `$and`/`$or`/`$nor`/`$not` trees,
/// non-string values — already threads the collation or is unaffected by it.
/// Run ONCE per query, before the per-document loop.
pub fn collated_filter_form(filter: &Document) -> Document {
    let mut out = Document::new();
    for (key, expected) in filter {
        match key.as_str() {
            "$and" | "$or" | "$nor" | "$not" => {
                let rewritten = match expected {
                    Bson::Array(arr) => Bson::Array(
                        arr.iter()
                            .map(|v| match v {
                                Bson::Document(d) => Bson::Document(collated_filter_form(d)),
                                other => other.clone(),
                            })
                            .collect(),
                    ),
                    Bson::Document(d) => Bson::Document(collated_filter_form(d)),
                    other => other.clone(),
                };
                out.insert(key, rewritten);
            }
            // Operator documents ($eq/$gt/$in/...), $expr and friends reach
            // the matcher's collated branches unchanged.
            op if op.starts_with('$') => {
                out.insert(key, expected.clone());
            }
            // Plain equality on a string: the one predicate form the matcher
            // compares byte-wise, so surface it as $eq.
            field => match expected {
                Bson::String(_) => {
                    let mut eq = Document::new();
                    eq.insert("$eq", expected.clone());
                    out.insert(field.to_string(), Bson::Document(eq));
                }
                other => {
                    out.insert(field.to_string(), other.clone());
                }
            },
        }
    }
    out
}

/// Total ordering over BSON values, including mixed/missing types. This is the
/// single sort implementation used by find and aggregation; the server must not
/// carry a second one.
///
/// Array fields sort by their extreme element — lowest for ascending, highest
/// for descending — which is MongoDB's documented array sort order and the
/// order a multikey index walk yields, so indexed top-N and in-memory sorts
/// agree.
pub fn apply_sort_public(docs: Vec<Document>, sort: Option<&Document>) -> Vec<Document> {
    apply_sort_collated(docs, sort, None)
}

/// [`apply_sort_public`] with a collation: string sort keys compare through
/// the collator (`numericOrdering` reorders digit runs, `caseFirst` moves
/// case, strength collapses accents), everything else stays canonical.
pub fn apply_sort_collated(
    mut docs: Vec<Document>,
    sort: Option<&Document>,
    coll: Option<&MongodCollator>,
) -> Vec<Document> {
    let Some(sort) = sort else { return docs };
    let mut fields: Vec<(&String, &Bson)> = sort.iter().collect();
    fields.reverse();
    for (field, dir) in fields {
        // `{"score": {"$meta": "textScore"}}` orders by the text score,
        // descending (mongod's rule).
        if let Bson::Document(meta) = dir {
            if meta.contains_key("$meta") {
                docs.sort_by(|a, b| {
                    let sa = text_score_of(a);
                    let sb = text_score_of(b);
                    sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
                });
                continue;
            }
        }
        let desc = match dir {
            Bson::Int32(v) => *v < 0,
            Bson::Int64(v) => *v < 0,
            Bson::Double(v) => *v < 0.0,
            _ => false,
        };
        docs.sort_by(|a, b| {
            let ord = cmp_sort_parts(
                coll,
                sort_key(a, field, desc, coll).parts(),
                sort_key(b, field, desc, coll).parts(),
            );
            if desc {
                ord.reverse()
            } else {
                ord
            }
        });
    }
    docs
}

/// The encoded key of a field whose own value is an empty array: MinKey's
/// tag followed by the smallest payload, so the marker sorts strictly
/// between MinKey (`[TAG_MIN_KEY]`, one byte) and undefined
/// (`[TAG_UNDEFINED]`) — the probed rule (`{a: []}` sorts before
/// `{a: undefined}` ascending) that no value encoding expresses, because
/// an empty array as an ELEMENT encodes in the array group.
static EMPTY_ARRAY_SORT_KEY: [u8; 2] = [crate::document::TAG_MIN_KEY, 0x01];

/// The encoded sort key of one candidate element. Undefined ties null in
/// the VALUE order — the matcher and every sort treat them as one value —
/// so the sort encodes it as null, even though the index encoding keeps
/// the two apart.
fn sort_key_of_element(el: &crate::raw::Element<'_>) -> Option<Vec<u8>> {
    if el.ty() == 0x06 {
        return Some(vec![crate::document::TAG_NULL]);
    }
    crate::raw::encoded_key_of_element(el)
}

/// One ascending encoded sort key per sort field, read off a stored
/// record's bytes: the extreme (min or max, per direction) of every value
/// the path resolves to, arrays expanded per element, nothing resolved
/// sorting as null. Byte order is the canonical total order the indexes
/// sort by, so comparing these keys — descending fields reversed — is
/// exactly the in-memory sort's comparison, computed once per candidate
/// instead of once per comparison. `None` when a value cannot be read off
/// the bytes (the caller falls back to the parsed lane).
fn sort_keys_bytes(doc: &[u8], sort: &Document, dirs: &[bool]) -> Option<Vec<Vec<u8>>> {
    debug_assert_eq!(sort.len(), dirs.len());
    let mut out = Vec::with_capacity(sort.len());
    for ((field, _), &desc) in sort.iter().zip(dirs) {
        let mut best: Option<Vec<u8>> = None;
        for el in crate::raw::get_path_values_raw(doc, field.as_str()) {
            if el.ty() == 0x04 {
                let arr = el.raw_value();
                if arr.len() == 5 {
                    best = pick_extreme(best, EMPTY_ARRAY_SORT_KEY.to_vec(), desc);
                    continue;
                }
                for item in crate::raw::RawIter::new(arr) {
                    let key = sort_key_of_element(&item)?;
                    best = pick_extreme(best, key, desc);
                }
            } else {
                let key = sort_key_of_element(&el)?;
                best = pick_extreme(best, key, desc);
            }
        }
        out.push(best.unwrap_or_else(|| vec![crate::document::TAG_NULL]));
    }
    Some(out)
}

/// The running extreme of encoded sort keys: the minimum for an ascending
/// field, the maximum for a descending one.
fn pick_extreme(best: Option<Vec<u8>>, key: Vec<u8>, desc: bool) -> Option<Vec<u8>> {
    match best {
        None => Some(key),
        Some(b) => {
            let take = if desc {
                key.as_slice() > b.as_slice()
            } else {
                key.as_slice() < b.as_slice()
            };
            Some(if take { key } else { b })
        }
    }
}

/// The comparison of two documents' encoded sort keys: fields in pattern
/// order, each compared in the canonical byte order with the descending
/// fields reversed — the lexicographic order the in-memory sort applies.
fn cmp_encoded_keys(a: &[Vec<u8>], b: &[Vec<u8>], dirs: &[bool]) -> std::cmp::Ordering {
    for ((x, y), &desc) in a.iter().zip(b.iter()).zip(dirs) {
        let mut ord = x.cmp(y);
        if desc {
            ord = ord.reverse();
        }
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

/// One candidate of the byte-lane sort: its precomputed encoded keys, the
/// record handle, and the scan position. Ordered by the sort order with
/// the scan position as the final tiebreak, so the top-k heap's root is
/// exactly the entry a stable sort would place last — the one eviction
/// drops.
struct TopKEntry {
    keys: Vec<Vec<u8>>,
    doc: std::sync::Arc<crate::raw::StoredDoc>,
    seq: u64,
    dirs: std::sync::Arc<[bool]>,
}

impl PartialEq for TopKEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}
impl Eq for TopKEntry {}
impl Ord for TopKEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        cmp_encoded_keys(&self.keys, &other.keys, &self.dirs).then(self.seq.cmp(&other.seq))
    }
}
impl PartialOrd for TopKEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Whether a `{$natural: dir}` value asks for the reverse order.
pub fn natural_dir_is_negative(v: Option<&Bson>) -> bool {
    match v {
        Some(Bson::Int32(n)) => *n < 0,
        Some(Bson::Int64(n)) => *n < 0,
        Some(Bson::Double(n)) => *n < 0.0,
        _ => false,
    }
}

/// Natural (insertion) order for a candidate set — the meaning of
/// `{$natural: 1}` — or its reverse for `{$natural: -1}`. The record store
/// is keyed by RecordId, assigned at insert time, so the record id IS the
/// insertion rank (mongod's natural order is its storage order too).
pub fn natural_order(
    state: &CollectionState,
    docs: Vec<Document>,
    descending: bool,
) -> Vec<Document> {
    let mut keyed: Vec<(u64, Document)> = docs
        .into_iter()
        .map(|d| {
            let rid = state
                .id_index
                .get(&IdKey::of(d.get("_id").unwrap_or(&Bson::Null)))
                .copied()
                .unwrap_or(u64::MAX);
            (rid, d)
        })
        .collect();
    keyed.sort_by_key(|(r, _)| *r);
    if descending {
        keyed.reverse();
    }
    keyed.into_iter().map(|(_, d)| d).collect()
}

/// The sort key for one document along a path: the extreme (min for
/// ascending, max for descending) of every value the path resolves to, with
/// final arrays expanded per element and nothing resolved sorting as null.
/// The collation picks the extreme when present.
/// The document's text score, as the match stage left it.
fn text_score_of(doc: &Document) -> f64 {
    match doc.get(TEXT_SCORE_FIELD) {
        Some(Bson::Double(v)) => *v,
        Some(Bson::Int32(v)) => *v as f64,
        Some(Bson::Int64(v)) => *v as f64,
        _ => 0.0,
    }
}

/// A document's sort key along one path.
///
/// mongod draws a distinction the plain value order cannot: an empty array
/// that is the field's own VALUE sorts BELOW undefined and null (probed
/// 8.3.9: `{a: []}` sorts before `{a: undefined}` ascending and after it
/// descending, while undefined and null tie with each other), but an empty
/// array that is only an ELEMENT of the field's array sorts as an array
/// (probed: `{a: [[]]}` sorts after `{a: "x"}`). The marker keeps the two
/// apart.
#[derive(Clone, Copy)]
enum SortKey<'a> {
    /// The value the sort compares.
    Value(&'a Bson),
    /// The field's own value is an empty array.
    EmptyArray,
}

/// A missing field sorts as null (mongod's rule).
static NULL_VALUE: Bson = Bson::Null;

/// The empty array a marked key stands for. Its VALUE never matters — the
/// marker alone decides the comparison — but a value keeps the key
/// comparable by shape.
static EMPTY_ARRAY: Bson = Bson::Array(Vec::new());

impl<'a> SortKey<'a> {
    /// The key as (is an empty-array value, the value).
    fn parts(self) -> (bool, &'a Bson) {
        match self {
            SortKey::Value(v) => (false, v),
            SortKey::EmptyArray => (true, &EMPTY_ARRAY),
        }
    }
}

/// The comparison of two sort keys, given each key's shape: a key whose
/// field's own value is an empty array sorts below undefined and null (and
/// above MinKey, the global minimum).
fn cmp_sort_parts(
    coll: Option<&MongodCollator>,
    a: (bool, &Bson),
    b: (bool, &Bson),
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.0, b.0) {
        (true, true) => Ordering::Equal,
        (true, false) => {
            if matches!(b.1, Bson::MinKey) {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (false, true) => {
            if matches!(a.1, Bson::MinKey) {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (false, false) => cmp_values_collated(coll, a.1, b.1),
    }
}

/// The sort key of a document along a path: the extreme (min for ascending,
/// max for descending) of every value the path resolves to, with final
/// arrays expanded per element and nothing resolved sorting as null.
/// The collation picks the extreme when present.
fn sort_key<'a>(
    doc: &'a Document,
    field: &str,
    desc: bool,
    coll: Option<&MongodCollator>,
) -> SortKey<'a> {
    let mut candidates: Vec<SortKey<'_>> = Vec::new();
    for value in get_path_values(doc, field) {
        match value {
            Bson::Array(items) if !items.is_empty() => {
                for item in items.iter() {
                    candidates.push(SortKey::Value(item));
                }
            }
            Bson::Array(_) => candidates.push(SortKey::EmptyArray),
            other => candidates.push(SortKey::Value(other)),
        }
    }
    if candidates.is_empty() {
        return SortKey::Value(&NULL_VALUE);
    }
    let mut best = candidates[0];
    for c in &candidates[1..] {
        let ord = cmp_sort_parts(coll, c.parts(), best.parts());
        if (desc && ord.is_gt()) || (!desc && ord.is_lt()) {
            best = *c;
        }
    }
    best
}

/// Projection with dot-path support, matching MongoDB's include/exclude rules.
/// The caller is responsible for rejecting a mixed projection.
///
/// Special projection values are supported the way mongod treats them:
/// `{"f": {"$slice": n|[skip,limit]}}` slices without changing which fields
/// are included; `{"f": {"$elemMatch": cond}}` and `{"arr.$": 1}` are
/// inclusion projections yielding the matching element only; `$meta` errors
/// at validation (no text indexes).
pub fn project_docs(docs: Vec<Document>, proj: &Document) -> Vec<Document> {
    let parsed = parse_projection(proj);
    docs.into_iter()
        .map(|d| project_one(&d, &parsed, None))
        .collect()
}

/// Projection with positional `{"arr.$": 1}` support: the matched element
/// index comes from evaluating the find filter against each document.
pub fn project_docs_with_filter(
    docs: Vec<Document>,
    proj: &Document,
    filter: Option<&Document>,
) -> Vec<Document> {
    let parsed = parse_projection(proj);
    let positional = parsed.has_positional && filter.is_some();
    docs.into_iter()
        .map(|d| {
            if positional {
                let m = crate::document::first_matched_indices(&d, filter.unwrap());
                project_one(&d, &parsed, Some(&m))
            } else {
                project_one(&d, &parsed, None)
            }
        })
        .collect()
}

enum Special {
    Slice {
        skip: i64,
        limit: i64,
    },
    ElemMatch(Document),
    Positional,
    /// `{"$meta": "textScore"}`: the document's text score.
    Meta,
    MetaSortKey,
    MetaIndexKey,
}

/// A parsed projection: the tree of kept paths, the specials that need a
/// parsed document, and the two modes. Opaque to the caller — the server
/// holds one to project a drained batch.
pub struct ParsedProjection {
    tree: ProjNode,
    specials: Vec<(String, Special)>,
    include_mode: bool,
    exclusion_mode: bool,
    id_excluded: bool,
    has_positional: bool,
}

impl ParsedProjection {
    /// A projection the byte projector can answer on its own: no
    /// `$slice`, `$elemMatch`, positional or `$meta` term — those need a
    /// parsed document beside the record.
    pub fn is_pure(&self) -> bool {
        self.specials.is_empty() && !self.has_positional
    }
}

impl std::fmt::Debug for ParsedProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedProjection")
            .field("include_mode", &self.include_mode)
            .field("exclusion_mode", &self.exclusion_mode)
            .field("id_excluded", &self.id_excluded)
            .field("has_positional", &self.has_positional)
            .field("specials", &self.specials.len())
            .finish()
    }
}

/// Parse a projection into its tree and specials.
pub fn parse_projection(proj: &Document) -> ParsedProjection {
    let mut parsed = ParsedProjection {
        tree: ProjNode::default(),
        specials: Vec::new(),
        include_mode: false,
        exclusion_mode: false,
        id_excluded: false,
        has_positional: false,
    };
    for (k, v) in proj.iter() {
        if k == "_id" {
            if matches!(v, Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false)) {
                parsed.id_excluded = true;
            } else {
                parsed.include_mode = true;
            }
            continue;
        }
        if k.ends_with(".$") {
            let arr_path = k[..k.len() - 2].to_string();
            parsed.specials.push((arr_path, Special::Positional));
            parsed.has_positional = true;
            parsed.include_mode = true;
            continue;
        }
        match v {
            Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true) => {
                parsed.tree.insert_path(k);
                parsed.include_mode = true;
            }
            Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false) => {
                // Exclusion paths live in the same tree; project_exclude
                // consumes them.
                parsed.tree.insert_path(k);
                parsed.exclusion_mode = true;
            }
            Bson::Document(d) if d.len() == 1 => match d.keys().next().map(|s| s.as_str()) {
                Some("$slice") => {
                    let (skip, limit) = match d.get("$slice") {
                        Some(Bson::Array(a)) if a.len() == 2 => {
                            let s =
                                a.first().and_then(crate::document::as_f64).unwrap_or(0.0) as i64;
                            let l =
                                a.get(1).and_then(crate::document::as_f64).unwrap_or(0.0) as i64;
                            (s, l)
                        }
                        Some(other) => {
                            let n = crate::document::as_f64(other).unwrap_or(0.0) as i64;
                            if n < 0 {
                                (-n, n)
                            } else {
                                (0, n)
                            }
                        }
                        None => (0, 0),
                    };
                    parsed
                        .specials
                        .push((k.clone(), Special::Slice { skip, limit }));
                }
                Some("$elemMatch") => {
                    if let Some(Bson::Document(cond)) = d.get("$elemMatch") {
                        parsed
                            .specials
                            .push((k.clone(), Special::ElemMatch(cond.clone())));
                        parsed.include_mode = true;
                    }
                }
                Some("$meta") => {
                    let field = d.get("$meta").and_then(|v| v.as_str()).unwrap_or("");
                    let special = match field {
                        "textScore" => Special::Meta,
                        "sortKey" => Special::MetaSortKey,
                        "indexKey" => Special::MetaIndexKey,
                        _ => continue,
                    };
                    parsed.specials.push((k.clone(), special));
                    parsed.include_mode = true;
                }
                _ => {}
            },
            _ => {}
        }
    }
    parsed
}

fn apply_slice(val: &mut Bson, skip: i64, limit: i64) {
    let Bson::Array(items) = val else { return };
    let mut arr: Vec<Bson> = items.clone();
    if skip > 0 {
        arr = arr.into_iter().skip(skip as usize).collect();
    } else if skip < 0 {
        let keep_from = (arr.len() as i64 + skip).max(0) as usize;
        arr = arr.split_off(keep_from);
    }
    if limit >= 0 {
        arr.truncate(limit as usize);
    } else {
        let keep = (-limit) as usize;
        if arr.len() > keep {
            arr.drain(..arr.len() - keep);
        }
    }
    *val = Bson::Array(arr);
}

fn project_one(
    doc: &Document,
    parsed: &ParsedProjection,
    matched: Option<&std::collections::HashMap<String, usize>>,
) -> Document {
    let include_mode = parsed.include_mode && !parsed.exclusion_mode;
    if include_mode {
        let mut out = Document::new();
        if !parsed.id_excluded {
            if let Some(id) = doc.get("_id") {
                out.insert("_id", id.clone());
            }
        }
        // mongod's order: the DOCUMENT's field order, not the
        // projection's (probed 8.3.9 — an inclusion projection answers
        // the record's fields in the order the record holds them).
        for (k, v) in doc.iter() {
            let Some(child) = parsed.tree.children.get(k) else {
                continue;
            };
            if let Some(pv) = project_include(v, child) {
                out.insert(k.clone(), pv);
            }
        }
        for (field, special) in &parsed.specials {
            match special {
                Special::Slice { skip, limit } => {
                    // $slice includes the field even in include mode.
                    if let Some(v) = get_path_values(doc, field).first() {
                        let mut sliced = (*v).clone();
                        apply_slice(&mut sliced, *skip, *limit);
                        set_proj_path(&mut out, field, sliced);
                    }
                    let _ = 0usize;
                }
                Special::ElemMatch(cond) => {
                    let Some(Bson::Array(items)) = get_path_values(doc, field).first() else {
                        continue;
                    };
                    let hit = items.iter().find(|item| {
                        if is_operator_doc(cond) {
                            value_matches(Some(item), &Bson::Document(cond.clone()))
                        } else {
                            match item {
                                Bson::Document(d) => matches(d, cond),
                                _ => false,
                            }
                        }
                    });
                    if let Some(e) = hit {
                        set_proj_path(&mut out, field, Bson::Array(vec![e.clone()]));
                    }
                }
                Special::Positional => {
                    let Some(idx) = matched.and_then(|m| m.get(field)) else {
                        continue;
                    };
                    let Some(Bson::Array(items)) = get_path_values(doc, field).first() else {
                        continue;
                    };
                    if let Some(e) = items.get(*idx) {
                        set_proj_path(&mut out, field, Bson::Array(vec![e.clone()]));
                    }
                }
                Special::Meta => {
                    // The text score travels with the document under a
                    // reserved field.
                    let Some(score) = doc.get(TEXT_SCORE_FIELD) else {
                        continue;
                    };
                    set_proj_path(&mut out, field, score.clone());
                }
                Special::MetaSortKey => {
                    let Some(v) = doc.get(SORT_KEY_FIELD) else {
                        continue;
                    };
                    set_proj_path(&mut out, field, v.clone());
                }
                Special::MetaIndexKey => {
                    let Some(v) = doc.get(INDEX_KEY_FIELD) else {
                        continue;
                    };
                    set_proj_path(&mut out, field, v.clone());
                }
            }
        }
        out
    } else {
        let mut out = match project_exclude(&Bson::Document(doc.clone()), &parsed.tree) {
            Bson::Document(d) => d,
            _ => Document::new(),
        };
        if parsed.id_excluded {
            out.remove("_id");
        }
        for (field, special) in &parsed.specials {
            if let Special::Slice { skip, limit } = special {
                if let Some(v) = get_path_values(&out, field).first().map(|v| (*v).clone()) {
                    let mut sliced = v;
                    apply_slice(&mut sliced, *skip, *limit);
                    set_proj_path(&mut out, field, sliced);
                }
            }
        }
        out
    }
}

/// The projected document of a stored record, read off its bytes — the
/// pure include/exclude shapes: no `$slice`/`$elemMatch`/positional/`$meta`
/// term (the caller checks `specials`), each kept path lifted from the
/// record's own elements, so only the projected subtrees parse. `None`
/// when a value cannot be read off the bytes (the caller materializes the
/// whole record and projects that instead).
fn project_stored(doc: &[u8], parsed: &ParsedProjection) -> Option<Document> {
    if parsed.include_mode && !parsed.exclusion_mode {
        // mongod's order (probed 8.3.9): `_id` first, then the RECORD's
        // fields in the record's own order — the record's elements walked
        // once, not the projection's names looked up one by one.
        let mut out = Document::new();
        if !parsed.id_excluded {
            if let Some(id) = crate::raw::find_element(doc, "_id") {
                out.insert("_id", id.to_bson()?);
            }
        }
        for el in crate::raw::RawIter::new(doc) {
            let name = el.name();
            if name == "_id" {
                continue;
            }
            let Some(child) = parsed.tree.children.get(name) else {
                continue;
            };
            let v = el.to_bson()?;
            if let Some(pv) = project_include(&v, child) {
                out.insert(name.to_string(), pv);
            }
        }
        Some(out)
    } else {
        // Exclusion keeps the record's field order, dropping the named
        // paths. A dotted exclusion prunes inside a subtree the parsed
        // lane rebuilds — the byte reader answers top-level leaves only.
        if parsed
            .tree
            .children
            .values()
            .any(|c| !c.children.is_empty())
        {
            return None;
        }
        let mut out = Document::new();
        for el in crate::raw::RawIter::new(doc) {
            let name = el.name();
            if name == "_id" && parsed.id_excluded {
                continue;
            }
            if parsed.tree.children.contains_key(name) {
                continue;
            }
            out.insert(name.to_string(), el.to_bson()?);
        }
        Some(out)
    }
}

/// A stored record as a reply document: through the byte projector when
/// the projection is pure, the parsed materialization otherwise.
fn materialize_stored(
    doc: &std::sync::Arc<crate::raw::StoredDoc>,
    proj: Option<&ParsedProjection>,
) -> Document {
    match proj {
        // The byte projector's own fallback (a shape it cannot lift off
        // the bytes — a dotted exclusion pruning inside a subtree)
        // materializes whole and runs the parsed projector, because the
        // caller skips its own projection pass for a pure one.
        Some(p) => project_stored_document(doc.as_bytes(), p),
        None => doc.parse().clone(),
    }
}

/// A record projected into a document: the byte projector when it can
/// answer the shape, the parsed projector over the materialized record
/// otherwise. The server's parsed drain uses this, so a projected cursor
/// answers the same documents whichever lane drains it.
pub fn project_stored_document(doc: &[u8], parsed: &ParsedProjection) -> Document {
    match project_stored(doc, parsed) {
        Some(d) => d,
        None => {
            let materialized = crate::raw::materialize_document(doc).unwrap_or_default();
            project_one(&materialized, parsed, None)
        }
    }
}

/// The projected document's OWN bytes — the byte projector answering in
/// wire form. A projected document never becomes a BSON tree: the kept
/// elements are copied straight out of the record, so a reply built from
/// these bytes carries no serializer pass and no per-value allocation.
///
/// `None` for a shape the byte reader cannot rebuild (a dotted include
/// into an array, a dotted exclusion pruning inside a subtree) — the
/// caller falls back to the parsed projector for that document.
pub fn project_stored_bytes(doc: &[u8], parsed: &ParsedProjection) -> Option<Vec<u8>> {
    if parsed.include_mode && !parsed.exclusion_mode {
        // mongod's order (probed 8.3.9): `_id` first, then the RECORD's
        // fields in the record's own order.
        let mut elements: Vec<Vec<u8>> = Vec::new();
        if !parsed.id_excluded {
            if let Some(id) = crate::raw::find_element(doc, "_id") {
                elements.push(element_bytes(id));
            }
        }
        for el in crate::raw::RawIter::new(doc) {
            let name = el.name();
            if name == "_id" {
                continue;
            }
            let Some(child) = parsed.tree.children.get(name) else {
                continue;
            };
            elements.push(projected_element_bytes(el, child)?);
        }
        Some(build_document(&elements))
    } else {
        // Exclusion keeps the record's field order, dropping the named
        // paths. A dotted exclusion prunes inside a subtree — the byte
        // reader answers top-level leaves only.
        if parsed
            .tree
            .children
            .values()
            .any(|c| !c.children.is_empty())
        {
            return None;
        }
        let mut elements: Vec<Vec<u8>> = Vec::new();
        for el in crate::raw::RawIter::new(doc) {
            let name = el.name();
            if name == "_id" && parsed.id_excluded {
                continue;
            }
            if parsed.tree.children.contains_key(name) {
                continue;
            }
            elements.push(element_bytes(el));
        }
        Some(build_document(&elements))
    }
}

/// The projected document's bytes, always: the byte projector when it can
/// rebuild the shape, the parsed projector (and an encode) otherwise. The
/// server writes these bytes into the reply, so a projected find never
/// builds a BSON tree.
pub fn project_stored_to_bytes(doc: &[u8], parsed: &ParsedProjection) -> Vec<u8> {
    match project_stored_bytes(doc, parsed) {
        Some(bytes) => bytes,
        // A shape the byte reader cannot rebuild: materialize the record,
        // project it, and encode the result.
        None => bson::to_vec(&project_stored_document(doc, parsed)).unwrap_or_default(),
    }
}

/// One element's bytes, copied verbatim: its type byte, its name, its
/// value — the payload exactly as the record holds it.
fn element_bytes(el: crate::raw::Element<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + el.name().len() + 1 + el.raw_value().len());
    out.push(el.ty());
    out.extend_from_slice(el.name().as_bytes());
    out.push(0);
    out.extend_from_slice(el.raw_value());
    out
}

/// A document's bytes: its length prefix, its elements, its terminator.
fn build_document(elements: &[Vec<u8>]) -> Vec<u8> {
    let len = 4 + elements.iter().map(|e| e.len()).sum::<usize>() + 1;
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(len as i32).to_le_bytes());
    for e in elements {
        out.extend_from_slice(e);
    }
    out.push(0);
    out
}

/// One element under a projection node: a named path keeps the element
/// verbatim; a dotted path rebuilds the subtree from the named children.
fn projected_element_bytes(el: crate::raw::Element<'_>, node: &ProjNode) -> Option<Vec<u8>> {
    if node.leaf || node.children.is_empty() {
        return Some(element_bytes(el));
    }
    // A dotted include: the value is a document rebuilt from the named
    // children. An array (or a scalar) with a dotted path is the parsed
    // lane's shape — the byte reader does not rebuild it.
    if el.ty() != 0x03 {
        return None;
    }
    let mut children: Vec<Vec<u8>> = Vec::new();
    for child_el in crate::raw::RawIter::new(el.raw_value()) {
        let name = child_el.name();
        let Some(child_node) = node.children.get(name) else {
            continue;
        };
        children.push(projected_element_bytes(child_el, child_node)?);
    }
    let nested = build_document(&children);
    let mut out = Vec::with_capacity(1 + el.name().len() + 1 + nested.len());
    out.push(0x03);
    out.extend_from_slice(el.name().as_bytes());
    out.push(0);
    out.extend_from_slice(&nested);
    Some(out)
}

/// Set a (possibly dotted) field on the projected document, creating
/// intermediate documents.
fn set_proj_path(out: &mut Document, path: &str, val: Bson) {
    let parts: Vec<&str> = path.split('.').collect();
    let (head, rest) = parts.split_first().unwrap();
    if rest.is_empty() {
        out.insert(head.to_string(), val);
    } else {
        let entry = out
            .entry(head.to_string())
            .or_insert_with(|| Bson::Document(Document::new()));
        if !matches!(entry, Bson::Document(_)) {
            *entry = Bson::Document(Document::new());
        }
        if let Bson::Document(inner) = entry {
            let mut sub = Document::new();
            let rest_path = rest.join(".");
            sub.insert(rest_path, val);
            let pairs: Vec<(String, Bson)> = sub.into_iter().collect();
            for (k, v) in pairs {
                set_proj_path(inner, &k, v);
            }
        }
    }
}

/// A projection's parsed dot-paths as a tree, so `{"a.b": 1, "a.c": 1}`
/// produces one subtree under `a` instead of two independent copies.
#[derive(Default, Clone)]
struct ProjNode {
    children: std::collections::BTreeMap<String, ProjNode>,
    leaf: bool,
}

impl ProjNode {
    fn insert_path(&mut self, path: &str) {
        let mut node = self;
        for part in path.split('.') {
            if node.leaf {
                // A parent path already wins: `{"a": 0, "a.b": 0}` excludes all of a.
                return;
            }
            node = node.children.entry(part.to_string()).or_default();
        }
        node.leaf = true;
        node.children.clear();
    }
}

/// Build the included form of `val` under `node`; `None` omits the value.
/// Structured include of several dot-paths with array shapes preserved —
/// used by the aggregation computed-$project path for numeric-include
/// entries mixed among computed fields.
pub fn project_includes(doc: &Document, paths: &[String]) -> Document {
    let mut tree = ProjNode::default();
    for p in paths {
        tree.insert_path(p);
    }
    let mut out = Document::new();
    // mongod's order (probed 8.3.9): the DOCUMENT's field order.
    for (k, v) in doc.iter() {
        let Some(child) = tree.children.get(k) else {
            continue;
        };
        if let Some(pv) = project_include(v, child) {
            out.insert(k.clone(), pv);
        }
    }
    out
}

fn project_include(val: &Bson, node: &ProjNode) -> Option<Bson> {
    if node.leaf || node.children.is_empty() {
        return Some(val.clone());
    }
    match val {
        Bson::Document(d) => {
            let mut out = Document::new();
            // mongod's order (probed 8.3.9): the nested document's own
            // field order.
            for (k, v) in d.iter() {
                let Some(child) = node.children.get(k) else {
                    continue;
                };
                if let Some(pv) = project_include(v, child) {
                    out.insert(k.clone(), pv);
                }
            }
            // An intermediate document is kept even when nothing matched.
            Some(Bson::Document(out))
        }
        Bson::Array(items) => {
            let mut positional: Vec<(usize, Bson)> = Vec::new();
            let mut has_field = false;
            for (k, child) in &node.children {
                match k.parse::<usize>() {
                    Ok(idx) => {
                        if let Some(v) = items.get(idx) {
                            if let Some(pv) = project_include(v, child) {
                                positional.push((idx, pv));
                            }
                        }
                    }
                    Err(_) => has_field = true,
                }
            }
            if has_field {
                // Field-name children project every document element; the
                // array keeps its shape (non-document elements are omitted).
                let mut out = Vec::new();
                for item in items {
                    if let Bson::Document(d) = item {
                        let mut elem = Document::new();
                        // mongod's order (probed 8.3.9): the element
                        // document's own field order.
                        for (k, v) in d.iter() {
                            let Some(child) = node.children.get(k) else {
                                continue;
                            };
                            if k.parse::<usize>().is_ok() {
                                continue;
                            }
                            if let Some(pv) = project_include(v, child) {
                                elem.insert(k.clone(), pv);
                            }
                        }
                        out.push(Bson::Document(elem));
                    }
                }
                Some(Bson::Array(out))
            } else if !positional.is_empty() {
                let mut slots: Vec<Option<Bson>> = vec![None; items.len()];
                for (idx, pv) in positional {
                    slots[idx] = Some(pv);
                }
                Some(Bson::Array(slots.into_iter().flatten().collect()))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Build the excluded form of `val` under `node`.
fn project_exclude(val: &Bson, node: &ProjNode) -> Bson {
    if node.leaf || node.children.is_empty() {
        return val.clone();
    }
    match val {
        Bson::Document(d) => {
            let mut out = Document::new();
            for (k, v) in d {
                match node.children.get(k) {
                    Some(child) if !child.leaf && !child.children.is_empty() => {
                        out.insert(k.clone(), project_exclude(v, child));
                    }
                    Some(_) => {} // excluded entirely
                    None => {
                        out.insert(k.clone(), v.clone());
                    }
                }
            }
            Bson::Document(out)
        }
        Bson::Array(items) => {
            let field_children: std::collections::BTreeMap<String, ProjNode> = node
                .children
                .iter()
                .filter(|(k, _)| k.parse::<usize>().is_err())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let mut current = item.clone();
                // Positional exclusions address elements by index.
                for (k, child) in &node.children {
                    if let Ok(idx) = k.parse::<usize>() {
                        if idx == i {
                            if child.leaf || child.children.is_empty() {
                                // MongoDB keeps array length: the slot becomes null.
                                current = Bson::Null;
                            } else {
                                current = project_exclude(&current, child);
                            }
                        }
                    }
                }
                // Field-name exclusions apply to every document element.
                if !field_children.is_empty() && matches!(current, Bson::Document(_)) {
                    let sub = ProjNode {
                        children: field_children.clone(),
                        leaf: false,
                    };
                    current = project_exclude(&current, &sub);
                }
                out.push(current);
            }
            Bson::Array(out)
        }
        other => other.clone(),
    }
}

/// The keyPattern document an E11000 writeError reports: every index field
/// with its direction (probed 8.3.9).
pub fn spec_key_pattern(fields: &[(String, bool)]) -> Document {
    let mut out = Document::new();
    for (name, asc) in fields {
        out.insert(name.clone(), if *asc { 1_i32 } else { -1_i32 });
    }
    out
}
