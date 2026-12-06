//! The write-time validation of a geospatial index.
//!
//! mongod refuses a document whose geo field the index cannot key, and
//! refuses it PER DOCUMENT (the earlier documents of the batch stay
//! written). The refusal carries mongod 9.0's own code and message:
//! `510` (`GeoKeyExtractionFailed`) for a `2dsphere` index, `511` for a
//! time-series collection, and the `2d` index's codes (`16804`, `13068`,
//! `13026`, `13027`). The rules are measured, not assumed: the
//! `probe_geo_write.py` record holds every case.

use super::*;
use crate::geo::{geo_write_check, GeoIndexType, GeoWriteFailure};

/// One geospatial index of a collection, with the path and the code mongod
/// reports for it.
pub(crate) struct GeoSpec {
    /// The indexed field.
    pub field: String,
    /// The kind of index.
    pub kind: GeoIndexType,
    /// The path mongod names in the refusal: the field path, prefixed with
    /// the time-series collection's own path.
    pub path_prefix: String,
    /// The part of the path that follows the prefix: the field itself for a
    /// normal collection and for a time-series measurement, and the path
    /// UNDER the meta field for a time-series meta field (mongod names it
    /// "meta.<field>", not "<metaField>.<field>").
    pub path_field: String,
    /// The code mongod reports for this index.
    pub code: i32,
    /// The time-series DATA path, where a `2dsphere` index stores points
    /// only.
    pub timeseries_data: bool,
}

impl Engine {
    /// The geospatial indexes of a collection, in catalog order: mongod
    /// checks the indexes in that order and the first refusal is the one it
    /// reports.
    pub(crate) fn geo_specs(state: &CollectionState) -> Vec<GeoSpec> {
        state
            .index_specs
            .values()
            .filter_map(|spec| {
                let kind = spec.geo?;
                let field = spec
                    .fields
                    .first()
                    .map(|(f, _)| f.clone())
                    .unwrap_or_default();
                Some(GeoSpec {
                    path_field: field.clone(),
                    field,
                    kind,
                    path_prefix: String::new(),
                    code: 510,
                    timeseries_data: false,
                })
            })
            .collect()
    }

    /// The geospatial indexes of a time-series collection: an index on a
    /// measurement field is the `data` path (mongod's code 511), an index
    /// on the meta field is the `meta` path (code 510).
    pub(crate) fn geo_specs_timeseries(state: &CollectionState, meta_field: &str) -> Vec<GeoSpec> {
        let meta_prefix = if meta_field.is_empty() {
            String::new()
        } else {
            format!("{meta_field}.")
        };
        state
            .index_specs
            .values()
            .filter_map(|spec| {
                let kind = spec.geo?;
                let field = spec
                    .fields
                    .first()
                    .map(|(f, _)| f.clone())
                    .unwrap_or_default();
                let under_meta = !meta_prefix.is_empty() && field.starts_with(&meta_prefix);
                let path_field = if under_meta {
                    // mongod names the meta path "meta.<field>", not
                    // "<metaField>.<field>".
                    field[meta_prefix.len()..].to_string()
                } else {
                    field.clone()
                };
                Some(GeoSpec {
                    path_field,
                    field,
                    kind,
                    path_prefix: if under_meta {
                        "meta.".to_string()
                    } else {
                        "data.".to_string()
                    },
                    code: if under_meta { 510 } else { 511 },
                    timeseries_data: !under_meta,
                })
            })
            .collect()
    }

    /// The geospatial indexes of a collection, when the collection exists.
    /// A missing database or a missing collection has none, so an upsert
    /// that creates the collection cannot be refused by an index.
    pub(crate) fn geo_specs_of(&self, db_name: &str, coll_name: &str) -> Vec<GeoSpec> {
        let Some(handle) = self.get_handle(db_name) else {
            return Vec::new();
        };
        let db = handle.read();
        db.get_collection(coll_name)
            .map(|state| Self::geo_specs(&state))
            .unwrap_or_default()
    }

    /// The geospatial refusal of a write that mongod runs through one of
    /// its plan executors: the refusal names that executor (probed 9.0.8).
    /// `executor` is "update" or "findAndModify".
    ///
    /// The collection may not exist yet -- an upsert creates it -- and then
    /// it has no geospatial index to refuse the document.
    pub(crate) fn check_geo_write_executor(
        &self,
        db_name: &str,
        coll_name: &str,
        doc: &Document,
        id: &Bson,
        executor: &'static str,
    ) -> Result<(), EngineError> {
        let specs = self.geo_specs_of(db_name, coll_name);
        if specs.is_empty() {
            return Ok(());
        }
        Self::check_geo_write(&specs, doc, id, false, Some(executor))
    }

