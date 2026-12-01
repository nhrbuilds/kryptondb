//! The server's own identity, as mongod's explain reports it.
//!
//! `serverInfo` names the machine and the port the server runs on, and
//! `serverParameters` the query knobs mongod reports beside it (probed
//! 8.3.9). The parameters are mongod's defaults: kryptondb answers the same
//! questions, so it reports the same values.

use std::sync::OnceLock;

use bson::{doc, Document};

/// The server's identity, set once when the server starts.
static SERVER_INFO: OnceLock<Document> = OnceLock::new();

/// Record the host and port the server listens on.
pub fn set_server_info(host: String, port: u16) {
    let _ = SERVER_INFO.set(doc! {
        "host": host,
        "port": port as i32,
        "version": "8.3.9",
        "gitVersion": "kryptondb-dev",
    });
}

/// The server's identity, as mongod's `serverInfo` reports it.
pub fn server_info() -> Document {
    SERVER_INFO.get().cloned().unwrap_or_else(|| {
        doc! {
            "host": "localhost",
            "port": 27017_i32,
            "version": "8.3.9",
            "gitVersion": "kryptondb-dev",
        }
    })
}

/// The query parameters mongod reports beside its `serverInfo`
/// (probed 8.3.9).
pub fn server_parameters() -> Document {
    doc! {
        "internalQueryFacetBufferSizeBytes": 104857600_i64,
        "internalDocumentSourceGroupMaxMemoryBytes": 104857600_i64,
        "internalQueryMaxBlockingSortMemoryUsageBytes": 104857600_i64,
        "internalDocumentSourceSetWindowFieldsMaxMemoryBytes": 104857600_i64,
        "internalQueryFacetMaxOutputDocSizeBytes": 104857600_i64,
        "internalLookupStageIntermediateDocumentMaxSizeBytes": 104857600_i64,
        "internalQueryProhibitBlockingMergeOnMongoS": 0_i32,
        "internalQueryMaxAddToSetBytes": 104857600_i64,
        "internalQueryFrameworkControl": "trySbeRestricted",
        "internalQueryPlannerIgnoreIndexWithCollationForRegex": 1_i32,
    }
}
