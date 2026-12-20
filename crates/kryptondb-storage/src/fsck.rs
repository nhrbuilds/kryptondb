//! Verifying a store directory: what a `kryptondb fsck` reports.
//!
//! The store is a directory of files, and every one of them is written by
//! a mechanism that assumes the others: the checkout's version marker says
//! which layout the files are in, a database's `wal.log` holds the writes
//! since its newest checkpoint, its `checkpoint.<generation>.ckpt` files
//! hold whole databases, its `<collection>.catalog` files say what its
//! collections are, and a branch's `base` file names the parent's
//! checkpoint it inherits.
//!
//! [`verify_store`] reads all of them and says what it found, without
//! changing anything: a verification that repaired what it read could not
//! be run on a store an operator wants to inspect first.
//!
//! A verification that could not be attempted at all — the directory does
//! not exist, or its marker names a layout this build cannot read — is an
//! `Err`. Everything a store can be wrong in is a finding in the report
//! instead, because the caller's job is to print them all, not to stop at
//! the first one.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::checkpoint;
use crate::log;
use crate::version;
use crate::wal;

/// Why a store could not be verified at all.
#[derive(Debug)]
pub enum StorageError {
    /// A file or directory could not be read.
    Io {
        /// The path that could not be read.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// The store's marker names a layout this build cannot read, or does
    /// not name one and the directory holds data.
    Format {
        /// The marker, or the directory that lacks one.
        path: PathBuf,
        /// What the marker says, and why that is not readable.
        reason: String,
    },
}

impl StorageError {
    /// The path the failure is about.
    pub fn path(&self) -> &Path {
        match self {
            StorageError::Io { path, .. } | StorageError::Format { path, .. } => path,
        }
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            StorageError::Format { path, reason } => write!(f, "{}: {reason}", path.display()),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StorageError::Io { source, .. } => Some(source),
            StorageError::Format { .. } => None,
        }
    }
}

/// What kind of thing is wrong with a store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsckErrorKind {
    /// A file could not be read at all.
    Unreadable,
    /// The store's version marker is missing, or names a layout this
    /// build does not read.
    Version,
    /// A checkpoint does not read back: a frame's checksum, the file's
    /// magic, its structure, or the count its own records promised.
    Checkpoint,
    /// A database's log ends in the middle of a record. That is what a
    /// crash during a write leaves; the recovery cuts the tail off and the
    /// records before it are intact, which is why this is a finding
    /// rather than a loss.
    LogTail,
    /// A collection's catalog file is not a catalog.
    Catalog,
    /// A fork's base names a parent checkpoint that is not on the disk, so
    /// the branch cannot be restored as it was.
    Base,
}

impl FsckErrorKind {
    /// The name the report prints.
    pub fn as_str(self) -> &'static str {
        match self {
            FsckErrorKind::Unreadable => "unreadable",
            FsckErrorKind::Version => "version",
            FsckErrorKind::Checkpoint => "checkpoint",
            FsckErrorKind::LogTail => "log-tail",
            FsckErrorKind::Catalog => "catalog",
            FsckErrorKind::Base => "base",
        }
    }
}

impl fmt::Display for FsckErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One thing wrong with a store.
#[derive(Debug)]
pub struct FsckError {
    /// What kind of finding it is.
    pub kind: FsckErrorKind,
    /// The database it belongs to, when it belongs to one.
    pub database: Option<String>,
    /// The file it is about, when it is about one.
    pub path: Option<PathBuf>,
    /// What was found, in one sentence.
    pub message: String,
}

/// One checkpoint, as verification found it.
#[derive(Clone, Debug)]
pub struct CheckpointReport {
    /// The generation the file's name gives it.
    pub generation: u64,
    /// The file.
    pub path: PathBuf,
    /// How many bytes the file holds.
    pub bytes: u64,
    /// How many documents it holds.
    pub documents: u64,
    /// How many frames it holds.
    pub frames: u64,
    /// How many index levels it holds.
    pub index_levels: u64,
    /// How many index entries those levels hold.
    pub index_entries: u64,
}

/// One database's log, as verification found it.
#[derive(Clone, Debug)]
pub struct LogReport {
    /// The file.
    pub path: PathBuf,
    /// How many whole records it holds.
    pub records: u64,
    /// How many bytes it holds.
    pub bytes: u64,
    /// How many bytes of it are whole records.
    pub valid_bytes: u64,
    /// Whether it ends in the middle of a record.
    pub torn: bool,
}

