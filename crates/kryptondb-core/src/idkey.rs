//! The `_id` index key.
//!
//! mongod's `_id` index is keyed by a fixed inline buffer with a heap spill
//! for the values that do not fit, so an index insert allocates only for the
//! values that need it. kryptondb's key BYTES cannot
//! change, the tagged encoding is what gives kryptondb mongod's cross-type
//! numeric equality (`_id: 1` and `_id: 1.0` are one key), and the log
//! and the checkpoint store those bytes, so kryptondb adopts mongod's
//! CONTAINER and keeps its own bytes.
//!
//! The inline capacity is 45 bytes: the numeric key's exact length, which
//! is the longest fixed-size key kryptondb encodes. An ObjectId (13), a date (9), a
//! timestamp (13) and a boolean (2) all fit, and so does any string up to
//! 44 characters. A longer value spills to the heap, the way mongod's
//! inline key buffer spills to a heap string.
//!
//! The win is the copy-on-write path. `im`'s B-tree clones the key at
//! every level it descends, so a `Vec<u8>` key pays a heap allocation per
//! level, four at 500k documents, and the recovery pays it once per
//! record it replays. The inline key is a 48-byte copy instead.

use std::borrow::Borrow;
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};

use bson::Bson;

use crate::document::KeySink;

/// The inline capacity of an [`IdKey`], the numeric key's exact length.
pub const INLINE_CAPACITY: usize = 45;

/// The `_id` index key: the canonical encoded bytes of an `_id`.
///
/// The bytes are exactly what [`crate::document::encoded_key`] produces,
/// the same tags, the same order-preserving numeric encoding, and the
/// ORDER is the same byte-lexicographic order, so an index walk and a
/// byte range over the index answer exactly as they did before.
#[derive(Clone)]
pub enum IdKey {
    /// Short enough to live in the key itself: no allocation at all.
    Inline {
        len: u8,
        bytes: [u8; INLINE_CAPACITY],
    },
    /// Longer than the inline buffer: the whole key, on the heap.
    Heap(Box<[u8]>),
}

impl IdKey {
    /// The key for a value: the canonical encoded bytes, inline when they
    /// fit.
    pub fn of(v: &Bson) -> IdKey {
        let mut out = KeyBuilder::new();
        crate::document::write_key(v, &mut out);
        out.finish()
    }

    /// The key under a collation: a string value encodes as its type tag
    /// followed by the collator's sort key, so the byte order of two collated
    /// keys is the collator's order; every other type keeps the plain key
    /// (collation touches strings and nothing else).
    ///
    /// The bytes are exactly what
    /// [`crate::collection::encoded_key_collated`] builds, so the walk's
    /// bounds and the index entries cannot drift apart.
    pub fn of_collated(v: &Bson, coll: Option<&crate::collation::MongodCollator>) -> IdKey {
        match (v, coll) {
            (Bson::String(s), Some(c)) => {
                let mut out = KeyBuilder::new();
                let sk = c.sort_key(s);
                out.reserve(1 + sk.len());
                out.push(&[crate::document::TAG_STRING]);
                out.push(&sk);
                out.finish()
            }
            _ => IdKey::of(v),
        }
    }

    /// The key for bytes that are already encoded, the log's and the
    /// checkpoint's own key bytes, replayed into the index.
    pub fn from_bytes(bytes: &[u8]) -> IdKey {
        let mut out = KeyBuilder::new();
        out.reserve(bytes.len());
        out.push(bytes);
        out.finish()
    }

    /// The key's bytes.
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            IdKey::Inline { len, bytes } => &bytes[..*len as usize],
            IdKey::Heap(bytes) => bytes,
        }
    }

    /// The key's length IN BYTES, the length the encoded key has, which
    /// is what the index's size accounting reports.
    pub fn byte_len(&self) -> usize {
        self.as_bytes().len()
    }
}

impl std::fmt::Debug for IdKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "IdKey({:?})", self.as_bytes())
    }
}

impl PartialEq for IdKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for IdKey {}

impl PartialOrd for IdKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The byte-lexicographic order of the encoded bytes, the same order a
/// `Vec<u8>` key had, so the index's walk and its byte ranges are
/// unchanged.
impl Ord for IdKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl Hash for IdKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

/// A borrowed lookup finds the key by its bytes, the index is asked
/// "do you hold this key?" with the key's bytes, and the answer is the
/// same whether the stored key is inline or on the heap.
impl Borrow<[u8]> for IdKey {
    fn borrow(&self) -> &[u8] {
        self.as_bytes()
    }
}

/// Builds an [`IdKey`]: inline while the bytes fit, on the heap after
/// they do not.
struct KeyBuilder {
    inline: [u8; INLINE_CAPACITY],
    len: usize,
    spill: Option<Vec<u8>>,
}

impl KeyBuilder {
    fn new() -> Self {
        Self {
            inline: [0; INLINE_CAPACITY],
            len: 0,
            spill: None,
        }
    }

    fn finish(self) -> IdKey {
        match self.spill {
            Some(bytes) => IdKey::Heap(bytes.into_boxed_slice()),
            None => IdKey::Inline {
                len: self.len as u8,
                bytes: self.inline,
            },
        }
    }
}

impl KeySink for KeyBuilder {
    fn reserve(&mut self, n: usize) {
        if self.spill.is_some() {
            return;
        }
        if self.len + n > INLINE_CAPACITY {
            let mut bytes = Vec::with_capacity(self.len + n);
            bytes.extend_from_slice(&self.inline[..self.len]);
            self.spill = Some(bytes);
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        if self.spill.is_none() {
            if self.len + bytes.len() <= INLINE_CAPACITY {
                self.inline[self.len..self.len + bytes.len()].copy_from_slice(bytes);
                self.len += bytes.len();
                return;
            }
            // The key does not fit inline: move what is written so far to
            // the heap and continue there.
            let mut spill = Vec::with_capacity(self.len + bytes.len());
            spill.extend_from_slice(&self.inline[..self.len]);
            spill.extend_from_slice(bytes);
            self.spill = Some(spill);
            return;
        }
        self.spill
            .as_mut()
            .expect("the key already spilled")
            .extend_from_slice(bytes);
    }
}
