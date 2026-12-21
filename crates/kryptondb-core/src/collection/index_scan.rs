//! The engine's one index walk, and the bounded stage above it.
//!
//! Every lane that rides an index used to walk it itself, and the walks
//! drifted: the covered lane collected its whole range before applying
//! `skip`/`limit`, so a covered `limit(100)` over half a collection read every
//! key in the range before answering the hundred it was asked for (measured at
//! ~10.5 ms against mongod's 0.6 ms on a 500k corpus), while the byte lane had
//! grown a bounded walk of its own.
//!
//! This is mongod's shape for it: ONE scan stage that owns the bounds, the
//! direction and the key -> record-id iteration, and a thin bounded stage above
//! it that owns the `skip`/`limit` arithmetic. A lane supplies only the step it
//! takes per entry -- build the answer from the key (covered), or fetch the
//! record (byte lane) -- so a bound fixed once stays fixed.

use super::{walk_index_ordered, ComponentConstraint, IndexEntry, WalkEnd};

/// One entry the scan produced: the key it was read under and the record id it
/// points at.
pub(crate) type ScanEntry<'a> = (&'a Vec<u8>, u64);

/// The index scan: mongod's `IXSCAN`. It pulls entries lazily out of the
/// ordered walk, in the walk's direction, and counts what it produced.
pub(crate) struct IndexScan<'a> {
    entry: &'a IndexEntry,
    constraints: &'a [ComponentConstraint],
    dirs: &'a [bool],
    /// A backward scan reads each key's equal records in reverse with it.
    reverse_ids: bool,
    cap: usize,
    buf: Vec<ScanEntry<'a>>,
    pos: usize,
    consumed: usize,
    end: Option<WalkEnd>,
    entries_examined: usize,
}

impl<'a> IndexScan<'a> {
    /// A scan over `constraints`' keys in `dirs`' directions. `first_cap` is
    /// how many entries the first round reads: a bounded query passes
    /// `skip + limit`, an unbounded one `usize::MAX`, so an unbounded walk
    /// still reads the index in one round.
    pub(crate) fn new(
        entry: &'a IndexEntry,
        constraints: &'a [ComponentConstraint],
        dirs: &'a [bool],
        reverse_ids: bool,
        first_cap: usize,
    ) -> Self {
        Self {
            entry,
            constraints,
            dirs,
            reverse_ids,
            cap: first_cap.max(1),
            buf: Vec::new(),
            pos: 0,
            consumed: 0,
            end: None,
            entries_examined: 0,
        }
    }

    /// The next entry, or `None` when the walk is over: the index ran out, the
    /// walk met a key order that is not the canonical one, or the query's
    /// `maxTimeMS` deadline passed.
    pub(crate) fn next(&mut self) -> Option<ScanEntry<'a>> {
        loop {
            if self.pos < self.buf.len() {
                let e = self.buf[self.pos];
                self.pos += 1;
                self.consumed += 1;
                self.entries_examined += 1;
                return Some(e);
            }
            if self.end.is_some() || crate::deadline::exceeded() {
                return None;
            }
            self.refill();
        }
    }

    /// Read the next round. The walk always starts at the top of the index, so
    /// the entries the caller already took are dropped; a round that stopped at
    /// its cap reads on with a bigger one, exactly as the byte lane's own loop
    /// did before this cursor existed.
    fn refill(&mut self) {
        let mut buf: Vec<ScanEntry<'a>> = Vec::new();
        let end = walk_index_ordered(
            self.entry,
            self.constraints,
            self.dirs,
            self.reverse_ids,
            self.cap,
            &mut buf,
        );
        let already = self.consumed.min(buf.len());
        self.buf = buf.split_off(already);
        self.pos = 0;
        match end {
            WalkEnd::Stopped => self.cap = self.cap.saturating_mul(4).max(1),
            other => self.end = Some(other),
        }
    }

    /// How the walk ended, once it has: `Incomplete` means the walk met a key
    /// order that is not the canonical one, and the caller must sort in memory
    /// instead of answering from this walk.
    pub(crate) fn ended(&self) -> Option<WalkEnd> {
        self.end
    }

    /// The entries the scan produced -- `totalKeysExamined` for a covered find.
    pub(crate) fn entries_examined(&self) -> usize {
        self.entries_examined
    }
}

/// The `skip`/`limit` arithmetic every lane applies over a scan's stream --
/// mongod's SKIP and LIMIT stages, above the scan.
pub(crate) struct Bounded {
    skip: usize,
    want: Option<usize>,
    matched: usize,
    emitted: usize,
}

impl Bounded {
    pub(crate) fn new(skip: Option<i64>, limit: Option<i64>) -> Self {
        Self {
            skip: super::skip_n(skip),
            want: super::want_count(limit),
            matched: 0,
            emitted: 0,
        }
    }

    /// How many entries the first round must read for the page to be able to
    /// fill: the skip's plus the limit's. An unbounded query reads the index in
    /// one round.
    pub(crate) fn first_cap(&self) -> usize {
        match self.want {
            Some(w) => self.skip.saturating_add(w).max(1),
            None => usize::MAX,
        }
    }

    /// Is the page full? A lane checks this BEFORE it pulls the next entry, so
    /// a bounded walk reads exactly the entries it answers from.
    pub(crate) fn is_full(&self) -> bool {
        self.want.is_some_and(|w| self.emitted >= w)
    }

    /// Would the skip drop the next match? A lane whose keys answer the
    /// predicate asks before it fetches, so a skipped entry is read and never
    /// fetched -- mongod's SKIP below the FETCH.
    pub(crate) fn skips_next(&self) -> bool {
        self.matched < self.skip
    }

    /// Consume a match the skip drops.
    pub(crate) fn drop_skipped(&mut self) {
        self.matched += 1;
    }

    /// Consume a match: `true` when the answer keeps it.
    pub(crate) fn keep(&mut self) -> bool {
        self.matched += 1;
        if self.matched <= self.skip {
            return false;
        }
        self.emitted += 1;
        true
    }
}
