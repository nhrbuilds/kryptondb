//! The catalog's round-trippable form.
//!
//! A collection's metadata, its uuid, its options, its default
//! collation, its index definitions, has to survive a restart, and the
//! log does not carry it: the log records DOCUMENTS, and the catalog is
//! the checkpoint's business.
//!
//! The form is BSON, and deliberately mongod's own vocabulary: a
//! collection's metadata is the shape `listCollections` returns, and an
//! index's is the shape `listIndexes` returns. The mapping is written out
//! by hand rather than derived, so a field added to a specification
//! cannot be silently forgotten on the way to the disk and back.

use bson::{doc, Bson, Document};

use crate::collection::{
    CappedSpec, CollectionOptions, CollectionState, IndexSpec, TimeSeriesSpec, ValidationAction,
    ValidationLevel,
};
use crate::geo::GeoIndexType;
use crate::text::TextIndexSpec;

/// A collection's metadata, as the checkpoint stores it.
pub fn collection_meta(state: &CollectionState) -> Document {
    let mut meta = Document::new();
    meta.insert("uuid", state.uuid.clone());
    meta.insert("options", options_to_doc(&state.options));
    if let Some(collation) = &state.default_collation {
        meta.insert("defaultCollation", collation.spec.to_document());
    }
    let indexes: Vec<Bson> = state
        .index_specs
        .values()
        .map(|spec| Bson::Document(index_to_doc(spec)))
        .collect();
    meta.insert("indexes", indexes);
    meta
}

/// Restore a collection's metadata.
///
/// Returns the index definitions the collection must be BUILT with, or
/// `None` when the document is not one this build understands, the
/// checkpoint is then refused rather than half-applied.
///
/// The definitions are NOT copied into the collection: an index's ENTRIES
/// are built from the documents, and a definition without its entries
/// would answer every query with nothing. The caller builds them, once
/// the documents are in the store.
pub fn apply_collection_meta(
    state: &mut CollectionState,
    meta: &Document,
) -> Option<Vec<IndexSpec>> {
    let uuid = meta.get_str("uuid").ok()?;
    if let Ok(options) = meta.get_document("options") {
        state.options = options_from_doc(options);
    }
    if let Ok(collation) = meta.get_document("defaultCollation") {
        match crate::collation::parse_collation(Some(collation)) {
            Ok(Some(collator)) => state.set_default_collation(Some(collator)),
            Ok(None) => state.set_default_collation(None),
            Err(_) => return None,
        }
    } else {
        // The metadata names no collation: the collection is simple, and any
        // collated map a reused state carried is derived state, not truth.
        state.set_default_collation(None);
    }
    let indexes = meta
        .get_array("indexes")
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    let mut specs: Vec<IndexSpec> = Vec::with_capacity(indexes.len());
    for value in indexes {
        let doc = value.as_document()?;
        let spec = index_from_doc(doc)?;
        specs.push(spec);
    }
    state.uuid = uuid.to_string();
    Some(specs)
}

/// The collection options, as a document.
/// The options a collection's echo carries, in mongod's shape.
///
/// mongod echoes the options it was GIVEN: a collection created with a
/// validator and no validationLevel carries no validationLevel option, and
/// one created with no validator at all carries none of them. A capped
/// collection is echoed as `capped: true` with its size and max beside it,
/// not as a nested document (probed 9.0.9, 2026-12-07).
pub fn options_echo(options: &CollectionOptions) -> Document {
    let mut out = Document::new();
    if let Some(capped) = &options.capped {
        out.insert("capped", true);
        out.insert("size", capped.max_bytes as i64);
        if let Some(max) = capped.max_docs {
            out.insert("max", max as i64);
        }
    }
    if let Some(validator) = &options.validator {
        out.insert("validator", validator.clone());
    }
    if let Some(level) = options.validation_level {
        out.insert("validationLevel", level.as_str());
    }
    if let Some(action) = options.validation_action {
        out.insert("validationAction", action.as_str());
    }
    if options.prepare_constraint_validation_level {
        out.insert("prepareConstraintValidationLevel", true);
    }
    out
}

