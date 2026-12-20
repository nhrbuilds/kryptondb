//! The collated `_id` index.
//!
//! A collection created with a non-simple default collation gives its `_id_`
//! index that collation: equality is the collator's (two values the collation
//! folds together are one key) and the index's order is the collator's. The
//! plain [`CollectionState::id_index`] is byte-ordered and byte-equality
//! keyed, so it cannot answer either question for a string `_id`.
//!
//! The collated map is a SECOND, derived structure rather than a re-keying of
//! the plain one. The plain map is what the durable log's `id_key`, the
//! checkpoint and the transaction delta name a document by, and those bytes
//! must not depend on a collation: a log replay runs before the catalog (and
//! therefore before the collection knows its collation), so the replay only
//! ever builds the plain map. [`Self::rebuild_id_index_collated`] then builds
//! this map from the restored records when the catalog hands the collection
//! its collation.
//!
//! The map exists only when it can differ: a collated collection whose `_id`s
//! are ObjectIds, numbers, dates or any other non-string type keeps the plain
//! map alone, because those values encode identically under every collation.
//! A string `_id` promotes the collection (the map is built once from the
//! store, then maintained); a document `_id` is deliberately NOT promoted for
//! uniqueness: this encoding keeps a document's bytes, so it cannot see the
//! collator inside it, and the lookup paths stand down for a document under a
//! collation instead of guessing.

use std::sync::Arc;

use bson::Bson;
use im::OrdMap;

use crate::collation::MongodCollator;
use crate::idkey::IdKey;

/// Whether a value's collated comparison can differ from its byte comparison:
/// a string, or a document that may hold one. (An array cannot be an `_id`.)
pub(crate) fn id_is_collation_sensitive(v: &Bson) -> bool {
    matches!(v, Bson::String(_) | Bson::Document(_))
}

