//! Change-stream event ring (`$changeStream` backing).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering, Ordering as AtomicOrdering};
use std::sync::Mutex;

use bson::{Bson, Document};

/// The key of the document an event is about.
///
/// mongod's oplog entry names the document by its `_id` and nothing else.
/// kryptondb keeps the VALUE here and renders the `{"_id": …}` document only when
/// the event is read, a write does not build a document per event (the
/// write path would otherwise allocate a map for every document it writes).
#[derive(Debug, Clone, PartialEq)]
pub enum DocumentKey {
    /// The document's `_id`.
    Id(Bson),
    /// The rename target (`{"to": …}`).
    To(Bson),
    /// No key, a DDL event.
    None,
}

impl DocumentKey {
    /// The `documentKey` sub-document mongod renders for this event.
    pub fn document(&self) -> Document {
        match self {
            DocumentKey::Id(v) => {
                let mut d = Document::new();
                d.insert("_id", v.clone());
                d
            }
            DocumentKey::To(v) => {
                let mut d = Document::new();
                d.insert("to", v.clone());
                d
            }
            DocumentKey::None => Document::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChangeEvent {
    pub seq: u64,
    /// The operation, one of mongod's five write verbs and the DDL kinds.
    /// A static string: an event is built per written document, and the verb
    /// is the same for all of them.
    pub op: &'static str,
    /// The namespace the event is about, shared by every event of a
    /// statement, one allocation for the statement, an Arc clone per
    /// document.
    pub ns: std::sync::Arc<str>,
    /// Arc'd: insert-path events reference the stored record instead of
    /// deep-cloning it (mongod's oplog entries point at the record).
    pub full_document: Option<std::sync::Arc<crate::raw::StoredDoc>>,
    pub document_key: DocumentKey,
    /// The images the change description is built from: the document
    /// before the change and the document after it. mongod's writer
    /// records the change; its change stream builds the description from
    /// the images when a reader asks for one, the writer never builds a
    /// diff. kryptondb's writer records the images the same way, so a write
    /// with no change stream watching pays for neither.
    pub update_images: Option<(
        std::sync::Arc<crate::raw::StoredDoc>,
        std::sync::Arc<crate::raw::StoredDoc>,
    )>,
    /// The description, built the first time a reader asks for it and
    /// shared by every later reader of the same event.
    description: std::sync::OnceLock<Option<Document>>,
    pub wall_time: bson::DateTime,
    /// The document before the change (pre-image) and after it (post-image),
    /// recorded when the collection has `changeStreamPreAndPostImages`
    /// enabled.
    pub pre_image: Option<std::sync::Arc<crate::raw::StoredDoc>>,
    pub post_image: Option<std::sync::Arc<crate::raw::StoredDoc>>,
    /// `true` for an `invalidate` that only the stream ON this namespace
    /// consumes (a collection drop): database- and cluster-scoped streams
    /// keep running past it, like mongod's.
    pub invalidate_coll_only: bool,
    /// The collection's UUID, as every 6.0+ event carries it. Shared by
    /// every event of a statement, like the namespace.
    pub collection_uuid: Option<std::sync::Arc<str>>,
    /// `operationDescription` of a `showExpandedEvents` DDL event.
    pub operation_description: Option<Document>,
    /// `stateBeforeChange` of a `modify` event.
    pub state_before_change: Option<Document>,
    /// `nsType` of a `create` event (`collection` or `timeseries`).
    pub ns_type: Option<String>,
    /// Transaction metadata: events published by a committed transaction
    /// carry the orchestrating session's `lsid` and `txnNumber`.
    pub lsid: Option<Document>,
    pub txn_number: Option<i64>,
}

impl ChangeEvent {
    /// The change description of an update: the fields the change touched
    /// and the fields it removed. mongod's change stream builds it from the
    /// images when the event is read, so the writer records the images and
    /// the reader builds the diff, the description is cached here, so a
    /// second reader of the same event costs nothing.
    pub fn update_description(&self) -> Option<&Document> {
        if let Some(cached) = self.description.get() {
            return cached.as_ref();
        }
        let built = self
            .update_images
            .as_ref()
            .map(|(pre, post)| diff_description(pre.parse(), post.parse()));
        let _ = self.description.set(built.clone());
        self.description.get().and_then(|d| d.as_ref())
    }
}

/// The dotted-path diff between the document before a change and the
/// document after it: the fields whose value changed, and the fields that
/// went away.
fn diff_description(pre: &Document, post: &Document) -> Document {
    fn collect_paths(prefix: &str, doc: &Document, out: &mut Vec<(String, Bson)>) {
        for (k, v) in doc {
            let path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{}.{}", prefix, k)
            };
            match v {
                Bson::Document(inner) => collect_paths(&path, inner, out),
                other => out.push((path, other.clone())),
            }
        }
    }
    let mut before_paths = Vec::new();
    let mut after_paths = Vec::new();
    collect_paths("", pre, &mut before_paths);
    collect_paths("", post, &mut after_paths);
    let mut updated_fields = Document::new();
    for (path, val) in &after_paths {
        let old = before_paths.iter().find(|(p, _)| p == path).map(|(_, v)| v);
        if old != Some(val) {
            updated_fields.insert(path.clone(), val.clone());
        }
    }
    let mut removed_fields = Vec::new();
    for (path, _) in &before_paths {
        if !after_paths.iter().any(|(p, _)| p == path) {
            removed_fields.push(Bson::String(path.clone()));
        }
    }
    bson::doc! {
        "updatedFields": updated_fields,
        "removedFields": Bson::Array(removed_fields),
        "truncatedArrays": Bson::Array(Vec::new()),
        "disambiguatedPaths": Document::new(),
    }
}

/// A collection UUID rendered as mongod's BinData subtype 4.
pub fn uuid_to_bson(uuid: &str) -> Option<Bson> {
    let hex: String = uuid.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let mut bytes = Vec::with_capacity(16);
    for i in (0..32).step_by(2) {
        bytes.push(u8::from_str_radix(&hex[i..i + 2], 16).ok()?);
    }
    Some(Bson::Binary(bson::Binary {
        subtype: bson::spec::BinarySubtype::Uuid,
        bytes,
    }))
}

/// The namespace a change stream is scoped to.
///
/// A collection-level stream sees only that collection; a database-level
/// stream (mongod's `aggregate: 1` on a database) sees every collection in
/// that database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceScope {
    /// The database the stream watches.
    pub db: String,
    /// The collection, or `None` for a database-level stream.
    pub coll: Option<String>,
    /// A cluster-level stream (`allChangesForCluster` on `admin`) sees every
    /// database.
    pub cluster: bool,
}

impl NamespaceScope {
    /// Build a scope from a `"<db>.<coll>"` namespace string.
    ///
    /// The database-level sentinel mongod uses for `aggregate: 1` is
    /// `"<db>.$cmd.aggregate"`.
    pub fn from_ns(ns: &str) -> Self {
        let mut scope = match ns.split_once('.') {
            Some((db, coll)) if coll != "$cmd.aggregate" => NamespaceScope {
                db: db.to_string(),
                coll: Some(coll.to_string()),
                cluster: false,
            },
            Some((db, _)) => NamespaceScope {
                db: db.to_string(),
                coll: None,
                cluster: false,
            },
            None => NamespaceScope {
                db: ns.to_string(),
                coll: None,
                cluster: false,
            },
        };
        // A cluster stream is opened on the admin database with no
        // collection; it watches everything.
        if scope.db == "admin" && scope.coll.is_none() {
            scope.cluster = true;
        }
        scope
    }