pub fn options_to_doc(options: &CollectionOptions) -> Document {
    let mut out = Document::new();
    if let Some(capped) = &options.capped {
        let mut capped_doc = doc! { "size": capped.max_bytes as i64 };
        if let Some(max) = capped.max_docs {
            capped_doc.insert("max", max as i64);
        }
        out.insert("capped", capped_doc);
    }
    if options.change_stream_pre_and_post_images {
        out.insert("changeStreamPreAndPostImages", doc! { "enabled": true });
    }
    if let Some(validator) = &options.validator {
        out.insert("validator", validator.clone());
    }
    // mongod stores the level only when it was set: a collection
    // created with a validator and no validationLevel carries NO
    // validationLevel option (probed 9.0.9), and the options echo says
    // so too.
    if let Some(level) = options.validation_level {
        out.insert("validationLevel", level.as_str());
    }
    // mongod 9.0's prepare flag is stored only while it is set (the
    // upgrade drops it).
    if options.prepare_constraint_validation_level {
        out.insert("prepareConstraintValidationLevel", true);
    }
    if let Some(action) = options.validation_action {
        out.insert("validationAction", action.as_str());
    }
    if let Some(ts) = &options.timeseries {
        let mut ts_doc = doc! {
            "timeField": ts.time_field.clone(),
            "granularity": ts.granularity.clone(),
        };
        if let Some(meta_field) = &ts.meta_field {
            ts_doc.insert("metaField", meta_field.clone());
        }
        if let Some(eas) = ts.expire_after_seconds {
            ts_doc.insert("expireAfterSeconds", eas);
        }
        if let Some(rounding) = ts.bucket_rounding_seconds {
            ts_doc.insert("bucketRoundingSeconds", rounding);
        }
        // mongod always echoes the EFFECTIVE bucket span, even when the
        // create did not name one (probed 9.0.9: the
        // "hours" granularity answers 2592000).
        let span = ts
            .bucket_max_span_seconds
            .unwrap_or_else(|| crate::timeseries::granularity_seconds(&ts.granularity).1);
        ts_doc.insert("bucketMaxSpanSeconds", span);
        out.insert("timeseries", ts_doc);
    }
    out
}

/// The collection options, from a document.
pub fn options_from_doc(doc: &Document) -> CollectionOptions {
    let mut options = CollectionOptions::default();
    if let Ok(capped) = doc.get_document("capped") {
        let max_bytes = capped.get_i64("size").unwrap_or(0).max(0) as usize;
        let max_docs = capped.get_i64("max").ok().map(|m| m.max(0) as usize);
        options.capped = Some(CappedSpec {
            max_bytes,
            max_docs,
        });
    }
    if let Ok(enabled) = doc.get_document("changeStreamPreAndPostImages") {
        options.change_stream_pre_and_post_images =
            enabled.get_bool("enabled").unwrap_or_else(|_| {
                enabled
                    .get_bool("changeStreamPreAndPostImages")
                    .unwrap_or(false)
            });
    }
    options.validator = doc.get_document("validator").ok().cloned();
    options.validation_level = doc
        .get_str("validationLevel")
        .ok()
        .and_then(ValidationLevel::parse);
    options.prepare_constraint_validation_level = doc
        .get_bool("prepareConstraintValidationLevel")
        .unwrap_or(false);
    options.validation_action = doc
        .get_str("validationAction")
        .ok()
        .map(|action| match action {
            "warn" => ValidationAction::Warn,
            "errorAndLog" => ValidationAction::ErrorAndLog,
            _ => ValidationAction::Error,
        });
    if let Ok(ts) = doc.get_document("timeseries") {
        options.timeseries = Some(TimeSeriesSpec {
            time_field: ts.get_str("timeField").unwrap_or("").to_string(),
            meta_field: ts.get_str("metaField").ok().map(str::to_string),
            granularity: ts.get_str("granularity").unwrap_or("seconds").to_string(),
            expire_after_seconds: ts.get_i64("expireAfterSeconds").ok(),
            bucket_rounding_seconds: ts.get_i64("bucketRoundingSeconds").ok(),
            bucket_max_span_seconds: ts.get_i64("bucketMaxSpanSeconds").ok(),
        });
    }
    options
}

