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
    /// through; `off` disables the validator; `constraint` (MongoDB 9.0)
    /// validates every write AND holds the collection to the rule.
    ///
    /// `None` is mongod's UNSET level: the collection carries no
    /// validationLevel option at all, which mongod's own catalog records
    /// by the ABSENCE of the field. The behaviour is mongod's default
    /// (`strict`), but the stored option is not `strict`, and mongod
    /// tells the two apart where it matters (the `constraint` upgrade
    /// path). See [`CollectionOptions::effective_validation_level`].
    pub validation_level: Option<ValidationLevel>,
    /// mongod 9.0's `prepareConstraintValidationLevel`: the FIRST step of
    /// the two-step protocol that raises a collection to the `constraint`
    /// level. While it is set, the validator cannot change, and the level
    /// it needs (`strict`) is materialised.
    pub prepare_constraint_validation_level: bool,
    /// mongod's validationAction: `error` (default) rejects invalid
    /// documents; `warn` accepts them (a standalone has no log surface, so
    /// `warn` is observably identical to accepting, the documents mongod
    /// would flag are exactly the ones that fail the validator, which the
    /// `validate` command reports).
    ///
    /// `None` is mongod's UNSET action: the collection carries no
    /// validationAction option at all, which mongod's own catalog records
    /// by the ABSENCE of the field. The behaviour is mongod's default
    /// (`error`), but the stored option is not `error`, and the options
    /// echo tells the two apart. See
    /// [`CollectionOptions::effective_validation_action`].
    pub validation_action: Option<ValidationAction>,
    /// Time-series collection options (`create {timeseries: {...}}`).
    pub timeseries: Option<TimeSeriesSpec>,
}

impl CollectionOptions {
    /// The level the WRITE path obeys: mongod's UNSET level is `strict`
    /// (probed 9.0.9: a collection created with a validator and no
    /// validationLevel refuses an invalid document), while the STORED
    /// option stays absent. The upgrade path to `constraint` tells the
    /// two apart, so both are kept.
    pub fn effective_validation_level(&self) -> ValidationLevel {
        self.validation_level.unwrap_or(ValidationLevel::Strict)
    }

    /// The action the WRITE path obeys: mongod's UNSET action is `error`.
    pub fn effective_validation_action(&self) -> ValidationAction {
        self.validation_action.unwrap_or(ValidationAction::Error)
    }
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
    /// mongod 9.0's `constraint`: every write is validated (like
    /// `strict`) and the collection is HELD to the rule -- the validator
    /// cannot be changed while the level is `constraint`, and the level
    /// can only be reached from `strict`.
    Constraint,
}

impl ValidationLevel {
    /// The name mongod stores the level under (`listCollections`'s
    /// `options.validationLevel`).
    pub fn as_str(self) -> &'static str {
        match self {
            ValidationLevel::Off => "off",
            ValidationLevel::Moderate => "moderate",
            ValidationLevel::Strict => "strict",
            ValidationLevel::Constraint => "constraint",
        }
    }

    /// The level mongod names, or `None` when the name is not one of
    /// mongod's.
    pub fn parse(name: &str) -> Option<ValidationLevel> {
        match name {
            "off" => Some(ValidationLevel::Off),
            "moderate" => Some(ValidationLevel::Moderate),
            "strict" => Some(ValidationLevel::Strict),
            "constraint" => Some(ValidationLevel::Constraint),
            _ => None,
        }
    }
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
    /// Reject invalid documents AND record the failure (mongod 8.1+,
    /// probed on 9.0.9). The wire behaviour is the same as
    /// `Error`: the write is refused with 121.
    ErrorAndLog,
}

impl ValidationAction {
    /// mongod's spelling of the action, the way the options echo carries
    /// it.
    pub fn as_str(&self) -> &'static str {
        match self {
            ValidationAction::Warn => "warn",
            ValidationAction::Error => "error",
            ValidationAction::ErrorAndLog => "errorAndLog",
        }
    }
}

/// Time-series collection options as mongod stores them on the collection.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeSeriesSpec {
    pub time_field: String,
    pub meta_field: Option<String>,
    /// "seconds" | "minutes" | "hours", mongod's bucket-pack granularity.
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
    ///
    /// The reference stores this as a 32-bit integer whatever width the
    /// client sent (a double truncates, a decimal128 rounds to nearest) and
    /// echoes it back as an `Int32`; see [`ttl_int32`].
    pub expire_after_seconds: Option<i32>,
    /// Locale-aware collation for the index's string components. `None` =
    /// simple byte order (the `_id` index and every index created without a
    /// collation). mongod's rule: a query rides this index only when the
    /// query's collation equals it.
    pub collation: Option<Arc<MongodCollator>>,
    /// Reject writes whose key combination already exists (E11000).
    pub unique: bool,
    /// mongod's two-step path to a unique index: `prepareUnique` starts
    /// rejecting duplicate writes on an index that may already hold
    /// duplicates, and a later `collMod` with `unique: true` finishes the
    /// conversion (probed 9.0.9: a prepared index enforces uniqueness, is
    /// echoed with `prepareUnique: true`, and is not `unique` yet).
    pub prepare_unique: bool,
    /// Documents missing any indexed field stay out of the index, and out
    /// of its uniqueness.
    pub sparse: bool,
    /// Only documents matching this filter are indexed (mongod's allowed
    /// predicate set: equality, $exists, ranges, $in/$and of those).
    pub partial_filter: Option<Document>,
    /// The time-series bucket size the client asked for (mongod's
    /// `bucketSize` index option).
    ///
    /// mongod accepts it on ANY index, with any numeric value, and stores
    /// it as index metadata: it does not change the bucketing (probed
    /// against mongod 9.0.9 — the buckets are identical with and without
    /// it), and `listIndexes` echoes it back as a double.
    pub bucket_size: Option<f64>,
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
    /// key path to this index (an array at any indexed component). Sticky,
    /// mongod never un-multipkeys an index without a rebuild, and it gates
    /// entry-exact operations (COUNT_SCAN deduplicates per record id when
    /// set, and trusts one-entry-per-document when clear).
    pub multikey: bool,
    /// The indexed fields that expanded (mongod's `multiKeyPaths`): the
    /// components an array value contributed more than one key to.
    pub multikey_paths: Vec<String>,
    /// Every component key in this index is a directly tagged encoding
    /// (numeric/string/ObjectId/boolean/date/null). A fallback-encoded value
    /// (a document, array, binary, …) serializes as raw BSON bytes that can
    /// begin with any byte, including another type's tag, so a byte range
    /// over children is only entry-exact while this flag is clear. Sticky,
    /// like `multikey`.
    pub fallback_keys: bool,
    /// The numeric BSON types this index has ever keyed, as the bits below.
    ///
    /// The numeric key is TYPE-ERASED by design (`Int32(5)`, `Int64(5)`,
    /// `Double(5.0)` and `Decimal128("5")` share one key), which is what
    /// gives the index mongod's cross-type numeric equality. A covered find
    /// must return the STORED type, so it may answer from a numeric key only
    /// when this mask names exactly one type and that type is an integer.
    /// Sticky, like `multikey`: a type that was ever indexed keeps the lane
    /// from answering, because the mask cannot say which entries hold it.
    pub numeric_types: u8,
}

/// The numeric BSON types an index has keyed, as bits in
/// [`IndexSpec::numeric_types`].
pub const NUMERIC_INT32: u8 = 1;
pub const NUMERIC_INT64: u8 = 2;
pub const NUMERIC_DOUBLE: u8 = 4;
pub const NUMERIC_DECIMAL128: u8 = 8;

/// A TTL's `expireAfterSeconds` after the reference's conversion, which lands
/// on a 32-bit integer or reports that the value does not fit one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TtlInt {
    Value(i32),
    OutOfRange,
}

/// The reference's conversion of a numeric BSON value to the 32-bit integer a
/// TTL holds, or `None` for a value that is not numeric at all.
///
/// Measured on 9.0.9: an integer keeps its value; a double TRUNCATES toward
/// zero (`99.99` -> 99, `-0.4` -> 0, `2147483647.9` -> 2147483647); a
/// decimal128 ROUNDS to nearest with ties to even (`99.99` -> 100, `1.5` -> 2,
/// `2.5` -> 2, `2147483647.9` -> out of range). NaN and anything past the
/// 32-bit bounds are out of range, which is a refusal on the create path and
/// a saturation on the `collMod` path.
pub fn ttl_int32(value: &Bson) -> Option<TtlInt> {
    let rounded = match value {
        Bson::Int32(n) => *n as f64,
        Bson::Int64(n) => *n as f64,
        Bson::Double(n) if n.is_nan() => return Some(TtlInt::OutOfRange),
        // A double truncates, it does not round.
        Bson::Double(n) => n.trunc(),
        Bson::Decimal128(raw) => {
            let decoded = crate::dec128::decode(raw);
            if decoded.nan {
                return Some(TtlInt::OutOfRange);
            }
            crate::dec128::dec_to_f64(&decoded).round_ties_even()
        }
        _ => return None,
    };
    if rounded < i32::MIN as f64 || rounded > i32::MAX as f64 {
        return Some(TtlInt::OutOfRange);
    }
    Some(TtlInt::Value(rounded as i32))
}

/// `collMod`'s conversion: the same rounding as [`ttl_int32`], but saturating
/// at the 32-bit bounds instead of reporting them and reading NaN as zero.
///
/// Measured on 9.0.9: `collMod` with 3000000000, 1e30 or +Infinity clamps to
/// 2147483647, and NaN becomes 0, where the create path refuses all of them.
pub fn ttl_int32_saturating(value: &Bson) -> Option<i32> {
    let converted = match value {
        Bson::Int32(n) => *n as f64,
        Bson::Int64(n) => *n as f64,
        Bson::Double(n) => n.trunc(),
        Bson::Decimal128(raw) => {
            crate::dec128::dec_to_f64(&crate::dec128::decode(raw)).round_ties_even()
        }
        _ => return None,
    };
    // Rust's float-to-int cast saturates at the bounds and reads NaN as 0,
    // which is exactly the reference's behaviour here.
    Some(converted as i32)
}

/// The options a `createIndexes` request carries for a text index.
#[derive(Clone, Debug)]
pub struct TextIndexOptions {
    /// Per-field weights. A field without an explicit weight weighs 1.
    pub weights: Vec<(String, i32)>,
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
        expire_after_seconds: Option<i32>,
    ) -> Option<Self> {
        Self::new_collated(key, name, expire_after_seconds, None)
    }

    /// Build a spec with a collation for its string components. String index
    /// keys are encoded with the collator's UCA sort key, so collated indexes
    /// stay byte-ordered walks.
    pub fn new_collated(
        key: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i32>,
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
        expire_after_seconds: Option<i32>,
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
        expire_after_seconds: Option<i32>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
        text_options: Option<TextIndexOptions>,
        bucket_size: Option<f64>,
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
            // mongod's weight map: every text field of the key weighs 1
            // unless the client weighted it, an explicitly weighted field
            // that is not in the key keeps its weight, and the map is
            // sorted by field name (probed against mongod 9.0.9).
            let mut weight_map: std::collections::BTreeMap<String, i32> =
                std::collections::BTreeMap::new();
            for field in &text_fields {
                weight_map.insert(field.clone(), crate::text::DEFAULT_WEIGHT);
            }
            for (field, weight) in &options.weights {
                weight_map.insert(field.clone(), *weight);
            }
            let weights: Vec<(String, i32)> = weight_map.into_iter().collect();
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
            prepare_unique: false,
            sparse,
            partial_filter,
            bucket_size,
            wildcard_prefix,
            geo,
            text,
            plugin_key,
            hashed_field,
            hidden: false,
            multikey: false,
            multikey_paths: Vec::new(),
            fallback_keys: false,
            numeric_types: 0,
        })
    }

    /// True when this index has exactly one key component.
    pub fn is_single_field(&self) -> bool {
        self.fields.len() == 1
    }

    /// Whether a write may not take a key another document already holds: a
    /// unique index, or one prepared for uniqueness (`prepareUnique`).
    pub fn enforces_unique(&self) -> bool {
        self.unique || self.prepare_unique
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

/// A `collMod` change to one index, already parsed and shape-checked by the
/// command layer: which index, and which of its options change. `None` in a
/// field means "leave it alone".
#[derive(Clone, Debug, Default)]
pub struct CollModIndexChange {
    /// The index's name, or its key pattern; exactly one is set.
    pub name: Option<String>,
    pub key: Option<Document>,
    pub hidden: Option<bool>,
    pub expire_after_seconds: Option<i32>,
    pub unique: Option<bool>,
    pub prepare_unique: Option<bool>,
}

/// What a `collMod` index change did, for the reply mongod sends back.
#[derive(Clone, Debug, Default)]
pub struct CollModIndexReply {
    /// `(old, new)` when `hidden` changed.
    pub hidden: Option<(bool, bool)>,
    /// `(old, new)` when `expireAfterSeconds` was asked for; `old` is `None`
    /// when the index carried none.
    pub expire_after_seconds: Option<(Option<i32>, i32)>,
    /// `(old, new)` when `prepareUnique` changed.
    pub prepare_unique: Option<(bool, bool)>,
    /// The new value when the index became unique.
    pub unique: Option<bool>,
}

impl CollModIndexReply {
    /// Whether the change touched any option (the reply fields the caller
    /// fills are the ones that changed).
    pub fn is_empty(&self) -> bool {
        self.hidden.is_none()
            && self.expire_after_seconds.is_none()
            && self.prepare_unique.is_none()
            && self.unique.is_none()
    }
}

/// One entry of `listIndexes`: the index as the client created it.
#[derive(Clone, Debug)]
pub struct IndexInfo {
    pub name: String,
    pub key: Document,
    pub expire_after_seconds: Option<i32>,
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
    /// The time-series bucket size the client asked for, echoed by
    /// `listIndexes` as a double, like mongod.
    pub bucket_size: Option<f64>,
    /// mongod echoes `hidden: true` for a hidden index.
    pub hidden: bool,
    /// mongod echoes `prepareUnique: true` for an index prepared for
    /// uniqueness.
    pub prepare_unique: bool,
}

/// Explicit index hint chosen by the caller (`hint` option on `find`, `count`,
/// `distinct`, or `aggregate`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexHint {
    /// Force a collection scan in natural insertion order (`{$natural: 1}` or
    /// `{$natural: -1}`).
    Natural { descending: bool },
    /// Force the implicit `_id_` primary key index (`"_id_"` or `{_id: 1}`).
    Id,
    /// Force a specific named secondary index.
    Named(String),
}

/// One indexed branch of a multi-index `$or` union plan.
#[derive(Clone, Debug)]
pub struct OrBranchPlan {
    pub index_name: String,
    pub index_key: Document,
    pub index_bounds: Option<Document>,
    pub index_shape: Option<IndexShape>,
}

