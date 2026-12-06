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

impl Engine {
    /// The geospatial indexes of a collection, in catalog order: mongod
    /// checks the indexes in that order and the first refusal is the one it
    /// reports.
    pub(crate) fn geo_specs(state: &CollectionState) -> Vec<(String, GeoIndexType)> {
        state
            .index_specs
            .values()
            .filter_map(|spec| {
                let geo = spec.geo?;
                let field = spec
                    .fields
                    .first()
                    .map(|(f, _)| f.clone())
                    .unwrap_or_default();
                Some((field, geo))
            })
            .collect()
    }

    /// Check a document against the collection's geospatial indexes, mongod's
    /// write rules.
    ///
    /// `path_prefix` is the time-series collection's own path (`"data."` for
    /// a measurement field), `code` the code mongod reports for it (`510`,
    /// or `511` for a time-series measurement).
    pub(crate) fn check_geo_write(
        specs: &[(String, GeoIndexType)],
        doc: &Document,
        id: &Bson,
        timeseries: bool,
        path_prefix: &str,
        code: i32,
    ) -> Result<(), EngineError> {
        for (field, geo) in specs {
            let Some(value) = first_path_value(doc, field) else {
                // A document without the indexed field is not indexed, and
                // mongod accepts it.
                continue;
            };
            let path = format!("{path_prefix}{field}");
            if let Err(failure) = geo_write_check(value, *geo, timeseries) {
                return Err(geo_write_error(&failure, &path, id, value, doc, code));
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

/// Build the refusal, mongod 9.0's shape.
fn geo_write_error(
    failure: &GeoWriteFailure,
    path: &str,
    id: &Bson,
    value: &Bson,
    doc: &Document,
    code: i32,
) -> EngineError {
    match failure {
        GeoWriteFailure::Sphere { reason } => {
            // mongod 9.0: "Could not extract geo keys at path 'loc' for
            // document with _id 1: <reason>", with the `errInfo` that
            // names the failing path, the underlying code and reason, and
            // the failing element. A value that is not a document rides
            // wrapped in an `element` field.
            let message = format!(
                "Could not extract geo keys at path '{path}' for document with _id {}: {reason}",
                crate::document::render_mongod_value(id)
            );
            let mut info = Document::new();
            info.insert("failingPath", path);
            info.insert("underlyingCode", 2_i32);
            info.insert("underlyingReason", reason.clone());
            let mut element = Document::new();
            match value {
                Bson::Document(d) => {
                    element.insert("element", Bson::Document(d.clone()));
                }
                other => {
                    element.insert("element", other.clone());
                }
            }
            if let Bson::Document(d) = value {
                info.insert("failingElement", Bson::Document(d.clone()));
            } else {
                info.insert("failingElement", Bson::Document(element));
            }
            EngineError::GeoWrite {
                code,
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
                    "{reason} :: caused by :: {}",
                    crate::document::render_mongod_document(doc)
                )
            } else {
                reason.clone()
            };
            EngineError::GeoWrite {
                code: *code as i32,
                message,
                err_info: None,
            }
        }
    }
}