/// An index's specification, as a document.
pub fn index_to_doc(spec: &IndexSpec) -> Document {
    let mut out = Document::new();
    out.insert("name", spec.name.clone());
    let mut key = Document::new();
    for (field, ascending) in &spec.fields {
        key.insert(field.clone(), if *ascending { 1i32 } else { -1i32 });
    }
    out.insert("key", key);
    if let Some(eas) = spec.expire_after_seconds {
        out.insert("expireAfterSeconds", eas);
    }
    if let Some(collation) = &spec.collation {
        out.insert("collation", collation.spec.to_document());
    }
    if spec.unique {
        out.insert("unique", true);
    }
    if spec.prepare_unique {
        out.insert("prepareUnique", true);
    }
    if spec.sparse {
        out.insert("sparse", true);
    }
    if let Some(filter) = &spec.partial_filter {
        out.insert("partialFilterExpression", filter.clone());
    }
    // The bucket size is stored as a double, the way mongod stores it.
    if let Some(bucket_size) = spec.bucket_size {
        out.insert("bucketSize", bucket_size);
    }
    if let Some(prefix) = &spec.wildcard_prefix {
        out.insert("wildcardPrefix", prefix.clone());
    }
    if let Some(geo) = spec.geo {
        out.insert("geo", geo.as_str());
    }
    if let Some(text) = &spec.text {
        out.insert("text", text_to_doc(text));
    }
    if let Some(plugin_key) = &spec.plugin_key {
        out.insert("pluginKey", plugin_key.clone());
    }
    if let Some(field) = &spec.hashed_field {
        out.insert("hashedField", field.clone());
    }
    if spec.hidden {
        out.insert("hidden", true);
    }
    if spec.multikey {
        out.insert("multikey", true);
    }
    if !spec.multikey_paths.is_empty() {
        out.insert("multikeyPaths", spec.multikey_paths.clone());
    }
    if spec.fallback_keys {
        out.insert("fallbackKeys", true);
    }
    out
}