    /// True when an event on `event_ns` belongs to this scope. A database
    /// event (its namespace carries no collection) belongs to database- and
    /// cluster-scoped streams only.
    pub fn matches(&self, event_ns: &str) -> bool {
        if self.cluster {
            return true;
        }
        match event_ns.split_once('.') {
            Some((db, coll)) => {
                if self.db != db {
                    return false;
                }
                match &self.coll {
                    Some(wanted) => wanted == coll,
                    None => true,
                }
            }
            None => self.db == event_ns && self.coll.is_none(),
        }
    }
}

pub struct WatchRegistry {
    buf: Mutex<VecDeque<ChangeEvent>>,
    next_seq: AtomicU64,
    capacity: usize,
    evicted: AtomicU64,
    lag_responses: AtomicU64,
}

impl WatchRegistry {
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: Mutex::new(VecDeque::new()),
            next_seq: AtomicU64::new(1),
            capacity: capacity.max(100),
            evicted: AtomicU64::new(0),
            lag_responses: AtomicU64::new(0),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &self,
        op: &'static str,
        ns: &std::sync::Arc<str>,
        collection_uuid: Option<std::sync::Arc<str>>,
        full_document: Option<std::sync::Arc<crate::raw::StoredDoc>>,
        document_key: DocumentKey,
        update_images: Option<(
            std::sync::Arc<crate::raw::StoredDoc>,
            std::sync::Arc<crate::raw::StoredDoc>,
        )>,
        pre_image: Option<std::sync::Arc<crate::raw::StoredDoc>>,
        post_image: Option<std::sync::Arc<crate::raw::StoredDoc>>,
    ) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let ev = ChangeEvent {
            seq,
            op,
            ns: std::sync::Arc::clone(ns),
            full_document,
            document_key,
            update_images,
            description: std::sync::OnceLock::new(),
            wall_time: bson::DateTime::now(),
            pre_image,
            post_image,
            invalidate_coll_only: false,
            collection_uuid,
            operation_description: None,
            state_before_change: None,
            ns_type: None,
            lsid: None,
            txn_number: None,
        };
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.push_back(ev);
        while b.len() > self.capacity {
            b.pop_front();
            self.evicted.fetch_add(1, Ordering::Relaxed);
        }
        seq
    }

    /// Publish a fresh insert batch while taking the registry lock once.
    ///
    /// A large insert can contain more events than the ring can retain. In
    /// that case its earlier events would be evicted before the command
    /// returns, so constructing them one at a time only burns a timestamp,
    /// event value, and lock round-trip for data that cannot be observed.
    /// Reserve sequence numbers for the whole batch, retain precisely the
    /// suffix the ring would hold after individual pushes, and account for
    /// every event that fell out of the ring.
    pub(crate) fn push_insert_batch(
        &self,
        ns: &std::sync::Arc<str>,
        collection_uuid: &std::sync::Arc<str>,
        post_images: bool,
        events: Vec<(bson::Bson, u64, std::sync::Arc<crate::raw::StoredDoc>)>,
    ) {
        if events.is_empty() {
            return;
        }
        let count = events.len();
        let count_u64 = count as u64;
        let mut buffer = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        let first_seq = self.next_seq.fetch_add(count_u64, Ordering::SeqCst);
        let drop_count = buffer
            .len()
            .saturating_add(count)
            .saturating_sub(self.capacity);
        for _ in 0..drop_count.min(buffer.len()) {
            buffer.pop_front();
        }
        if drop_count != 0 {
            self.evicted.fetch_add(drop_count as u64, Ordering::Relaxed);
        }

        let keep_from = count.saturating_sub(self.capacity);
        for (index, (id, _, doc)) in events.into_iter().enumerate().skip(keep_from) {
            let seq = first_seq + index as u64;
            buffer.push_back(ChangeEvent {
                seq,
                op: "insert",
                ns: std::sync::Arc::clone(ns),
                full_document: Some(std::sync::Arc::clone(&doc)),
                document_key: DocumentKey::Id(id),
                update_images: None,
                description: std::sync::OnceLock::new(),
                wall_time: bson::DateTime::now(),
                pre_image: None,
                post_image: post_images.then(|| std::sync::Arc::clone(&doc)),
                invalidate_coll_only: false,
                collection_uuid: Some(std::sync::Arc::clone(collection_uuid)),
                operation_description: None,
                state_before_change: None,
                ns_type: None,
                lsid: None,
                txn_number: None,
            });
        }
    }

    /// Re-publish an event from a transaction's private engine, preserving
    /// its event metadata and attaching the transaction's session identity.
    pub fn push_event(
        &self,
        src: &ChangeEvent,
        lsid: Option<Document>,
        txn_number: Option<i64>,
    ) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let mut ev = src.clone();
        ev.seq = seq;
        ev.lsid = lsid;
        ev.txn_number = txn_number;
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.push_back(ev);
        while b.len() > self.capacity {
            b.pop_front();
            self.evicted.fetch_add(1, Ordering::Relaxed);
        }
        seq
    }

    pub fn invalidate(&self, ns: &str) {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let ev = ChangeEvent {
            seq,
            op: "invalidate",
            ns: std::sync::Arc::from(ns),
            full_document: None,
            document_key: DocumentKey::None,
            update_images: None,
            description: std::sync::OnceLock::new(),
            wall_time: bson::DateTime::now(),
            pre_image: None,
            post_image: None,
            invalidate_coll_only: false,
            collection_uuid: None,
            operation_description: None,
            state_before_change: None,
            ns_type: None,
            lsid: None,
            txn_number: None,
        };
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.push_back(ev);
        while b.len() > self.capacity {
            b.pop_front();
            self.evicted.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// An `invalidate` that only the stream ON this exact collection
    /// consumes (mongod delivers the collection's own stream an invalidate
    /// after its drop; database- and cluster-scoped streams keep running).
    pub fn invalidate_collection(&self, ns: &str) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let ev = ChangeEvent {
            seq,
            op: "invalidate",
            ns: std::sync::Arc::from(ns),
            full_document: None,
            document_key: DocumentKey::None,
            update_images: None,
            description: std::sync::OnceLock::new(),
            wall_time: bson::DateTime::now(),
            pre_image: None,
            post_image: None,
            invalidate_coll_only: true,
            collection_uuid: None,
            operation_description: None,
            state_before_change: None,
            ns_type: None,
            lsid: None,
            txn_number: None,
        };
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.push_back(ev);
        while b.len() > self.capacity {
            b.pop_front();
            self.evicted.fetch_add(1, Ordering::Relaxed);
        }
        seq
    }

    /// A DDL event only `showExpandedEvents: true` streams receive.
    /// `operation_description` is the probed `operationDescription` sub-doc
    /// (`idIndex`, `indexes`, or the changed collection options).
    #[allow(clippy::too_many_arguments)]
    pub fn push_expanded(
        &self,
        op: &'static str,
        ns: &std::sync::Arc<str>,
        collection_uuid: Option<std::sync::Arc<str>>,
        operation_description: Option<Document>,
        state_before_change: Option<Document>,
        ns_type: Option<String>,
    ) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let ev = ChangeEvent {
            seq,
            op,
            ns: std::sync::Arc::clone(ns),
            full_document: None,
            document_key: DocumentKey::None,
            update_images: None,
            description: std::sync::OnceLock::new(),
            wall_time: bson::DateTime::now(),
            pre_image: None,
            post_image: None,
            invalidate_coll_only: false,
            collection_uuid,
            operation_description,
            state_before_change,
            ns_type,
            lsid: None,
            txn_number: None,
        };
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.push_back(ev);
        while b.len() > self.capacity {
            b.pop_front();
            self.evicted.fetch_add(1, Ordering::Relaxed);
        }
        seq
    }

    /// Events after `after_seq`. Returns (events, invalidated_lag), if the requested
    /// resume point was already evicted, `invalidated_lag` is true and the caller
    /// should emit an `invalidate` document.
    pub fn events_after(&self, after_seq: u64, batch: usize) -> (Vec<ChangeEvent>, bool) {
        let first = after_seq.saturating_add(1);
        self.fetch(first, first, batch)
    }

    /// Events at or after `start_seq`, inclusive. A resume token from a split
    /// event points back at that event's sequence, so the cursor can deliver
    /// the fragments it has not seen yet; such a caller sets
    /// `anchor_required`, because the event AT `start_seq` must still be in
    /// the ring to regenerate its fragments. Every other caller only needs
    /// the events after it.
    ///
    /// `start_seq == 0` means "nothing consumed yet": the stream reads from
    /// the oldest retained event, never from a lost position.
    pub fn events_from(
        &self,
        start_seq: u64,
        anchor_required: bool,
        batch: usize,
    ) -> (Vec<ChangeEvent>, bool) {
        let needed = if anchor_required {
            start_seq
        } else {
            start_seq.saturating_add(1)
        };
        self.fetch(start_seq, needed, batch)
    }

    /// The shared read: return events at or after `start_seq`, reporting lag
    /// when the first event the caller still NEEDS (`needed`) was evicted.
    fn fetch(&self, start_seq: u64, needed: u64, batch: usize) -> (Vec<ChangeEvent>, bool) {
        let b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        if b.is_empty() {
            return (Vec::new(), false);
        }
        let oldest = b.front().unwrap().seq;
        if needed != 0 && needed < oldest {
            self.lag_responses.fetch_add(1, Ordering::Relaxed);
            return (Vec::new(), true);
        }
        let out: Vec<ChangeEvent> = b
            .iter()
            .filter(|e| e.seq >= start_seq)
            .take(batch)
            .cloned()
            .collect();
        (out, false)
    }

    pub fn latest_seq(&self) -> u64 {
        self.next_seq
            .load(AtomicOrdering::Relaxed)
            .saturating_sub(1)
    }

    pub fn oldest_seq(&self) -> u64 {
        let b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.front().map(|e| e.seq).unwrap_or(0)
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.buf.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn evicted(&self) -> u64 {
        self.evicted.load(Ordering::Relaxed)
    }

    pub fn lag_responses(&self) -> u64 {
        self.lag_responses.load(Ordering::Relaxed)
    }
}

