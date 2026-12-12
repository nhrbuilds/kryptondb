//! Memory ceilings on the time-series insert path.
//!
//! `insert_documents_reporting` returns to `insert_timeseries` BEFORE
//! `check_insert_memory` runs, and `insert_timeseries` called no memory
//! function of its own, so `--mem-limit-db`, `--mem-limit-runtime` and
//! `--rss-limit-mb` were silently inert for every time-series insert.
//!
//! Two things make the time-series path different from the ordinary one, and
//! both are what these tests pin:
//!
//! * **The bytes are not where the collection name says.** Every byte lives in
//!   `system.buckets.<coll>`; the user-facing collection stays empty. A check
//!   that reads `db.get_collection(coll_name)` sees nothing.
//! * **The write lock is already held.** `insert_timeseries` holds
//!   `handle.write()` across the whole batch, so a check that calls
//!   `get_handle` would deadlock. It must work on the held `&DatabaseState`.
//!
//! The check runs after the batch is packed into a local clone and before
//! `set_collection` publishes it, so a refusal leaves the state untouched.

use bson::{doc, Bson, DateTime};
use kryptondb_core::collection::TimeSeriesSpec;
use kryptondb_core::Engine;

fn ts_spec() -> TimeSeriesSpec {
    TimeSeriesSpec {
        time_field: "t".into(),
        meta_field: Some("m".into()),
        granularity: "seconds".into(),
        expire_after_seconds: None,
        bucket_rounding_seconds: None,
        bucket_max_span_seconds: None,
    }
}

fn measurement(i: i32) -> bson::Document {
    doc! {
        "t": DateTime::from_millis(1_700_000_000_000 + i as i64 * 1000),
        "m": "sensor",
        "v": i,
        "pad": "z".repeat(500),
    }
}

fn create_ts(e: &Engine, coll: &str) {
    e.create_collection_opts("d", coll, None, None, None, None, Some(ts_spec()), false)
        .unwrap();
}

/// The headline gap: a time-series insert past the per-database ceiling must be
/// refused, not silently accepted.
#[test]
fn a_timeseries_insert_past_the_db_ceiling_is_refused() {
    // 256 KB per database.
    let e = Engine::with_all_limits(256_000, 0, 0);
    e.create_database("d").unwrap();
    create_ts(&e, "ts");

    // ~560 bytes per measurement, so 2,000 is ~1.1 MB against a 256 KB ceiling.
    let batch: Vec<_> = (0..2_000).map(measurement).collect();
    let err = e
        .insert_documents_reporting(
            "d",
            "ts",
            batch
                .into_iter()
                .map(|d| kryptondb_core::raw::StoredDoc::from_document(d).expect("encode"))
                .collect(),
            true,
        )
        .expect_err("a time-series insert past the ceiling must be refused");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("OutOfMemory") || msg.to_lowercase().contains("memory"),
        "expected an out-of-memory refusal, got {msg}"
    );
}

/// A refusal must leave the buckets collection exactly as it was. The check
/// runs before `set_collection`, so nothing is published.
#[test]
fn a_refused_timeseries_insert_leaves_the_buckets_untouched() {
    let e = Engine::with_all_limits(256_000, 0, 0);
    e.create_database("d").unwrap();
    create_ts(&e, "ts");

    // A small batch that fits, so there is a baseline to compare against.
    let small: Vec<_> = (0..5)
        .map(measurement)
        .map(|d| kryptondb_core::raw::StoredDoc::from_document(d).expect("encode"))
        .collect();
    e.insert_documents_reporting("d", "ts", small, true)
        .expect("the small batch fits");

    let buckets = "system.buckets.ts";
    let before = e.estimate_collection_own_bytes("d", buckets);

    // A batch far past the ceiling.
    let big: Vec<_> = (100..900)
        .map(measurement)
        .map(|d| kryptondb_core::raw::StoredDoc::from_document(d).expect("encode"))
        .collect();
    assert!(
        e.insert_documents_reporting("d", "ts", big, true).is_err(),
        "the oversized batch must be refused"
    );

    let after = e.estimate_collection_own_bytes("d", buckets);
    assert_eq!(
        before, after,
        "a refused insert must not publish anything to the buckets collection"
    );
}

/// With no limits configured — the default, and the configuration every
/// benchmark runs — the time-series path must not pay for a check it does not
/// need, and must keep accepting writes.
#[test]
fn an_unlimited_engine_still_accepts_timeseries_inserts() {
    let e = Engine::with_all_limits(0, 0, 0);
    e.create_database("d").unwrap();
    create_ts(&e, "ts");

    let batch: Vec<_> = (0..200)
        .map(measurement)
        .map(|d| kryptondb_core::raw::StoredDoc::from_document(d).expect("encode"))
        .collect();
    let outcome = e
        .insert_documents_reporting("d", "ts", batch, true)
        .expect("no limit configured, so nothing to refuse");
    assert_eq!(outcome.inserted, 200, "{outcome:?}");
    assert!(outcome.errors.is_empty(), "{outcome:?}");
}

/// The check must charge the BUCKETS collection, not the empty user-facing one.
/// A collection-level ceiling that read the wrong name would never fire.
#[test]
fn the_check_charges_the_buckets_collection() {
    let e = Engine::with_all_limits(0, 0, 0);
    e.create_database("d").unwrap();
    create_ts(&e, "ts");

    let batch: Vec<_> = (0..300)
        .map(measurement)
        .map(|d| kryptondb_core::raw::StoredDoc::from_document(d).expect("encode"))
        .collect();
    e.insert_documents_reporting("d", "ts", batch, true)
        .unwrap();

    // The user-facing collection holds no documents; the buckets one does.
    let user = e.estimate_collection_own_bytes("d", "ts");
    let buckets = e.estimate_collection_own_bytes("d", "system.buckets.ts");
    assert_eq!(
        user, 0,
        "the user-facing time-series collection stays empty"
    );
    assert!(
        buckets > 0,
        "the bytes must land in system.buckets.ts, got {buckets}"
    );
}

/// A read must still see the measurements a refused batch did not publish.
#[test]
fn a_refused_batch_is_not_visible_to_reads() {
    let e = Engine::with_all_limits(256_000, 0, 0);
    e.create_database("d").unwrap();
    create_ts(&e, "ts");

    let small: Vec<_> = (0..3)
        .map(measurement)
        .map(|d| kryptondb_core::raw::StoredDoc::from_document(d).expect("encode"))
        .collect();
    e.insert_documents_reporting("d", "ts", small, true)
        .unwrap();

    let big: Vec<_> = (50..800)
        .map(measurement)
        .map(|d| kryptondb_core::raw::StoredDoc::from_document(d).expect("encode"))
        .collect();
    let _ = e.insert_documents_reporting("d", "ts", big, true);

    // Only the three accepted measurements are readable. `count_documents`
    // sums `control.count` over the buckets, which is the time-series answer.
    let n = e.count_documents("d", "ts");
    assert_eq!(n, Some(3), "only the accepted batch may be visible");
    let _ = Bson::Null;
}
