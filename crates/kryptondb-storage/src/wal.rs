//! One log file: the writer that appends to it, and the reader that
//! recovers it.
//!
//! The writer buffers: an append copies the record into a pending buffer
//! and returns. The buffer reaches the file when the writer is flushed,
//! on the 100 ms timer that is mongod's journal interval (probed:
//! `journalCommitInterval` = 100 ms), or on an explicit sync.
//!
//! That is the whole durability contract of the buffered level, which is the
//! default: a write acknowledged inside the window can be lost by a crash,
//! exactly as mongod's can. The difference is that kryptondb says so.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use parking_lot::Mutex;

use crate::format::{self, Record};

/// How much of the log reaches the disk, and when.
///
/// | mode | the write is acknowledged | a crash loses |
/// |---|---|---|
/// | `Buffered` | as soon as it is in the log's memory | up to 100 ms of writes |
/// | `Fsync` | only after the log is on the disk | nothing |
///
/// `Buffered` is mongod's default (`j:false`): mongod's journal flushes on
/// a 100 ms timer, and a write acknowledged inside that window is lost by a
/// crash, probed, 100 of 200 acknowledged writes lost with a `kill -9`
/// and no delay after the ack. `Fsync` is mongod's `j:true`: the write is
/// on the disk before the ack, so nothing is lost (probed, 0 of 200).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Durability {
    /// mongod's default: the log is flushed on a 100 ms timer.
    Buffered,
    /// mongod's `j:true`: every write is on the disk before the ack.
    Fsync,
}

impl Durability {
    /// The name the CLI takes.
    pub fn as_str(self) -> &'static str {
        match self {
            Durability::Buffered => "buffered",
            Durability::Fsync => "fsync",
        }
    }

    /// Parse the CLI's name. `None` when the name is not one of ours.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "buffered" => Some(Durability::Buffered),
            "fsync" => Some(Durability::Fsync),
            _ => None,
        }
    }

    /// Whether every write waits for the disk.
    pub fn is_fsync(self) -> bool {
        matches!(self, Durability::Fsync)
    }
}

/// The journal interval: mongod's, in milliseconds (probed).
///
/// It stays at mongod's own value. Shortening it would buy a smaller window
/// in exchange for a sync per write — the throughput `--durability fsync`
/// already offers to whoever wants it — and a server that answered slower
/// than mongod in the mode that is supposed to become the default is the
/// worse trade.
///
/// **The invariant the window rests on:** what a crash can do is lose the
/// writes that had not reached the disk yet. It cannot lose a write that
/// REPLACED an earlier one without also losing the earlier one (the log is a
/// prefix), it cannot reorder records that did land, and it cannot resurrect a
/// record whose remove did land. So a crash inside the window costs
/// acknowledged writes and never changes the meaning of the writes it kept.
pub const COMMIT_INTERVAL_MS: u64 = 100;

/// The state of the open file: its handle and how many bytes are in it.
struct Sink {
    file: File,
    len: u64,
}

/// One log file.
pub struct Wal {
    path: PathBuf,
    /// The pending bytes: the records that have not reached the file yet.
    ///
    /// Its own lock, so an append never waits for a write syscall.
    pending: Mutex<Vec<u8>>,
    /// The open file and its length.
    ///
    /// The flush holds this lock across the swap of the pending buffer, so
    /// two flushes cannot write their bytes out of order.
    sink: Mutex<Sink>,
}

impl Wal {
    /// Open (or create) a log file for appending.
    ///
    /// The file is opened in append mode and positioned at its end, so a
    /// log that already holds records keeps them.
    pub fn open(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;
        let len = file.seek(SeekFrom::End(0))?;
        Ok(Self {
            path: path.to_path_buf(),
            pending: Mutex::new(Vec::new()),
            sink: Mutex::new(Sink { file, len }),
        })
    }

    /// The file's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// How many bytes the file holds, pending ones included.
    pub fn len(&self) -> u64 {
        let pending = {
            let buf = self.pending.lock();
            buf.len() as u64
        };
        self.sink.lock().len + pending
    }

    /// Whether the log holds nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Append one record. It is NOT on the disk when this returns.
    pub fn append(&self, record: &Record) {
        let payload = format::encode(record);
        let mut pending = self.pending.lock();
        format::frame(&payload, &mut pending);
    }

