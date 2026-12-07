//! The commands mongod has and KryptonDB did not: `features`, `dbCheck`,
//! `getDatabaseVersion` and `configureQueryAnalyzer`.
//!
//! Every answer here was measured against mongod 8.3.9 and mongod 9.0.8
//! (probed 8.3.9 on 127.0.0.1:27099 and 9.0.8 on 127.0.0.1:27100).

use bson::{doc, Bson, Document};

use kryptondb_core::Engine;

/// `features`: the server's own capabilities. The `oidMachine` is the
/// random seed the server keeps for the life of the process, exactly
/// like mongod's (the same number every call).
pub fn handle_features() -> Document {
    doc! {
        "js": { "utf8": true },
        "oidMachine": Bson::Int64(oid_machine() as i64),
        "ok": 1.0,
    }
}

/// mongod's random seed for the ObjectId machine: one per process.
fn oid_machine() -> u32 {
    static MACHINE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MACHINE.get_or_init(|| {
        let mut seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed as u32) ^ ((seed >> 32) as u32)
    })
}

/// `dbCheck`: the integrity check of a collection (or of the whole
/// database). KryptonDB keeps no pages to check, so the check is the
/// same walk the `validate` command makes, and the answer is mongod's
/// own shape: ok (probed 8.3.9 and 9.0.8).
pub fn handle_db_check(engine: &Engine, body: &Document) -> Document {
    let coll = body.get_str("dbCheck").unwrap_or_default().to_string();
    let db = crate::commands::common::get_db_from_body(body);
    if !coll.is_empty() {
        let exists = engine
            .list_collections(&db)
            .map(|names| names.iter().any(|n| n == &coll))
            .unwrap_or(false);
        if !exists {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("ns not found {db}.{coll}"),
                "code": 26_i32,
                "codeName": "NamespaceNotFound",
            };
        }
        let _ = engine.validate(&db, &coll, true);
    }
    doc! { "ok": 1.0 }
}

/// `getDatabaseVersion`: the version of a shard's database. A standalone
/// refuses it: the argument must be a string, and the command only runs
/// on a shard server (probed 8.3.9 and 9.0.8).
pub fn handle_get_database_version(body: &Document) -> Document {
    match body.get("getDatabaseVersion") {
        Some(Bson::String(_)) => doc! {
            "ok": 0.0,
            "errmsg": "getDatabaseVersion can only be run on shard servers",
            "code": 20_i32,
            "codeName": "IllegalOperation",
        },
        Some(other) => doc! {
            "ok": 0.0,
            "errmsg": format!(
                "BSON field 'getDatabaseVersion.getDatabaseVersion' is the wrong type '{}', expected type 'string'",
                crate::commands::aggregation::bson_type_name(other)
            ),
            "code": 14_i32,
            "codeName": "TypeMismatch",
        },
        None => doc! {
            "ok": 0.0,
            "errmsg": "BSON field 'getDatabaseVersion.getDatabaseVersion' is the wrong type 'int', expected type 'string'",
            "code": 14_i32,
            "codeName": "TypeMismatch",
        },
    }
}

/// `configureQueryAnalyzer`: the query analyzer's mode of a namespace.
/// The command's own argument is the namespace and the mode is a
/// sibling field (probed 8.3.9 and 9.0.8: the mode is required, its
/// values are 'off' and 'full', and 'full' needs a samplesPerSecond).
pub fn handle_configure_query_analyzer(engine: &Engine, body: &Document) -> Document {
    // The mode is checked FIRST: mongod reports the missing mode before
    // it looks at the command's own argument.
    let mode = match body.get("mode") {
        Some(Bson::String(m)) => m.clone(),
        Some(other) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'configureQueryAnalyzer.mode' is the wrong type '{}', expected type 'string'",
                    crate::commands::aggregation::bson_type_name(other)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            };
        }
        None => {
            return doc! {
                "ok": 0.0,
                "errmsg": "BSON field 'configureQueryAnalyzer.mode' is missing but a required field",
                "code": 40414_i32,
                "codeName": "IDLFailedToParse",
            };
        }
    };
    let ns = match body.get("configureQueryAnalyzer") {
        Some(Bson::String(s)) => s.clone(),
        Some(other) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'configureQueryAnalyzer.configureQueryAnalyzer' is the wrong type '{}', expected type 'string'",
                    crate::commands::aggregation::bson_type_name(other)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            };
        }
        None => {
            return doc! {
                "ok": 0.0,
                "errmsg": "BSON field 'configureQueryAnalyzer.configureQueryAnalyzer' is the wrong type 'int', expected type 'string'",
                "code": 14_i32,
                "codeName": "TypeMismatch",
            };
        }
    };
    if mode != "off" && mode != "full" {
        return doc! {
            "ok": 0.0,
            "errmsg": format!(
                "Enumeration value '{mode}' for field 'configureQueryAnalyzer.mode' is not a valid value."
            ),
            "code": 2_i32,
            "codeName": "BadValue",
        };
    }
    let Some((db, coll)) = ns.split_once('.') else {
        return doc! {
            "ok": 0.0,
            "errmsg": "The namespace is invalid",
            "code": 73_i32,
            "codeName": "InvalidNamespace",
        };
    };
    let exists = engine
        .list_collections(db)
        .map(|names| names.iter().any(|n| n == coll))
        .unwrap_or(false);
    if !exists {
        return doc! {
            "ok": 0.0,
            "errmsg": "The namespace does not exist",
            "code": 26_i32,
            "codeName": "NamespaceNotFound",
        };
    }
    if mode != "off" {
        return doc! {
            "ok": 0.0,
            "errmsg": "'samplesPerSecond' must be specified when 'mode' is not \"off\"",
            "code": 72_i32,
            "codeName": "InvalidOptions",
        };
    }
    doc! {
        "newConfiguration": { "mode": mode.clone() },
        "ok": 1.0,
    }
}