impl Default for WatchRegistry {
    fn default() -> Self {
        Self::new(10_000)
    }
}

/// Convert a ChangeEvent to its change-stream document shape. `ns` is a
/// `{db, coll}` document (not a string) because that is what drivers decode.
pub fn event_to_doc(ev: &ChangeEvent) -> Document {
    let mut d = Document::new();
    d.insert("_id", resume_token(ev.seq));
    d.insert("operationType", Bson::String(ev.op.to_string()));
    // mongod stamps every event with the cluster clock: the wall-clock second
    // plus a per-event increment. kryptondb's sequence supplies the increment.
    d.insert(
        "clusterTime",
        Bson::Timestamp(bson::Timestamp {
            time: (ev.wall_time.timestamp_millis() / 1000) as u32,
            increment: ev.seq as u32,
        }),
    );
    let (db, coll) = match ev.ns.split_once('.') {
        Some((db, coll)) => (db.to_string(), Some(coll.to_string())),
        None => (ev.ns.to_string(), None),
    };
    // mongod's invalidate event carries no namespace at all.
    if ev.op != "invalidate" {
        let mut ns = bson::Document::new();
        ns.insert("db", Bson::String(db));
        match coll {
            Some(c) if !c.is_empty() => {
                ns.insert("coll", Bson::String(c));
            }
            _ => {
                // A database-level event (dropDatabase) names only the db.
                ns.insert("coll", Bson::Null);
            }
        }
        d.insert("ns", Bson::Document(ns));
    }
    if !matches!(
        ev.op,
        "drop"
            | "dropDatabase"
            | "rename"
            | "invalidate"
            | "create"
            | "createIndexes"
            | "dropIndexes"
            | "modify"
    ) {
        d.insert("documentKey", Bson::Document(ev.document_key.document()));
    }
    d.insert("wallTime", Bson::DateTime(ev.wall_time));
    if let Some(uuid) = &ev.collection_uuid {
        d.insert(
            "collectionUUID",
            uuid_to_bson(uuid.as_ref()).unwrap_or_else(|| Bson::String(uuid.to_string())),
        );
    }
    if ev.txn_number.is_some() {
        d.insert("txnNumber", Bson::Int64(ev.txn_number.unwrap_or(0)));
    }
    if let Some(lsid) = &ev.lsid {
        d.insert("lsid", Bson::Document(lsid.clone()));
    }
    if let Some(desc) = &ev.operation_description {
        d.insert("operationDescription", Bson::Document(desc.clone()));
    }
    if let Some(state) = &ev.state_before_change {
        d.insert("stateBeforeChange", Bson::Document(state.clone()));
    }
    if let Some(ns_type) = &ev.ns_type {
        d.insert("nsType", Bson::String(ns_type.clone()));
    }
    if ev.op == "rename" {
        if let DocumentKey::To(to) = &ev.document_key {
            d.insert("to", to.clone());
            // mongod carries the destination in both places.
            d.insert("operationDescription", bson::doc! { "to": to.clone() });
        }
    }
    if let Some(f) = &ev.full_document {
        d.insert("fullDocument", Bson::Document(f.parse().clone()));
    }
    if let Some(u) = ev.update_description() {
        d.insert("updateDescription", Bson::Document(u.clone()));
    }
    d
}