    /// Write the pending bytes to the file. They are on the disk (in the
    /// operating system's hands) when this returns.
    pub fn flush(&self) -> std::io::Result<()> {
        let mut sink = self.sink.lock();
        let pending = {
            let mut buf = self.pending.lock();
            if buf.is_empty() {
                return Ok(());
            }
            std::mem::take(&mut *buf)
        };
        sink.file.write_all(&pending)?;
        sink.len += pending.len() as u64;
        Ok(())
    }

    /// Write the pending bytes and make them durable: the operating
    /// system's cache is flushed too, so the bytes survive a power loss.
    ///
    /// This is the `fsync` command's barrier, and mongod's `fsync` is a
    /// real barrier too (probed: with it, an acknowledged write survives
    /// a `kill -9` immediately; without it, everything inside the 100 ms
    /// window is lost).
    pub fn sync(&self) -> std::io::Result<()> {
        let mut sink = self.sink.lock();
        let pending = {
            let mut buf = self.pending.lock();
            if buf.is_empty() {
                // Nothing pending: the file's bytes are already written,
                // but they may still be in the operating system's cache.
                sink.file.sync_data()?;
                return Ok(());
            }
            std::mem::take(&mut *buf)
        };
        sink.file.write_all(&pending)?;
        sink.len += pending.len() as u64;
        sink.file.sync_data()?;
        Ok(())
    }

    /// How many bytes of the log are on the disk, the pending ones are
    /// not: they are not durable yet.
    pub fn flushed_len(&self) -> u64 {
        self.sink.lock().len
    }

    /// Empty the log: the pending bytes are dropped and the file is cut
    /// back to nothing.
    ///
    /// Only safe when everything the log holds is covered by a
    /// checkpoint. The caller holds the database's write lock while it
    /// writes the checkpoint, so no write can slip in between the
    /// snapshot and the emptying.
    pub fn clear(&self) -> std::io::Result<()> {
        let mut sink = self.sink.lock();
        {
            let mut pending = self.pending.lock();
            pending.clear();
        }
        // The WAL's long-lived handle is append-only. On Windows that
        // handle does not have FILE_WRITE_DATA, which truncation requires,
        // so reopen it with write access for this operation.
        OpenOptions::new()
            .write(true)
            .open(&self.path)?
            .set_len(0)?;
        sink.len = 0;
        Ok(())
    }

    /// The bytes of the log that are on the disk, and the number of bytes
    /// that are a valid prefix of records.
    ///
    /// The second number is where a torn tail starts: everything before it
    /// is a whole record, everything after it never became one.
    pub fn read_on_disk(&self) -> std::io::Result<Vec<u8>> {
        let sink = self.sink.lock();
        let mut file = &sink.file;
        let mut buf = Vec::with_capacity(sink.len as usize);
        file.seek(SeekFrom::Start(0))?;
        file.read_to_end(&mut buf)?;
        Ok(buf)
    }
}

/// What a log file holds when it is read back.
pub struct Recovered {
    /// The file's bytes. The records are read out of them, and they
    /// borrow them: reading a log does not copy it.
    bytes: Vec<u8>,
    /// Where each record's payload sits in the file.
    ranges: Vec<(usize, usize)>,
    /// Where each record ends in the file: the byte offset just past it.
    ///
    /// A replay that stops at an offset uses this: a fork's base needs
    /// the parent's records up to the fork and not the ones after it.
    pub ends: Vec<u64>,
    /// The length of the valid prefix of the file: everything before it is
    /// a whole record.
    pub valid_len: usize,
    /// Whether the file was longer than its valid prefix, a torn tail.
    pub torn: bool,
}

impl Recovered {
    /// The records, in the order they were written.
    ///
    /// Each record borrows the file's bytes: a record's document is a
    /// slice of the file, not a copy of it. A payload that is not a
    /// record this build understands ends the run, the file ends there.
    pub fn records(&self) -> Records<'_> {
        Records {
            file: self,
            index: 0,
        }
    }

    /// The bytes of the file.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Where each record's payload sits in the file: the start and the
    /// end of the payload, in the file's own bytes.
    pub fn ranges(&self) -> &[(usize, usize)] {
        &self.ranges
    }

    /// How many whole records the file holds.
    pub fn record_count(&self) -> usize {
        self.ranges.len()
    }
}

/// The records of a log file, borrowed from its bytes.
pub struct Records<'a> {
    file: &'a Recovered,
    index: usize,
}

impl<'a> Iterator for Records<'a> {
    type Item = crate::format::RecordRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (start, end) = *self.file.ranges.get(self.index)?;
        // A payload that does not decode is not a record this build
        // understands: the file ends there.
        let record = crate::format::decode_ref(&self.file.bytes[start..end])?;
        self.index += 1;
        Some(record)
    }
}

