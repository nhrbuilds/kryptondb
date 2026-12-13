//! Memory accounting under copy-on-write branching.
//!
//! A fork shares its parent's collections by `Arc`, so a branch's LOGICAL size
//! starts at the template's full size while costing a pointer bump. Before this
//! was accounted for, a branch minted from a template larger than
//! `--mem-limit-db` failed every write immediately, and the 100 MB
//! per-collection guard rejected writes to any inherited collection of that
//! size. These tests pin the corrected behaviour: ceilings charge a branch for
//! what it added beyond its fork base, and the resident estimate counts shared
//! records once.

use bson::doc;
use kryptondb_core::Engine;

fn pad(n: usize) -> String {
    "z".repeat(n)
}

#[test]
fn a_fork_of_a_large_template_is_writable_under_a_small_db_limit() {
    // The headline defect: the template is far larger than the branch's
    // ceiling, and the branch must still be writable.
    let e = Engine::with_all_limits(0, 0, 0);
    let docs: Vec<_> = (0..200)
        .map(|i| doc! { "_id": i, "pad": pad(2_000) })
        .collect();
    e.insert_documents("app", "blob", docs).unwrap();
    let template_bytes = e.estimate_db_bytes("app");
    assert!(
        template_bytes > 400_000,
        "template should be large, got {template_bytes}"
    );

    // A 64 KB branch ceiling — an order of magnitude below the template.
    let minted = e
        .mint_from_template("app__agent", std::time::Duration::from_secs(3600), 64_000)
        .unwrap();
    assert!(minted, "the branch mints");

    // Before the fix this failed with OutOfMemory: the branch reported the
    // template's full logical size as its own.
    e.insert_documents(
        "app__agent",
        "blob",
        vec![doc! { "_id": 900, "pad": pad(500) }],
    )
    .expect("a fresh branch must be writable under a ceiling below the template size");

    // And the ceiling still bites for the branch's OWN growth.
    let err = e
        .insert_documents(
            "app__agent",
            "blob",
            vec![doc! { "_id": 901, "pad": pad(200_000) }],
        )
        .unwrap_err();
    assert!(
        matches!(err, kryptondb_core::EngineError::OutOfMemory(_)),
        "the branch ceiling must still reject its own oversize write, got {err:?}"
    );
}

#[test]
fn own_bytes_excludes_the_inherited_fork_base() {
    let e = Engine::new();
    let docs: Vec<_> = (0..50)
        .map(|i| doc! { "_id": i, "pad": pad(1_000) })
        .collect();
    e.insert_documents("app", "c", docs).unwrap();

    let template_logical = e.estimate_db_bytes("app");
    let template_own = e.estimate_db_own_bytes("app");
    assert_eq!(
        template_logical, template_own,
        "a database created from scratch has no fork base, so own == logical"
    );

    e.fork_database("app", "b1").unwrap();
    assert_eq!(
        e.estimate_db_own_bytes("b1"),
        0,
        "a fresh fork allocated nothing"
    );
    assert_eq!(
        e.estimate_db_bytes("b1"),
        template_logical,
        "the fork's LOGICAL size is still the template's — reporting is unchanged"
    );

    // Writing through the branch charges only what it added.
    e.insert_documents("b1", "c", vec![doc! { "_id": 1000, "pad": pad(1_000) }])
        .unwrap();
    let after = e.estimate_db_own_bytes("b1");
    assert!(
        after > 0 && after < template_logical / 10,
        "own bytes should be the branch's own write, got {after} (template {template_logical})"
    );

    // The template is unaffected by the branch's divergence.
    assert_eq!(e.estimate_db_own_bytes("app"), template_logical);
}

#[test]
fn a_new_collection_in_a_branch_counts_in_full() {
    let e = Engine::new();
    e.insert_documents("app", "c", vec![doc! { "_id": 1, "pad": pad(1_000) }])
        .unwrap();
    e.fork_database("app", "b1").unwrap();

    // A collection the branch creates has no inherited base at all.
    e.insert_documents("b1", "scratch", vec![doc! { "_id": 1, "pad": pad(4_000) }])
        .unwrap();
    let own = e.estimate_db_own_bytes("b1");
    assert!(
        own >= 4_000,
        "a branch-created collection counts in full, got {own}"
    );
}

#[test]
fn the_per_collection_cap_ignores_inherited_bytes() {
    let e = Engine::new();
    // One collection past the 100 MB per-collection guard. It has to be seeded
    // with no limits configured, because the guard would reject the seed too.
    let docs: Vec<_> = (0..60)
        .map(|i| doc! { "_id": i, "pad": pad(2_000_000) })
        .collect();
    e.insert_documents("app", "big", docs).unwrap();
    assert!(
        e.estimate_db_bytes("app") > 100_000_000,
        "template collection should exceed the per-collection guard"
    );

    e.fork_database("app", "b1").unwrap();
    // A per-database override is what turns the memory checks on, so from here
    // the per-collection guard is live for this branch.
    e.set_db_memory_limit("b1", 1_000_000_000).unwrap();

    // The branch's inherited collection is 110 MB, but the branch itself added
    // nothing to it, so the guard must not fire. Before the fix this was
    // rejected: the guard read the inherited size as the branch's own.
    e.insert_documents("b1", "big", vec![doc! { "_id": 999, "pad": pad(100) }])
        .expect("writing to an inherited large collection must not trip the per-collection guard");

    // The guard still fires on what the branch itself piles up. A batch, not
    // one document: the 16 MB per-document cap rejects a single 120 MB record
    // before the per-collection guard is reached.
    let pile: Vec<_> = (0..60)
        .map(|i| doc! { "_id": 2_000 + i, "pad": pad(2_000_000) })
        .collect();
    let err = e.insert_documents("b1", "big", pile).unwrap_err();
    assert!(
        matches!(err, kryptondb_core::EngineError::OutOfMemory(_)),
        "the per-collection guard must still reject a branch's own oversize write, got {err:?}"
    );
}

