//! Server-wide cursor state for materialized finds and tailable change streams.
//!
//! The store owns only cursor lifecycle: ids, TTL, capacity, and the cursor's
//! position. Command dispatch and change-stream delivery live outside it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use bson::Document;

pub const DEFAULT_BATCH: usize = 101;
pub const MAX_BATCH: usize = 10000;
/// The reply a `getMore` with no `batchSize` fills up to, mongod's own limit:
/// the find's FIRST batch is 101 documents, but a getMore keeps filling the
/// reply until it would exceed this (probed 9.0.9: a getMore with no
/// `batchSize` answered 99,898 documents, 1.2 MB, in ONE reply, where
/// kryptondb paged 101 at a time and paid 990 round trips for the same
/// result).
pub const GET_MORE_BYTE_BUDGET: usize = 16 * 1024 * 1024;
/// The most documents one getMore batch may carry, whatever the byte budget
/// allows: a bound on the batch's own bookkeeping, far above any real reply.
pub const GET_MORE_MAX_DOCS: usize = 1_000_000;
pub const DEFAULT_CURSOR_TTL_SECS: u64 = 600;
pub const DEFAULT_MAX_CURSORS: usize = 1000;

/// The batch a record-holding cursor drains: the records themselves,
/// whether the cursor is exhausted, the namespace, and the projection
/// that rides along (the drained batch is projected as it is composed).
pub type ArcsBatch = (
    Vec<std::sync::Arc<kryptondb_core::raw::StoredDoc>>,
    bool,
    String,
    Option<std::sync::Arc<kryptondb_core::collection::ParsedProjection>>,
);

#[derive(Debug)]
pub enum Cursor {
    /// Materialized find batch; remaining docs are drained by `getMore`.
    Docs {
        remaining: Vec<Document>,
        ns: String,
    },
    /// Materialized find batch held as each document's own BYTES: the covered
    /// lane answers with them, so the reply carries them without a serializer
    /// pass and without a `Document` per result.
    Bytes { remaining: Vec<Vec<u8>>, ns: String },
    /// Materialized find batch held as the records themselves: the next
    /// batch is composed from their bytes, the way mongod writes a batch it
    /// already holds. A projection rides along, so each drained batch is
    /// projected as it is composed.
    Arcs {
        remaining: Vec<std::sync::Arc<kryptondb_core::raw::StoredDoc>>,
        ns: String,
        projection: Option<std::sync::Arc<kryptondb_core::collection::ParsedProjection>>,
    },
    /// Tailable find cursor on a capped collection: drains the open-time
    /// matches beyond the first batch (`pending`), then every later insert
    /// past `after_seq` that matches `filter`, forever (mongod keeps the
    /// cursor alive through empty batches). `await_data` lets a `getMore`
    /// block up to `maxTimeMS`; `coll_uuid` is what the QueryPlanKilled
    /// message names when the collection is dropped.
    Tail {
        ns: String,
        coll_uuid: String,
        filter: Option<Document>,
        pending: Vec<Document>,
        after_seq: u64,
        await_data: bool,
        collation: Option<std::sync::Arc<kryptondb_core::collation::MongodCollator>>,
    },
    /// Tailable change-stream cursor; `after_seq` is the last delivered event.
    /// `stages` is the pipeline AFTER `$changeStream`, only the stages mongod
    /// permits in a change stream (probed 18), applied per event.
    Change {
        after_seq: u64,
        /// The last fragment delivered for `after_seq` (0 when the event is
        /// complete). A resume token from a split event reopens here.
        after_fragment: u32,
        ns: String,
        stages: Vec<Document>,
        full_document: Option<crate::commands::change_stream::FullDocumentMode>,
        full_document_before_change: Option<crate::commands::change_stream::BeforeChangeMode>,
        cluster: bool,
        start_at: Option<i64>,
        /// `$changeStream.showExpandedEvents`: deliver create/createIndexes/
        /// dropIndexes/modify DDL events too.
        show_expanded_events: bool,
        /// `$changeStreamSplitLargeEvent`: fragment events over 16 MiB.
        split_large_events: bool,
        /// `showRawUpdateDescription`: emit the raw BSON diff instead of
        /// `updateDescription`.
        show_raw_update_description: bool,
        /// `showSystemEvents`: accepted like mongod (no system events exist
        /// on a single-node store).
        show_system_events: bool,
    },
}

