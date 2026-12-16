//! Multi-collection database state.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use im::OrdMap;

use crate::collection::CollectionState;

/// Mongod frees replaced storage off the write path (WiredTiger reclaims
/// pages in the background; a drop is a catalog operation plus a file
/// unlink). kryptondb's states are persistent `im` forests, so replacing one leaves
/// the previous forest uniquely owned, freeing it inline under the database
/// write lock costs ~600µs at 500k docs per write call (P0 measurement), and
/// bulk batches only amortize that over the batch. The reaper thread owns
/// retired states and frees them outside any lock.
///
/// The queue is unbounded and retirement never frees on the caller's path:
/// a burst longer than the reaper can keep up with waits in the queue and is
/// freed as soon as the reaper reaches it, so the command that retired a
/// state returns without paying for the free. A retired state is memory the
/// process still holds either way, and the queue holds it in retirement order
/// until the reaper releases it -- a guaranteed reclamation, not a leak. The
/// free happens on the caller's path only when the reaper is gone, which is
/// shutdown, and `inline_frees` counts those so a test can assert they never
/// happen while the server is running.
pub struct RetireQueue<T> {
    tx: Sender<Option<T>>,
    // Mutex so the join handle survives the `Arc` clones sharing one thread.
    done: Mutex<Option<JoinHandle<()>>>,
    /// States freed by the reaper, for tests (and truth in numbers).
    pub retired: Arc<AtomicU64>,
    /// States freed on the retiring thread because the reaper had stopped.
    pub inline_frees: Arc<AtomicU64>,
}

/// A retired state that can be released in bounded batches.
///
/// mongod's reclamation is incremental: the storage engine's eviction
/// thread reclaims the freed pages in bounded batches and yields between
/// them, so a drop never holds the foreground off for a whole
/// collection's worth of pages. kryptondb's records are heap objects, so the
/// same rule applies to the free, the retired forest is released in
/// bounded batches, and the reaper yields between them.
pub trait FreeInBatches {
    fn free_in_batches(self);
}

/// Records released per batch. A parsed record costs ~1.4µs to release
/// (the parsed copy is the expensive part, a record that holds only bytes
/// costs ~0.15µs), so a batch is a fraction of a millisecond: short enough
/// that the foreground is not held off, long enough that the bookkeeping
/// does not dominate the free.
pub const FREE_BATCH: usize = 64;

/// Release a set of records in bounded batches, yielding between them.
pub fn free_records_in_batches(mut records: Vec<std::sync::Arc<crate::raw::StoredDoc>>) {
    while records.len() > FREE_BATCH {
        let keep = records.len() - FREE_BATCH;
        records.truncate(keep);
        std::thread::yield_now();
    }
    drop(records);
}

impl<T: FreeInBatches + Send + 'static> RetireQueue<T> {
    pub fn new() -> Self {
        let (tx, rx) = channel::<Option<T>>();
        let retired = Arc::new(AtomicU64::new(0));
        let counter = retired.clone();
        let handle = std::thread::Builder::new()
            .name("kryptondb-state-reaper".into())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    match msg {
                        Some(state) => {
                            state.free_in_batches();
                            counter.fetch_add(1, Ordering::Relaxed);
                        }
                        None => break,
                    }
                }
                // Anything still queued at shutdown is freed here.
                while let Ok(msg) = rx.try_recv() {
                    if let Some(state) = msg {
                        state.free_in_batches();
                    }
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            })
            .expect("spawn kryptondb-state-reaper");
        Self {
            tx,
            done: Mutex::new(Some(handle)),
            retired,
            inline_frees: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Hand a uniquely-owned replaced state to the reaper. The send only fails
    /// once the reaper thread is gone (shutdown), and then the state is freed
    /// here because nothing else will.
    pub fn retire(&self, state: T) {
        if let Err(returned) = self.tx.send(Some(state)) {
            self.inline_frees.fetch_add(1, Ordering::Relaxed);
            drop(returned.0);
        }
    }
}