/// The plan a `find` would follow, as `explain` reports it.
#[derive(Clone, Debug)]
pub struct FindPlan {
    /// Index used to narrow the query, if any. `None` = collection scan (unless
    /// `or_branches` is set).
    pub index_name: Option<String>,
    /// The winning index's key pattern, when `index_name` is set.
    pub index_key: Option<Document>,
    /// The winning index's bounds, as mongod's explain renders them. Only a
    /// hashed index reports bounds (`{"a": ["[12345, 12345]"]}`); other
    /// index types leave this empty.
    pub index_bounds: Option<Document>,
    /// The winning index's shape, the flags mongod's explain reports
    /// beside the index's name.
    pub index_shape: Option<IndexShape>,
    /// When set, the query plans as a multi-branch `OR` index union over these
    /// per-branch `IXSCAN` stages.
    pub or_branches: Option<Vec<OrBranchPlan>>,
    /// Scan direction (`"forward"` or `"backward"`, e.g. for `{$natural: -1}`).
    pub direction: &'static str,
    /// Index entries the plan reads (all documents for a collection scan).
    pub keys_examined: usize,
    /// Documents the plan fetches and matches against.
    pub docs_examined: usize,
    /// Documents the plan returns before limit/skip/projection.
    pub n_returned: usize,
    /// Documents in the collection.
    pub total_docs: usize,
    /// The part of the filter the chosen plan does not answer, mongod's
    /// FETCH (or COLLSCAN) `filter`, in the matcher's normalized form. `None`
    /// when the plan answers the whole predicate.
    pub residual_filter: Option<Document>,
}

/// The index walk a sorted find rides, as mongod's plan names it: the sort
/// IS the index's own order, so the plan is the walk, backwards through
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
    /// The index's shape, the flags mongod's explain reports beside the
    /// index's name.
    pub shape: Option<IndexShape>,
    /// Index entries the walk read (executionStats).
    pub keys_examined: Option<usize>,
    /// Documents the walk fetched.
    pub docs_examined: Option<usize>,
    /// Documents the walk returned.
    pub n_returned: Option<usize>,
    /// The part of the filter the walk's bounds do not answer, mongod's
    /// FETCH `filter`, normalized.
    pub residual_filter: Option<Document>,
}

/// What an ordered walk read, fetched and returned, the counts mongod's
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
/// names no bounds at all, and an equality names none either, mongod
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

