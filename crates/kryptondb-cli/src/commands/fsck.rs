//! Check a durable store's integrity without changing a byte of it.
//!
//! `kryptondb fsck --data-dir <PATH>` is the operator's first look at a
//! store that misbehaves: it verifies every checkpoint generation, the
//! write-ahead logs, the catalogs, the fork bases and the store marker
//! through `kryptondb_storage::verify_store`, prints what it found, and
//! exits 0 only when the store held together. Nothing is repaired and
//! nothing is written — a verification that repaired what it read could
//! not be run on a store the operator wants to inspect first.

use serde_json::json;

use crate::cli::FsckArgs;
use kryptondb_storage::FsckReport;

/// Exit codes, matching the CLI's other store commands: 0 when the
/// store is healthy, 1 when it has integrity errors, 2 when it could
/// not be verified at all.
const EXIT_OK: i32 = 0;
const EXIT_ERRORS: i32 = 1;
const EXIT_UNVERIFIABLE: i32 = 2;

pub(super) fn fsck(args: FsckArgs) {
    let dir = std::path::absolute(&args.data_dir).unwrap_or_else(|_| args.data_dir.clone());
    let report = match kryptondb_storage::verify_store(&dir) {
        Ok(report) => report,
        Err(error) => {
            eprintln!(
                "kryptondb fsck: cannot verify {}: {}",
                error.path().display(),
                error
            );
            std::process::exit(EXIT_UNVERIFIABLE);
        }
    };

    if args.json {
        println!("{}", report_json(&report));
    } else {
        // The report's Display carries the whole finding list; the last
        // line names the verdict plainly for scripts that grep for one.
        print!("{report}");
        let verdict = if report.is_healthy() {
            "healthy"
        } else {
            "NOT healthy"
        };
        println!("kryptondb fsck: {} is {verdict}", dir.display());
    }
    std::process::exit(if report.is_healthy() {
        EXIT_OK
    } else {
        EXIT_ERRORS
    });
}

/// The report as one JSON object, for agents and CI.
fn report_json(report: &FsckReport) -> String {
    let databases: Vec<serde_json::Value> = report
        .databases
        .iter()
        .map(|database| {
            json!({
                "name": database.name,
                "dropped": database.dropped,
                "base": database.base.as_ref().map(|base| json!({
                    "source": base.source,
                    "generation": base.generation,
                    "offset": base.offset,
                })),
                "checkpoints": database.checkpoints.iter().map(|checkpoint| json!({
                    "generation": checkpoint.generation,
                    "path": checkpoint.path.display().to_string(),
                    "bytes": checkpoint.bytes,
                    "documents": checkpoint.documents,
                    "frames": checkpoint.frames,
                    "indexLevels": checkpoint.index_levels,
                    "indexEntries": checkpoint.index_entries,
                })).collect::<Vec<_>>(),
                "log": database.log.as_ref().map(|log| json!({
                    "path": log.path.display().to_string(),
                    "records": log.records,
                    "bytes": log.bytes,
                    "validBytes": log.valid_bytes,
                    "torn": log.torn,
                })),
                "catalogs": database.catalogs,
            })
        })
        .collect();
    let errors: Vec<serde_json::Value> = report
        .errors
        .iter()
        .map(|error| {
            json!({
                "kind": error.kind.as_str(),
                "database": error.database,
                "path": error.path.as_ref().map(|path| path.display().to_string()),
                "message": error.message,
            })
        })
        .collect();
    serde_json::to_string(&json!({
        "root": report.root.display().to_string(),
        "storeVersion": report.store_version,
        "healthy": report.is_healthy(),
        "errorCount": report.error_count(),
        "databases": databases,
        "errors": errors,
        "totals": {
            "databases": report.totals.databases,
            "dropped": report.totals.dropped,
            "branches": report.totals.branches,
            "checkpoints": report.totals.checkpoints,
            "checkpointDocuments": report.totals.checkpoint_documents,
            "checkpointFrames": report.totals.checkpoint_frames,
            "walRecords": report.totals.wal_records,
            "walBytes": report.totals.wal_bytes,
            "catalogs": report.totals.catalogs,
            "indexLevels": report.totals.index_levels,
            "indexEntries": report.totals.index_entries,
            "staleTempFiles": report.totals.stale_temp_files,
        },
    }))
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kryptondb_storage::{FsckError, FsckErrorKind};

    #[test]
    fn the_json_report_names_what_it_found() {
        let report = FsckReport {
            root: std::path::PathBuf::from("/tmp/store with \"quotes\""),
            store_version: Some(3),
            databases: Vec::new(),
            totals: kryptondb_storage::FsckTotals {
                databases: 2,
                dropped: 1,
                branches: 1,
                checkpoints: 3,
                checkpoint_documents: 12,
                checkpoint_frames: 15,
                wal_records: 7,
                wal_bytes: 4096,
                catalogs: 4,
                index_levels: 9,
                index_entries: 21,
                stale_temp_files: 1,
            },
            errors: vec![],
        };
        let text = report_json(&report);
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("{e} in {text}"))
            .unwrap();
        assert_eq!(value["healthy"], serde_json::json!(true));
        assert_eq!(value["errorCount"], serde_json::json!(0));
        assert_eq!(value["storeVersion"], serde_json::json!(3));
        assert_eq!(value["totals"]["staleTempFiles"], serde_json::json!(1));
        // The path with a quote survives the round trip.
        assert_eq!(
            value["root"],
            serde_json::json!("/tmp/store with \"quotes\"")
        );
    }

    #[test]
    fn the_json_report_carries_errors_when_there_are_any() {
        let mut report = FsckReport {
            root: std::path::PathBuf::from("/tmp/store"),
            store_version: Some(3),
            databases: Vec::new(),
            totals: kryptondb_storage::FsckTotals::default(),
            errors: Vec::new(),
        };
        report.errors.push(FsckError {
            kind: FsckErrorKind::LogTail,
            database: Some("app".to_string()),
            path: Some(std::path::PathBuf::from("/tmp/store/app/wal.log")),
            message: "the log ends in the middle of a record".to_string(),
        });
        let text = report_json(&report);
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("{e} in {text}"))
            .unwrap();
        assert_eq!(value["healthy"], serde_json::json!(false));
        assert_eq!(value["errorCount"], serde_json::json!(1));
        assert_eq!(value["errors"][0]["kind"], serde_json::json!("log-tail"));
        assert_eq!(value["errors"][0]["database"], serde_json::json!("app"));
        assert_eq!(
            value["errors"][0]["message"],
            serde_json::json!("the log ends in the middle of a record")
        );
    }
}