    /// Check a document against the collection's geospatial indexes, mongod's
    /// write rules.
    ///
    /// `ts_bucket_exists` marks a time-series collection that already holds
    /// measurements: the write then goes through the update path, and mongod
    /// names the plan executor that ran it (probed 9.0.8).
    pub(crate) fn check_geo_write(
        specs: &[GeoSpec],
        doc: &Document,
        id: &Bson,
        ts_bucket_exists: bool,
        plan_executor: Option<&'static str>,
    ) -> Result<(), EngineError> {
        for spec in specs {
            let Some(value) = first_path_value(doc, &spec.field) else {
                // A document without the indexed field is not indexed, and
                // mongod accepts it.
                continue;
            };
            let path = format!("{}{}", spec.path_prefix, spec.path_field);
            if let Err(failure) = geo_write_check(value, spec.kind, spec.timeseries_data) {
                let prefix = match plan_executor {
                    Some(who) => format!("Plan executor error during {who} :: caused by :: "),
                    None if spec.timeseries_data
                        && ts_bucket_exists
                        && is_index_layer(&failure) =>
                    {
                        // mongod names the plan executor when the time-series
                        // write goes through the update path (the collection
                        // already holds a bucket) and the refusal comes from
                        // the index layer. Every other refusal of that path
                        // is raised by the time-series layer and is bare.
                        "Plan executor error during update :: caused by :: ".to_string()
                    }
                    None => String::new(),
                };
                return Err(geo_write_error(
                    &failure, &path, id, value, doc, spec.code, &prefix,
                ));
            }
        }
        Ok(())
    }
}

/// The value at a dotted path, the first one when the path resolves to
/// several (a multikey field).
fn first_path_value<'a>(doc: &'a Document, path: &str) -> Option<&'a Bson> {
    crate::document::get_path_values(doc, path)
        .into_iter()
        .next()
}

/// The refusal comes from the index layer, the one that names the plan
/// executor on the time-series path.
fn is_index_layer(failure: &GeoWriteFailure) -> bool {
    match failure {
        GeoWriteFailure::Sphere { index_layer, .. } => *index_layer,
        GeoWriteFailure::TwoD { .. } => false,
    }
}

/// Build the refusal, mongod 9.0's shape.
fn geo_write_error(
    failure: &GeoWriteFailure,
    path: &str,
    id: &Bson,
    value: &Bson,
    doc: &Document,
    code: i32,
    prefix: &str,
) -> EngineError {
    match failure {
        GeoWriteFailure::Sphere {
            reason,
            code: failure_code,
            legacy_message,
            ..
        } => {
            // mongod 9.0: "Could not extract geo keys at path 'loc' for
            // document with _id 1: <reason>", with the `errInfo` that
            // names the failing path, the underlying code and reason, and
            // the failing element. A value that is not a document rides
            // wrapped in an `element` field.
            //
            // The time-series path's own bounds refusal uses mongod's older
            // form -- "Can't extract geo keys: <reason>" -- and carries no
            // `errInfo` (probed 9.0.8).
            if *legacy_message {
                return EngineError::GeoWrite {
                    code: failure_code.map(|c| c as i32).unwrap_or(code),
                    message: format!("{prefix}Can't extract geo keys: {reason}"),
                    err_info: None,
                };
            }
            let message = format!(
                "{prefix}Could not extract geo keys at path '{path}' for document with _id {}: {reason}",
                crate::document::render_mongod_value(id)
            );
            let mut info = Document::new();
            info.insert("failingPath", path);
            info.insert("underlyingCode", 2_i32);
            info.insert("underlyingReason", reason.clone());
            if let Bson::Document(d) = value {
                info.insert("failingElement", Bson::Document(d.clone()));
            } else {
                let mut element = Document::new();
                element.insert("element", value.clone());
                info.insert("failingElement", Bson::Document(element));
            }
            EngineError::GeoWrite {
                // mongod's own code when the failure names one (the
                // time-series path's bounds code), the caller's otherwise.
                code: failure_code.map(|c| c as i32).unwrap_or(code),
                message,
                err_info: Some(info),
            }
        }
        GeoWriteFailure::TwoD {
            code,
            reason,
            with_document,
        } => {
            let message = if *with_document {
                format!(
                    "{prefix}{reason} :: caused by :: {}",
                    crate::document::render_mongod_document(doc)
                )
            } else {
                format!("{prefix}{reason}")
            };
            EngineError::GeoWrite {
                code: *code as i32,
                message,
                err_info: None,
            }
        }
    }
}