/// A branch's fork base: the parent checkpoint it inherits.
#[derive(Clone, Debug)]
pub struct BaseReport {
    /// The database the branch inherits from.
    pub source: String,
    /// The parent's checkpoint generation.
    pub generation: u64,
    /// How far into the parent's log the branch's inheritance reaches.
    pub offset: u64,
}

/// One database, as verification found it.
#[derive(Clone, Debug)]
pub struct DatabaseReport {
    /// The database's name (or the branch's).
    pub name: String,
    /// Whether it was dropped: its files may still be a live branch's
    /// base, and the database itself is not restored.
    pub dropped: bool,
    /// Its fork base, when it is a branch.
    pub base: Option<BaseReport>,
    /// Its checkpoints, oldest first.
    pub checkpoints: Vec<CheckpointReport>,
    /// Its log, when it has one.
    pub log: Option<LogReport>,
    /// How many collection catalogs it holds.
    pub catalogs: usize,
}

/// The store's totals, across every database.
#[derive(Clone, Copy, Debug, Default)]
pub struct FsckTotals {
    /// How many database directories the store holds.
    pub databases: usize,
    /// How many of them are dropped.
    pub dropped: usize,
    /// How many of them are branches (they have a fork base).
    pub branches: usize,
    /// How many checkpoints the store holds.
    pub checkpoints: usize,
    /// How many documents those checkpoints hold, over every generation.
    pub checkpoint_documents: u64,
    /// How many frames those checkpoints hold.
    pub checkpoint_frames: u64,
    /// How many records the logs hold.
    pub wal_records: u64,
    /// How many bytes the logs hold.
    pub wal_bytes: u64,
    /// How many collection catalogs the store holds.
    pub catalogs: usize,
    /// How many index levels the checkpoints hold.
    pub index_levels: u64,
    /// How many index entries those levels hold.
    pub index_entries: u64,
    /// How many half-written temporary files were left by a crash.
    pub stale_temp_files: usize,
}

/// What verifying a store found.
#[derive(Debug)]
pub struct FsckReport {
    /// The directory that was verified.
    pub root: PathBuf,
    /// The layout its marker names, `None` when it has no marker.
    pub store_version: Option<u64>,
    /// One entry per database, in name order.
    pub databases: Vec<DatabaseReport>,
    /// The store's totals.
    pub totals: FsckTotals,
    /// Everything that is wrong, in the order it was found.
    pub errors: Vec<FsckError>,
}

impl FsckReport {
    /// Whether the store held together.
    pub fn is_healthy(&self) -> bool {
        self.errors.is_empty()
    }

    /// How many findings the report carries.
    pub fn error_count(&self) -> usize {
        self.errors.len()
    }

    /// The one line a caller that only has one line should print.
    pub fn summary(&self) -> String {
        let mut line = format!(
            "{}: {} database(s), {} checkpoint(s), {} log record(s), {} catalog(s), {} index level(s)",
            self.root.display(),
            self.totals.databases,
            self.totals.checkpoints,
            self.totals.wal_records,
            self.totals.catalogs,
            self.totals.index_levels,
        );
        if self.is_healthy() {
            line.push_str(": no integrity errors");
        } else {
            line.push_str(&format!(": {} integrity error(s)", self.errors.len()));
        }
        line
    }
}

impl fmt::Display for FsckReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "store {} (format {})",
            self.root.display(),
            match self.store_version {
                Some(version) => version.to_string(),
                None => "unmarked".to_string(),
            }
        )?;
        writeln!(f, "  {}", self.summary())?;
        for database in &self.databases {
            write!(
                f,
                "  {}: {} checkpoint(s), {} log record(s){}",
                database.name,
                database.checkpoints.len(),
                database.log.as_ref().map(|log| log.records).unwrap_or(0),
                if database.dropped { ", dropped" } else { "" },
            )?;
            if let Some(base) = &database.base {
                write!(
                    f,
                    ", branch of {} at generation {}",
                    base.source, base.generation
                )?;
            }
            writeln!(f)?;
        }
        for error in &self.errors {
            write!(f, "  {}: ", error.kind)?;
            if let Some(database) = &error.database {
                write!(f, "{}: ", database)?;
            }
            if let Some(path) = &error.path {
                write!(f, "{}: ", path.display())?;
            }
            writeln!(f, "{}", error.message)?;
        }
        Ok(())
    }
}

