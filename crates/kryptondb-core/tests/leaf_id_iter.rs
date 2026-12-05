//! The leaf iterator enumerates a leaf's record ids in both directions,
//! on the inline shape and on the spilled one, with no id lost and none
//! twice.
//!
//! The iterator replaced a boxed iterator per leaf (one heap allocation per
//! leaf, and an index walk asks EVERY leaf). This pins the ORDER and the
//! CONTENTS it hands out, because an index walk's answer depends on both.

use kryptondb_core::collection::LeafIds;

/// The inline leaf holds at most twelve ids; the spilled one holds more.
fn leaf_with(ids: &[u64]) -> LeafIds {
    let mut leaf = LeafIds::default();
    for id in ids {
        leaf.insert(*id);
    }
    leaf
}

#[test]
fn an_empty_leaf_yields_nothing_in_either_direction() {
    let leaf = LeafIds::default();
    assert_eq!(leaf.len(), 0);
    assert!(leaf.is_empty());
    assert_eq!(leaf.keys().count(), 0);
    assert_eq!(leaf.keys_directed(true).count(), 0);
    assert_eq!(leaf.keys_directed(false).count(), 0);
}

#[test]
fn an_inline_leaf_yields_its_ids_ascending_and_descending() {
    // Out of order on purpose: the leaf keeps them sorted.
    let leaf = leaf_with(&[7, 3, 9, 1, 4, 4]);
    assert_eq!(leaf.len(), 5, "a repeated id is one id");
    assert_eq!(leaf.keys().collect::<Vec<_>>(), vec![1, 3, 4, 7, 9]);
    assert_eq!(
        leaf.keys_directed(true).collect::<Vec<_>>(),
        vec![1, 3, 4, 7, 9]
    );
    assert_eq!(
        leaf.keys_directed(false).collect::<Vec<_>>(),
        vec![9, 7, 4, 3, 1]
    );
}

#[test]
fn a_spilled_leaf_yields_its_ids_ascending_and_descending() {
    // Over the inline limit, so the leaf spilled to its tree shape.
    let ids: Vec<u64> = (0..40).map(|i| i * 3 + 1).rev().collect();
    let leaf = leaf_with(&ids);
    assert_eq!(leaf.len(), 40);

    let mut expected: Vec<u64> = ids.clone();
    expected.sort_unstable();
    expected.dedup();
    assert_eq!(leaf.keys().collect::<Vec<_>>(), expected);
    assert_eq!(leaf.keys_directed(true).collect::<Vec<_>>(), expected);

    let mut reversed = expected.clone();
    reversed.reverse();
    assert_eq!(leaf.keys_directed(false).collect::<Vec<_>>(), reversed);
}

#[test]
fn the_spill_keeps_every_id_exactly_once() {
    // The inline arm grows into the spilled one mid-way; the ids inserted
    // before and after the spill must all survive it.
    let ids: Vec<u64> = (0..64).map(|i| 100 - i).collect();
    let leaf = leaf_with(&ids);

    let mut seen: Vec<u64> = leaf.keys().collect();
    assert_eq!(seen.len(), 64, "no id is lost at the spill");
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 64, "no id is handed out twice");
    assert_eq!(seen.first().copied(), Some(37));
    assert_eq!(seen.last().copied(), Some(100));
}

#[test]
fn a_removed_id_is_gone_from_both_directions() {
    let mut leaf = leaf_with(&[5, 6, 7]);
    leaf.remove(6);
    assert_eq!(leaf.keys().collect::<Vec<_>>(), vec![5, 7]);
    assert_eq!(leaf.keys_directed(false).collect::<Vec<_>>(), vec![7, 5]);

    // Removing the last id empties the leaf.
    leaf.remove(5);
    leaf.remove(7);
    assert!(leaf.is_empty());
    assert_eq!(leaf.keys().count(), 0);
}