/// Read a log file back.
///
/// The records before a torn tail are intact; the tail itself is not a
/// record and never was. The reader stops there and says so, so the
/// recovery can truncate the file and carry on.
pub fn recover(path: &Path) -> std::io::Result<Recovered> {
    let mut buf = Vec::new();
    match File::open(path) {
        Ok(mut file) => {
            file.read_to_end(&mut buf)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Recovered {
                bytes: Vec::new(),
                ranges: Vec::new(),
                ends: Vec::new(),
                valid_len: 0,
                torn: false,
            });
        }
        Err(e) => return Err(e),
    }
    let (ranges, valid_len) = format::unframe(&buf);
    let mut ends = Vec::with_capacity(ranges.len());
    let mut offset = 0u64;
    for (start, end) in &ranges {
        offset += (format::HEADER_LEN + (end - start)) as u64;
        ends.push(offset);
    }
    let torn = valid_len < buf.len();
    Ok(Recovered {
        bytes: buf,
        ranges,
        ends,
        valid_len,
        torn,
    })
}

/// Cut a log file back to its valid prefix.
///
/// A torn tail is the only reason to do this: the bytes after the valid
/// prefix were never a record, and leaving them there would make every
/// later append sit behind garbage.
pub fn truncate(path: &Path, len: u64) -> std::io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(len)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kryptondb-storage-test-{}-{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_record_written_and_read_back_comes_back_the_same() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("wal.log");
        let wal = Wal::open(&path).unwrap();
        wal.append(&Record::DefineCollection {
            id: 0,
            name: "users".into(),
        });
        wal.append(&Record::Insert {
            coll: 0,
            rid: 7,
            id_key: vec![1, 2],
            bytes: vec![3, 4, 5],
        });
        wal.flush().unwrap();

        let recovered = recover(&path).unwrap();
        assert_eq!(recovered.record_count(), 2);
        assert!(!recovered.torn);
        assert_eq!(recovered.valid_len, wal.len() as usize);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torn_tail_is_truncated_and_the_records_before_it_survive() {
        let dir = temp_dir("torn");
        let path = dir.join("wal.log");
        {
            let wal = Wal::open(&path).unwrap();
            wal.append(&Record::Insert {
                coll: 0,
                rid: 1,
                id_key: vec![],
                bytes: vec![1, 2, 3],
            });
            wal.flush().unwrap();
        }
        // A half-written record, as a crash would leave it.
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&[0x40, 0x00, 0x00, 0x00, 0x01, 0x02])
            .unwrap();
        drop(file);

        let recovered = recover(&path).unwrap();
        assert_eq!(recovered.record_count(), 1, "the whole record survives");
        assert!(recovered.torn, "the tail is torn");
        assert!(
            recovered.valid_len < std::fs::metadata(&path).unwrap().len() as usize,
            "the valid prefix ends before the torn bytes"
        );

        truncate(&path, recovered.valid_len as u64).unwrap();
        let again = recover(&path).unwrap();
        assert!(!again.torn);
        assert_eq!(again.record_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_that_does_not_exist_reads_as_empty() {
        let dir = temp_dir("missing");
        let recovered = recover(&dir.join("nothing.log")).unwrap();
        assert_eq!(recovered.record_count(), 0);
        assert!(!recovered.torn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opening_a_log_twice_keeps_the_records_already_there() {
        let dir = temp_dir("reopen");
        let path = dir.join("wal.log");
        let first_len;
        {
            let wal = Wal::open(&path).unwrap();
            wal.append(&Record::Insert {
                coll: 0,
                rid: 1,
                id_key: vec![],
                bytes: vec![9],
            });
            wal.flush().unwrap();
            first_len = wal.len();
        }
        let wal = Wal::open(&path).unwrap();
        assert_eq!(wal.len(), first_len, "the record is still there");
        wal.append(&Record::Delete {
            coll: 0,
            rid: 1,
            id_key: vec![],
        });
        wal.flush().unwrap();
        let recovered = recover(&path).unwrap();
        assert_eq!(recovered.record_count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_durability_names_round_trip() {
        assert_eq!(Durability::parse("buffered"), Some(Durability::Buffered));
        assert_eq!(Durability::parse("fsync"), Some(Durability::Fsync));
        assert_eq!(Durability::parse("nonsense"), None);
        assert_eq!(Durability::Buffered.as_str(), "buffered");
    }
}