/// Snapshot of a tailable find cursor at `getMore` time.
#[derive(Debug, Clone)]
pub struct TailCursor {
    pub ns: String,
    pub coll_uuid: String,
    pub filter: Option<Document>,
    pub pending: Vec<Document>,
    pub after_seq: u64,
    pub await_data: bool,
    pub collation: Option<std::sync::Arc<kryptondb_core::collation::MongodCollator>>,
}

/// Snapshot of a change cursor's state at `getMore` time.
#[derive(Debug, Clone)]
pub struct ChangeCursor {
    pub after_seq: u64,
    /// The last fragment delivered for `after_seq` (0 when complete).
    pub after_fragment: u32,
    pub ns: String,
    /// The pipeline after `$changeStream`, applied per event.
    pub stages: Vec<Document>,
    /// The `$changeStream fullDocument` mode.
    pub full_document: Option<crate::commands::change_stream::FullDocumentMode>,
    /// The `$changeStream fullDocumentBeforeChange` mode.
    pub full_document_before_change: Option<crate::commands::change_stream::BeforeChangeMode>,
    /// A cluster-level stream (`allChangesForCluster` on `admin`).
    pub cluster: bool,
    /// `startAtOperationTime`: events older than this wall-clock ms are
    /// skipped (the sequence still advances past them).
    pub start_at: Option<i64>,
    /// `showExpandedEvents`: deliver the DDL event kinds.
    pub show_expanded_events: bool,
    /// `$changeStreamSplitLargeEvent`: fragment events over 16 MiB.
    pub split_large_events: bool,
    /// `showRawUpdateDescription`: emit `rawUpdateDescription`.
    pub show_raw_update_description: bool,
    /// `showSystemEvents`: accepted; no system events exist here.
    pub show_system_events: bool,
}

#[derive(Debug)]
struct Entry {
    cursor: Cursor,
    created: Instant,
    /// `noCursorTimeout: true`: the idle TTL never reaps this cursor.
    no_timeout: bool,
    /// Set when the cursor was opened inside a transaction. Such a cursor is a
    /// view of that transaction's snapshot and must never be drained after the
    /// transaction ends, or an aborted snapshot would leak its writes.
    owner: Option<(String, i64)>,
    /// The logical session that opened the cursor. Session expiry (mongod's
    /// `logicalSessionTimeoutMinutes`) kills these cursors, including
    /// `noCursorTimeout` ones.
    lsid: Option<String>,
}

#[derive(Debug)]
pub struct CursorStore {
    map: Mutex<HashMap<i64, Entry>>,
    next_id: Mutex<i64>,
    ttl: Duration,
    max_cursors: usize,
}

impl Default for CursorStore {
    fn default() -> Self {
        Self::with_limits(
            Duration::from_secs(DEFAULT_CURSOR_TTL_SECS),
            DEFAULT_MAX_CURSORS,
        )
    }
}