/// The shape mongod's explain reports beside the `_id_` index's name: the
/// primary key is unique, never sparse or partial, and never multikey (an
/// array is not a legal `_id`), and the one path it covers expands nothing.
pub fn id_index_shape() -> IndexShape {
    IndexShape {
        multikey: false,
        multikey_paths: {
            let mut paths = Document::new();
            paths.insert("_id", Bson::Array(Vec::new()));
            paths
        },
        unique: true,
        sparse: false,
        partial: false,
    }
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

/// True when an index component's constraint admits exactly ONE key: an
/// equality (a plain value, `$eq`, or a one-element `$in`). A multi-value
/// `$in` is several keys, and a range is every key between them, so neither
/// leaves the walk ordered on the components that follow.
fn constraint_is_point(constraint: &ComponentConstraint) -> bool {
    match constraint {
        ComponentConstraint::Exact(_) => true,
        ComponentConstraint::OneOf(keys) => keys.len() == 1,
        ComponentConstraint::Range { lower, upper } => match (lower, upper) {
            (Bound::Included(lo), Bound::Included(hi)) => lo == hi,
            _ => false,
        },
    }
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
/// with a memmove, measured ~20ns, where an `OrdMap` insert costs ~2µs of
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

/// A leaf's record ids, WITHOUT a heap allocation per leaf.
///
/// An index walk asks EVERY leaf for its ids, and a boxed iterator per leaf
/// is one heap allocation per leaf: a 20,000-entry index holds one leaf per
/// key, so a range over 10,000 of them allocated 10,000 times per query.
/// The two common shapes are enumerated directly, with no allocation and no
/// virtual dispatch; only the spilled arm (a leaf over `INLINE_MAX_RIDS`
/// record ids) boxes, and that one is rare.
pub enum LeafIdIter<'a> {
    Empty,
    Inline(std::iter::Copied<std::slice::Iter<'a, u64>>),
    InlineRev(std::iter::Copied<std::iter::Rev<std::slice::Iter<'a, u64>>>),
    Tree(Box<dyn Iterator<Item = u64> + 'a>),
    TreeRev(Box<dyn Iterator<Item = u64> + 'a>),
}

impl Iterator for LeafIdIter<'_> {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        match self {
            LeafIdIter::Empty => None,
            LeafIdIter::Inline(v) => v.next(),
            LeafIdIter::InlineRev(v) => v.next(),
            LeafIdIter::Tree(v) => v.next(),
            LeafIdIter::TreeRev(v) => v.next(),
        }
    }
}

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

    /// Build a leaf from an ASCENDING run of record ids, the Sorter-ordered
    /// bulk load's leaf constructor. One copy for the common inline case, no
    /// per-insert binary search.
    pub(crate) fn from_sorted_rids(rids: &[u64]) -> LeafIds {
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
    pub fn keys(&self) -> LeafIdIter<'_> {
        match self {
            LeafIds::Empty => LeafIdIter::Empty,
            LeafIds::Inline(v) => LeafIdIter::Inline(v.iter().copied()),
            LeafIds::Tree(m) => LeafIdIter::Tree(Box::new(m.keys().copied())),
        }
    }

    /// Record ids in ascending or descending order. mongod walks a btree
    /// backward for a descending sort, which returns an equal-key leaf's
    /// records in REVERSE record order (probed 9.0.9: an indexed
    /// `sort {a:-1}` ties rid-descending, while the unindexed sort ties
    /// rid-ascending), so an ordered walk must ask its leaves for direction.
    pub fn keys_directed(&self, ascending: bool) -> LeafIdIter<'_> {
        match (self, ascending) {
            (LeafIds::Empty, _) => LeafIdIter::Empty,
            (LeafIds::Inline(v), true) => LeafIdIter::Inline(v.iter().copied()),
            (LeafIds::Inline(v), false) => LeafIdIter::InlineRev(v.iter().rev().copied()),
            (LeafIds::Tree(m), true) => LeafIdIter::Tree(Box::new(m.keys().copied())),
            (LeafIds::Tree(m), false) => LeafIdIter::TreeRev(Box::new(m.keys().rev().copied())),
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
    /// keys its index entries by RecordId; so does this tree, an 8-byte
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
/// `OrdMap<Vec<u8>, IndexTree>`, the gap that kept single-field index
/// builds behind mongod. Compound, wildcard and text specs keep the nested
/// tree: their entries are genuinely multi-component.
#[derive(Clone)]
pub enum IndexEntry {
    /// Single-field shape: encoded key -> leaf page of record ids.
    Flat(FlatIndex),
    /// Multi-component shape: one nested level per key component.
    Tree(IndexTree),
}

/// A single-field index's one key level: every distinct encoded key in byte
/// order with its leaf page, the shape mongod's index btree stores.
///
/// A build produces its pairs already in key order, so the level arrives as
/// one sorted array: the cost of storing 500,000 entries is the cost of
/// writing 500,000 entries out, not a B-tree walk per distinct key, which a
/// high-cardinality key pays once per entry and a hundred-value key pays a
/// hundred times. mongod's sorter writes its leaves straight out of the
/// sorted run and walks nothing per entry; the array is that shape.
///
/// The first write turns the array into the `OrdMap` the incremental path
/// mutates in place (`get_mut`, `insert`, `remove`). That conversion is a
/// build in miniature, paid once by an index that is written to rather than
/// once per built entry, and a read-only index never pays it at all.
#[derive(Clone)]
pub enum FlatIndex {
    /// Bulk-built: ascending key order, shared so a clone (a fork, a
    /// snapshot) costs a refcount instead of a copy of the level.
    Sorted(Arc<Vec<(Vec<u8>, LeafIds)>>),
    /// Written to since it was built: the copy-on-write map.
    Map(OrdMap<Vec<u8>, LeafIds>),
}

impl FlatIndex {
    /// An index level with no entries.
    pub fn empty() -> FlatIndex {
        FlatIndex::Sorted(Arc::default())
    }

    /// The bulk builder's output: pairs already in ascending key order, one
    /// pair per distinct key.
    pub(super) fn from_sorted(pairs: Vec<(Vec<u8>, LeafIds)>) -> FlatIndex {
        FlatIndex::Sorted(Arc::new(pairs))
    }

    /// The map the write path mutates, converting a built array once.
    fn as_map(&mut self) -> &mut OrdMap<Vec<u8>, LeafIds> {
        if let FlatIndex::Sorted(sorted) = self {
            let pairs = match Arc::try_unwrap(std::mem::take(sorted)) {
                Ok(pairs) => pairs,
                Err(shared) => (*shared).clone(),
            };
            let mut map = OrdMap::new();
            for (key, leaf) in pairs {
                map.insert(key, leaf);
            }
            *self = FlatIndex::Map(map);
        }
        match self {
            FlatIndex::Map(map) => map,
            FlatIndex::Sorted(_) => unreachable!("the array is converted above"),
        }
    }

    /// The leaf at an exact key.
    pub fn get(&self, key: &[u8]) -> Option<&LeafIds> {
        match self {
            FlatIndex::Sorted(sorted) => sorted
                .binary_search_by(|(k, _)| k.as_slice().cmp(key))
                .ok()
                .map(|at| &sorted[at].1),
            FlatIndex::Map(map) => map.get(key),
        }
    }

    fn get_key_value(&self, key: &[u8]) -> Option<(&Vec<u8>, &LeafIds)> {
        match self {
            FlatIndex::Sorted(sorted) => sorted
                .binary_search_by(|(k, _)| k.as_slice().cmp(key))
                .ok()
                .map(|at| (&sorted[at].0, &sorted[at].1)),
            FlatIndex::Map(map) => map.get_key_value(key),
        }
    }

    fn contains_key(&self, key: &[u8]) -> bool {
        match self {
            FlatIndex::Sorted(sorted) => sorted
                .binary_search_by(|(k, _)| k.as_slice().cmp(key))
                .is_ok(),
            FlatIndex::Map(map) => map.contains_key(key),
        }
    }

    /// Distinct keys held.
    pub fn len(&self) -> usize {
        match self {
            FlatIndex::Sorted(sorted) => sorted.len(),
            FlatIndex::Map(map) => map.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every leaf, in key order.
    pub fn values(&self) -> Box<dyn Iterator<Item = &LeafIds> + '_> {
        match self {
            FlatIndex::Sorted(sorted) => Box::new(sorted.iter().map(|(_, leaf)| leaf)),
            FlatIndex::Map(map) => Box::new(map.values()),
        }
    }

    /// Every (key, leaf) pair, in key order.
    pub fn iter(&self) -> Box<dyn DoubleEndedIterator<Item = (&Vec<u8>, &LeafIds)> + '_> {
        match self {
            FlatIndex::Sorted(sorted) => Box::new(sorted.iter().map(|(key, leaf)| (key, leaf))),
            FlatIndex::Map(map) => Box::new(map.iter()),
        }
    }

    /// The (key, leaf) pairs inside a key range, in key order.
    pub fn range<R: std::ops::RangeBounds<Vec<u8>>>(
        &self,
        range: R,
    ) -> Box<dyn DoubleEndedIterator<Item = (&Vec<u8>, &LeafIds)> + '_> {
        match self {
            FlatIndex::Sorted(sorted) => {
                let start = match range.start_bound() {
                    Bound::Included(lo) => sorted.partition_point(|(k, _)| k.as_slice() < &lo[..]),
                    Bound::Excluded(lo) => sorted.partition_point(|(k, _)| k.as_slice() <= &lo[..]),
                    Bound::Unbounded => 0,
                };
                let end = match range.end_bound() {
                    Bound::Included(hi) => sorted.partition_point(|(k, _)| k.as_slice() <= &hi[..]),
                    Bound::Excluded(hi) => sorted.partition_point(|(k, _)| k.as_slice() < &hi[..]),
                    Bound::Unbounded => sorted.len(),
                };
                let start = start.min(end);
                Box::new(sorted[start..end].iter().map(|(key, leaf)| (key, leaf)))
            }
            FlatIndex::Map(map) => {
                Box::new(map.range((range.start_bound().cloned(), range.end_bound().cloned())))
            }
        }
    }

    /// Add a record id under a key, creating the key's leaf when it is new.
    /// Returns the exact change in `estimated_bytes()` for this flat index.
    pub fn insert_rid(&mut self, key: &Vec<u8>, rid: u64) -> isize {
        let map = self.as_map();
        match map.get_mut(key) {
            Some(leaf) => {
                let before = leaf.bytes();
                leaf.insert(rid);
                leaf.bytes() as isize - before as isize
            }
            None => {
                let leaf = LeafIds::Inline(vec![rid]);
                let delta = (key.len() + 8 + leaf.bytes()) as isize;
                map.insert(key.clone(), leaf);
                delta
            }
        }
    }

    /// Drop a record id from under a key, dropping the key when its leaf
    /// empties. Returns the exact change in `estimated_bytes()`.
    pub fn remove_rid(&mut self, key: &Vec<u8>, rid: u64) -> isize {
        let map = self.as_map();
        let (delta, empty_after) = {
            let Some(leaf) = map.get_mut(key) else {
                return 0;
            };
            let before = leaf.bytes();
            leaf.remove(rid);
            let after = leaf.bytes();
            (after as isize - before as isize, leaf.is_empty())
        };
        if empty_after {
            map.remove(key);
            delta - (key.len() + 8) as isize
        } else {
            delta
        }
    }
}

// Manual thread-safety impls, for the same reason as `IndexTree`'s: the
// derived bounds walk the `im` chunk types into a trait-solver overflow.
// Both arms hold only plain owned data (`Vec<u8>`, `u64`, `()`), so the
// structures genuinely are `Send`/`Sync`.
unsafe impl Send for IndexEntry {}
unsafe impl Sync for IndexEntry {}

/// True when a spec's entries are single-component keys, stored in the
/// flat [`IndexEntry::Flat`] shape. One predicate for the build branch, the
/// incremental write path and every consumer dispatch, the three must
/// never disagree about how an index is stored.
pub fn index_entry_is_flat(spec: &IndexSpec) -> bool {
    spec.fields.len() == 1
        && spec.wildcard_prefix.is_none()
        && spec.text.is_none()
        && !spec.fields[0].0.contains('.')
}

impl IndexEntry {
    /// Insert a record id at one single-component path (flat) or any path
    /// (tree). Returns the exact change in `estimated_bytes()`.
    pub fn insert_path(&mut self, path: &[Vec<u8>], rid: u64) -> isize {
        match self {
            IndexEntry::Flat(level) => {
                let Some(key) = path.first() else {
                    return 0;
                };
                level.insert_rid(key, rid)
            }
            IndexEntry::Tree(tree) => tree.insert_path(path, rid),
        }
    }

    /// Remove a record id at one path; empty leaves/nodes are pruned.
    /// Returns the exact change in `estimated_bytes()`.
    pub fn remove_path(&mut self, path: &[Vec<u8>], rid: u64) -> isize {
        match self {
            IndexEntry::Flat(level) => {
                let Some(key) = path.first() else {
                    return 0;
                };
                level.remove_rid(key, rid)
            }
            IndexEntry::Tree(tree) => tree.remove_path(path, rid),
        }
    }

    /// Record ids at an exact key path (ascending).
    pub fn ids_at_path(&self, path: &[Vec<u8>]) -> Vec<u64> {
        match self {
            IndexEntry::Flat(level) => match path.first().and_then(|k| level.get(k)) {
                Some(leaf) => leaf.keys().collect(),
                None => Vec::new(),
            },
            IndexEntry::Tree(tree) => tree.ids_at_path(path),
        }
    }

    /// Every record id in the index.
    pub fn collect_ids(&self, out: &mut Vec<u64>) {
        match self {
            IndexEntry::Flat(level) => {
                for leaf in level.values() {
                    out.extend(leaf.keys());
                }
            }
            IndexEntry::Tree(tree) => tree.collect_ids(out),
        }
    }

    /// Number of record ids stored (O(entries)).
    pub fn total_ids(&self) -> usize {
        match self {
            IndexEntry::Flat(level) => level.values().map(LeafIds::len).sum(),
            IndexEntry::Tree(tree) => tree.total_ids(),
        }
    }

    /// The index's own key bytes plus small per-entry overhead.
    pub fn estimated_bytes(&self) -> usize {
        match self {
            IndexEntry::Flat(level) => level
                .iter()
                .map(|(k, leaf)| k.len() + 8 + leaf.bytes())
                .sum(),
            IndexEntry::Tree(tree) => tree.estimated_bytes(),
        }
    }

    /// One record id from anywhere in the index, for representative-document
    /// lookups such as `distinct`.
    pub fn representative_id(&self) -> Option<u64> {
        match self {
            IndexEntry::Flat(level) => level.values().find_map(|l| l.keys().next()),
            IndexEntry::Tree(tree) => tree.representative_id(),
        }
    }

    /// The top level as (encoded key, leaf) pairs in key order. The flat
    /// shape's level IS the whole index; a tree exposes its direct children
    /// (for single-field trees, those children are the leaves).
    pub fn level_iter(&self) -> Box<dyn Iterator<Item = (&Vec<u8>, &LeafIds)> + '_> {
        match self {
            IndexEntry::Flat(level) => Box::new(level.iter()),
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
            IndexEntry::Flat(level) => Box::new(level.range((lo, hi))),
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
    pub fn insert_path(&mut self, path: &[Vec<u8>], rid: u64) -> isize {
        let Some((head, rest)) = path.split_first() else {
            let before = self.ids.bytes();
            self.ids.insert(rid);
            return self.ids.bytes() as isize - before as isize;
        };
        match self.children.get_mut(head) {
            Some(child) => child.insert_path(rest, rid),
            None => {
                let mut child = IndexTree::default();
                let sub = child.insert_path(rest, rid);
                self.children.insert(head.clone(), child);
                (head.len() + 8) as isize + sub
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
    fn remove_path(&mut self, path: &[Vec<u8>], rid: u64) -> isize {
        let Some((head, rest)) = path.split_first() else {
            let before = self.ids.bytes();
            self.ids.remove(rid);
            return self.ids.bytes() as isize - before as isize;
        };
        let (sub, empty_after) = {
            let Some(child) = self.children.get_mut(head) else {
                return 0;
            };
            let sub = child.remove_path(rest, rid);
            (sub, child.ids.is_empty() && child.children.is_empty())
        };
        if empty_after {
            self.children.remove(head);
            sub - (head.len() + 8) as isize
        } else {
            sub
        }
    }

    /// Number of ids stored at or below this node (O(subtree); a clean leaf
    /// level makes it O(1) per visited node, `im` OrdMap size is O(1)).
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
    /// this key?", the answer decides whether a write is a duplicate.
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
/// so the index is marked incomplete and never used to narrow a query, a
/// missing candidate would silently drop a matching document.
const MAX_INDEX_PATHS_PER_DOC: usize = 10_000;

/// What a capped collection's `max` holds when the caller asked for no cap:
/// `create {capped: true, size, max: 0}` keeps every document and reports
/// `max: 2147483647` (probed 9.0.9), the largest cap mongod stores.
pub const CAPPED_MAX_DOCS_UNLIMITED: usize = i32::MAX as usize;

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
/// sign of a zero folded away, so -0.0 and 0.0, the same number to mongod
/// (probed 9.0.9: a `$lookup` joins them, a `$group` merges them), stay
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
/// that on BOTH sides, once per foreign document to build the index, once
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

    /// The foreign positions whose value is the same value as `value`,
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

/// The BSON type tag a comparison bound is bracketed to, when its value has
/// one.
///
/// A comparison matches inside ONE type bracket: `$lt: 1` matches numbers
/// below 1 and never a string, an oid or a null that happens to sort lower
/// in the key space. NaN stays off ranges (it matches nothing in the
/// matcher, but bracketing it would admit every number).
pub(crate) fn range_type_tag(v: &Bson) -> Option<u8> {
    match v {
        Bson::Double(d) if d.is_nan() => None,
        Bson::Decimal128(d) if crate::dec128::decode(d).nan => None,
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => {
            Some(crate::document::TAG_NUMBER)
        }
        Bson::String(_) => Some(crate::document::TAG_STRING),
        Bson::ObjectId(_) => Some(crate::document::TAG_OBJECT_ID),
        Bson::Boolean(_) => Some(crate::document::TAG_BOOLEAN),
        Bson::DateTime(_) => Some(crate::document::TAG_DATE),
        _ => None,
    }
}

/// The bounds of a comparison range, closed on any unbounded side by the
/// operand's own BSON type tag.
///
/// Keys encode as `[tag, ...]`, and the tag orders them: every key of tag
/// `t` sorts at or after `[t]` and before `[t + 1]`. A one-byte sentinel is
/// therefore the tightest bound that admits every value of the bracket and
/// no value of another type, which is exactly what mongod's type bracketing
/// matches. Every lane that turns a comparison into index bounds goes
/// through here, so no lane can walk a range that reaches outside its
/// bracket (a `$lte` with no lower bound would otherwise start at the
/// bottom of the key space and answer nulls and every lower type).
pub(crate) fn bracketed_range(
    lower: Option<(Vec<u8>, bool)>,
    upper: Option<(Vec<u8>, bool)>,
    tag: u8,
) -> (Bound<Vec<u8>>, Bound<Vec<u8>>) {
    let lower = match lower {
        Some((k, true)) => Bound::Included(k),
        Some((k, false)) => Bound::Excluded(k),
        None => Bound::Included(vec![tag]),
    };
    let upper = match upper {
        Some((k, true)) => Bound::Included(k),
        Some((k, false)) => Bound::Excluded(k),
        None => Bound::Excluded(vec![tag.saturating_add(1)]),
    };
    (lower, upper)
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
        // A regex in the value position is a MATCH EXPRESSION, not an
        // equality (probed 9.0.9: `{s: /^v1/}` returns the strings the
        // pattern matches). `encoded_key` of a regex names the KEY a stored
        // regex value sits under, so an `Exact` lookup here returns only the
        // documents whose field holds an equal regex and drops every string
        // the pattern matches — a wrong answer, and one the re-check cannot
        // recover. Decline and let the matcher answer over a scan.
        if matches!(predicate, Bson::RegularExpression(_)) {
            return None;
        }
        // A nullish predicate probes BOTH index keys — an explicit
        // `undefined` sits under the undefined key, and an explicit `null`
        // and a MISSING field both sit under the null key — and the matcher
        // re-checks the candidates. That is what makes `{a: null}` keep the
        // null and the missing document and drop the explicit `undefined`:
        // mongod's answer, probed 9.0.9 with a raw OP_MSG client on
        // 2026-12-04.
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
    // The bracket a comparison range must stay inside. Bounds of one type
    // only: a pair of different types ANDs to an empty match in the matcher,
    // so the lane declines and lets the matcher answer.
    let mut tag: Option<u8> = None;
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
            "$gt" | "$gte" | "$lt" | "$lte" => {
                let bound_tag = range_type_tag(val)?;
                match tag {
                    Some(seen) if seen != bound_tag => return None,
                    _ => tag = Some(bound_tag),
                }
                // A collated string compares through the collator's sort key,
                // exactly as the index encoded it; every other value encodes
                // with its own type tag.
                let key = encoded_key_collated(val, coll);
                match op.as_str() {
                    "$gt" => lower = Some((key, false)),
                    "$gte" => lower = Some((key, true)),
                    "$lt" => upper = Some((key, false)),
                    _ => upper = Some((key, true)),
                }
            }
            "$in" => match val {
                Bson::Array(arr) => {
                    // Whole-array equality inside $in is not a multikey lookup,
                    // an embedded document is not encodable, and a regex
                    // element is a match expression rather than a key
                    // (probed 9.0.9: `{$in:[/^v1/]}` returns the strings the
                    // pattern matches plus a stored regex of the same
                    // pattern+options), so none of them can be looked up.
                    if arr.iter().any(|v| {
                        matches!(
                            v,
                            Bson::Array(_) | Bson::Document(_) | Bson::RegularExpression(_)
                        )
                    }) {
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
    // An equality is already exact. A true range is closed by its operand's
    // type tag on every unbounded side, so the walk cannot leave the bracket
    // the predicate matches inside.
    let (lower_bound, upper_bound) = match (&lower, &upper, tag) {
        (Some((kl, true)), Some((ku, true)), _) if kl == ku => {
            (Bound::Included(kl.clone()), Bound::Included(ku.clone()))
        }
        (_, _, Some(tag)) => bracketed_range(lower, upper, tag),
        // A range the parser cannot bracket (a bound of a type with no tag,
        // or an `$eq` of a nullish value): decline, the matcher answers.
        _ => return None,
    };
    Some(ComponentConstraint::Range {
        lower: lower_bound,
        upper: upper_bound,
    })
}

/// Whether one array element can satisfy every operator in `predicate`
/// together, so a MULTIKEY index may keep intersected bounds for it.
///
/// A multikey index stores one entry per array element and a plain (not
/// `$elemMatch`) predicate is matched against each element independently:
/// `{a: {$gte: 2, $lte: 3}}` on `[1, 5]` matches, because 5 satisfies the
/// lower bound and 1 the upper one, even though no element lies in `[2, 3]`.
/// Bounds intersected from a mixed lower/upper predicate would lose that
/// document. A single operator, several bounds on the same side (one element
/// satisfies all of them at the tightest), `$in` (its constraint names
/// elements the document actually holds) and `$elemMatch` (same-element by
/// definition) all keep their bounds.
fn multikey_bounds_safe(predicate: &Bson) -> bool {
    let Bson::Document(ops) = predicate else {
        return true;
    };
    if !ops.keys().any(|k| k.starts_with('$')) {
        return true;
    }
    let mut lower = false;
    let mut upper = false;
    let mut equality = false;
    let mut count = 0;
    for op in ops.keys() {
        match op.as_str() {
            "$gt" | "$gte" => lower = true,
            "$lt" | "$lte" => upper = true,
            "$eq" => equality = true,
            "$in" | "$elemMatch" => return true,
            // Anything else either declined a constraint already or is a
            // same-element operator the bound builder does not narrow.
            _ => return true,
        }
        count += 1;
    }
    if equality && count > 1 {
        return false;
    }
    !(lower && upper)
}

/// The constraint a multikey index may use for `predicate`: its own when one
/// element can satisfy the whole predicate, the field's full range when the
/// matcher must decide (the index then only supplies candidates).
fn multikey_constraint(predicate: &Bson, constraint: ComponentConstraint) -> ComponentConstraint {
    if multikey_bounds_safe(predicate) {
        constraint
    } else {
        candidate_only_constraint()
    }
}

/// The constraint one index component may narrow a query with, the rule the
/// candidate lane and the sorted walk share.
///
/// A DOTTED path can cross an array: one element can reach the key and
/// another miss it, and this engine stores one key per value it reaches, so
/// `{a: [{b: 1}, {}]}` carries no null key for `{"a.b": null}` although the
/// reference answers that document (probed 9.0.9). A predicate the bounds do
/// not answer exactly therefore narrows nothing on such a path; every other
/// component keeps the rules [`multikey_constraint`] sets.
fn component_constraint(
    spec: &IndexSpec,
    field: &str,
    predicate: &Bson,
    coll: Option<&MongodCollator>,
) -> Option<ComponentConstraint> {
    let constraint = if spec.hashed_field.as_deref() == Some(field) {
        component_constraint_hashed(predicate, coll)
    } else {
        component_constraint_collated(predicate, coll)
    }?;
    if field.contains('.') && !predicate_fully_answered(predicate) {
        return Some(candidate_only_constraint());
    }
    if spec.multikey {
        return Some(multikey_constraint(predicate, constraint));
    }
    Some(constraint)
}

/// The widest constraint an index component can carry: every entry, so the
/// index supplies candidates and the matcher decides.
fn candidate_only_constraint() -> ComponentConstraint {
    ComponentConstraint::Range {
        lower: Bound::Unbounded,
        upper: Bound::Unbounded,
    }
}

/// True when an index's bounds answer this predicate exactly, so mongod's
/// FETCH carries no residual for it.
///
/// Probed on 9.0.9: equality, ranges and `$in`/`$ne`/`$nin` of scalars are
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

/// The encoded index key a hashed index holds for a query value, the query
/// side of [`hashed_component_key`]. A collated hashed index hashes strings
/// through the collator's sort key, exactly as it did on insert.
fn hashed_query_key(v: &Bson, coll: Option<&MongodCollator>) -> Vec<u8> {
    let hashed = match (v, coll) {
        (Bson::String(s), Some(c)) => crate::hashed::hash_collated_string(&c.sort_key(s)),
        _ => crate::hashed::hash_value(v),
    };
    encoded_key(&Bson::Int64(hashed))
}

/// The null and undefined hash buckets: a null-equality query probes both
/// (mongod's own bounds are hash(null) only, which would silently drop an
/// explicit `undefined` value, so the index must surface both buckets).
/// The two index keys a nullish predicate admits: undefined sorts below
/// null (mongod's index key encoding puts undefined below nullish). The matcher then
/// re-checks the candidates, so `{a: null}` keeps the null and the missing
/// document and drops the explicit `undefined` — mongod's answer.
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
/// query value produces mongod's raw unhashed bounds, which match nothing,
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
            // unhashed values, a hashed index never stores array keys, so
            // the scan matches nothing.
            return Some(ComponentConstraint::Exact(encoded_key(predicate)));
        }
        Bson::Document(_) => {}
        scalar => {
            // A regex in the value position is a match expression, not an
            // equality (see `component_constraint_collated`), so no hashed
            // bucket names it.
            if matches!(scalar, Bson::RegularExpression(_)) {
                return None;
            }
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
                            // A regex element is a match expression, not a
                            // hashed value (see the scalar arm above).
                            Bson::RegularExpression(_) => return None,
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
/// the components before it. A prefix shorter than the whole key is fine,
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
fn walk_flat_index(map: &FlatIndex, constraints: &[ComponentConstraint]) -> Vec<u64> {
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
/// match count, mongod counts index entries the same way, never fetching.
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

/// [`count_entries_at`] over the flat shape, one level of leaf sums.
fn count_entries_flat(map: &FlatIndex, constraints: &[ComponentConstraint]) -> usize {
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
/// index key type bytes), so the byte order of the keys IS the canonical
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
/// admits, up to `cap` ids. Returns true when the cap stopped the walk.
///
/// Every level's children are visited in canonical (BSON sort) order, so the
/// ids arrive already in the order an equal-key sort requests, the base of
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

fn walk_index_ordered<'a>(
    entry: &'a IndexEntry,
    constraints: &[ComponentConstraint],
    dirs: &[bool],
    reverse_ids: bool,
    cap: usize,
    out: &mut Vec<(&'a Vec<u8>, u64)>,
) -> WalkEnd {
    if dirs.is_empty() {
        return WalkEnd::Complete;
    }
    match entry {
        IndexEntry::Tree(tree) => {
            walk_ordered_level(tree, 0, None, constraints, dirs, reverse_ids, cap, out)
        }
        IndexEntry::Flat(map) => walk_flat_ordered(map, constraints, dirs, reverse_ids, cap, out),
    }
}

/// The flat twin of [`walk_ordered_level`]: one component level with leaf
/// pages directly under the keys. Ordering rules mirror the tree walk,
/// byte order within one directly-encoded tag group, canonical tag order
/// across groups, canonical sort for constrained key sets, fallback-encoded
/// keys sorted among themselves. Returns `true` when the walk stopped at
/// `cap` (incomplete, the caller must fall back), exactly like the tree
/// walk.
fn walk_flat_ordered<'a>(
    map: &'a FlatIndex,
    constraints: &[ComponentConstraint],
    dirs: &[bool],
    reverse_ids: bool,
    cap: usize,
    out: &mut Vec<(&'a Vec<u8>, u64)>,
) -> WalkEnd {
    fn emit_leaf<'a>(
        key: &'a Vec<u8>,
        leaf: &LeafIds,
        rid_ascending: bool,
        cap: usize,
        out: &mut Vec<(&'a Vec<u8>, u64)>,
    ) -> bool {
        for rid in leaf.keys_directed(rid_ascending) {
            if out.len() >= cap {
                return true;
            }
            out.push((key, rid));
        }
        false
    }
    let ascending = dirs[0];
    let rid_ascending = !reverse_ids;
    match constraints.first() {
        Some(ComponentConstraint::Exact(k)) => match map.get_key_value(k) {
            Some((key, leaf)) => {
                if emit_leaf(key, leaf, rid_ascending, cap, out) {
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
                let iter: Box<dyn Iterator<Item = (&'a Vec<u8>, &'a LeafIds)>> = if ascending {
                    Box::new(range)
                } else {
                    Box::new(range.rev())
                };
                for (key, leaf) in iter {
                    if emit_leaf(key, leaf, rid_ascending, cap, out) {
                        return WalkEnd::Stopped;
                    }
                }
                return WalkEnd::Complete;
            }
            let mut keys: Vec<Vec<u8>> = match constraint {
                ComponentConstraint::OneOf(ks) => {
                    ks.iter().filter(|k| map.contains_key(k)).cloned().collect()
                }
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
                if let Some((key, leaf)) = map.get_key_value(&ek) {
                    if emit_leaf(key, leaf, rid_ascending, cap, out) {
                        return WalkEnd::Stopped;
                    }
                }
            }
            WalkEnd::Complete
        }
        // Unconstrained: canonical order without materializing the level,
        // tag groups in canonical rank order, byte order within a tag.
        None => walk_flat_level_canonical(map, cap, out, ascending, !reverse_ids),
    }
}

fn walk_flat_level_canonical<'a>(
    map: &'a FlatIndex,
    cap: usize,
    out: &mut Vec<(&'a Vec<u8>, u64)>,
    ascending: bool,
    rid_ascending: bool,
) -> WalkEnd {
    fn emit_leaf<'a>(
        key: &'a Vec<u8>,
        leaf: &LeafIds,
        rid_ascending: bool,
        cap: usize,
        out: &mut Vec<(&'a Vec<u8>, u64)>,
    ) -> bool {
        for rid in leaf.keys_directed(rid_ascending) {
            if out.len() >= cap {
                return true;
            }
            out.push((key, rid));
        }
        false
    }
    // The key's type tag IS its place in the canonical order (mongod's
    // index key type bytes), so the map's own byte order IS the canonical
    // order, no type-group probing, no second sort.
    if ascending {
        for (key, leaf) in map.iter() {
            if emit_leaf(key, leaf, rid_ascending, cap, out) {
                return WalkEnd::Stopped;
            }
        }
    } else {
        for (key, leaf) in map.iter().rev() {
            if emit_leaf(key, leaf, rid_ascending, cap, out) {
                return WalkEnd::Stopped;
            }
        }
    }
    WalkEnd::Complete
}

fn walk_ordered_level<'a>(
    node: &'a IndexTree,
    depth: usize,
    key: Option<&'a Vec<u8>>,
    constraints: &[ComponentConstraint],
    dirs: &[bool],
    reverse_ids: bool,
    cap: usize,
    out: &mut Vec<(&'a Vec<u8>, u64)>,
) -> WalkEnd {
    if depth == dirs.len() {
        // A key's equal records come back in record order under a forward
        // scan and reversed under a backward one (probed 9.0.9: an `(g, s)`
        // walk backwards returns one key's records descending, forwards
        // ascending, whatever direction the components themselves carry).
        let leaf_asc = !reverse_ids;
        // A leaf is always reached under a key: the root is entered at depth
        // 0 and `dirs` is never empty here.
        let Some(key) = key else {
            return WalkEnd::Complete;
        };
        for rid in node.ids.keys_directed(leaf_asc) {
            if out.len() >= cap {
                return WalkEnd::Stopped;
            }
            out.push((key, rid));
        }
        return WalkEnd::Complete;
    }
    let ascending = dirs[depth];
    match constraints.get(depth) {
        Some(ComponentConstraint::Exact(k)) => match node.children.get_key_value(k) {
            Some((key, child)) => walk_ordered_level(
                child,
                depth + 1,
                Some(key),
                constraints,
                dirs,
                reverse_ids,
                cap,
                out,
            ),
            None => WalkEnd::Complete,
        },
        // A constrained level admits a bounded key set: materialize it, then
        // visit it in canonical order.
        Some(constraint) => {
            // A range whose bounds share one directly-encoded type is ordered
            // by its bytes, so it can be walked lazily, materializing every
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
                            let end = walk_ordered_level(
                                child,
                                depth + 1,
                                Some(key),
                                constraints,
                                dirs,
                                reverse_ids,
                                cap,
                                out,
                            );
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
                            let end = walk_ordered_level(
                                child,
                                depth + 1,
                                Some(key),
                                constraints,
                                dirs,
                                reverse_ids,
                                cap,
                                out,
                            );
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
                if let Some((key, child)) = node.children.get_key_value(&ek) {
                    let end = walk_ordered_level(
                        child,
                        depth + 1,
                        Some(key),
                        constraints,
                        dirs,
                        reverse_ids,
                        cap,
                        out,
                    );
                    if end != WalkEnd::Complete {
                        return end;
                    }
                }
            }
            WalkEnd::Complete
        }
        // Unconstrained: canonical order without materializing the level,
        // tag groups in canonical rank order, byte order within a tag.
        None => walk_level_canonical(
            node,
            depth,
            constraints,
            dirs,
            reverse_ids,
            cap,
            out,
            ascending,
        ),
    }
}

fn walk_level_canonical<'a>(
    node: &'a IndexTree,
    depth: usize,
    constraints: &[ComponentConstraint],
    dirs: &[bool],
    reverse_ids: bool,
    cap: usize,
    out: &mut Vec<(&'a Vec<u8>, u64)>,
    ascending: bool,
) -> WalkEnd {
    // The key's type tag IS its place in the canonical order (mongod's
    // index key type bytes), so the children map's own byte order IS the
    // canonical order: the walk reads it in order and stops at the cap,
    // instead of sorting the level (which made every unconstrained sorted
    // top-N O(n) at each index level, 10 ms per descending top-100 at 50k
    // docs, defeating the point of walking the index).
    if ascending {
        for (key, child) in node.children.iter() {
            let end = walk_ordered_level(
                child,
                depth + 1,
                Some(key),
                constraints,
                dirs,
                reverse_ids,
                cap,
                out,
            );
            if end != WalkEnd::Complete {
                return end;
            }
        }
    } else {
        for (key, child) in node.children.iter().rev() {
            let end = walk_ordered_level(
                child,
                depth + 1,
                Some(key),
                constraints,
                dirs,
                reverse_ids,
                cap,
                out,
            );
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
    // The exact serialized length, mongod's per-document cap and every
    // reported size measure the same number (probed 9.0.9: a
    // {_id: Int32, s: string} doc is 22 bytes + string length). Computed by
    // walking the value tree, not serializing: one pass, no allocation.
    crate::document::bson_encoded_len(doc).unwrap_or(200)
}

/// Key(s) a document contributes to a secondary index. Arrays are multikey:
/// each element becomes its own entry, like MongoDB. Path resolution descends
/// into arrays along the way, so an index on `items.price` holds one entry per
/// element's price, the same values the matcher resolves for `items.price`,
/// which is what keeps indexed and scanned queries in agreement.
/// Key(s) a document contributes to a secondary index, collation-aware:
/// strings carry the index collator's sort key when the index has one; the
/// `_id` index and simple indexes keep the plain byte keys. Arrays are
/// multikey: each element becomes its own entry, like MongoDB. Path
/// resolution descends into arrays along the way, so an index on `items.price`
/// holds one entry per element's price, the same values the matcher resolves
/// for `items.price`, which is what keeps indexed and scanned queries in
/// agreement.
fn index_keys_collated(field: &str, doc: &Document, coll: Option<&MongodCollator>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    for value in get_path_values(doc, field) {
        // A final array expands one entry per element (multikey), including
        // the top-level arrays this used to handle directly. An EMPTY array
        // contributes the UNDEFINED key, mongod's key generator (probed:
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

/// The index keys one stored document contributes to a single index field,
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
        // array contributes the UNDEFINED key, the parsed path's probed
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

/// A stored document holds an ARRAY under one of the index's fields, the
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

/// Resolve a hashed-index path over stored bytes, the raw twin of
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

/// A stored document's scalar leaves, keyed by path, the raw twin of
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

/// The bit this document contributes to a single-field index's
/// [`IndexSpec::numeric_types`] mask, or 0 when the indexed value is not a
/// number (or the spec is not the plain single-field shape the covered lane
/// serves). One `find_element`, the same read the key extraction already
/// does for this shape.
pub(crate) fn index_numeric_type_bit(spec: &IndexSpec, bytes: &[u8]) -> u8 {
    if spec.fields.len() != 1
        || spec.wildcard_prefix.is_some()
        || spec.hashed_field.is_some()
        || spec.fields[0].0.contains('.')
    {
        return 0;
    }
    let (field, _) = &spec.fields[0];
    let Some(el) = crate::raw::find_element(bytes, field) else {
        return 0;
    };
    match el.ty() {
        0x10 => NUMERIC_INT32,
        0x12 => NUMERIC_INT64,
        0x01 => NUMERIC_DOUBLE,
        0x13 => NUMERIC_DECIMAL128,
        _ => 0,
    }
}

/// The index paths a STORED document contributes, the raw twin of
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
/// key generator does: arrays are never traversed or expanded, an array at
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
    // A single top-level component (the overwhelmingly common index shape,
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
                // included, mongod keeps {a: []} in a sparse index because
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
/// `{ email: "a@x.io" }`, unquoted field names, double-quoted strings.
pub fn render_dup_key(key: &Document) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(key.len());
    for (k, v) in key {
        parts.push(format!("{}: {}", k, render_bson_value(v)));
    }
    format!("{{ {} }}", parts.join(", "))
}

/// Render a document the way mongod prints an index SPEC in error messages:
/// `{ key: { a: 1 }, name: "x" }`, unquoted field names, double-quoted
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

/// One BSON value in mongod's ELEMENT rendering (the `_id: { a: 1 }` of
/// an immutable-field message): a document renders with spaces around
/// the braces, an array the same way, a string is quoted, and a double
/// keeps its `.0`.
pub fn render_mongod_value(v: &Bson) -> String {
    match v {
        Bson::Double(d) if d.is_nan() => "nan".to_string(),
        Bson::Double(d) if d.is_infinite() => {
            if *d > 0.0 {
                "inf".to_string()
            } else {
                "-inf".to_string()
            }
        }
        Bson::Double(d) => {
            if d.fract() == 0.0 && d.is_finite() && d.abs() < 1e15 {
                format!("{d:.1}")
            } else {
                format!("{d}")
            }
        }
        Bson::Document(d) => {
            let parts: Vec<String> = d
                .iter()
                .map(|(k, val)| format!("{k}: {}", render_mongod_value(val)))
                .collect();
            format!("{{ {} }}", parts.join(", "))
        }
        Bson::Array(items) => {
            let inner = items
                .iter()
                .map(render_mongod_value)
                .collect::<Vec<_>>()
                .join(", ");
            format!("[ {inner} ]")
        }
        Bson::String(s) => format!("{s:?}"),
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
    /// Primary record store: mongod's shape, RecordId -> document. The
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
    /// The key is an [`IdKey`], the same encoded bytes, held inline when
    /// they fit. `im`'s B-tree clones the key at every level it descends,
    /// so a `Vec<u8>` key paid a heap allocation per level; the inline key
    /// is a copy.
    pub id_index: OrdMap<IdKey, u64>,
    /// The `_id` index in the collection's own collation, when one is
    /// needed: the same value -> record id mapping keyed by
    /// [`IdKey::of_collated`], so its order IS the collator's order and its
    /// equality IS the collator's equality, exactly like the `_id_` index a
    /// reference server builds in a collated collection.
    ///
    /// It is DERIVED state and exists only when the collection has a
    /// non-simple default collation and at least one top-level string `_id`
    /// has been written (a string is the only type whose collated key
    /// differs). A collated collection keyed by ObjectIds therefore pays
    /// nothing, because the plain map is already in the collator's order for
    /// every value it holds.
    ///
    /// The plain [`Self::id_index`] stays the one the log, the checkpoint and
    /// the transaction delta use: they name a document by its canonical
    /// bytes, which do not depend on the collation, so a replay needs no
    /// collator and this map is rebuilt from the restored records when the
    /// catalog (which carries the collation) is applied.
    pub id_index_collated: Option<OrdMap<IdKey, u64>>,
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
    /// (mongod's rule, a freed RecordId could alias a stale cursor). Also
    /// the insert high-water the tailable cursors tail: RecordId order IS
    /// insertion order, so there is no separate sequence to track.
    pub next_rid: u64,
    /// Exact size of the live documents (BSON + overhead). O(1) reads.
    pub total_bytes: u64,
    /// Incrementally maintained bytes of `_id` + secondary indexes. O(1) reads.
    pub index_bytes: u64,
    /// Incrementally maintained bytes of text-index postings. O(1) reads.
    pub text_postings_bytes: u64,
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
    /// Per-transaction write-set tracker: `None` on every live collection
    /// (zero overhead on autocommit writes), `Some` inside a transaction's
    /// private snapshot once the collection is mutated.
    pub(crate) txn_write_set:
        Option<std::sync::Arc<parking_lot::Mutex<std::collections::HashSet<IdKey>>>>,
}

impl Default for CollectionState {
    fn default() -> Self {
        Self {
            uuid: new_collection_uuid(),
            documents: Default::default(),
            id_index: Default::default(),
            id_index_collated: None,
            indexes: Default::default(),
            index_specs: Default::default(),
            incomplete_indexes: Default::default(),
            options: Default::default(),
            next_rid: Default::default(),
            total_bytes: Default::default(),
            index_bytes: Default::default(),
            text_postings_bytes: Default::default(),
            text_postings: Default::default(),
            default_collation: None,
            id_keys_simple: true,
            log: None,
            txn_write_set: None,
        }
    }
}

/// A random-shaped UUID v4 string. mongod hands every collection one
/// (`info.uuid`); kryptondb generates it at collection creation from the wall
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
    /// batches and yields between them, the foreground is never held off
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
        // it yields between batches too, the reply of the command that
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

/// What a fresh batch wrote: the records it stored, and the documents that
/// were refused, with the document's position in the batch and the reason.
pub(crate) struct FreshBatch {
    pub written: Vec<(Bson, u64, Arc<crate::raw::StoredDoc>)>,
    pub conflicts: Vec<(usize, BatchConflict)>,
}

/// Why a document of a fresh batch was refused.
pub(crate) enum BatchConflict {
    /// The `_id` index already held the key: the record id that holds it.
    Id(u64),
    /// A unique index already held the key: the index's name and the key
    /// the document carries, the payload mongod's E11000 reports.
    Unique { index: String, key: Document },
}

mod id_collated;
mod index_scan;
mod indexes;
mod planning;
mod queries;
mod records;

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
) -> Vec<(KeyShape, Bson)> {
    sort.iter()
        .map(|(field, dir)| {
            if let Bson::Document(meta) = dir {
                if meta.contains_key("$meta") {
                    // The score is computed once per scanned document; the
                    // stored field only exists on the kept clones.
                    return (
                        KeyShape::Value,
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
            let (shape, value) = sort_key(doc, field, desc, coll).parts();
            (shape, value.clone())
        })
        .collect()
}

/// Compare two top-k entries by their key vectors: per field the same
/// comparison the in-memory sort applies, with the desc fields reversed.
fn topk_cmp(
    coll: Option<&MongodCollator>,
    dirs: &[bool],
    a: (&[(KeyShape, Bson)], &Document),
    b: (&[(KeyShape, Bson)], &Document),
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

/// Sort, then skip, then limit, once. Used by every find path.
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
/// mongod's matcher reads the stored record, the `BSONObj` the scan hands
/// it, and never builds a document object graph to answer a predicate.
/// The byte matcher answers the same predicates over the same bytes, and
/// falls back to the parsed matcher for the few that need the whole
/// document at once.
///
/// A scan that filters therefore materializes only the documents it
/// returns: the ones the filter rejects never become a `Document` at all.
fn filter_matches_bytes(
    bytes: &[u8],
    filter: &Document,
    coll: Option<&MongodCollator>,
    compiled: Option<&crate::compiled_expr::CompiledExprs>,
) -> bool {
    match coll {
        Some(c) => crate::document::matches_raw_compiled(bytes, filter, Some(c), compiled),
        None => crate::document::matches_raw_compiled(bytes, filter, None, compiled),
    }
}

/// A mongod-shaped query-planning failure: the code and message the server
/// reports when a query cannot be served (a missing text index, a missing
/// geospatial index, a malformed `$text`/`$near` clause).
#[derive(Clone, Debug)]
pub struct PlanError {
    pub code: i32,
    pub message: String,
    /// Set when the error is a `$near`/`$geoNear` query no index can serve:
    /// the pieces mongod's plan enumerator names when it reports the failure.
    /// The reply layer composes the full sentence, because only it knows the
    /// command's namespace, sort and projection.
    pub geo_near: Option<GeoNearRefusal>,
}

/// The parts of a `$near` query mongod's plan enumerator echoes back when no
/// plan can serve it (code 291).
#[derive(Clone, Debug, PartialEq)]
pub struct GeoNearRefusal {
    /// The geo field the query reads.
    pub field: String,
    /// The distance bound, when the query carried one.
    pub max_distance: Option<f64>,
    /// Whether the query measures on the sphere (`$nearSphere`, or `$geoNear`
    /// with a truthy `spherical`).
    pub near_sphere: bool,
}

impl PlanError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        PlanError {
            code,
            message: message.into(),
            geo_near: None,
        }
    }

    /// The refusal of a `$near` query no index serves.
    fn geo_near(refusal: GeoNearRefusal) -> Self {
        PlanError {
            code: 291,
            message: "unable to find index for $geoNear query".to_string(),
            geo_near: Some(refusal),
        }
    }
}

/// The geospatial predicate of a query, bound to the collection's indexes.
#[derive(Clone, Debug)]
pub struct GeoPlan {
    /// The index type that serves the query. It decides the GEOMETRY
    /// semantics (planar for `2d`, spherical for `2dsphere`); the
    /// distance UNIT follows the operand (see `near_distance`).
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
        /// True when the query point was a legacy coordinate pair. A
        /// `2d` index serves it, and a `2dsphere` index serves it for
        /// `$nearSphere` only (mongod's plan rule).
        legacy: bool,
    },
    /// `$geoWithin`.
    Within(GeoShape),
    /// `$geoIntersects`.
    Intersects(GeoShape),
}

/// The parsed operand of a `$near`/`$nearSphere` query.
struct NearOperand {
    /// The query point.
    shape: GeoShape,
    /// The operand is a legacy coordinate pair.
    legacy: bool,
    /// The operand is the `{$geometry: …}` wrapper, which mongod lets
    /// take no sibling.
    wrapped: bool,
    /// The bound inside the operand document.
    min_distance: Option<f64>,
    max_distance: Option<f64>,
}

/// A sibling beside a `$geoWithin`/`$geoIntersects` shape: mongod's
/// "can't parse extra field", with the field's name and its value.
fn refuse_extra_geo_field(ops: &Document, operator: &str) -> Result<(), PlanError> {
    for (name, value) in ops {
        if name == operator {
            continue;
        }
        return Err(PlanError::new(
            2,
            format!(
                "can't parse extra field: {}: {}",
                name,
                crate::document::render_json_value(value)
            ),
        ));
    }
    Ok(())
}

/// A distance bound BESIDE the `$near` operand: mongod's own codes, the
/// number one and the non-negative one (`$maxDistance` 16895/16896,
/// `$minDistance` 16893/16894).
fn near_sibling_bound(
    name: &str,
    value: Option<&Bson>,
    codes: (i32, i32),
) -> Result<Option<f64>, PlanError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(number) = crate::document::as_f64(value) else {
        return Err(PlanError::new(codes.0, format!("{name} must be a number")));
    };
    if number < 0.0 {
        return Err(PlanError::new(
            codes.1,
            format!("{name} must be non-negative"),
        ));
    }
    Ok(Some(number))
}

/// A distance bound INSIDE the `$near` operand document: mongod's BadValue
/// when it is not a number, or is negative.
fn near_inner_bound(name: &str, value: Option<&Bson>) -> Result<Option<f64>, PlanError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(number) = crate::document::as_f64(value) else {
        return Err(PlanError::new(2, format!("{name} must be a number")));
    };
    if number < 0.0 {
        return Err(PlanError::new(2, format!("{name} must be non-negative")));
    }
    Ok(Some(number))
}

/// The full-text predicate of a query, bound to the collection's text index.
#[derive(Clone, Debug)]
pub struct TextPlan {
    pub spec: TextIndexSpec,
    pub query: TextQuery,
    /// The encoded `_id`s a `$text` query may match, from the text index's
    /// inverted postings, a SUPERSET of the matches (the matcher re-checks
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
    /// postings, no per-document tokenization at all.
    pub scoring: Option<OrdMap<String, OrdMap<Vec<u8>, f64>>>,
}

/// The `$text` clauses a filter carries, as the planner walks it.
///
/// A server allows one text expression per query, and none under `$nor`; both
/// rules are only decidable once the whole filter has been walked, so the walk
/// reports what it saw and [`TextClauses::check`] applies them.
#[derive(Default)]
struct TextClauses {
    seen: usize,
    under_nor: bool,
}

impl TextClauses {
    fn check(&self) -> Result<(), PlanError> {
        if self.seen > 1 {
            return Err(PlanError::new(2, "Too many text expressions"));
        }
        if self.under_nor {
            return Err(PlanError::new(2, "text expression not allowed in nor"));
        }
        Ok(())
    }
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
pub const TEXT_SCORE_FIELD: &str = "$__kryptondb_text_score";

/// Reserved fields carrying `$meta: "sortKey"` / `$meta: "indexKey"` from the
/// find stage to the projection stage. Stripped before the client sees them.
pub const SORT_KEY_FIELD: &str = "$__kryptondb_sort_key";
pub const INDEX_KEY_FIELD: &str = "$__kryptondb_index_key";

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
    /// What the collection's secondary structures hold: the `_id` index, every
    /// secondary index (key bytes plus per-entry overhead) and the text
    /// postings. Costs O(index entries + postings) — a cold-path figure for
    /// `runtimeStatus`, never a write-path read.
    /// Exact estimated bytes of one text index's postings map.
    pub(crate) fn text_postings_entry_bytes(
        by_term: &OrdMap<String, OrdMap<Vec<u8>, f64>>,
    ) -> usize {
        let mut text_bytes = 0usize;
        for (term, by_doc) in by_term {
            text_bytes += term.len() + 8;
            for (id, _) in by_doc {
                text_bytes += id.len() + 16;
            }
        }
        text_bytes
    }

    /// Incrementally maintained `(index_bytes, text_postings_bytes)`. O(1).
    pub fn index_footprint_bytes(&self) -> (usize, usize) {
        (self.index_bytes as usize, self.text_postings_bytes as usize)
    }

    /// Combined index + text postings bytes for `--mem-limit-db` enforcement. O(1).
    pub fn index_and_text_bytes(&self) -> usize {
        self.index_bytes.saturating_add(self.text_postings_bytes) as usize
    }

    /// Combined document + index + text postings bytes. O(1).
    pub fn total_enforced_bytes(&self) -> usize {
        self.total_bytes
            .saturating_add(self.index_bytes)
            .saturating_add(self.text_postings_bytes) as usize
    }

    #[inline]
    pub(crate) fn adjust_index_bytes(&mut self, delta: isize) {
        if delta >= 0 {
            self.index_bytes = self.index_bytes.saturating_add(delta as u64);
        } else {
            self.index_bytes = self.index_bytes.saturating_sub(delta.unsigned_abs() as u64);
        }
    }

    /// Remove an index and its text postings from this collection, updating
    /// `index_bytes` and `text_postings_bytes` accurately.
    pub(crate) fn remove_index_state(&mut self, name: &str) {
        if let Some(entry) = self.indexes.remove(name) {
            self.index_bytes = self
                .index_bytes
                .saturating_sub(entry.estimated_bytes() as u64);
        }
        self.index_specs.remove(name);
        self.incomplete_indexes.remove(name);
        if let Some(postings) = self.text_postings.remove(name) {
            self.text_postings_bytes = self
                .text_postings_bytes
                .saturating_sub(Self::text_postings_entry_bytes(&postings) as u64);
        }
    }

    /// Tailable-cursor fetch: documents inserted strictly after the record
    /// `after` (an id from `next_rid` at cursor-open time), in insertion
    /// order, which is RecordId order, so this is one range scan over the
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
            let mut text = TextClauses::default();
            self.plan_filter_extras(f, &mut extras, &mut text, false)?;
            text.check()?;
        }
        Ok(extras)
    }

    fn plan_filter_extras(
        &self,
        filter: &Document,
        extras: &mut QueryExtras,
        text: &mut TextClauses,
        in_nor: bool,
    ) -> Result<(), PlanError> {
        for (key, value) in filter {
            match key.as_str() {
                "$text" => self.plan_text(value, extras, text, in_nor)?,
                "$and" | "$or" | "$nor" => {
                    let child_nor = in_nor || key == "$nor";
                    if let Bson::Array(arr) = value {
                        for clause in arr {
                            if let Bson::Document(d) = clause {
                                self.plan_filter_extras(d, extras, text, child_nor)?;
                            }
                        }
                    }
                }
                "$not" => {
                    if let Bson::Document(d) = value {
                        self.plan_filter_extras(d, extras, text, in_nor)?;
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
    ///
    /// `text` carries the query-wide rules the walk is collecting (one text
    /// expression per query, none under `$nor`); `in_nor` is where this
    /// clause sits.
    fn plan_text(
        &self,
        value: &Bson,
        extras: &mut QueryExtras,
        text: &mut TextClauses,
        in_nor: bool,
    ) -> Result<(), PlanError> {
        text.seen += 1;
        text.under_nor |= in_nor;
        // The clause's own shape first, then the index, then the language, in
        // the order a server answers them.
        let clause = crate::text::read_clause(value)
            .map_err(|refusal| PlanError::new(refusal.code(), refusal.message()))?;
        let index = self
            .text_index()
            .ok_or_else(|| PlanError::new(27, "text index required for $text query"))?;
        let text_spec = index.text.as_ref().expect("text index");
        let language = clause
            .language
            .unwrap_or_else(|| text_spec.default_language.clone());
        if !crate::text::is_supported_language(&language) {
            return Err(PlanError::new(
                2,
                format!("unsupported language: \"{language}\" for text index version 3"),
            ));
        }
        let options = crate::text::TextOptions {
            case_sensitive: clause.case_sensitive,
            diacritic_sensitive: clause.diacritic_sensitive,
            language: Some(language.clone()),
        };
        let query = crate::text::parse_query(&clause.search, &language, options);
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
    /// The postings are keyed by the document-side stemmed term, exactly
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
        // A phrase is keyed in the index by its TERMS, not by its raw tokens
        // (the phrase "jumping" is stored under "jump"), so the narrowing has
        // to go through the term pipeline or it would drop every candidate
        // the matcher could still accept.
        let language = query.options.language.clone().unwrap_or_default();
        let phrase_sets: Vec<std::collections::HashSet<Vec<u8>>> = query
            .positive_phrase_text
            .iter()
            .map(|text| {
                let terms = crate::text::phrase_index_terms(text, &language, &query.options);
                union(terms.iter().map(|t| posting(t)).collect())
            })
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
        for text in &query.negative_phrase_text {
            let terms = crate::text::phrase_index_terms(text, &language, &query.options);
            for dk in union(terms.iter().map(|t| posting(t)).collect()) {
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
                    let operand = self.plan_near(value, name.as_str())?;
                    // The legacy pair carries its bounds as SIBLINGS
                    // ({loc: {$near: [0,0], $maxDistance: 5}}); the GeoJSON
                    // operand carries them INSIDE itself
                    // ({loc: {$near: {$geometry: pt, $maxDistance: 5}}}).
                    // A sibling bound is checked FIRST, mongod's order: a
                    // bound that is not a number, or is negative, is
                    // refused before the index rule and before the "just
                    // one argument" rule.
                    let sibling_min = near_sibling_bound(
                        "$minDistance",
                        ops.get("$minDistance"),
                        (16893, 16894),
                    )?;
                    let sibling_max = near_sibling_bound(
                        "$maxDistance",
                        ops.get("$maxDistance"),
                        (16895, 16896),
                    )?;
                    // The {$geometry: …} wrapper takes no sibling: mongod's
                    // "just one argument" refusal. (A bare GeoJSON point
                    // takes one, and the legacy pair takes one.)
                    if operand.wrapped {
                        if let Some((field, value)) = ops
                            .iter()
                            .find(|(k, _)| matches!(k.as_str(), "$minDistance" | "$maxDistance"))
                        {
                            return Err(PlanError::new(
                                2,
                                format!(
                                    "geo near accepts just one argument when querying for a GeoJSON point. Extra field found: {}: {}",
                                    field,
                                    crate::document::render_json_value(value),
                                ),
                            ));
                        }
                    }
                    let min_distance = operand.min_distance.or(sibling_min);
                    let max_distance = operand.max_distance.or(sibling_max);
                    op = Some(GeoOp::Near {
                        shape: operand.shape,
                        min_distance,
                        max_distance,
                        spherical,
                        legacy: operand.legacy,
                    });
                }
                "$geoWithin" => {
                    // The shape is the ONLY argument: a sibling is mongod's
                    // "can't parse extra field".
                    refuse_extra_geo_field(ops, name)?;
                    let shape = self.plan_shape(field, value)?;
                    op = Some(GeoOp::Within(shape));
                }
                "$geoIntersects" => {
                    refuse_extra_geo_field(ops, name)?;
                    let shape = self.plan_shape(field, value)?;
                    op = Some(GeoOp::Intersects(shape));
                }
                _ => {}
            }
        }
        let Some(op) = op else { return Ok(()) };
        let index_type = match &op {
            GeoOp::Near {
                legacy,
                spherical,
                max_distance,
                ..
            } => {
                // mongod reports the answerless query through its plan
                // enumerator, which echoes the field, the bound and the sphere
                // flag; the reply layer adds the namespace, the sort and the
                // projection it knows.
                // The sphere flag mongod echoes is set by `$nearSphere` on a
                // LEGACY pair; a GeoJSON operand carries its own spherical CRS
                // and leaves the flag clear (probed 9.0.9: `$nearSphere` over a
                // GeoJSON point reports isNearSphere=0).
                let refusal = || GeoNearRefusal {
                    field: field.to_string(),
                    max_distance: *max_distance,
                    near_sphere: *spherical && *legacy,
                };
                match self.geo_index(field) {
                    // A GeoJSON shape rides a `2dsphere` index, mongod's
                    // plan rule; a `2d` index cannot serve one.
                    Some((t, _)) if t == GeoIndexType::TwoD && !*legacy => {
                        return Err(PlanError::geo_near(refusal()))
                    }
                    // A legacy pair rides a `2d` index, and a
                    // `2dsphere` index serves it only for
                    // `$nearSphere`: `$near` wants a GeoJSON
                    // point there.
                    Some((t, _)) if t == GeoIndexType::TwoDSphere && *legacy && !*spherical => {
                        return Err(PlanError::geo_near(refusal()))
                    }
                    Some((t, _)) => t,
                    None => return Err(PlanError::geo_near(refusal())),
                }
            }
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

    /// `$near`/`$nearSphere` accepts either a GeoJSON point (bare, or inside
    /// `{$geometry: …}`) or a legacy coordinate pair, plus
    /// `$minDistance`/`$maxDistance`. The bool in the result marks a LEGACY
    /// pair, which only a `2d` index serves.
    ///
    /// The operand's own shape is mongod's (probed against mongod 9.0.9): a
    /// scalar operand is *"near must be first in: { $near: 5 }"*, a legacy
    /// array carries TWO or THREE numbers (the third is the altitude) and
    /// anything else is *"invalid point provided to geo near query: { 0: … }"*,
    /// and a `$geometry` that is not a point is *"invalid point in geo near
    /// query $geometry argument: …  <reason>"*.
    fn plan_near(&self, value: &Bson, op_name: &str) -> Result<NearOperand, PlanError> {
        let operand = match value {
            Bson::Document(d) => {
                // The bounds INSIDE the operand document: mongod's
                // BadValue when they are not a number, or are negative.
                let min_distance = near_inner_bound("$minDistance", d.get("$minDistance"))?;
                let max_distance = near_inner_bound("$maxDistance", d.get("$maxDistance"))?;
                if d.contains_key("$geometry") {
                    // The `{$geometry: …}` wrapper. The geometry is a
                    // GeoJSON POINT: mongod validates it BEFORE the
                    // operand's other keys (probed 9.0.9: a polygon beside a
                    // misspelled option answers the geometry's refusal).
                    let Some(Bson::Document(geom)) = d.get("$geometry") else {
                        return Err(PlanError::new(
                            2,
                            "$geometry is required for geo near query".to_string(),
                        ));
                    };
                    let point = near_geometry_point(geom).map_err(|reason| {
                        PlanError::new(
                            2,
                            format!(
                                "invalid point in geo near query $geometry argument: {}  {}",
                                crate::document::render_json_value(&Bson::Document(geom.clone())),
                                reason,
                            ),
                        )
                    })?;
                    // The operand document's own keys are closed: a
                    // misspelled option is mongod's "invalid argument in
                    // geo near query". Without it the bound would be IGNORED
                    // and the answer would be a different set of documents.
                    for key in d.keys() {
                        if !matches!(key.as_str(), "$geometry" | "$minDistance" | "$maxDistance") {
                            return Err(PlanError::new(
                                2,
                                format!("invalid argument in geo near query: {key}"),
                            ));
                        }
                    }
                    NearOperand {
                        shape: GeoShape::Geometry(crate::geo::Geometry::Point(point)),
                        legacy: false,
                        wrapped: true,
                        min_distance,
                        max_distance,
                    }
                } else {
                    // A BARE GeoJSON point: {loc: {$near: {type: "Point",
                    // coordinates: [x, y]}}}. Only a point is a point.
                    let Some(point) = near_bare_point(d) else {
                        return Err(PlanError::new(
                            2,
                            format!(
                                "invalid point provided to geo near query: {}",
                                crate::document::render_json_value(value)
                            ),
                        ));
                    };
                    NearOperand {
                        shape: GeoShape::Geometry(crate::geo::Geometry::Point(point)),
                        legacy: false,
                        wrapped: false,
                        min_distance: None,
                        max_distance: None,
                    }
                }
            }
            Bson::Array(items) => {
                // A legacy coordinate pair: mongod reads TWO or THREE
                // numbers (the third is the altitude) and refuses anything
                // else, naming the whole array.
                let numeric = items
                    .iter()
                    .all(|v| matches!(v, Bson::Double(_) | Bson::Int32(_) | Bson::Int64(_)));
                if !(items.len() == 2 || items.len() == 3) || !numeric {
                    return Err(PlanError::new(
                        2,
                        format!(
                            "invalid point provided to geo near query: {}",
                            render_index_document(items)
                        ),
                    ));
                }
                NearOperand {
                    shape: GeoShape::Geometry(crate::geo::Geometry::Point(crate::geo::Point::new(
                        geo_number(&items[0]),
                        geo_number(&items[1]),
                    ))),
                    legacy: true,
                    wrapped: false,
                    min_distance: None,
                    max_distance: None,
                }
            }
            other => {
                // A scalar operand: mongod's "near must be first in".
                return Err(PlanError::new(
                    2,
                    format!(
                        "near must be first in: {{ {}: {} }}",
                        op_name,
                        crate::document::render_json_value(other)
                    ),
                ));
            }
        };
        Ok(operand)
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

/// A coordinate as an f64.
fn geo_number(value: &Bson) -> f64 {
    match value {
        Bson::Double(d) => *d,
        Bson::Int32(i) => *i as f64,
        Bson::Int64(i) => *i as f64,
        other => {
            let _ = other;
            f64::NAN
        }
    }
}

/// A legacy coordinate array as mongod renders it in a refusal: a document
/// keyed by the element's index.
fn render_index_document(items: &[Bson]) -> String {
    crate::document::render_index_document(items)
}

/// mongod's GeoJSON point parsing for a `$geometry` argument (probed
/// against mongod 9.0.9): the geometry is a POINT, and the refusal names
/// the reason.
fn near_geometry_point(geom: &Document) -> Result<crate::geo::Point, String> {
    match geom.get("type") {
        Some(Bson::String(kind)) => {
            if kind != "Point" {
                return Err(format!(
                    "Expected geojson geometry with type Point, but got type {}",
                    geo_type_name(kind)
                ));
            }
            near_geometry_coordinates(geom)
        }
        // A type that is not a string: mongod reads the geometry as a
        // legacy flat point and names the offending element.
        Some(_) => crate::geo::parse_point(&Bson::Document(geom.clone())),
        None => near_geometry_coordinates(geom),
    }
}

/// The `coordinates` of a GeoJSON point, read the way mongod reads them.
fn near_geometry_coordinates(geom: &Document) -> Result<crate::geo::Point, String> {
    let coords = geom
        .get("coordinates")
        .ok_or_else(|| "Point must be an array or object, instead got type missing".to_string())?;
    let point = crate::geo::parse_point_with_altitude(coords)?;
    // mongod reads a `$near` operand through its GeoJSON reader, which refuses
    // a non-finite or out-of-bounds coordinate (probed 9.0.9).
    crate::geo::validate_geojson_point(point)?;
    Ok(point)
}

/// mongod's GeoJSON type name in a refusal: the names it knows, and
/// "unknown" for a name it does not.
fn geo_type_name(kind: &str) -> &'static str {
    match kind {
        "LineString" => "LineString",
        "Polygon" => "Polygon",
        "MultiPoint" => "MultiPoint",
        "MultiLineString" => "MultiLineString",
        "MultiPolygon" => "MultiPolygon",
        "GeometryCollection" => "GeometryCollection",
        _ => "unknown",
    }
}

/// mongod's BARE GeoJSON point: a document with `coordinates`, and a
/// `type` that is "Point" or absent.
fn near_bare_point(d: &Document) -> Option<crate::geo::Point> {
    match d.get("type") {
        Some(Bson::String(kind)) if kind == "Point" => {}
        Some(_) => return None,
        None => {}
    }
    let coords = d.get("coordinates")?;
    let point = crate::geo::parse_point_with_altitude(coords).ok()?;
    // A bare operand is read the same way; an invalid point makes the operand
    // no point at all, which is the "invalid point provided" refusal.
    crate::geo::validate_geojson_point(point).ok()?;
    Some(point)
}

/// The distance from a document's geometry to a `$near` shape, in the unit
/// the OPERAND implies, mongod's rule (probed against mongod 9.0.9):
/// a legacy pair measures in coordinate units for `$near` and in radians
/// for `$nearSphere`, a GeoJSON point in meters. The unit does not
/// depend on the index type: a `2dsphere` index serving a legacy pair
/// still measures in radians.
fn geo_distance(doc: &Document, plan: &GeoPlan) -> Option<f64> {
    let GeoOp::Near {
        shape,
        spherical,
        legacy,
        ..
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
    Some(near_distance(point, target, *legacy, *spherical))
}

/// The distance a `$near` query measures, in the unit the operand implies.
fn near_distance(
    point: crate::geo::Point,
    target: crate::geo::Point,
    legacy: bool,
    spherical: bool,
) -> f64 {
    match (legacy, spherical) {
        // A legacy pair: planar in coordinate units for `$near`, the
        // great-circle angle in radians for `$nearSphere`.
        (true, false) => crate::geo::planar_distance(point, target),
        (true, true) => crate::geo::spherical_distance_rad(point, target),
        // A GeoJSON point: the great-circle distance in meters.
        (false, _) => crate::geo::spherical_distance_meters(point, target),
    }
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
            legacy,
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
            let distance = near_distance(point, target, *legacy, *spherical);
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
/// predicates, the same check, over a stored record's bytes.
///
/// The full-text and geospatial predicates need the document itself, so
/// the record is materialized for them; every other predicate is answered
/// by the byte matcher, and the record is never built.
pub fn filter_matches_extras_bytes(
    bytes: &[u8],
    filter: &Document,
    coll: Option<&MongodCollator>,
    extras: &QueryExtras,
    compiled: Option<&crate::compiled_expr::CompiledExprs>,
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
    filter_matches_bytes(bytes, filter, coll, compiled)
}

/// Whether the filter carries a predicate that reads the whole document,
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
                // negative one), the candidates ARE the matches.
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

/// The collation's view of a query filter: plain string equalities
/// (`{field: "café"}`) are rewritten as `$eq` so the matcher's collated
/// operator branch compares them through the collator. mongod semantics are
/// identical (`{f: v}` and `{f: {$eq: v}}` are the same predicate), and every
/// other predicate, operator documents, `$and`/`$or`/`$nor`/`$not` trees,
/// non-string values, already threads the collation or is unaffected by it.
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
/// Array fields sort by their extreme element, lowest for ascending, highest
/// for descending, which is MongoDB's documented array sort order and the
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

/// The encoded key of a field whose own value is an empty array.
///
/// It is `[TAG_UNDEFINED]` — the SAME key an explicit `undefined` gets, so
/// the two TIE. Probed 9.0.9 with a raw OP_MSG client on 2026-12-04 over two
/// corpora that insert the empty array and the `undefined` in OPPOSITE
/// orders: both answer in insertion order, so the two tie rather than the
/// empty array having a key of its own.
static EMPTY_ARRAY_SORT_KEY: [u8; 1] = [crate::document::TAG_UNDEFINED];

/// The encoded key of a field that resolved to NOTHING.
///
/// A missing field ties with an explicit `null` (breaking ties by natural /
/// record order), while `undefined` and a top-level empty array sort strictly
/// below the null group.
static MISSING_SORT_KEY: [u8; 1] = [crate::document::TAG_NULL];

/// The encoded sort key of one candidate element.
///
/// `undefined` keeps its OWN key, `[TAG_UNDEFINED]`, which sorts strictly
/// below null's `[TAG_NULL]`. It used to be encoded as null, on the belief
/// that the value order ties the two — probed 9.0.9 (raw OP_MSG, 2026-12-04)
/// says otherwise: mongod sorts `undefined` strictly BELOW the null group,
/// and the only tie in that group is between an explicit `null` and a MISSING
/// field. An `undefined` collapsed into null sorted on the wrong side of it.
/// The encoded sort key of one candidate element, written into `cand`.
///
/// `undefined` keeps its OWN key, `[TAG_UNDEFINED]`, which sorts strictly
/// below null's `[TAG_NULL]`. It used to be encoded as null, on the belief
/// that the value order ties the two — probed 9.0.9 (raw OP_MSG, 2026-12-04)
/// says otherwise: mongod sorts `undefined` strictly BELOW the null group,
/// and the only tie in that group is between an explicit `null` and a MISSING
/// field. An `undefined` collapsed into null sorted on the wrong side of it.
///
/// The key bytes come from [`crate::document::write_key`], the single
/// encoder the whole engine uses: the numeric canonicalisation, the tags
/// and the binary/regex/code shapes are decided there, so the sort order
/// proven against mongod cannot drift here.
fn sort_key_of_element(el: &crate::raw::Element<'_>, cand: &mut Vec<u8>) -> Option<()> {
    cand.clear();
    let v = el.to_bson()?;
    crate::document::write_key(&v, cand);
    Some(())
}

/// One ascending encoded sort key per sort field, read off a stored
/// record's bytes: the extreme (min or max, per direction) of every value
/// the path resolves to, arrays expanded per element, nothing resolved
/// sorting as null. Byte order is the canonical total order the indexes
/// sort by, so comparing these keys, descending fields reversed, is
/// exactly the in-memory sort's comparison, computed once per candidate
/// instead of once per comparison. `None` when a value cannot be read off
/// the bytes (the caller falls back to the parsed lane).
fn sort_keys_bytes(doc: &[u8], sort: &Document, dirs: &[bool]) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::with_capacity(sort.len());
    let mut cand = Vec::new();
    sort_keys_bytes_into(doc, sort, dirs, &mut out, &mut cand)?;
    Some(out)
}

/// The same keys, written into buffers the caller owns.
///
/// A top-k scan computes the keys of every candidate but keeps only a
/// handful, so the keys are computed into buffers that are reused across
/// candidates and copied only for the entries that are kept. Without the
/// reuse the scan allocates a key buffer per candidate — at 500k
/// candidates that is 500k allocations for keys that are thrown away.
///
/// `out` holds one reusable buffer per sort field (its length must be
/// `sort.len()`); `cand` is the scratch a candidate's key is written into
/// before it is compared against the field's running extreme.
pub(crate) fn sort_keys_bytes_into(
    doc: &[u8],
    sort: &Document,
    dirs: &[bool],
    out: &mut Vec<Vec<u8>>,
    cand: &mut Vec<u8>,
) -> Option<()> {
    debug_assert_eq!(sort.len(), dirs.len());
    if out.len() != sort.len() {
        out.clear();
        out.resize(sort.len(), Vec::new());
    }
    for (slot, ((field, _), &desc)) in out.iter_mut().zip(sort.iter().zip(dirs)) {
        slot.clear();
        for el in crate::raw::get_path_values_raw(doc, field.as_str()) {
            if el.ty() == 0x04 {
                let arr = el.raw_value();
                if arr.len() == 5 {
                    cand.clear();
                    cand.extend_from_slice(&EMPTY_ARRAY_SORT_KEY);
                    take_if_extreme(slot, cand, desc);
                    continue;
                }
                for item in crate::raw::RawIter::new(arr) {
                    sort_key_of_element(&item, cand)?;
                    take_if_extreme(slot, cand, desc);
                }
            } else {
                sort_key_of_element(&el, cand)?;
                take_if_extreme(slot, cand, desc);
            }
        }
        if slot.is_empty() {
            // Nothing resolved: the field is MISSING, and a missing field
            // sorts strictly below an explicit null. The key sits above
            // `undefined`'s own byte and below null's, which is the same
            // place [`KeyShape::Missing`] holds in the parsed comparison.
            slot.extend_from_slice(&MISSING_SORT_KEY);
        }
    }
    Some(())
}

/// Keeps the running extreme of the encoded sort keys: the minimum for an
/// ascending field, the maximum for a descending one. `cand` is the
/// candidate's key; `slot` holds the extreme so far.
fn take_if_extreme(slot: &mut Vec<u8>, cand: &[u8], desc: bool) {
    if slot.is_empty() {
        slot.extend_from_slice(cand);
        return;
    }
    let take = if desc {
        cand > slot.as_slice()
    } else {
        cand < slot.as_slice()
    };
    if take {
        slot.clear();
        slot.extend_from_slice(cand);
    }
}

/// The comparison of two documents' encoded sort keys: fields in pattern
/// order, each compared in the canonical byte order with the descending
/// fields reversed, the lexicographic order the in-memory sort applies.
pub(crate) fn cmp_encoded_keys(a: &[Vec<u8>], b: &[Vec<u8>], dirs: &[bool]) -> std::cmp::Ordering {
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

/// One candidate's sort keys: the encoded keys, or a key BORROWED from
/// the record's own bytes.
///
/// The encoded key of a value is the type tag followed by the value's
/// bytes, so for a STRING the key is the tag and the string's own bytes,
/// which sit in the record's storage. A borrowed key names them (the tag
/// and the range of the bytes) instead of copying them, so a top-k scan
/// over a large collection allocates nothing per candidate: the keys the
/// heap keeps are read out of the records it keeps.
#[derive(Clone, Debug)]
pub(crate) enum SortKeys {
    /// The encoded keys, one per sort field, owned.
    Owned(Vec<Vec<u8>>),
    /// ONE field's key, borrowed from the record's bytes: the type tag and
    /// the value's bytes, as a range in the record.
    Borrowed {
        tag: u8,
        range: std::ops::Range<usize>,
    },
}

impl SortKeys {
    /// The order of two key sets, given the bytes a borrowed key points
    /// into.
    ///
    /// The owned form compares the encoded keys field by field; the
    /// borrowed form compares the tag and then the value's own bytes, which
    /// is the same comparison byte for byte. A scan whose candidates are
    /// not all of one shape (a field whose value is a string in one
    /// document and a number in another) compares the two shapes against
    /// each other, so the order does not depend on the lane a candidate
    /// happened to take.
    pub(crate) fn cmp_with(
        &self,
        a_doc: &[u8],
        other: &SortKeys,
        b_doc: &[u8],
        dirs: &[bool],
    ) -> std::cmp::Ordering {
        match (self, other) {
            (SortKeys::Owned(x), SortKeys::Owned(y)) => cmp_encoded_keys(x, y, dirs),
            (
                SortKeys::Borrowed { tag: ta, range: ra },
                SortKeys::Borrowed { tag: tb, range: rb },
            ) => {
                let x = a_doc.get(ra.clone());
                let y = b_doc.get(rb.clone());
                let ord = match (x, y) {
                    (Some(x), Some(y)) => ta.cmp(tb).then_with(|| x.cmp(y)),
                    _ => std::cmp::Ordering::Equal,
                };
                // A descending field reverses the order of that field's
                // key.
                if dirs.first().copied().unwrap_or(false) {
                    ord.reverse()
                } else {
                    ord
                }
            }
            (SortKeys::Owned(x), SortKeys::Borrowed { tag, range }) => {
                // The borrowed key is the other side's, so its bytes are
                // the other document's; the helper answers the borrowed
                // side against the owned one, so this side's order is its
                // reverse.
                let ord = compare_owned_with_borrowed(x, tag, range, b_doc).reverse();
                if dirs.first().copied().unwrap_or(false) {
                    ord.reverse()
                } else {
                    ord
                }
            }
            (SortKeys::Borrowed { tag, range }, SortKeys::Owned(y)) => {
                // The borrowed key is this side's, so its bytes are this
                // document's; the helper answers the borrowed side against
                // the owned one, which is this side's order.
                let ord = compare_owned_with_borrowed(y, tag, range, a_doc);
                if dirs.first().copied().unwrap_or(false) {
                    ord.reverse()
                } else {
                    ord
                }
            }
        }
    }

    /// The key of a single-field sort, borrowed from the record's bytes when
    /// the field's value is a string: the tag and the string's own bytes.
    ///
    /// `None` for every other shape (another type, a path that resolves to
    /// several values, a missing field): the caller then computes the owned
    /// key, which answers the same order.
    pub(crate) fn borrowed_string(doc: &[u8], field: &str) -> Option<SortKeys> {
        // A dotted path or an array resolves to several values and the key
        // is the extreme of them, which no single slice names.
        if field.contains('.') {
            return None;
        }
        let el = crate::raw::find_element(doc, field)?;
        if el.ty() != 0x02 {
            return None;
        }
        // The string's value is its length prefix, its bytes and the
        // terminator; the bytes are what the encoded key carries.
        let value = el.value_offset();
        let len = i32::from_le_bytes(doc.get(value..value + 4)?.try_into().ok()?) as usize;
        if len < 1 {
            return None;
        }
        let start = value + 4;
        let end = start + len - 1;
        if end > doc.len() {
            return None;
        }
        Some(SortKeys::Borrowed {
            tag: crate::document::TAG_STRING,
            range: start..end,
        })
    }
}

/// One candidate of the byte-lane sort: its precomputed encoded keys, the
/// record handle, and the scan position. Ordered by the sort order with
/// the scan position as the final tiebreak, so the top-k heap's root is
/// exactly the entry a stable sort would place last, the one eviction
/// drops.
struct TopKEntry {
    keys: SortKeys,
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
        // The borrowed key is the encoded key read out of the two records:
        // the tag, then the value's bytes. The bytes are the string's own,
        // so the comparison is the encoded comparison, byte for byte.
        self.keys
            .cmp_with(
                self.doc.as_bytes(),
                &other.keys,
                other.doc.as_bytes(),
                &self.dirs,
            )
            .then(self.seq.cmp(&other.seq))
    }
}
impl PartialOrd for TopKEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// The order of an owned key set and a borrowed one.
///
/// The owned key of a value is the type tag followed by the value's
/// bytes, so the borrowed key (the tag and the value's own bytes) is
/// compared against it directly: the tags first, then the bytes.
fn compare_owned_with_borrowed(
    keys: &[Vec<u8>],
    tag: &u8,
    range: &std::ops::Range<usize>,
    doc: &[u8],
) -> std::cmp::Ordering {
    let Some(key) = keys.first() else {
        return std::cmp::Ordering::Equal;
    };
    if key.is_empty() {
        return std::cmp::Ordering::Equal;
    }
    let bytes = doc.get(range.clone()).unwrap_or(&[]);
    tag.cmp(&key[0]).then_with(|| bytes.cmp(&key[1..]))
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

/// Natural (insertion) order for a candidate set, the meaning of
/// `{$natural: 1}`, or its reverse for `{$natural: -1}`. The record store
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
/// that is the field's own VALUE sorts with an explicit `undefined` (probed
/// 9.0.9: `{a: []}` and `{a: undefined}` tie, and the tie keeps the
/// insertion order in both directions), while an empty array that is only an
/// ELEMENT of the field's array sorts as an array (probed: `{a: [[]]}` sorts
/// after `{a: "x"}`). The marker keeps the two apart.
#[derive(Clone, Copy)]
enum SortKey<'a> {
    /// The value the sort compares.
    Value(&'a Bson),
    /// The field's own value is an empty array.
    EmptyArray,
    /// Nothing resolved along the path: the field is MISSING, which sorts
    /// strictly below an explicit `null` (it used to tie with it).
    Missing,
}

/// The empty array a marked key stands for. Its VALUE never matters, the
/// marker alone decides the comparison, but a value keeps the key
/// comparable by shape.
static EMPTY_ARRAY: Bson = Bson::Array(Vec::new());

impl<'a> SortKey<'a> {
    /// The key as (its shape, the value).
    fn parts(self) -> (KeyShape, &'a Bson) {
        match self {
            SortKey::Value(v) => (KeyShape::Value, v),
            SortKey::EmptyArray => (KeyShape::EmptyArray, &EMPTY_ARRAY),
            SortKey::Missing => (KeyShape::Value, &MISSING_SORT_VALUE),
        }
    }
}

/// Which of the sort's nullish shapes a key is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyShape {
    /// An ordinary value (including missing, which ties with explicit `null`).
    Value,
    /// The field's own value is an empty array.
    EmptyArray,
}

/// A missing field compares equal to an explicit `null` in sort order.
static MISSING_SORT_VALUE: Bson = Bson::Null;

/// The comparison of two sort keys, given each key's shape: a key whose
/// field's own value is an empty array TIES with an explicit `undefined` and
/// sorts below the null group (and above MinKey, the global minimum).
fn cmp_sort_parts(
    coll: Option<&MongodCollator>,
    a: (KeyShape, &Bson),
    b: (KeyShape, &Bson),
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.0 == KeyShape::EmptyArray, b.0 == KeyShape::EmptyArray) {
        (true, true) => Ordering::Equal,
        (true, false) => {
            // The field's own empty array TIES with an explicit `undefined`
            // (probed 9.0.9 with a raw OP_MSG client, 2026-12-04: two corpora
            // that insert the two in opposite orders both answer in
            // insertion order), and the pair sits strictly BELOW the null
            // group. MinKey is below both.
            if matches!(b.1, Bson::MinKey) {
                Ordering::Greater
            } else if matches!(b.1, Bson::Undefined) {
                Ordering::Equal
            } else {
                Ordering::Less
            }
        }
        (false, true) => {
            if matches!(a.1, Bson::MinKey) {
                Ordering::Less
            } else if matches!(a.1, Bson::Undefined) {
                Ordering::Equal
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
        // Nothing resolved: the field is missing, and it sorts BELOW an
        // explicit null.
        return SortKey::Missing;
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
    /// An AGGREGATION EXPRESSION in a find projection: `{s: {$add: [...]}}`.
    /// The projector itself never computes it (the server does, from the
    /// source document, before the plain projection runs); the marker exists
    /// so a byte lane declines a projection it cannot answer.
    Expression,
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
/// parsed document, and the two modes. Opaque to the caller, the server
/// holds one to project a drained batch.
pub struct ParsedProjection {
    tree: ProjNode,
    specials: Vec<(String, Special)>,
    include_mode: bool,
    exclusion_mode: bool,
    id_excluded: bool,
    has_positional: bool,
    /// Precomputed top-level field names as raw UTF-8 byte slices when every
    /// path in `tree` is a single top-level leaf. Enables zero-HashMap,
    /// zero-UTF8-validation byte-slice projection directly into reply buffers.
    flat_top_fields: Option<Box<[Box<[u8]>]>>,
}

impl ParsedProjection {
    /// A projection the byte projector can answer on its own: no
    /// `$slice`, `$elemMatch`, positional or `$meta` term, those need a
    /// parsed document beside the record.
    pub fn is_pure(&self) -> bool {
        self.specials.is_empty() && !self.has_positional
    }

    /// True when this projection is a pure flat top-level inclusion (e.g.
    /// `{g: 1, s: 1}`), which always shrinks wide documents.
    pub fn is_flat_inclusion(&self) -> bool {
        self.flat_top_fields.is_some() && self.include_mode && !self.exclusion_mode
    }

    /// The one top-level field this projection keeps, when it is a pure
    /// inclusion of exactly that field with `_id` excluded: the shape a
    /// covered / index-only find can answer from an index key alone.
    ///
    /// `_id` must be excluded because it is not in a secondary index's
    /// key, and a dotted path is out because a key holds one value, not a
    /// subtree.
    pub fn covered_field(&self) -> Option<&str> {
        if !self.is_pure() || !self.include_mode || self.exclusion_mode || !self.id_excluded {
            return None;
        }
        if self.tree.children.len() != 1 {
            return None;
        }
        let (name, node) = self.tree.children.iter().next()?;
        if !node.leaf || !node.children.is_empty() {
            return None;
        }
        Some(name.as_str())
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
        flat_top_fields: None,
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
                Some(op) if op.starts_with('$') => {
                    // A computed field: mongod accepts aggregation
                    // expressions in a find projection, and the value is
                    // computed, never read off the record.
                    parsed.specials.push((k.clone(), Special::Expression));
                    parsed.include_mode = true;
                }
                _ => {}
            },
            _ => {}
        }
    }
    if parsed.is_pure()
        && parsed
            .tree
            .children
            .values()
            .all(|c| c.leaf && c.children.is_empty())
    {
        let fields: Vec<Box<[u8]>> = parsed
            .tree
            .children
            .keys()
            .map(|k| k.as_bytes().to_vec().into_boxed_slice())
            .collect();
        parsed.flat_top_fields = Some(fields.into_boxed_slice());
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
        // projection's (probed 9.0.9, an inclusion projection answers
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
                // Computed by the caller before this projector runs; there
                // is nothing to read off the record.
                Special::Expression => {}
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

/// The projected document of a stored record, read off its bytes, the
/// pure include/exclude shapes: no `$slice`/`$elemMatch`/positional/`$meta`
/// term (the caller checks `specials`), each kept path lifted from the
/// record's own elements, so only the projected subtrees parse. `None`
/// when a value cannot be read off the bytes (the caller materializes the
/// whole record and projects that instead).
fn project_stored(doc: &[u8], parsed: &ParsedProjection) -> Option<Document> {
    if parsed.include_mode && !parsed.exclusion_mode {
        // mongod's order (probed 9.0.9): `_id` first, then the RECORD's
        // fields in the record's own order, the record's elements walked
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
        // lane rebuilds, the byte reader answers top-level leaves only.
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
        // the bytes, a dotted exclusion pruning inside a subtree)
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

/// The projected document's OWN bytes, the byte projector answering in
/// wire form. A projected document never becomes a BSON tree: the kept
/// elements are copied straight out of the record, so a reply built from
/// these bytes carries no serializer pass and no per-value allocation.
///
/// `None` for a shape the byte reader cannot rebuild (a dotted include
/// into an array, a dotted exclusion pruning inside a subtree), the
/// caller falls back to the parsed projector for that document.
pub fn project_stored_bytes(doc: &[u8], parsed: &ParsedProjection) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(doc.len().min(256));
    project_stored_bytes_into(doc, parsed, &mut out)?;
    Some(out)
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

/// One element's bytes, appended verbatim: its type byte, its name, its
/// value, the payload exactly as the record holds it.
fn append_element_bytes(el: crate::raw::Element<'_>, out: &mut Vec<u8>) {
    out.push(el.ty());
    out.extend_from_slice(el.name().as_bytes());
    out.push(0);
    out.extend_from_slice(el.raw_value());
}

/// A document appended to `out`: a placeholder length prefix, the elements
/// the closure writes, the terminator, and the length patched in place.
///
/// `None` leaves `out` exactly as it was, so a caller that has to fall back
/// to another lane never sees a half-written document.
fn append_document(
    out: &mut Vec<u8>,
    write: impl FnOnce(&mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let start = out.len();
    out.extend_from_slice(&[0, 0, 0, 0]);
    if write(out).is_none() {
        out.truncate(start);
        return None;
    }
    out.push(0);
    let len = out.len() - start;
    out[start..start + 4].copy_from_slice(&(len as i32).to_le_bytes());
    Some(())
}

/// [`project_stored_bytes`] appending into the caller's buffer: the reply
/// builder writes every projected document straight into the batch it is
/// assembling, so a result costs no allocation of its own.
///
/// `None` for a shape the byte reader cannot rebuild (a dotted include
/// into an array, a dotted exclusion pruning inside a subtree), with `out`
/// left as it was.
pub fn project_stored_bytes_into(
    doc: &[u8],
    parsed: &ParsedProjection,
    out: &mut Vec<u8>,
) -> Option<()> {
    // Fast lane for pure flat top-level inclusion/exclusion (e.g. `{g: 1, s: 1}`):
    // single raw byte scan without per-element UTF-8 validation, without
    // HashMap lookups, and copying each kept element as one contiguous slice.
    if let Some(fields) = parsed.flat_top_fields.as_deref() {
        if parsed.include_mode && !parsed.exclusion_mode {
            return append_document(out, |out| {
                let mut iter = crate::raw::RawBytesIter::new(doc);
                if !parsed.id_excluded {
                    // Stored records hoist `_id` to offset 4; handle that in
                    // one step without a second pass over the document.
                    if let Some((first_name, first_full)) = iter.next() {
                        if first_name == b"_id" {
                            out.extend_from_slice(first_full);
                        } else {
                            if let Some((_, id_full)) =
                                crate::raw::RawBytesIter::new(doc).find(|(n, _)| *n == b"_id")
                            {
                                out.extend_from_slice(id_full);
                            }
                            if fields.iter().any(|k| k.as_ref() == first_name) {
                                out.extend_from_slice(first_full);
                            }
                        }
                    }
                }
                if !fields.is_empty() {
                    for (name, full) in iter {
                        if name == b"_id" {
                            continue;
                        }
                        if fields.iter().any(|k| k.as_ref() == name) {
                            out.extend_from_slice(full);
                        }
                    }
                }
                Some(())
            });
        } else {
            return append_document(out, |out| {
                for (name, full) in crate::raw::RawBytesIter::new(doc) {
                    if parsed.id_excluded && name == b"_id" {
                        continue;
                    }
                    if fields.iter().any(|k| k.as_ref() == name) {
                        continue;
                    }
                    out.extend_from_slice(full);
                }
                Some(())
            });
        }
    }
    if parsed.include_mode && !parsed.exclusion_mode {
        // mongod's order (probed 9.0.9): `_id` first, then the RECORD's
        // fields in the record's own order.
        append_document(out, |out| {
            if !parsed.id_excluded {
                if let Some(id) = crate::raw::find_element(doc, "_id") {
                    append_element_bytes(id, out);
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
                append_projected_element_bytes(el, child, out)?;
            }
            Some(())
        })
    } else {
        // Exclusion keeps the record's field order, dropping the named
        // paths. A dotted exclusion prunes inside a subtree, the byte
        // reader answers top-level leaves only.
        if parsed
            .tree
            .children
            .values()
            .any(|c| !c.children.is_empty())
        {
            return None;
        }
        append_document(out, |out| {
            for el in crate::raw::RawIter::new(doc) {
                let name = el.name();
                if name == "_id" && parsed.id_excluded {
                    continue;
                }
                if parsed.tree.children.contains_key(name) {
                    continue;
                }
                append_element_bytes(el, out);
            }
            Some(())
        })
    }
}

/// One element under a projection node, appended: a named path keeps the
/// element verbatim; a dotted path rebuilds the subtree from the named
/// children. `None` leaves `out` as it was.
fn append_projected_element_bytes(
    el: crate::raw::Element<'_>,
    node: &ProjNode,
    out: &mut Vec<u8>,
) -> Option<()> {
    if node.leaf || node.children.is_empty() {
        append_element_bytes(el, out);
        return Some(());
    }
    // A dotted include: the value is a document rebuilt from the named
    // children. An array (or a scalar) with a dotted path is the parsed
    // lane's shape, the byte reader does not rebuild it.
    if el.ty() != 0x03 {
        return None;
    }
    let start = out.len();
    out.push(0x03);
    out.extend_from_slice(el.name().as_bytes());
    out.push(0);
    let built = append_document(out, |out| {
        for child_el in crate::raw::RawIter::new(el.raw_value()) {
            let name = child_el.name();
            let Some(child_node) = node.children.get(name) else {
                continue;
            };
            append_projected_element_bytes(child_el, child_node, out)?;
        }
        Some(())
    });
    if built.is_none() {
        out.truncate(start);
        return None;
    }
    Some(())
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
/// Structured include of several dot-paths with array shapes preserved,
/// used by the aggregation computed-$project path for numeric-include
/// entries mixed among computed fields.
pub fn project_includes(doc: &Document, paths: &[String]) -> Document {
    let mut tree = ProjNode::default();
    for p in paths {
        tree.insert_path(p);
    }
    let mut out = Document::new();
    // mongod's order (probed 9.0.9): the DOCUMENT's field order.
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
            // mongod's order (probed 9.0.9): the nested document's own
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
                        // mongod's order (probed 9.0.9): the element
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
/// with its direction (probed 9.0.9).
pub fn spec_key_pattern(fields: &[(String, bool)]) -> Document {
    let mut out = Document::new();
    for (name, asc) in fields {
        out.insert(name.clone(), if *asc { 1_i32 } else { -1_i32 });
    }
    out
}

#[cfg(test)]
mod sort_key_tests {
    use super::*;
    use bson::doc;

    fn stored(d: Document) -> crate::raw::StoredDoc {
        crate::raw::StoredDoc::from_document(d).expect("encode")
    }

    /// The buffer-reusing key builder must produce exactly what a fresh
    /// build produces, for every shape the sort lane can meet: a scalar, an
    /// array expanded per element, an empty array, a missing field, a
    /// dotted path into an array of documents, and mixed types.
    ///
    /// The reuse is the risky part: the buffers keep their contents between
    /// candidates, so a stale byte surviving into the next candidate would
    /// silently change the order. The sort order was proven against mongod
    /// in Stage 2b and must not drift here.
    #[test]
    fn the_reused_key_buffers_match_a_fresh_build() {
        let shapes = vec![
            doc! { "_id": 1_i32, "s": "hello" },
            doc! { "_id": 2_i32, "s": ["b", "a", "c"] },
            doc! { "_id": 3_i32, "s": [] },
            doc! { "_id": 4_i32 },
            doc! { "_id": 5_i32, "s": 42_i32 },
            doc! { "_id": 6_i32, "s": 1.5_f64 },
            doc! { "_id": 7_i32, "s": Bson::Null },
            doc! { "_id": 8_i32, "s": Bson::Undefined },
            doc! { "_id": 9_i32, "s": true },
            doc! { "_id": 10_i32, "s": [1_i32, "x", null] },
            doc! { "_id": 11_i32, "sub": { "a": 1_i32 } },
            doc! { "_id": 12_i32, "arr": [ { "a": 1_i32 }, { "a": 2_i32 } ] },
        ];
        let sorts = vec![
            doc! { "s": 1_i32 },
            doc! { "s": -1_i32 },
            doc! { "sub.a": 1_i32 },
            doc! { "arr.a": -1_i32 },
        ];
        for sort in &sorts {
            let dirs: Vec<bool> = sort
                .iter()
                .map(|(_, d)| matches!(d, Bson::Int32(v) if *v < 0))
                .collect();
            // ONE pair of buffers, reused across every shape: the stale
            // contents are the hazard.
            let mut out: Vec<Vec<u8>> = Vec::new();
            let mut cand: Vec<u8> = Vec::new();
            for d in &shapes {
                let stored = stored(d.clone());
                let fresh = sort_keys_bytes(stored.as_bytes(), sort, &dirs).expect("keys encode");
                sort_keys_bytes_into(stored.as_bytes(), sort, &dirs, &mut out, &mut cand)
                    .expect("keys encode");
                assert_eq!(out, fresh, "sort {sort:?} on {d:?}");
            }
        }
    }

    /// The key bytes the builder writes must be the bytes the whole engine
    /// encodes: `raw::encoded_key_of_element` is the reference, and it is
    /// the path mongod's order was proven against. The builder writes
    /// through `document::write_key` instead, so the two must agree.
    #[test]
    fn the_written_key_bytes_are_the_engines_key_bytes() {
        let shapes = vec![
            doc! { "s": "hello" },
            doc! { "s": 42_i32 },
            doc! { "s": 1.5_f64 },
            doc! { "s": Bson::Null },
            doc! { "s": Bson::Undefined },
            doc! { "s": true },
            doc! { "s": Bson::ObjectId(bson::oid::ObjectId::from_bytes([7_u8; 12])) },
            doc! { "s": bson::DateTime::from_millis(1_700_000_000_000) },
            doc! { "s": [1_i32, 2_i32] },
            doc! { "s": { "a": 1_i32 } },
        ];
        for d in shapes {
            let stored = stored(d.clone());
            let mut cand = Vec::new();
            let el = crate::raw::find_element(stored.as_bytes(), "s").expect("element");
            sort_key_of_element(&el, &mut cand).expect("key encodes");
            let reference = crate::raw::encoded_key_of_element(&el).expect("key encodes");
            assert_eq!(cand, reference, "key mismatch for {d:?}");
        }
    }

    /// A missing field's key sorts strictly BELOW null's, and an empty array's
    /// is undefined's: the two nullish rules, kept apart. The missing field
    /// used to share null's key, which made the pair tie and let insertion
    /// order decide; a probe of the reference server (KRYP-3, 2026-12) shows a
    /// missing field sorting BEFORE an explicit null, so its key is its own.
    #[test]
    fn a_missing_field_and_an_empty_array_key_apart() {
        let sort = doc! { "s": 1_i32 };
        let dirs = vec![false];
        let missing = stored(doc! { "_id": 1_i32 });
        let empty = stored(doc! { "_id": 2_i32, "s": [] });
        let null = stored(doc! { "_id": 3_i32, "s": Bson::Null });
        let undefined = stored(doc! { "_id": 4_i32, "s": Bson::Undefined });
        let keys = |d: &crate::raw::StoredDoc| {
            sort_keys_bytes(d.as_bytes(), &sort, &dirs).expect("keys encode")
        };
        assert_eq!(
            keys(&missing),
            vec![crate::collection::MISSING_SORT_KEY.to_vec()]
        );
        assert_eq!(keys(&null), vec![vec![crate::document::TAG_NULL]]);
        assert_eq!(keys(&empty), vec![vec![crate::document::TAG_UNDEFINED]]);
        assert_eq!(keys(&undefined), vec![vec![crate::document::TAG_UNDEFINED]]);
    }
}