#[test]
fn resident_estimate_counts_shared_records_once() {
    let e = Engine::new();
    let docs: Vec<_> = (0..100)
        .map(|i| doc! { "_id": i, "pad": pad(1_000) })
        .collect();
    e.insert_documents("app", "c", docs).unwrap();

    let one = e.estimate_resident_bytes();
    assert!(one > 0);

    // Ten untouched forks share every collection and every record.
    for i in 0..10 {
        e.fork_database("app", &format!("b{i}")).unwrap();
    }
    assert_eq!(
        e.estimate_resident_bytes(),
        one,
        "untouched forks share everything and must add no resident bytes"
    );
    // The logical sum, by contrast, multiplies.
    assert!(
        e.estimate_runtime_bytes() >= one * 10,
        "the logical sum should still over-report"
    );

    // Diverging a branch adds only its own records.
    e.insert_documents("b0", "c", vec![doc! { "_id": 5000, "pad": pad(1_000) }])
        .unwrap();
    let after = e.estimate_resident_bytes();
    assert!(
        after > one && after < one + 4_000,
        "one diverged record should add about its own size, got {one} -> {after}"
    );
}

#[test]
fn dropping_a_branch_removes_its_fork_base() {
    let e = Engine::new();
    e.insert_documents("app", "c", vec![doc! { "_id": 1, "pad": pad(1_000) }])
        .unwrap();
    e.fork_database("app", "b1").unwrap();
    assert_eq!(e.estimate_db_own_bytes("b1"), 0);
    assert!(e.drop_database("b1").unwrap());

    // Re-forking under the same name must not inherit a stale base.
    e.fork_database("app", "b1").unwrap();
    assert_eq!(
        e.estimate_db_own_bytes("b1"),
        0,
        "a re-created branch starts from a fresh base"
    );
}

#[test]
fn forking_stays_o1_regardless_of_template_size() {
    // `forkDatabase` must remain a pointer bump. This is a coarse guard: it
    // asserts the fork cost does not scale with the template.
    let e = Engine::new();
    for (name, n) in [("small", 10usize), ("large", 20_000)] {
        let docs: Vec<_> = (0..n)
            .map(|i| doc! { "_id": i as i64, "pad": pad(200) })
            .collect();
        e.insert_documents(name, "c", docs).unwrap();
    }
    let start = std::time::Instant::now();
    for i in 0..200 {
        e.fork_database("large", &format!("fork{i}")).unwrap();
    }
    let large = start.elapsed();
    let start = std::time::Instant::now();
    for i in 0..200 {
        e.fork_database("small", &format!("sfork{i}")).unwrap();
    }
    let small = start.elapsed();

    // A 2000x larger template must not cost anything like 2000x the fork time.
    // Generous bound: this is a smoke test against an O(n) regression, not a
    // benchmark.
    assert!(
        large.as_micros() < small.as_micros() * 50 + 50_000,
        "fork cost appears to scale with template size: small {small:?}, large {large:?}"
    );
}

/// The resident estimate counts document bytes only — it does not model
/// allocator overhead, index structures, tree nodes, or the process baseline.
/// So it is compared against the RSS *delta* a fan-out causes, not absolute RSS.
#[cfg(target_os = "linux")]
#[test]
fn resident_estimate_tracks_the_rss_delta_of_a_fan_out() {
    let e = Engine::new();
    let docs: Vec<_> = (0..2_000)
        .map(|i| doc! { "_id": i, "pad": pad(500) })
        .collect();
    e.insert_documents("app", "c", docs).unwrap();

    // Warm the allocator and the template's own pages before measuring.
    e.insert_documents("app", "warm", vec![doc! { "_id": 0, "pad": pad(10_000) }])
        .unwrap();
    let rss_before = Engine::rss_bytes();
    assert!(rss_before > 0, "RSS backstop reads /proc on Linux");

    for i in 0..200 {
        e.fork_database("app", &format!("b{i}")).unwrap();
        // Diverge each branch so it holds its own collection shell.
        e.insert_documents(
            &format!("b{i}"),
            "c",
            vec![doc! { "_id": 90_000 + i, "pad": pad(500) }],
        )
        .unwrap();
    }
    let rss_after = Engine::rss_bytes();
    let delta = rss_after.saturating_sub(rss_before);
    let estimate = e.estimate_resident_bytes();

    // The estimate must not over-report the way the logical sum does.
    let logical = e.estimate_runtime_bytes();
    assert!(
        logical > estimate * 50,
        "the logical sum should still over-report badly: logical {logical}, resident {estimate}"
    );

    // And it must be in the same ballpark as the memory the fan-out actually
    // cost. RSS includes allocator and tree overhead the estimate cannot model,
    // so this is a wide band, not a tight one.
    assert!(
        estimate <= delta * 3 + 1_000_000,
        "resident estimate {estimate} over-reports the RSS delta {delta}"
    );
}

