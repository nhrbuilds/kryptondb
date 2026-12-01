//! The journal seam: what the store records, and when.
//!
//! The durable mode is opt-in, so the default path must stay untouched,
//! these tests pin both halves of that promise:
//!
//! * with a log attached, every document write is recorded, in the store's
//!   own shape (an insert carries the `_id` key, a replace does not, a
//!   delete does);
//! * with no log attached, nothing is recorded and nothing else changes;
//! * a transaction that does not commit leaves no trace in the log.

use std::sync::{Arc, Mutex};

use bson::doc;
use kryptondb_core::{CollectionLog, Engine, JournalOp, Log};

/// Every recorded op, with the database and collection it was recorded for.
#[derive(Default)]
struct Recorder {
    entries: Mutex<Vec<(String, String, JournalOp)>>,
    /// How many times the log was asked to make its writes durable.
    syncs: Mutex<usize>,
}

impl Recorder {
    fn entries(&self) -> Vec<(String, String, JournalOp)> {
        self.entries.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }

    fn syncs(&self) -> usize {
        *self.syncs.lock().unwrap()
    }
}

/// One collection's handle: the recorder plus the namespace it belongs to.
struct Handle {
    recorder: Arc<Recorder>,
    db: String,
    coll: String,
}

impl CollectionLog for Handle {
    fn append(&self, op: &JournalOp) {
        self.recorder.entries.lock().unwrap().push((
            self.db.clone(),
            self.coll.clone(),
            op.clone(),
        ));
    }
}

struct RecLog(Arc<Recorder>);

impl Log for RecLog {
    fn collection(&self, db: &str, coll: &str) -> Arc<dyn CollectionLog> {
        Arc::new(Handle {
            recorder: self.0.clone(),
            db: db.to_string(),
            coll: coll.to_string(),
        })
    }

    fn sync(&self) -> std::io::Result<()> {
        *self.0.syncs.lock().unwrap() += 1;
        Ok(())
    }
}

fn engine_with_recorder() -> (Engine, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    let engine = Engine::with_log(Arc::new(RecLog(recorder.clone())));
    (engine, recorder)
}

#[test]
fn an_insert_is_recorded_with_the_record_s_own_bytes() {
    let (engine, recorder) = engine_with_recorder();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1, "name": "ada" }])
        .unwrap();

    let entries = recorder.entries();
    assert_eq!(entries.len(), 1, "one write, one record");
    let (db, coll, op) = &entries[0];
    assert_eq!(db, "app");
    assert_eq!(coll, "users");
    match op {
        JournalOp::Insert { rid, id_key, bytes } => {
            assert_eq!(*rid, 1, "the record id the store assigned");
            assert!(!id_key.is_empty(), "the `_id` key rides along");
            // The bytes ARE the stored document: decoding them gives the
            // document back, byte for byte.
            let decoded: bson::Document = bson::from_slice(bytes).unwrap();
            assert_eq!(decoded, doc! { "_id": 1, "name": "ada" });
        }
        other => panic!("expected an insert, got {other:?}"),
    }
}

#[test]
fn a_batch_records_one_entry_per_document() {
    let (engine, recorder) = engine_with_recorder();
    engine
        .insert_documents(
            "app",
            "users",
            vec![doc! { "_id": 1 }, doc! { "_id": 2 }, doc! { "_id": 3 }],
        )
        .unwrap();

    // mongod's journal is per-document, not per-batch (probed: a batch
    // killed mid-flight left a contiguous PREFIX of the batch on disk), so
    // three documents are three records.
    let entries = recorder.entries();
    assert_eq!(entries.len(), 3);
    let mut rids: Vec<u64> = entries
        .iter()
        .map(|(_, _, op)| match op {
            JournalOp::Insert { rid, .. } => *rid,
            other => panic!("expected an insert, got {other:?}"),
        })
        .collect();
    rids.sort_unstable();
    assert_eq!(rids, vec![1, 2, 3]);
}

#[test]
fn an_update_is_recorded_as_a_replace_without_the_key() {
    let (engine, recorder) = engine_with_recorder();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1, "n": 1 }])
        .unwrap();
    recorder.clear();

    engine
        .update_documents(
            "app",
            "users",
            &doc! { "_id": 1 },
            &doc! { "$inc": { "n": 1 } },
            false,
            false,
        )
        .unwrap();

    let entries = recorder.entries();
    assert_eq!(entries.len(), 1);
    match &entries[0].2 {
        // The `_id` is immutable, so the `_id` index entry did not change
        // and the key does not ride along.
        JournalOp::Replace { rid, bytes } => {
            assert_eq!(*rid, 1);
            let decoded: bson::Document = bson::from_slice(bytes).unwrap();
            assert_eq!(decoded, doc! { "_id": 1, "n": 2 });
        }
        other => panic!("expected a replace, got {other:?}"),
    }
}

#[test]
fn a_delete_is_recorded_with_the_key_it_removes() {
    let (engine, recorder) = engine_with_recorder();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1, "n": 1 }])
        .unwrap();
    let inserted = recorder.entries();
    recorder.clear();

    engine
        .delete_documents("app", "users", &doc! { "_id": 1 }, None)
        .unwrap();

    let entries = recorder.entries();
    assert_eq!(entries.len(), 1);
    match &entries[0].2 {
        JournalOp::Delete { rid, id_key } => {
            assert_eq!(*rid, 1);
            // The key is the one the `_id` index holds, the same bytes the
            // insert recorded, so a replay drops exactly that entry.
            let JournalOp::Insert {
                id_key: inserted_key,
                ..
            } = &inserted[0].2
            else {
                panic!("expected an insert");
            };
            assert_eq!(id_key, inserted_key);
        }
        other => panic!("expected a delete, got {other:?}"),
    }
}

