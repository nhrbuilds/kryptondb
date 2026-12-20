//! A database's snapshot: what a checkpoint writes down.
//!
//! The snapshot is FLAT and SORTED: the collections in name order, and
//! each collection's documents in record order, the record store's own
//! order, which is the insertion order. A checkpoint is therefore a
//! sequence, not a tree: it can be written in one pass and read back in
//! one pass, with no sorting and no rebuilding of an `im` structure.
//!
//! That matters because a checkpoint is a whole database, and rebuilding
//! an `im::OrdMap` from it costs about 2 µs per entry, slower than
//! rebuilding the secondary indexes from the documents themselves.

use bson::{Bson, Document};

use crate::collection::CollectionState;
use crate::database::DatabaseState;

/// One collection's snapshot: its metadata and its documents.
#[derive(Clone, Debug)]
pub struct CollectionSnapshot {
    /// The collection's name.
    pub name: String,
    /// The collection's metadata: its uuid, its options, its default
    /// collation and its index definitions.
    pub meta: Document,
    /// The documents, in record order: the record id, the `_id` key, and
    /// the record's own bytes.
    pub documents: Vec<(u64, Vec<u8>, Vec<u8>)>,
    /// The secondary indexes whose built level can be written down as it
    /// stands, so a restart reads them back instead of walking every
    /// document once per index to rebuild them.
    pub indexes: Vec<IndexSnapshot>,
}

/// One built index level, written down.
///
/// Only a single-field level is here: a compound or text index is rebuilt
/// from the documents, because its representation is a tree of components
/// rather than one sorted run of keys.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IndexSnapshot {
    /// The index's name.
    pub name: String,
    /// The numeric BSON types the level's keys hold, the covered lane's
    /// mask. It is a fact about the documents, computed while the level is
    /// built, so it is written down with the level.
    pub numeric_types: u8,
    /// Whether every document that should be in the index is in it. A level
    /// that is missing entries is handed back as missing, never as whole.
    pub complete: bool,
    /// The distinct keys in ascending byte order, each with its record ids
    /// in ascending order.
    pub entries: Vec<(Vec<u8>, Vec<u64>)>,
}

/// A database's snapshot: its collections, in name order.
#[derive(Clone, Debug, Default)]
pub struct DatabaseSnapshot {
    pub collections: Vec<CollectionSnapshot>,
}

impl DatabaseSnapshot {
    /// Snapshot a database's state.
    pub fn of(db: &DatabaseState) -> Self {
        let mut collections = Vec::with_capacity(db.collections.len());
        // The collections in name order: the checkpoint is sorted, so two
        // checkpoints of the same state are the same bytes.
        for (name, state) in db.collections.iter() {
            collections.push(CollectionSnapshot::of(name, state));
        }
        collections.sort_by(|a, b| a.name.cmp(&b.name));
        Self { collections }
    }

    /// How many documents the snapshot holds.
    pub fn document_count(&self) -> usize {
        self.collections.iter().map(|c| c.documents.len()).sum()
    }
}

impl CollectionSnapshot {
    /// Snapshot one collection.
    pub fn of(name: &str, state: &CollectionState) -> Self {
        let meta = crate::catalog::collection_meta(state);
        let mut documents = Vec::with_capacity(state.documents.len());
        // The record store is keyed by the record id, so this walks the
        // documents in record order, the insertion order.
        for (rid, doc) in state.documents.iter() {
            let id = doc
                .id_element()
                .and_then(|e| e.to_bson())
                .unwrap_or(Bson::Null);
            // The `_id` key the index holds: the same function the insert
            // path used, over the same value, so the key is the one the
            // index really has.
            let id_key = crate::document::id_key(&id);
            documents.push((*rid, id_key, doc.as_bytes().to_vec()));
        }
        Self {
            name: name.to_string(),
            meta,
            documents,
            indexes: state.snapshot_indexes(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_holds_the_documents_in_record_order() {
        let mut state = CollectionState::new();
        state.insert(bson::Bson::Int32(2), bson::doc! { "_id": 2, "n": "b" });
        state.insert(bson::Bson::Int32(1), bson::doc! { "_id": 1, "n": "a" });
        let snapshot = CollectionSnapshot::of("users", &state);
        assert_eq!(snapshot.documents.len(), 2);
        // The record ids are in insertion order, not `_id` order.
        let rids: Vec<u64> = snapshot.documents.iter().map(|(rid, _, _)| *rid).collect();
        assert!(rids[0] < rids[1], "the records are in record order");
    }

    #[test]
    fn the_snapshot_carries_the_catalog() {
        let mut state = CollectionState::new();
        state.index_specs.insert(
            "a_1".into(),
            crate::collection::IndexSpec {
                name: "a_1".into(),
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
                plugin_key: None,
                hashed_field: None,
                hidden: false,
                prepare_unique: false,
                multikey: false,
                multikey_paths: vec![],
                fallback_keys: false,
                numeric_types: 0,
            },
        );
        let snapshot = CollectionSnapshot::of("users", &state);
        let indexes = snapshot.meta.get_array("indexes").unwrap();
        assert_eq!(indexes.len(), 1);
    }
}
