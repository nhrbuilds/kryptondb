//! The store's on-disk format version.
//!
//! A store directory holds a log per database, the catalogues, the
//! checkpoints and the branch bases. The marker file at its root names the
//! layout all of those were written in, so a build that cannot read a
//! directory says so instead of reading it and guessing.
//!
//! A directory with data but no marker was written before the marker
//! existed; its layout is not this build's, and it is refused like any
//! other unknown version.

use std::io;
use std::path::Path;

/// The layout this build writes and reads.
///
/// 2 added the built index levels to the checkpoint, so a restart reads its
/// indexes back instead of rebuilding them from the documents.
pub const STORE_VERSION: u64 = 2;

/// The marker file, at the store's root. The recovery skips files at the
/// root, so the marker never reads as a database.
pub const VERSION_FILE: &str = "kryptondb.store";

/// What was refused, and why.
#[derive(Debug)]
pub enum FormatError {
    /// The directory holds a store this build cannot read. `found` is the
    /// version the marker names, or `None` when the store predates the
    /// marker.
    Unsupported {
        found: Option<u64>,
    },
    /// The marker is there but unreadable as a version.
    UnreadableMarker {
        reason: String,
    },
    Io(io::Error),
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FormatError::Unsupported { found: Some(found) } => write!(
                f,
                "this store was written in format {found}; this build reads format {STORE_VERSION}. \
                 Move the directory aside, or run `kryptondb reset --data-dir <this directory>` to start over"
            ),
            FormatError::Unsupported { found: None } => write!(
                f,
                "this store was written by an earlier KryptonDB, before the store format was \
                 versioned; this build reads format {STORE_VERSION}. Move the directory aside, or \
                 run `kryptondb reset --data-dir <this directory>` to start over"
            ),
            FormatError::UnreadableMarker { reason } => write!(
                f,
                "the store's format marker ({VERSION_FILE}) cannot be read as a version: {reason}. \
                 Move the directory aside, or run `kryptondb reset --data-dir <this directory>` to start over"
            ),
            FormatError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FormatError {}

impl From<io::Error> for FormatError {
    fn from(e: io::Error) -> Self {
        FormatError::Io(e)
    }
}

/// Read a store directory's format, and stamp a new one.
///
/// An empty directory (or none at all) becomes a format-`STORE_VERSION`
/// store. Anything else must name `STORE_VERSION`.
pub fn open(root: &Path) -> Result<(), FormatError> {
    std::fs::create_dir_all(root)?;
    let marker = root.join(VERSION_FILE);
    match std::fs::read_to_string(&marker) {
        Ok(text) => {
            let found = text
                .trim()
                .parse::<u64>()
                .map_err(|_| FormatError::UnreadableMarker {
                    reason: format!("{:?}", text.trim()),
                })?;
            if found == STORE_VERSION {
                Ok(())
            } else {
                Err(FormatError::Unsupported { found: Some(found) })
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // No marker: either a store that predates it, or a directory
            // that holds nothing yet. A store's least element is a
            // database directory, so anything at all is data.
            let mut entries = std::fs::read_dir(root)?;
            let occupied = entries.any(|entry| match entry {
                Ok(entry) => entry.file_name() != crate::version::LOCK_FILE,
                Err(_) => true,
            });
            if occupied {
                return Err(FormatError::Unsupported { found: None });
            }
            write_marker(&marker)?;
            Ok(())
        }
        Err(e) => Err(FormatError::Io(e)),
    }
}

/// The lock file a running server holds while it owns a store.
pub const LOCK_FILE: &str = "run.lock";

fn write_marker(marker: &Path) -> io::Result<()> {
    // Written beside its final name and renamed: a marker cut short by a
    // crash would refuse a store that is perfectly readable.
    let tmp = marker.with_extension("store.tmp");
    std::fs::write(&tmp, format!("{STORE_VERSION}\n"))?;
    std::fs::rename(&tmp, marker)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kryptondb-version-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_fresh_directory_becomes_a_store_of_this_build() {
        let dir = temp("fresh");
        open(&dir).expect("a fresh directory opens");
        assert_eq!(
            std::fs::read_to_string(dir.join(VERSION_FILE))
                .unwrap()
                .trim(),
            STORE_VERSION.to_string()
        );
        // And it opens again.
        open(&dir).expect("a stamped store opens again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_earlier_store_is_refused_rather_than_read() {
        let dir = temp("earlier");
        std::fs::create_dir_all(dir.join("mydb")).unwrap();
        std::fs::write(dir.join("mydb").join("wal"), b"not ours").unwrap();
        let err = open(&dir).expect_err("an unmarked store is refused");
        assert!(matches!(err, FormatError::Unsupported { found: None }));
        let text = err.to_string();
        assert!(text.contains("earlier KryptonDB"), "{text}");
        assert!(text.contains("kryptondb reset --data-dir"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_later_format_is_refused() {
        let dir = temp("later");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(VERSION_FILE), b"99\n").unwrap();
        let err = open(&dir).expect_err("a later format is refused");
        assert!(matches!(err, FormatError::Unsupported { found: Some(99) }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lock_file_alone_is_not_a_store() {
        let dir = temp("lockonly");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(LOCK_FILE), b"").unwrap();
        open(&dir).expect("a leftover lock is not data");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