impl<T> Drop for RetireQueue<T> {
    fn drop(&mut self) {
        // Last shared owner signals the reaper and drains what remains.
        let _ = self.tx.send(None);
        if let Ok(mut guard) = self.done.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

/// A whole database, retired by `dropDatabase`.
///
/// The state is behind an `Arc` so a fork shares it; the retirement owns
/// the last reference, and the lock is free because the database is gone
/// from the catalog.
impl FreeInBatches for Arc<parking_lot::RwLock<DatabaseState>> {
    fn free_in_batches(self) {
        let Ok(state) = Arc::try_unwrap(self) else {
            // A fork still holds it: only the reference count moves.
            return;
        };
        // The lock is ours: the database is gone from the catalog and the
        // `Arc` was unique, so no guard can outlive this call.
        state.into_inner().free_in_batches();
    }
}

#[derive(Clone, Default)]
pub struct DatabaseState {
    pub collections: OrdMap<String, Arc<CollectionState>>,
    /// Wired by the engine; `None` keeps the pre-reaper inline free (tests,
    /// transaction-private states).
    pub retire: Option<Arc<RetireQueue<CollectionState>>>,
    /// Set only on a transaction's private engine databases: lazily attaches
    /// a per-collection write-set tracker when a collection is mutated.
    pub(crate) txn_writes: Option<(
        String,
        Arc<parking_lot::Mutex<crate::transaction::WriteSet>>,
    )>,
    /// Monotonic mutation counter bumped on every collection mutation, used by
    /// off-lock CoW checkpointing to detect concurrent writes during snapshot
    /// serialization and skip unchanged databases without holding a write lock.
    pub(crate) generation: u64,
}

impl DatabaseState {
    pub fn new() -> Self {
        Self {
            collections: OrdMap::new(),
            retire: None,
            txn_writes: None,
            generation: 0,
        }
    }

    pub fn with_retire(retire: Arc<RetireQueue<CollectionState>>) -> Self {
        Self {
            collections: OrdMap::new(),
            retire: Some(retire),
            txn_writes: None,
            generation: 0,
        }
    }

    pub fn get_collection(&self, name: &str) -> Option<Arc<CollectionState>> {
        self.collections.get(name).cloned()
    }

    /// Release a retired database in bounded batches: every collection it
    /// owns is released the same way the collection's own retirement does.
    ///
    /// A collection shared with a fork (a `forkDatabase` clone) is not
    /// freed here, the fork still holds it, so only the reference count
    /// moves.
    pub fn free_in_batches(self) {
        // The collections are taken out first: the map's own nodes are
        // cheap to release, and a collection that is still shared with a
        // fork is left alone, the fork holds it.
        let collections: Vec<Arc<CollectionState>> = self
            .collections
            .iter()
            .map(|(_, c)| Arc::clone(c))
            .collect();
        drop(self.collections);
        for collection in collections {
            match Arc::try_unwrap(collection) {
                Ok(state) => state.free_in_batches(),
                Err(shared) => drop(shared),
            }
        }
    }

    /// Mongod mutates the live collection in place. `Arc::make_mut` keeps
    /// forks structurally shared (an O(1) shell clone when a fork or snapshot
    /// holds this state) and mutates the `im` trees copy-on-write, so a write
    /// never frees a whole forest under the write lock, the clone-and-swap
    /// pattern freed the previous 500k-entry forest inline per call (~600µs,
    /// P0 measurement).
    pub fn collection_mut(&mut self, name: &str) -> Option<&mut CollectionState> {
        let state = self.collections.get_mut(name).map(Arc::make_mut)?;
        self.generation = self.generation.wrapping_add(1);
        if let Some((db_name, ws)) = &self.txn_writes {
            if state.txn_write_set.is_none() {
                state.txn_write_set = Some(ws.lock().tracker_for(db_name, name));
            }
        }
        Some(state)
    }

    pub fn ensure_collection_mut(&mut self, name: &str) -> &mut CollectionState {
        if !self.collections.contains_key(name) {
            self.collections
                .insert(name.to_string(), Arc::new(CollectionState::new()));
        }
        self.generation = self.generation.wrapping_add(1);
        let arc = self
            .collections
            .get_mut(name)
            .expect("collection was just inserted");
        let state = Arc::make_mut(arc);
        if let Some((db_name, ws)) = &self.txn_writes {
            if state.txn_write_set.is_none() {
                state.txn_write_set = Some(ws.lock().tracker_for(db_name, name));
            }
        }
        state
    }

    pub fn set_collection(&mut self, name: &str, coll: Arc<CollectionState>) {
        self.generation = self.generation.wrapping_add(1);
        if let Some((db_name, ws)) = &self.txn_writes {
            ws.lock().mark_whole(db_name, name);
        }
        let old = self.collections.insert(name.to_string(), coll);
        // Mongod's rule: replaced storage is freed off the write path. A state
        // no fork or snapshot holds is uniquely owned here, so its whole
        // forest would otherwise be freed inline under the write lock.
        if let Some(old) = old {
            match Arc::try_unwrap(old) {
                Ok(state) => {
                    if let Some(q) = &self.retire {
                        q.retire(state);
                    }
                    // No queue wired (tests): the state drops here, as before.
                }
                // Shared with forks/snapshots: the decrement is O(1); the last
                // holder pays the free.
                Err(arc) => drop(arc),
            }
        }
    }

    pub fn remove_collection(&mut self, name: &str) -> bool {
        match self.collections.remove(&name.to_string()) {
            Some(old) => {
                self.generation = self.generation.wrapping_add(1);
                match Arc::try_unwrap(old) {
                    Ok(state) => {
                        if let Some(q) = &self.retire {
                            q.retire(state);
                        }
                    }
                    Err(arc) => drop(arc),
                }
                true
            }
            None => false,
        }
    }

    pub fn collection_names(&self) -> Vec<String> {
        self.collections.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.collections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.collections.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The batched free must release EVERY record, a batch boundary that
    /// dropped or duplicated one would leak the forest.
    #[test]
    fn free_records_in_batches_releases_every_record() {
        for n in [0usize, 1, 63, 64, 65, 1000] {
            let mut records: Vec<Arc<crate::raw::StoredDoc>> = Vec::with_capacity(n);
            let mut weak: Vec<std::sync::Weak<crate::raw::StoredDoc>> = Vec::with_capacity(n);
            for i in 0..n {
                let record = Arc::new(
                    crate::raw::StoredDoc::from_document(bson::doc! { "_id": i as i64 }).unwrap(),
                );
                weak.push(Arc::downgrade(&record));
                records.push(record);
            }
            free_records_in_batches(records);
            let alive = weak.iter().filter(|w| w.upgrade().is_some()).count();
            assert_eq!(alive, 0, "n={n}: {alive} records survived the free");
        }
    }

    /// A reaper that is behind must not make the retiring command pay the free:
    /// every retirement queues, nothing is freed on the caller's path, and the
    /// reaper still releases all of it. A bounded queue freed the overflow
    /// inline, so a drop could cost as much as the database it dropped.
    #[test]
    fn a_saturated_reaper_defers_the_free_instead_of_doing_it_inline() {
        /// A state whose free is slow while the gate is shut.
        struct Slow {
            open: Arc<std::sync::atomic::AtomicBool>,
        }

        impl FreeInBatches for Slow {
            fn free_in_batches(self) {
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1);
                while !self.open.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                    std::thread::yield_now();
                }
            }
        }

        let queue = RetireQueue::<Slow>::new();
        let open = Arc::new(std::sync::atomic::AtomicBool::new(false));
        const RETIRED: u64 = 4096;

        let started = std::time::Instant::now();
        for _ in 0..RETIRED {
            queue.retire(Slow { open: open.clone() });
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(500),
            "retiring {RETIRED} states behind a busy reaper took {elapsed:?}: the free went to the caller"
        );
        assert_eq!(
            queue.inline_frees.load(Ordering::Relaxed),
            0,
            "a retirement was freed on the caller's path while the reaper was busy"
        );

        // Freed states stay reachable only through the queue: opening the gate
        // lets the reaper catch up and release every one of them.
        open.store(true, Ordering::Relaxed);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while queue.retired.load(Ordering::Relaxed) < RETIRED {
            assert!(
                std::time::Instant::now() < deadline,
                "the reaper freed only {} of {RETIRED} states",
                queue.retired.load(Ordering::Relaxed)
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}