/// Resume token for an event / cursor position. Drivers require the token to
/// be a document (they deserialize `_id` into `ResumeToken::Document`).
pub fn resume_token(seq: u64) -> Bson {
    Bson::Document(bson::doc! { "_data": Bson::Int64(seq as i64) })
}

/// The resume token of one fragment of a `$changeStreamSplitLargeEvent`
/// event. mongod gives every fragment its own token; the sequence is shared
/// so resuming from any fragment continues after the original event.
pub fn resume_token_fragment(seq: u64, fragment: u32) -> Bson {
    Bson::Document(bson::doc! {
        "_data": Bson::Int64(seq as i64),
        "_fragment": Bson::Int32(fragment as i32),
    })
}

/// Read a sequence back out of an event `_id`, a post-batch resume token, or a
/// legacy integer token.
pub fn seq_from_token(v: &Bson) -> Option<u64> {
    match v {
        Bson::Int64(n) => u64::try_from(*n).ok(),
        Bson::Int32(n) => u64::try_from(*n).ok(),
        Bson::Document(d) => d.get("_data").and_then(seq_from_token),
        _ => None,
    }
}

/// The fragment number of a `$changeStreamSplitLargeEvent` resume token, or
/// `0` for an ordinary token.
pub fn fragment_from_token(v: &Bson) -> u32 {
    match v {
        Bson::Document(d) => match d.get("_fragment") {
            Some(Bson::Int32(n)) => u32::try_from(*n).unwrap_or(0),
            Some(Bson::Int64(n)) => u32::try_from(*n).unwrap_or(0),
            _ => 0,
        },
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn batched_inserts_keep_the_same_ring_suffix_and_sequence_numbers() {
        let registry = WatchRegistry::new(100);
        let ns = std::sync::Arc::<str>::from("db.c");
        let uuid = std::sync::Arc::<str>::from("uuid");
        let events = (0..120)
            .map(|id| {
                let document = crate::raw::StoredDoc::from_document(doc! { "_id": id })
                    .expect("the insert event document is valid");
                (Bson::Int32(id), id as u64, std::sync::Arc::new(document))
            })
            .collect();

        registry.push_insert_batch(&ns, &uuid, false, events);

        let (got, lagged) = registry.events_from(20, false, 200);
        assert!(!lagged);
        assert_eq!(got.len(), 100);
        assert_eq!(got.first().unwrap().seq, 21);
        assert_eq!(got.last().unwrap().seq, 120);
        assert_eq!(
            got.first().unwrap().document_key,
            DocumentKey::Id(Bson::Int32(20))
        );
        assert_eq!(
            got.last().unwrap().document_key,
            DocumentKey::Id(Bson::Int32(119))
        );
        assert_eq!(registry.latest_seq(), 120);
        assert_eq!(registry.evicted(), 20);
    }
}