/// Verify a store directory, without changing a byte of it.
///
/// The report says what the store holds and everything that is wrong with
/// it. `Err` is only for a verification that could not be attempted: a
/// directory that cannot be read, or a marker that says this build cannot
/// read the layout at all.
pub fn verify_store(data_dir: &Path) -> Result<FsckReport, StorageError> {
    let mut report = FsckReport {
        root: data_dir.to_path_buf(),
        store_version: None,
        databases: Vec::new(),
        totals: FsckTotals::default(),
        errors: Vec::new(),
    };
    let entries = std::fs::read_dir(data_dir).map_err(|source| StorageError::Io {
        path: data_dir.to_path_buf(),
        source,
    })?;
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut any_file = false;
    for entry in entries {
        let entry = entry.map_err(|source| StorageError::Io {
            path: data_dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            let Some(raw) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            // The dropped databases' records are not a database.
            if raw == log::DROPPED_DIR {
                continue;
            }
            dirs.push((log::decode_name(&raw), path));
        } else {
            any_file = true;
            if path.extension().is_some_and(|ext| ext == "tmp") {
                report.totals.stale_temp_files += 1;
            }
        }
    }
    // The marker: what layout the files are in. A directory with data and
    // no marker is a store this build cannot place, which is a finding
    // rather than a refusal: the rest of the report is still worth having.
    let marker = data_dir.join(version::VERSION_FILE);
    match std::fs::read_to_string(&marker) {
        Ok(text) => {
            let parsed = text.trim().parse::<u64>().ok();
            report.store_version = parsed;
            match parsed {
                Some(found)
                    if (version::MIN_READABLE_VERSION..=version::STORE_VERSION).contains(&found) => {}
                Some(found) => report.errors.push(FsckError {
                    kind: FsckErrorKind::Version,
                    database: None,
                    path: Some(marker.clone()),
                    message: format!(
                        "the store was written in format {found}; this build reads formats {} to {}",
                        version::MIN_READABLE_VERSION,
                        version::STORE_VERSION
                    ),
                }),
                None => report.errors.push(FsckError {
                    kind: FsckErrorKind::Version,
                    database: None,
                    path: Some(marker.clone()),
                    message: format!("the marker is not a version: {text:?}"),
                }),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if !dirs.is_empty() || any_file {
                report.errors.push(FsckError {
                    kind: FsckErrorKind::Version,
                    database: None,
                    path: Some(marker),
                    message:
                        "the store has no version marker, so this build cannot place its files"
                            .to_string(),
                });
            }
        }
        Err(e) => {
            return Err(StorageError::Io {
                path: marker,
                source: e,
            })
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, dir) in dirs {
        let mut stale = 0;
        let database = verify_database(data_dir, &name, &dir, &mut report.errors, &mut stale);
        report.totals.stale_temp_files += stale;
        report.totals.databases += 1;
        if database.dropped {
            report.totals.dropped += 1;
        }
        if database.base.is_some() {
            report.totals.branches += 1;
        }
        report.totals.checkpoints += database.checkpoints.len();
        report.totals.catalogs += database.catalogs;
        for checkpoint in &database.checkpoints {
            report.totals.checkpoint_documents += checkpoint.documents;
            report.totals.checkpoint_frames += checkpoint.frames;
            report.totals.index_levels += checkpoint.index_levels;
            report.totals.index_entries += checkpoint.index_entries;
        }
        if let Some(log) = &database.log {
            report.totals.wal_records += log.records;
            report.totals.wal_bytes += log.bytes;
        }
        report.databases.push(database);
    }
    Ok(report)
}

/// Verify one database's directory.
fn verify_database(
    root: &Path,
    name: &str,
    dir: &Path,
    errors: &mut Vec<FsckError>,
    stale_temp_files: &mut usize,
) -> DatabaseReport {
    let mut found = |kind: FsckErrorKind, path: Option<PathBuf>, message: String| {
        errors.push(FsckError {
            kind,
            database: Some(name.to_string()),
            path,
            message,
        });
    };
    let mut report = DatabaseReport {
        name: name.to_string(),
        dropped: log::is_dropped(root, name),
        base: None,
        checkpoints: Vec::new(),
        log: None,
        catalogs: 0,
    };
    // The base: the parent's checkpoint this branch inherits.
    let base_path = dir.join("base");
    if let Ok(bytes) = std::fs::read(&base_path) {
        match bson::from_slice::<bson::Document>(&bytes) {
            Ok(doc) => {
                let source = doc.get_str("source").unwrap_or_default().to_string();
                let generation = doc.get_i64("generation").unwrap_or(0).max(0) as u64;
                let offset = doc.get_i64("offset").unwrap_or(0).max(0) as u64;
                if generation > 0 {
                    let parent = checkpoint::checkpoint_path(root, &source, generation);
                    if !parent.exists() {
                        found(
                            FsckErrorKind::Base,
                            Some(base_path.clone()),
                            format!(
                                "the branch inherits {source} at generation {generation}, and that checkpoint is not on the disk: its inherited documents cannot be restored"
                            ),
                        );
                    }
                }
                report.base = Some(BaseReport {
                    source,
                    generation,
                    offset,
                });
            }
            Err(e) => found(
                FsckErrorKind::Base,
                Some(base_path.clone()),
                format!("the fork base cannot be read: {e}"),
            ),
        }
    }
    // The checkpoints, oldest first. Every one of them is read: a fork's
    // base names one by generation, so an old generation that does not
    // read back is a branch that cannot be restored even though the
    // newest checkpoint is fine.
    let generations = match checkpoint::generations(root, name) {
        Ok(generations) => generations,
        Err(e) => {
            found(
                FsckErrorKind::Unreadable,
                Some(dir.to_path_buf()),
                format!("the directory cannot be listed: {e}"),
            );
            Vec::new()
        }
    };
    for generation in generations {
        let path = checkpoint::checkpoint_path(root, name, generation);
        match checkpoint::verify(&path) {
            Ok(stats) => report.checkpoints.push(CheckpointReport {
                generation,
                path,
                bytes: stats.bytes,
                documents: stats.documents,
                frames: stats.frames,
                index_levels: stats.index_levels as u64,
                index_entries: stats.index_entries,
            }),
            Err(e) => found(
                FsckErrorKind::Checkpoint,
                Some(path),
                format!("generation {generation} does not read back: {e}"),
            ),
        }
    }
    // The log: the writes since the newest checkpoint.
    let path = dir.join("wal.log");
    if path.exists() {
        match wal::recover(&path) {
            Ok(recovered) => {
                let bytes = recovered.bytes().len() as u64;
                if recovered.torn {
                    found(
                        FsckErrorKind::LogTail,
                        Some(path.clone()),
                        format!(
                            "the log ends in the middle of a record after {} of {bytes} bytes; the records before it are whole and the recovery cuts the tail off",
                            recovered.valid_len
                        ),
                    );
                }
                report.log = Some(LogReport {
                    path,
                    records: recovered.record_count() as u64,
                    bytes,
                    valid_bytes: recovered.valid_len as u64,
                    torn: recovered.torn,
                });
            }
            Err(e) => found(
                FsckErrorKind::Unreadable,
                Some(path),
                format!("the log cannot be read: {e}"),
            ),
        }
    }
    // The catalogs: one file per collection, and each one has to be a
    // catalog or the collection it describes comes back as nothing. A
    // half-written temporary file beside them is what a crash during a
    // write leaves: it is not read, and it is counted so a store that keeps
    // accumulating them is visible.
    if let Ok(entries) = std::fs::read_dir(dir) {
        let paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        *stale_temp_files += paths
            .iter()
            .filter(|path| path.extension().is_some_and(|extension| extension == "tmp"))
            .count();
        let mut catalogs: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "catalog")
            })
            .collect();
        catalogs.sort();
        for catalog in catalogs {
            report.catalogs += 1;
            match std::fs::read(&catalog) {
                Ok(bytes) => {
                    if bson::from_slice::<bson::Document>(&bytes).is_err() {
                        found(
                            FsckErrorKind::Catalog,
                            Some(catalog),
                            "the catalog is not a document, so its collection has no definition"
                                .to_string(),
                        );
                    }
                }
                Err(e) => found(
                    FsckErrorKind::Unreadable,
                    Some(catalog),
                    format!("the catalog cannot be read: {e}"),
                ),
            }
        }
    }
    report
}