impl super::CollectionState {
    /// The collator the collated map is keyed by, when the query's effective
    /// collation IS the collection's own. `None` for a simple query on a
    /// simple collection, for a different query collation, and for a simple
    /// query against a collated collection: the collated index cannot answer
    /// any of those for a string.
    pub(crate) fn id_collation_for(
        &self,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<&Arc<MongodCollator>> {
        let default = self.default_collation.as_ref()?;
        match collation {
            Some(c) if c == default => Some(default),
            _ => None,
        }
    }

    /// The record a `_id` equality names under `collation`.
    ///
    /// `None` means the index cannot answer the equality at all: a string (or
    /// a document, whose leaves this encoding does not collate) under a
    /// collation the `_id_` index does not carry. The caller then scans.
    /// `Some(None)` is a definitive "no such document".
    pub(crate) fn id_lookup(
        &self,
        id: &Bson,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Option<u64>> {
        match self.id_collation_for(collation) {
            Some(coll) => {
                // A document `_id` is collation-sensitive inside, and this
                // encoding keeps its bytes: only a scan can answer it.
                if matches!(id, Bson::Document(_)) {
                    return None;
                }
                let key = IdKey::of_collated(id, Some(coll));
                Some(match self.id_index_collated.as_ref() {
                    Some(map) => map.get(&key).copied(),
                    // No string has been written yet, so the plain map holds
                    // exactly the values whose keys do not depend on the
                    // collation.
                    None => self.id_index.get(&key).copied(),
                })
            }
            None => {
                // A different collation (including simple against a collated
                // index): the byte key is only the value's key for types the
                // collation does not touch.
                if collation.is_some() && id_is_collation_sensitive(id) {
                    return None;
                }
                Some(self.id_index.get(&IdKey::of(id)).copied())
            }
        }
    }

    /// Rebuild the collated map from the documents in the store.
    ///
    /// Called when the collection learns its default collation (create is
    /// empty, a catalog restore has the documents already in place). `force`
    /// builds the map even when no string `_id` is present yet, for the insert
    /// path that is about to add the first one.
    pub(crate) fn rebuild_id_index_collated(&mut self, force: bool) {
        self.id_index_collated = None;
        let Some(coll) = self.default_collation.clone() else {
            return;
        };
        let mut map: OrdMap<IdKey, u64> = OrdMap::new();
        let mut has_string = false;
        for (rid, stored) in self.documents.iter() {
            let Some(id) = stored.id_element().and_then(|e| e.to_bson()) else {
                continue;
            };
            if matches!(id, Bson::String(_)) {
                has_string = true;
            }
            map.insert(IdKey::of_collated(&id, Some(&coll)), *rid);
        }
        if force || has_string {
            self.id_index_collated = Some(map);
        }
    }

    /// Promote a collation-keyed collection to the collated map when `id` is
    /// the first string `_id` it is about to hold.
    #[inline]
    pub(crate) fn ensure_collated_id_index(&mut self, id: &Bson) {
        if self.default_collation.is_none() || self.id_index_collated.is_some() {
            return;
        }
        if !matches!(id, Bson::String(_)) {
            return;
        }
        self.rebuild_id_index_collated(true);
    }

    /// The collated key of `id`, when the collated map is the one that holds
    /// it.
    pub(crate) fn collated_id_key(&self, id: &Bson) -> Option<IdKey> {
        self.id_index_collated.as_ref()?;
        Some(IdKey::of_collated(id, self.default_collation.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::CollectionState;
    use bson::doc;

    fn coll_en1() -> Arc<MongodCollator> {
        crate::collation::parse_collation(Some(&doc! { "locale": "en", "strength": 1 }))
            .unwrap()
            .unwrap()
    }

    /// The log replay only knows the plain keys: it runs before the catalog,
    /// so it must not try to build (or need) the collated map.
    #[test]
    fn a_replay_does_not_build_the_collated_map() {
        let mut state = CollectionState::new();
        state.set_default_collation(Some(coll_en1()));
        let stored = crate::raw::StoredDoc::from_document(doc! { "_id": "A" }).unwrap();
        state.replay_insert(
            1,
            &crate::document::encoded_key(&Bson::String("A".into())),
            stored,
        );
        assert!(
            state.id_index_collated.is_none(),
            "the replay cannot know the collation"
        );
        assert!(state
            .id_index
            .contains_key(&IdKey::of(&Bson::String("A".into()))));
        // The catalog step is what promotes it, from the restored record.
        state.rebuild_id_index_collated(false);
        assert_eq!(state.id_index_collated.as_ref().unwrap().len(), 1);
    }

    /// A document `_id` is collation-sensitive inside, and the collated key
    /// keeps its bytes: the fast lookup stands down so the scan answers it.
    #[test]
    fn a_document_id_under_a_collation_is_left_to_the_scan() {
        let mut state = CollectionState::new();
        state.set_default_collation(Some(coll_en1()));
        state.insert(
            Bson::Document(doc! { "a": "Q" }),
            doc! { "_id": { "a": "Q" } },
        );
        let coll = state.default_collation.clone();
        assert!(state
            .id_lookup(&Bson::Document(doc! { "a": "q" }), coll.as_ref())
            .is_none());
    }

    /// The plain byte key is only the answer for a type the collation does
    /// not touch, unless the query's collation is the index's own.
    #[test]
    fn the_lookup_decides_by_collation_and_value_type() {
        let mut state = CollectionState::new();
        state.set_default_collation(Some(coll_en1()));
        state.insert(Bson::String("A".into()), doc! { "_id": "A" });
        state.insert(Bson::Int32(5), doc! { "_id": 5_i32 });
        let coll = state.default_collation.clone();
        // The index's own collation: the collated key finds the value.
        assert!(state
            .id_lookup(&Bson::String("a".into()), coll.as_ref())
            .unwrap()
            .is_some());
        // A simple query looks the bytes up in the plain map: "a" is not
        // "A" under simple equality, so the answer is a definitive none.
        assert!(matches!(
            state.id_lookup(&Bson::String("a".into()), None),
            Some(None)
        ));
        assert!(matches!(
            state.id_lookup(&Bson::String("A".into()), None),
            Some(Some(_))
        ));
        // Numbers are untouched by the collation either way.
        assert!(state.id_lookup(&Bson::Int32(5), None).unwrap().is_some());
        assert!(state
            .id_lookup(&Bson::Int32(5), coll.as_ref())
            .unwrap()
            .is_some());
    }
}
