//! The collated `_id` map: when it exists, what it costs, and how it comes
//! back after a restart.
//!
//! The map is derived state. It is promoted by the first string `_id` in a
//! collection with a non-simple default collation, and rebuilt from the
//! documents when the catalog (which carries the collation) is applied —
//! which happens AFTER the document replay, so document replay never needs
//! the collation.

use bson::{doc, Bson};
use kryptondb_core::catalog::{apply_collection_meta, collection_meta};
use kryptondb_core::collation::parse_collation;
use kryptondb_core::collection::CollectionState;

fn coll_en1() -> std::sync::Arc<kryptondb_core::collation::MongodCollator> {
    parse_collation(Some(&doc! { "locale": "en", "strength": 1 }))
        .unwrap()
        .unwrap()
}

fn collated_state() -> CollectionState {
    let mut state = CollectionState::new();
    state.set_default_collation(Some(coll_en1()));
    state
}

/// A collated collection keyed by ObjectIds needs no second map: the plain
/// map's order and equality are already the collator's for every value it
/// holds. This is what keeps the common case free.
#[test]
fn a_collated_collection_of_non_strings_keeps_one_map() {
    let mut state = collated_state();
    for i in 0..32u8 {
        let mut bytes = [0u8; 12];
        bytes[11] = i;
        let id = Bson::ObjectId(bson::oid::ObjectId::from_bytes(bytes));
        state.insert(id.clone(), doc! { "_id": id });
    }
    assert!(state.id_index_collated.is_none());
    assert_eq!(state.id_index.len(), 32);
}

/// The first string `_id` promotes the map, and every value in the store is
/// in it, so the walk over it is complete.
#[test]
fn a_string_id_promotes_the_collated_map() {
    let mut state = collated_state();
    state.insert(Bson::Int32(7), doc! { "_id": 7_i32 });
    assert!(state.id_index_collated.is_none());
    state.insert(Bson::String("A".into()), doc! { "_id": "A" });
    let map = state
        .id_index_collated
        .as_ref()
        .expect("a string id promotes the map");
    assert_eq!(map.len(), 2, "the map holds every id, not only the strings");
}

/// A delete takes the value out of both maps.
#[test]
fn a_delete_removes_the_collated_entry() {
    let mut state = collated_state();
    state.insert(Bson::String("A".into()), doc! { "_id": "A" });
    state.insert(Bson::String("b".into()), doc! { "_id": "b" });
    state.remove(&Bson::String("A".into()));
    let map = state.id_index_collated.as_ref().unwrap();
    assert_eq!(map.len(), 1);
    assert_eq!(state.id_index.len(), 1);
}

/// The replay order the recovery uses: documents (and their plain `_id` keys)
/// first, the catalog with the collation last. The map is rebuilt from the
/// restored records at the catalog step and answers the collator's equality
/// from then on.
#[test]
fn the_catalog_restore_rebuilds_the_collated_map() {
    // The state as the document replay leaves it: no collation is known yet.
    let mut state = CollectionState::new();
    state.insert(Bson::String("A".into()), doc! { "_id": "A", "v": 1_i32 });
    state.insert(Bson::String("b".into()), doc! { "_id": "b", "v": 2_i32 });
    assert!(state.default_collation.is_none());
    assert!(state.id_index_collated.is_none());

    let mut meta = collection_meta(&state);
    meta.insert(
        "defaultCollation",
        doc! { "locale": "en", "strength": 1_i32 },
    );
    let specs = apply_collection_meta(&mut state, &meta).expect("the catalog applies");
    assert!(specs.is_empty());

    let map = state
        .id_index_collated
        .as_ref()
        .expect("the catalog rebuilds the map");
    assert_eq!(map.len(), 2);
    assert!(state.default_collation.is_some());

    // The collator's equality answers through the map.
    let collation = state.default_collation.clone();
    let hits = state.find_with_opts(
        Some(&doc! { "_id": "a" }),
        None,
        None,
        None,
        None,
        collation.as_ref(),
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].get_str("_id").unwrap(), "A");
}

/// A collection restored WITHOUT a collation carries no map, whatever a
/// reused state held.
#[test]
fn a_simple_catalog_clears_the_collated_map() {
    let mut state = collated_state();
    state.insert(Bson::String("A".into()), doc! { "_id": "A" });
    assert!(state.id_index_collated.is_some());
    let mut meta = collection_meta(&state);
    // collection_meta wrote the collation; strip it, the collection is simple.
    meta.remove("defaultCollation");
    apply_collection_meta(&mut state, &meta).expect("the catalog applies");
    assert!(state.default_collation.is_none());
    assert!(state.id_index_collated.is_none());
}