/// An index's specification, from a document.
pub fn index_from_doc(doc: &Document) -> Option<IndexSpec> {
    let name = doc.get_str("name").ok()?.to_string();
    let key = doc.get_document("key").ok()?;
    let mut fields: Vec<(String, bool)> = Vec::new();
    for (field, direction) in key {
        let ascending = match direction {
            Bson::Int32(v) => *v >= 0,
            Bson::Int64(v) => *v >= 0,
            Bson::Double(v) => *v >= 0.0,
            Bson::Boolean(v) => *v,
            _ => true,
        };
        fields.push((field.clone(), ascending));
    }
    if fields.is_empty() {
        return None;
    }
    let collation = match doc.get_document("collation") {
        Ok(collation) => match crate::collation::parse_collation(Some(collation)) {
            Ok(collator) => collator,
            Err(_) => return None,
        },
        Err(_) => None,
    };
    let text = match doc.get_document("text") {
        Ok(text) => Some(text_from_doc(text)?),
        Err(_) => None,
    };
    let geo = match doc.get_str("geo") {
        Ok(geo) => Some(GeoIndexType::parse(geo)?),
        Err(_) => None,
    };
    Some(IndexSpec {
        name,
        fields,
        // The catalog stores the reference's 32-bit TTL, but a store written
        // by an older build carries an Int64 (or a double): read them back
        // through the same conversion the command layer uses.
        expire_after_seconds: doc.get("expireAfterSeconds").and_then(|v| {
            match crate::collection::ttl_int32(v) {
                Some(crate::collection::TtlInt::Value(n)) => Some(n),
                _ => None,
            }
        }),
        collation,
        unique: doc.get_bool("unique").unwrap_or(false),
        prepare_unique: doc.get_bool("prepareUnique").unwrap_or(false),
        sparse: doc.get_bool("sparse").unwrap_or(false),
        partial_filter: doc.get_document("partialFilterExpression").ok().cloned(),
        // Additive on read: a catalog without the field has no bucket size.
        bucket_size: doc.get("bucketSize").and_then(crate::document::as_f64),
        wildcard_prefix: doc.get_str("wildcardPrefix").ok().map(str::to_string),
        geo,
        text,
        plugin_key: doc.get_document("pluginKey").ok().cloned(),
        hashed_field: doc.get_str("hashedField").ok().map(str::to_string),
        hidden: doc.get_bool("hidden").unwrap_or(false),
        multikey: doc.get_bool("multikey").unwrap_or(false),
        multikey_paths: doc
            .get_array("multikeyPaths")
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(|p| p.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        fallback_keys: doc.get_bool("fallbackKeys").unwrap_or(false),
        // A catalog read back from a document carries no type history: the
        // covered lane stands down for a numeric field until this index has
        // been written to, which is the safe direction.
        numeric_types: 0,
    })
}

/// A text index's specification, as a document.
fn text_to_doc(text: &TextIndexSpec) -> Document {
    let mut out = doc! {
        "fields": text.fields.clone(),
        "defaultLanguage": text.default_language.clone(),
    };
    let mut weights = Document::new();
    for (field, weight) in &text.weights {
        weights.insert(field.clone(), *weight);
    }
    out.insert("weights", weights);
    if let Some(override_field) = &text.language_override {
        out.insert("languageOverride", override_field.clone());
    }
    out
}

/// A text index's specification, from a document.
fn text_from_doc(doc: &Document) -> Option<TextIndexSpec> {
    let fields: Vec<String> = doc
        .get_array("fields")
        .ok()?
        .iter()
        .filter_map(|f| f.as_str().map(str::to_string))
        .collect();
    if fields.is_empty() {
        return None;
    }
    let weights = doc
        .get_document("weights")
        .map(|weights| {
            // The stored weight may be an int32, an int64, a double or a
            // decimal (a catalog written before the weights became integers
            // holds doubles): mongod's conversion applies to all of them,
            // and a weight that is not a number is dropped.
            weights
                .iter()
                .filter_map(|(field, weight)| {
                    crate::text::weight_to_int32(weight).map(|w| (field.clone(), w))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(TextIndexSpec {
        fields,
        weights,
        default_language: doc
            .get_str("defaultLanguage")
            .unwrap_or("english")
            .to_string(),
        language_override: doc.get_str("languageOverride").ok().map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> IndexSpec {
        IndexSpec {
            name: "a_1_b_-1".into(),
            fields: vec![("a".into(), true), ("b".into(), false)],
            expire_after_seconds: Some(3600),
            collation: None,
            unique: true,
            sparse: true,
            partial_filter: Some(doc! { "a": { "$gte": 3 } }),
            bucket_size: None,
            wildcard_prefix: None,
            geo: None,
            text: None,
            plugin_key: None,
            hashed_field: None,
            hidden: false,
            prepare_unique: false,
            multikey: false,
            multikey_paths: vec![],
            fallback_keys: false,
            numeric_types: 0,
        }
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn an_index_specification_round_trips() {
        let spec = sample_spec();
        let doc = index_to_doc(&spec);
        let back = index_from_doc(&doc).expect("the document parses");
        assert_eq!(back, spec);
    }

    #[test]
    fn a_hashed_index_round_trips() {
        let spec = IndexSpec {
            name: "a_hashed".into(),
            fields: vec![("a".into(), true)],
            expire_after_seconds: None,
            collation: None,
            unique: false,
            sparse: false,
            partial_filter: None,
            bucket_size: None,
            wildcard_prefix: None,
            geo: None,
            text: None,
            plugin_key: Some(doc! { "a": "hashed" }),
            hashed_field: Some("a".into()),
            hidden: true,
            prepare_unique: false,
            multikey: true,
            multikey_paths: vec!["a".into()],
            fallback_keys: true,
            numeric_types: 0,
        };
        let back = index_from_doc(&index_to_doc(&spec)).unwrap();
        assert_eq!(back, spec);
    }

    #[test]
    fn a_geo_index_round_trips() {
        let mut spec = sample_spec();
        spec.geo = Some(GeoIndexType::TwoDSphere);
        spec.plugin_key = Some(doc! { "location": "2dsphere" });
        let back = index_from_doc(&index_to_doc(&spec)).unwrap();
        assert_eq!(back, spec);
    }

    /// The bucket size is stored with the index, and a catalog written
    /// before the option existed reads back without one (additive on read).
    #[test]
    fn an_index_with_a_bucket_size_round_trips() {
        let mut spec = sample_spec();
        spec.bucket_size = Some(100.0);
        let back = index_from_doc(&index_to_doc(&spec)).unwrap();
        assert_eq!(back, spec);
        let mut stored = index_to_doc(&spec);
        stored.remove("bucketSize");
        let back = index_from_doc(&stored).unwrap();
        assert_eq!(back.bucket_size, None);
    }

    #[test]
    fn a_text_index_round_trips() {
        let mut spec = sample_spec();
        spec.text = Some(TextIndexSpec {
            fields: vec!["body".into()],
            weights: vec![("body".into(), 2)],
            default_language: "english".into(),
            language_override: Some("lang".into()),
        });
        let back = index_from_doc(&index_to_doc(&spec)).unwrap();
        assert_eq!(back, spec);
    }

    /// A catalog written before the weights became integers holds doubles;
    /// reading one applies mongod's conversion instead of dropping the
    /// weight.
    #[test]
    fn a_text_index_weight_survives_a_double_in_the_catalog() {
        let mut spec = sample_spec();
        spec.text = Some(TextIndexSpec {
            fields: vec!["body".into()],
            weights: vec![("body".into(), 2)],
            default_language: "english".into(),
            language_override: Some("lang".into()),
        });
        let mut stored = index_to_doc(&spec);
        stored.insert(
            "text",
            doc! {
                "fields": ["body"],
                "defaultLanguage": "english",
                "weights": { "body": 2.0 },
                "languageOverride": "lang",
            },
        );
        let back = index_from_doc(&stored).unwrap();
        assert_eq!(back.text.unwrap().weights, vec![("body".to_string(), 2)]);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn the_collection_options_round_trip() {
        let mut options = CollectionOptions::default();
        options.capped = Some(CappedSpec {
            max_bytes: 4096,
            max_docs: Some(10),
        });
        options.change_stream_pre_and_post_images = true;
        options.validator = Some(doc! { "a": { "$type": "string" } });
        options.validation_level = Some(ValidationLevel::Moderate);
        options.validation_action = Some(ValidationAction::Warn);
        options.timeseries = Some(TimeSeriesSpec {
            time_field: "t".into(),
            meta_field: Some("m".into()),
            granularity: "minutes".into(),
            expire_after_seconds: Some(60),
            bucket_rounding_seconds: Some(120),
            bucket_max_span_seconds: Some(3600),
        });
        let back = options_from_doc(&options_to_doc(&options));
        assert_eq!(back.capped, options.capped);
        assert!(back.change_stream_pre_and_post_images);
        assert_eq!(back.validator, options.validator);
        assert_eq!(back.validation_level, options.validation_level);
        assert_eq!(back.validation_action, options.validation_action);
        assert_eq!(back.timeseries, options.timeseries);
    }

    #[test]
    fn a_collections_metadata_round_trips() {
        let mut state = CollectionState::new();
        let spec = sample_spec();
        state.index_specs.insert(spec.name.clone(), spec);
        state.options.capped = Some(CappedSpec {
            max_bytes: 1024,
            max_docs: None,
        });
        let meta = collection_meta(&state);

        let mut restored = CollectionState::new();
        let specs = apply_collection_meta(&mut restored, &meta).expect("the metadata applies");
        assert_eq!(restored.uuid, state.uuid);
        assert_eq!(restored.options, state.options);
        // The definitions come back to be BUILT: an index without its
        // entries answers nothing.
        assert_eq!(specs.len(), 1);
        assert_eq!(&specs[0], state.index_specs.get("a_1_b_-1").unwrap());
    }

    #[test]
    fn a_document_that_is_not_metadata_is_refused() {
        let mut state = CollectionState::new();
        assert!(apply_collection_meta(&mut state, &doc! { "nope": 1 }).is_none());
    }
}