impl CursorStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(ttl: Duration, max_cursors: usize) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            next_id: Mutex::new(0),
            ttl,
            max_cursors,
        }
    }

    pub fn reap_expired(&self) {
        let now = Instant::now();
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, e| e.no_timeout || now.duration_since(e.created) < self.ttl);
    }

    fn next_id(&self) -> i64 {
        let mut nid = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
        *nid += 1;
        if *nid == 0 {
            *nid = 1;
        }
        *nid
    }

    /// Make room for one more cursor, answering whether there is any.
    ///
    /// Expired cursors are swept first. When the store is still at its cap
    /// the answer is `false`: the caller REFUSES the command. Evicting the
    /// oldest cursor instead would silently end another client's open
    /// iteration, which it has no way to notice (its `getMore` would answer
    /// CursorNotFound, or worse, a truncated result set). A
    /// `noCursorTimeout` cursor counts against the cap like any other, it
    /// is exempt from the TTL, not from the budget.
    fn make_room(&self, map: &mut HashMap<i64, Entry>) -> bool {
        let now = Instant::now();
        map.retain(|_, e| e.no_timeout || now.duration_since(e.created) < self.ttl);
        self.max_cursors == 0 || map.len() < self.max_cursors
    }

    fn insert_cursor(&self, cursor: Cursor) -> Option<i64> {
        self.insert_cursor_with_timeout(cursor, false)
    }

    fn insert_cursor_with_timeout(&self, cursor: Cursor, no_timeout: bool) -> Option<i64> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if !self.make_room(&mut map) {
            return None;
        }
        let id = self.next_id();
        map.insert(
            id,
            Entry {
                cursor,
                created: Instant::now(),
                no_timeout,
                owner: None,
                lsid: None,
            },
        );
        Some(id)
    }

    /// Record the logical session that opened a cursor, so session expiry can
    /// kill it (mongod's contract: `noCursorTimeout` cursors still die when
    /// their session expires).
    pub fn tag_lsid(&self, id: i64, lsid: &str) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&id) {
            entry.lsid = Some(lsid.to_string());
        }
    }

    /// Kill every cursor opened by the given sessions, including
    /// `noCursorTimeout` ones, returning how many died.
    pub fn reap_sessions(&self, sids: &[&str]) -> usize {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        map.retain(|_, entry| {
            entry
                .lsid
                .as_ref()
                .map(|l| !sids.iter().any(|s| *s == l))
                .unwrap_or(true)
        });
        before - map.len()
    }

    /// Exempt a cursor from the idle TTL (`noCursorTimeout`).
    pub fn mark_no_timeout(&self, id: i64) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&id) {
            entry.no_timeout = true;
        }
    }

    pub fn store(&self, docs: Vec<Document>) -> Option<i64> {
        self.store_in("", docs)
    }

    pub fn store_in(&self, ns: &str, docs: Vec<Document>) -> Option<i64> {
        self.insert_cursor(Cursor::Docs {
            remaining: docs,
            ns: ns.to_string(),
        })
    }

    pub fn store_in_no_timeout(&self, ns: &str, docs: Vec<Document>) -> Option<i64> {
        self.insert_cursor_with_timeout(
            Cursor::Docs {
                remaining: docs,
                ns: ns.to_string(),
            },
            true,
        )
    }

    /// Park the rest of a find in a cursor that holds the records
    /// themselves, so the next batch is composed from their bytes.
    pub fn store_in_arcs(
        &self,
        ns: &str,
        arcs: Vec<std::sync::Arc<kryptondb_core::raw::StoredDoc>>,
    ) -> Option<i64> {
        self.insert_cursor(Cursor::Arcs {
            remaining: arcs,
            ns: ns.to_string(),
            projection: None,
        })
    }

    /// The same, with a projection: each drained batch is projected as it
    /// is composed, so a projected find pages without materializing the
    /// documents it does not return.
    pub fn store_in_arcs_projected(
        &self,
        ns: &str,
        arcs: Vec<std::sync::Arc<kryptondb_core::raw::StoredDoc>>,
        projection: std::sync::Arc<kryptondb_core::collection::ParsedProjection>,
    ) -> Option<i64> {
        self.insert_cursor(Cursor::Arcs {
            remaining: arcs,
            ns: ns.to_string(),
            projection: Some(projection),
        })
    }

    /// The same, for a `noCursorTimeout` find: the cursor outlives the
    /// store's TTL.
    pub fn store_in_arcs_projected_no_timeout(
        &self,
        ns: &str,
        arcs: Vec<std::sync::Arc<kryptondb_core::raw::StoredDoc>>,
        projection: std::sync::Arc<kryptondb_core::collection::ParsedProjection>,
    ) -> Option<i64> {
        self.insert_cursor_with_timeout(
            Cursor::Arcs {
                remaining: arcs,
                ns: ns.to_string(),
                projection: Some(projection),
            },
            true,
        )
    }

    pub fn store_in_arcs_no_timeout(
        &self,
        ns: &str,
        arcs: Vec<std::sync::Arc<kryptondb_core::raw::StoredDoc>>,
    ) -> Option<i64> {
        self.insert_cursor_with_timeout(
            Cursor::Arcs {
                remaining: arcs,
                ns: ns.to_string(),
                projection: None,
            },
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn store_tail(
        &self,
        ns: &str,
        coll_uuid: &str,
        filter: Option<Document>,
        pending: Vec<Document>,
        after_seq: u64,
        await_data: bool,
        collation: Option<std::sync::Arc<kryptondb_core::collation::MongodCollator>>,
    ) -> Option<i64> {
        self.insert_cursor(Cursor::Tail {
            ns: ns.to_string(),
            coll_uuid: coll_uuid.to_string(),
            filter,
            pending,
            after_seq,
            await_data,
            collation,
        })
    }

    /// Tailable cursor state, refreshing its idle TTL.
    pub fn tail_cursor(&self, id: i64) -> Option<TailCursor> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let (created, no_timeout) = {
            let e = map.get(&id)?;
            (e.created, e.no_timeout)
        };
        if !no_timeout && Instant::now().duration_since(created) >= self.ttl {
            map.remove(&id);
            return None;
        }
        let entry = map.get_mut(&id)?;
        entry.created = Instant::now();
        let Cursor::Tail {
            ns,
            coll_uuid,
            filter,
            pending,
            after_seq,
            await_data,
            collation,
        } = &mut entry.cursor
        else {
            return None;
        };
        Some(TailCursor {
            ns: ns.clone(),
            coll_uuid: coll_uuid.clone(),
            filter: filter.clone(),
            pending: std::mem::take(pending),
            after_seq: *after_seq,
            await_data: *await_data,
            collation: collation.clone(),
        })
    }

    /// Advance a tailable cursor's high-water sequence, refreshing the TTL.
    pub fn set_tail_after(&self, id: i64, seq: u64) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&id) {
            entry.created = Instant::now();
            if let Cursor::Tail { after_seq, .. } = &mut entry.cursor {
                *after_seq = seq;
            }
        }
    }

    /// Is this cursor awaitData (may honor `maxTimeMS` on `getMore`)?
    pub fn is_await_data(&self, id: i64) -> Option<bool> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        match map.get(&id)?.cursor {
            Cursor::Tail { await_data, .. } => Some(await_data),
            // Change streams are tailable + awaitData by definition.
            Cursor::Change { .. } => Some(true),
            Cursor::Docs { .. } | Cursor::Arcs { .. } | Cursor::Bytes { .. } => Some(false),
        }
    }

    /// What a cursor holds, the kind decides which lane drains it.
    pub fn holds_records(&self, id: i64) -> Option<bool> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        Some(match map.get(&id)?.cursor {
            Cursor::Arcs { .. } => true,
            Cursor::Bytes { .. }
            | Cursor::Docs { .. }
            | Cursor::Tail { .. }
            | Cursor::Change { .. } => false,
        })
    }

    /// Whether this cursor holds materialized DOCUMENTS (the parsed lanes),
    /// which the byte-composed getMore drains by encoding each document once.
    pub fn holds_docs(&self, id: i64) -> Option<bool> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        Some(matches!(map.get(&id)?.cursor, Cursor::Docs { .. }))
    }

    /// Whether this cursor holds each remaining document's own BYTES: the
    /// covered lane's answer, which the reply carries verbatim.
    pub fn holds_bytes(&self, id: i64) -> Option<bool> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        Some(matches!(map.get(&id)?.cursor, Cursor::Bytes { .. }))
    }

    /// Store a cursor over already-encoded documents.
    pub fn store_in_bytes(&self, ns: &str, docs: Vec<Vec<u8>>) -> Option<i64> {
        self.insert_cursor(Cursor::Bytes {
            remaining: docs,
            ns: ns.to_string(),
        })
    }

    /// A bytes cursor drained by at most `max_docs` documents and by the
    /// reply's byte budget: the sizes are already known, so the walk is a
    /// plain sum.
    pub fn get_more_bytes_upto(
        &self,
        id: i64,
        max_docs: usize,
        budget: usize,
    ) -> Option<(Vec<Vec<u8>>, bool, String)> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let (created, no_timeout) = {
            let e = map.get(&id)?;
            (e.created, e.no_timeout)
        };
        let now = Instant::now();
        if !no_timeout && now.duration_since(created) >= self.ttl {
            map.remove(&id);
            return None;
        }
        let entry = map.get_mut(&id)?;
        entry.created = now;
        let Cursor::Bytes { remaining, ns } = &mut entry.cursor else {
            return None;
        };
        let ns = ns.clone();
        let cap = max_docs.min(GET_MORE_MAX_DOCS).min(remaining.len());
        let mut bytes = 0usize;
        let mut take = 0usize;
        while take < cap {
            bytes += remaining[take].len() + 12;
            take += 1;
            if bytes >= budget {
                break;
            }
        }
        let batch: Vec<Vec<u8>> = remaining
            .drain(..take.max(1).min(remaining.len()))
            .collect();
        let exhausted = remaining.is_empty();
        Some((batch, exhausted, ns))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn store_change(
        &self,
        ns: &str,
        after_seq: u64,
        after_fragment: u32,
        stages: Vec<Document>,
        full_document: Option<crate::commands::change_stream::FullDocumentMode>,
        full_document_before_change: Option<crate::commands::change_stream::BeforeChangeMode>,
        cluster: bool,
        start_at: Option<i64>,
        show_expanded_events: bool,
        split_large_events: bool,
        show_raw_update_description: bool,
        show_system_events: bool,
    ) -> Option<i64> {
        self.insert_cursor(Cursor::Change {
            after_seq,
            after_fragment,
            ns: ns.to_string(),
            stages,
            full_document,
            full_document_before_change,
            cluster,
            start_at,
            show_expanded_events,
            split_large_events,
            show_raw_update_description,
            show_system_events,
        })
    }

    /// Change cursor state, refreshing its idle TTL.
    pub fn change_cursor(&self, id: i64) -> Option<ChangeCursor> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let (created, no_timeout) = {
            let e = map.get(&id)?;
            (e.created, e.no_timeout)
        };
        if !no_timeout && Instant::now().duration_since(created) >= self.ttl {
            map.remove(&id);
            return None;
        }
        match &map.get(&id)?.cursor {
            Cursor::Change {
                after_seq,
                after_fragment,
                ns,
                stages,
                full_document,
                full_document_before_change,
                cluster,
                start_at,
                show_expanded_events,
                split_large_events,
                show_raw_update_description,
                show_system_events,
                ..
            } => Some(ChangeCursor {
                after_seq: *after_seq,
                after_fragment: *after_fragment,
                ns: ns.clone(),
                stages: stages.clone(),
                full_document: *full_document,
                full_document_before_change: *full_document_before_change,
                cluster: *cluster,
                start_at: *start_at,
                show_expanded_events: *show_expanded_events,
                split_large_events: *split_large_events,
                show_raw_update_description: *show_raw_update_description,
                show_system_events: *show_system_events,
            }),
            Cursor::Docs { .. }
            | Cursor::Arcs { .. }
            | Cursor::Bytes { .. }
            | Cursor::Tail { .. } => None,
        }
    }

    pub fn set_change_position(&self, id: i64, seq: u64, fragment: u32) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&id) {
            entry.created = Instant::now();
            if let Cursor::Change {
                after_seq,
                after_fragment,
                ..
            } = &mut entry.cursor
            {
                *after_seq = seq;
                *after_fragment = fragment;
            }
        }
    }

    pub fn get_more(&self, id: i64, batch_size: usize) -> Option<(Vec<Document>, bool, String)> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let (created, no_timeout) = {
            let e = map.get(&id)?;
            (e.created, e.no_timeout)
        };
        let now = Instant::now();
        if !no_timeout && now.duration_since(created) >= self.ttl {
            map.remove(&id);
            return None;
        }
        let entry = map.get_mut(&id)?;
        entry.created = now;
        let (batch, exhausted, ns) = match &mut entry.cursor {
            // A bytes cursor answers the parsed drain by decoding what it
            // holds: the wire lane carries the bytes themselves, and this is
            // the fallback for a caller that wants documents.
            Cursor::Bytes { remaining, ns } => {
                let ns = ns.clone();
                let n = batch_size.min(remaining.len());
                let batch: Vec<Document> = remaining
                    .drain(..n)
                    .filter_map(|b| bson::from_slice::<Document>(&b).ok())
                    .collect();
                let exhausted = remaining.is_empty();
                (batch, exhausted, ns)
            }
            Cursor::Docs { remaining, ns } => {
                let ns = ns.clone();
                let n = batch_size.min(remaining.len());
                let batch: Vec<Document> = remaining.drain(..n).collect();
                let exhausted = remaining.is_empty();
                (batch, exhausted, ns)
            }
            // A cursor that holds records answers a parsed drain by parsing
            // them, the records are already materialized once. A projection
            // rides along, so the drained documents carry it.
            Cursor::Arcs {
                remaining,
                ns,
                projection,
            } => {
                let ns = ns.clone();
                let projection = projection.clone();
                let n = batch_size.min(remaining.len());
                let batch: Vec<Document> = remaining
                    .drain(..n)
                    .map(|a| match projection.as_deref() {
                        Some(p) => {
                            kryptondb_core::collection::project_stored_document(a.as_bytes(), p)
                        }
                        None => a.parse().clone(),
                    })
                    .collect();
                let exhausted = remaining.is_empty();
                (batch, exhausted, ns)
            }
            _ => return None,
        };
        if exhausted {
            map.remove(&id);
        }
        Some((batch, exhausted, ns))
    }

    /// Drain one batch from a cursor that holds the records themselves.
    /// A cursor holding parsed documents is left untouched, the parsed lane
    /// owns that drain.
    /// [`Self::get_more_arcs`] filling the batch by BYTES instead of by a
    /// document count: the reply a `getMore` with no `batchSize` carries.
    pub fn get_more_arcs_bytes(&self, id: i64, budget: usize) -> Option<ArcsBatch> {
        self.get_more_arcs_upto(id, GET_MORE_MAX_DOCS, budget)
    }

    /// [`Self::get_more_arcs`] filling the batch by BYTES and by at most
    /// `max_docs` documents: a `getMore` that names a `batchSize` asks for
    /// "up to this many", which mongod honours up to its reply limit. The
    /// old clamp to one 10,000-document batch made a 100,000-document find
    /// pay ten round trips where mongod pays one.
    pub fn get_more_arcs_upto(&self, id: i64, max_docs: usize, budget: usize) -> Option<ArcsBatch> {
        // The count this batch may carry, from the records' own sizes.
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let count = {
            let entry = map.get(&id)?;
            let Cursor::Arcs { remaining, .. } = &entry.cursor else {
                return None;
            };
            let cap = max_docs.min(GET_MORE_MAX_DOCS);
            let mut bytes = 0usize;
            let mut n = 0usize;
            for doc in remaining.iter() {
                if n >= cap {
                    break;
                }
                // The record's bytes plus the array element's own overhead.
                bytes += doc.as_bytes().len() + 12;
                n += 1;
                if bytes >= budget {
                    break;
                }
            }
            n.max(1)
        };
        drop(map);
        self.get_more_arcs(id, count)
    }

    /// A DOCUMENT-holding cursor drained by bytes and by at most `max_docs`
    /// documents, each document encoded once: the reply is composed from
    /// these bytes, so the parsed cursor pays no second encode and no
    /// ten-batch page.
    pub fn get_more_docs_bytes(
        &self,
        id: i64,
        max_docs: usize,
        budget: usize,
    ) -> Option<(Vec<Vec<u8>>, bool, String)> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let (created, no_timeout) = {
            let e = map.get(&id)?;
            (e.created, e.no_timeout)
        };
        let now = Instant::now();
        if !no_timeout && now.duration_since(created) >= self.ttl {
            map.remove(&id);
            return None;
        }
        let entry = map.get_mut(&id)?;
        entry.created = now;
        let Cursor::Docs { remaining, ns } = &mut entry.cursor else {
            return None;
        };
        let ns = ns.clone();
        let cap = max_docs.min(GET_MORE_MAX_DOCS).min(remaining.len());
        let mut bytes = 0usize;
        let mut out: Vec<Vec<u8>> = Vec::with_capacity(cap.min(1024));
        let mut take = 0usize;
        while take < cap {
            let encoded = bson::to_vec(&remaining[take]).unwrap_or_default();
            bytes += encoded.len() + 12;
            out.push(encoded);
            take += 1;
            if bytes >= budget {
                break;
            }
        }
        // One range drain: a per-document `remove(0)` would be quadratic.
        remaining.drain(..take);
        let exhausted = remaining.is_empty();
        Some((out, exhausted, ns))
    }

    pub fn get_more_arcs(&self, id: i64, batch_size: usize) -> Option<ArcsBatch> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let (created, no_timeout) = {
            let e = map.get(&id)?;
            (e.created, e.no_timeout)
        };
        let now = Instant::now();
        if !no_timeout && now.duration_since(created) >= self.ttl {
            map.remove(&id);
            return None;
        }
        let (batch, exhausted, ns, projection) = {
            let entry = map.get_mut(&id)?;
            entry.created = now;
            let Cursor::Arcs {
                remaining,
                ns,
                projection,
            } = &mut entry.cursor
            else {
                return None;
            };
            let ns = ns.clone();
            let projection = projection.clone();
            let n = batch_size.min(remaining.len());
            let batch: Vec<std::sync::Arc<kryptondb_core::raw::StoredDoc>> =
                remaining.drain(..n).collect();
            let exhausted = remaining.is_empty();
            (batch, exhausted, ns, projection)
        };
        if exhausted {
            map.remove(&id);
        }
        Some((batch, exhausted, ns, projection))
    }

    /// `releaseMemory`: release each listed cursor id, reporting which ids
    /// existed and which did not. A fresh process has no cached plans to
    /// release, so the other mongod buckets stay empty.
    pub fn release_memory(&self, ids: &[i64]) -> (Vec<i64>, Vec<i64>) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let mut released = Vec::new();
        let mut not_found = Vec::new();
        for id in ids {
            if map.remove(id).is_some() {
                released.push(*id);
            } else {
                not_found.push(*id);
            }
        }
        (released, not_found)
    }

    pub fn kill(&self, id: i64) -> bool {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
            .is_some()
    }

    /// Bind a cursor to the transaction that opened it.
    pub fn set_owner(&self, id: i64, session_id: &str, number: i64) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&id) {
            entry.owner = Some((session_id.to_string(), number));
        }
    }

    /// Owning transaction of a cursor, if it was opened inside one.
    pub fn owner(&self, id: i64) -> Option<(String, i64)> {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .and_then(|entry| entry.owner.clone())
    }

    /// Drop every cursor opened by one transaction (on commit or abort).
    pub fn kill_owned_by(&self, session_id: &str, number: i64) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, entry| match &entry.owner {
            Some((sid, num)) => !(sid == session_id && *num == number),
            None => true,
        });
    }

    /// Drop every cursor opened by any transaction on a session (endSessions).
    pub fn kill_owned_by_session(&self, session_id: &str) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, entry| match &entry.owner {
            Some((sid, _)) => sid != session_id,
            None => true,
        });
    }

    /// The cap on open cursors (0 means unbounded), as `runtimeStatus`
    /// reports it.
    pub fn capacity(&self) -> usize {
        self.max_cursors
    }

    pub fn len(&self) -> usize {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