#[test]
fn a_transaction_that_does_not_commit_records_nothing() {
    let (engine, recorder) = engine_with_recorder();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1, "amount": 40 }])
        .unwrap();

    assert!(
        recorder.entries().is_empty(),
        "an uncommitted transaction must not reach the log"
    );

    engine.abort_transaction("s1", 1).unwrap();
    assert!(
        recorder.entries().is_empty(),
        "an aborted transaction must not reach the log"
    );
}

#[test]
fn a_committed_transaction_records_its_writes() {
    let (engine, recorder) = engine_with_recorder();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1, "amount": 40 }])
        .unwrap();

    engine.commit_transaction("s1", 1).unwrap();

    let entries = recorder.entries();
    assert_eq!(entries.len(), 1, "the commit records the write once");
    let (db, coll, op) = &entries[0];
    assert_eq!(db, "app");
    assert_eq!(coll, "ledger");
    assert!(matches!(op, JournalOp::Insert { .. }), "got {op:?}");
}

#[test]
fn a_committed_transaction_records_a_replace_and_a_delete() {
    let (engine, recorder) = engine_with_recorder();
    engine
        .insert_documents(
            "app",
            "accounts",
            vec![
                doc! { "_id": 1, "balance": 100 },
                doc! { "_id": 2, "balance": 100 },
            ],
        )
        .unwrap();
    recorder.clear();

    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$inc": { "balance": -40 } },
            false,
            false,
        )
        .unwrap();
    txn.engine()
        .delete_documents("app", "accounts", &doc! { "_id": 2 }, None)
        .unwrap();
    engine.commit_transaction("s1", 1).unwrap();

    let entries = recorder.entries();
    assert_eq!(entries.len(), 2, "the commit records both writes once");
    let mut shapes: Vec<&str> = entries
        .iter()
        .map(|(_, _, op)| match op {
            JournalOp::Replace { .. } => "replace",
            JournalOp::Delete { .. } => "delete",
            other => panic!("unexpected op {other:?}"),
        })
        .collect();
    shapes.sort_unstable();
    assert_eq!(shapes, vec!["delete", "replace"]);

    // The replace carries the live record's bytes.
    let replace = entries
        .iter()
        .find(|(_, _, op)| matches!(op, JournalOp::Replace { .. }))
        .unwrap();
    let JournalOp::Replace { bytes, .. } = &replace.2 else {
        unreachable!()
    };
    let decoded: bson::Document = bson::from_slice(bytes).unwrap();
    assert_eq!(decoded, doc! { "_id": 1, "balance": 60 });
}

#[test]
fn a_dropped_collection_records_its_documents_as_deletes() {
    let (engine, recorder) = engine_with_recorder();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }, doc! { "_id": 2 }])
        .unwrap();
    recorder.clear();

    let txn = engine.begin_transaction("s1", 1).unwrap();
    assert!(txn.engine().drop_collection("app", "users"));
    engine.commit_transaction("s1", 1).unwrap();

    let entries = recorder.entries();
    assert_eq!(
        entries.len(),
        2,
        "each document of the collection is a delete"
    );
    for (_, _, op) in &entries {
        assert!(matches!(op, JournalOp::Delete { .. }), "got {op:?}");
    }
}

#[test]
fn a_write_after_a_committed_transaction_is_still_recorded() {
    let (engine, recorder) = engine_with_recorder();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1 }])
        .unwrap();
    engine.commit_transaction("s1", 1).unwrap();
    recorder.clear();

    // The commit installs the merged collection into the live database,
    // and that collection must carry the log handle, or every write after
    // it would go unrecorded.
    engine
        .insert_documents("app", "ledger", vec![doc! { "_id": 2 }])
        .unwrap();
    let entries = recorder.entries();
    assert_eq!(entries.len(), 1, "the write after the commit is recorded");
    assert!(matches!(entries[0].2, JournalOp::Insert { .. }));
}

#[test]
fn a_fork_records_into_its_own_database() {
    let (engine, recorder) = engine_with_recorder();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    engine.fork_database("app", "branch").unwrap();
    recorder.clear();

    engine
        .insert_documents("branch", "users", vec![doc! { "_id": 2 }])
        .unwrap();

    let entries = recorder.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "branch", "the fork's own database");
}

#[test]
fn with_no_log_attached_nothing_is_recorded_and_the_writes_still_work() {
    let engine = Engine::new();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    engine
        .update_documents(
            "app",
            "users",
            &doc! { "_id": 1 },
            &doc! { "$set": { "n": 1 } },
            false,
            false,
        )
        .unwrap();
    engine
        .delete_documents("app", "users", &doc! { "_id": 1 }, None)
        .unwrap();
    assert_eq!(engine.count_documents("app", "users"), Some(0));
}

/// A flush reaches the log: the durable mode's clean shutdown promises
/// that everything the client was told about is on the disk, and the
/// promise is kept by asking the log to make its writes durable.
#[test]
fn a_flush_reaches_the_log() {
    let (engine, recorder) = engine_with_recorder();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    assert_eq!(recorder.syncs(), 0, "a write alone does not flush");

    engine.flush_log().expect("the log flushes");

    assert_eq!(recorder.syncs(), 1, "the flush reached the log");
}

/// An engine with no log has nothing to flush, and saying so is not an
/// error: the disposable mode's shutdown must not fail.
#[test]
fn a_flush_without_a_log_is_not_an_error() {
    let engine = Engine::new();
    engine.flush_log().expect("no log is nothing to flush");
}