// ── Regressions found in review ─────────────────────────────────────────────
//
// Each of these was a real defect in the first implementation of the fork-base
// accounting. They are the cases the original tests did not reach.

#[test]
fn the_first_batch_into_a_new_collection_is_charged() {
    // `own_bytes_locked`'s override only applied to a collection already in the
    // database, so the FIRST batch into a new collection was dropped from the
    // projection and `--mem-limit-db` never saw it. Writing fresh collection
    // names in a loop then wrote unbounded data under a ceiling.
    let e = Engine::with_all_limits(1_000_000, 0, 0);
    e.insert_documents("app", "seed", vec![doc! { "_id": 0 }])
        .unwrap();

    let docs: Vec<_> = (0..50)
        .map(|i| doc! { "_id": i, "pad": pad(20_000) })
        .collect();
    let err = e
        .insert_documents("app", "fresh", docs)
        .expect_err("a 1 MB batch into a new collection must trip a 1 MB ceiling");
    assert!(
        matches!(err, kryptondb_core::EngineError::OutOfMemory(_)),
        "got {err:?}"
    );
    // Nothing landed.
    assert_eq!(e.count_documents("app", "fresh"), None);
}

#[test]
fn dropping_and_recreating_a_collection_clears_its_fork_base() {
    // A stale per-collection base netted a recreated collection against bytes
    // it never inherited, flooring its own bytes at zero for good — a
    // drop/recreate cycle could then write unbounded data.
    let e = Engine::new();
    let docs: Vec<_> = (0..50)
        .map(|i| doc! { "_id": i, "pad": pad(2_000) })
        .collect();
    e.insert_documents("app", "c", docs).unwrap();
    e.fork_database("app", "b1").unwrap();
    assert_eq!(e.estimate_db_own_bytes("b1"), 0);

    assert!(
        e.drop_collection("b1", "c").unwrap(),
        "the branch drops the inherited collection"
    );
    e.insert_documents("b1", "c", vec![doc! { "_id": 1, "pad": pad(4_000) }])
        .unwrap();

    let own = e.estimate_db_own_bytes("b1");
    assert!(
        own >= 4_000,
        "a recreated collection has no fork base; its bytes are its own, got {own}"
    );
}

#[test]
fn renaming_a_collection_clears_both_fork_bases() {
    let e = Engine::new();
    let docs: Vec<_> = (0..50)
        .map(|i| doc! { "_id": i, "pad": pad(2_000) })
        .collect();
    e.insert_documents("app", "c", docs).unwrap();
    e.fork_database("app", "b1").unwrap();

    // Inside one database the bytes keep their owner, so the inherited credit
    // moves with the collection.
    e.rename_collection("b1", "c", "b1", "d", false).unwrap();
    assert_eq!(
        e.estimate_db_own_bytes("b1"),
        0,
        "a same-database rename must carry the fork base, not drop it"
    );
    assert!(e.estimate_db_bytes("b1") > 0, "the data moved with it");
    // The old name no longer has a base, so a collection recreated under it is
    // charged in full rather than netted against bytes it never inherited.
    e.insert_documents("b1", "c", vec![doc! { "_id": 1, "pad": pad(4_000) }])
        .unwrap();
    assert!(
        e.estimate_db_own_bytes("b1") >= 4_000,
        "the old name must not keep a stale base"
    );
}

#[test]
fn a_transactions_private_engine_inherits_the_fork_base() {
    // `snapshot_engine` started from empty maps, so every write inside a
    // transaction on a branch saw the template's full logical size and the
    // ceiling fired immediately — the defect the fork base exists to fix, but
    // only on the live engine.
    // No global ceiling, so the template itself can be seeded; the branch
    // carries its own smaller one through the mint.
    let e = Engine::new();
    let docs: Vec<_> = (0..100)
        .map(|i| doc! { "_id": i, "pad": pad(2_000) })
        .collect();
    e.insert_documents("app", "c", docs).unwrap();
    assert!(
        e.estimate_db_bytes("app") > 64_000,
        "template must exceed the branch ceiling"
    );
    let minted = e
        .mint_from_template("app__t", std::time::Duration::from_secs(3600), 64_000)
        .unwrap();
    assert!(minted);

    let txn = e.begin_transaction("s1", 1).expect("begin");
    let err =
        txn.engine()
            .insert_documents("app__t", "c", vec![doc! { "_id": 9_000, "pad": pad(500) }]);
    assert!(
        err.is_ok(),
        "a small write inside a transaction on a branch must be accepted, got {err:?}"
    );
}
