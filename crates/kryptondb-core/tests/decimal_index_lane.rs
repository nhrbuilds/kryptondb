//! The index lane must not lose a decimal128 that underflows an f64.
//!
//! A decimal128 is keyed by an f64 prefix plus an exact decimal suffix.
//! A finite non-zero decimal smaller than the smallest double has no
//! representable approximation: the approximation is zero, the key lands
//! on zero's prefix, and the negative value then sorts ABOVE zero (and the
//! positive one BELOW it) — each lost from the side of the range it
//! belongs to. mongod answers such a predicate from its index; kryptondb
//! used to lose the document (probed against mongod 8.3.9, recorded in
//! `scripts/perf-campaign/results/2026-12-05/decimal-index-lane.md`).
//!
//! The fix keeps the value's sign through the smallest subnormal. These
//! tests pin:
//!
//! * the ORDER: a tiny negative is below zero, a tiny positive above it,
//!   and both keep their place against ordinary values;
//! * the BYTES: every decimal whose approximation is representable keys
//!   exactly as it did before, so the on-disk index format is unchanged
//!   for all normal data;
//! * the LANES: the indexed collection answers every predicate the
//!   unindexed twin does.

use std::str::FromStr;

use bson::{doc, Bson, Decimal128, Document};
use kryptondb_core::dec128::{dec_to_f64, decode};
use kryptondb_core::document::{encoded_key, numeric_window};

/// A decimal that underflows an f64.
fn dec(s: &str) -> Bson {
    Bson::Decimal128(Decimal128::from_str(s).expect("a decimal128 literal"))
}

/// The f64 prefix scheme, replicated here so the test can compute what the
/// OLD encoder produced for a given value and compare bytes.
fn old_prefix_bits(v: &Bson) -> u64 {
    let view = decode(match v {
        Bson::Decimal128(d) => d,
        _ => panic!("only decimals are compared here"),
    });
    let approx = if view.nan {
        f64::NAN
    } else {
        dec_to_f64(&view)
    };
    if approx.is_nan() {
        0
    } else if approx == 0.0 {
        0x8000_0000_0000_0000u64
    } else if approx.is_sign_negative() {
        !approx.to_bits()
    } else {
        approx.to_bits() | 0x8000_0000_0000_0000u64
    }
}

/// The key's leading bytes: the type tag and the f64 prefix.
fn prefix_of(v: &Bson) -> [u8; 9] {
    let key = encoded_key(v);
    key[..9]
        .try_into()
        .expect("a numeric key is at least 9 bytes")
}

/// A tiny negative decimal is below zero, a tiny positive above it.
#[test]
fn the_underflowed_decimals_sort_on_their_own_side_of_zero() {
    let tiny_neg = dec("-1E-2479");
    let tiny_pos = dec("1E-2479");
    let zero = Bson::Int32(0);

    assert!(
        encoded_key(&tiny_neg) < encoded_key(&zero),
        "a tiny negative decimal must sort below zero"
    );
    assert!(
        encoded_key(&zero) < encoded_key(&tiny_pos),
        "a tiny positive decimal must sort above zero"
    );
}

/// The old encoder put both underflowed decimals on zero's prefix; the new
/// one keeps each on its own side.
#[test]
fn the_prefix_no_longer_collapses_onto_zero() {
    let tiny_neg = dec("-1E-2479");
    let tiny_pos = dec("1E-2479");
    let zero_prefix = prefix_of(&Bson::Int32(0));

    assert_ne!(prefix_of(&tiny_neg), zero_prefix);
    assert_ne!(prefix_of(&tiny_pos), zero_prefix);
    assert_ne!(prefix_of(&tiny_neg), prefix_of(&tiny_pos));
}

/// The window a scan buckets by must be the key's prefix, or the bucket
/// logic drifts from the index order.
#[test]
fn the_window_agrees_with_the_key() {
    for s in ["-1E-2479", "1E-2479", "0", "1.00", "-0.000", "1E+3", "0.1"] {
        let v = dec(s);
        let prefix = u64::from_be_bytes(prefix_of(&v)[1..9].try_into().unwrap());
        assert_eq!(
            numeric_window(&v),
            prefix,
            "the window of {s} must be its key's prefix"
        );
    }
}

/// Every decimal whose approximation is representable keys exactly as it
/// did before: the on-disk index format does not move for normal data.
#[test]
fn the_bytes_of_every_representable_decimal_are_unchanged() {
    let corpus = [
        "0",
        "-0.000",
        "1.00",
        "-1.00",
        "1E+3",
        "0.1",
        "-0.1",
        "5.00",
        "10000.25",
        "1E+6111",
        "-1E+6111",
        "3.141592653589793238469043850165",
    ];
    for s in corpus {
        let v = dec(s);
        let key = encoded_key(&v);
        let old = old_prefix_bits(&v);
        assert_eq!(
            u64::from_be_bytes(key[1..9].try_into().unwrap()),
            old,
            "the prefix of {s} must not have moved"
        );
    }
}

/// A decimal that underflows is the ONLY case whose prefix moved, and it
/// moved to the smallest subnormal of its sign.
#[test]
fn the_moved_prefix_is_the_smallest_subnormal_of_the_value_sign() {
    let smallest = f64::from_bits(1);
    let pos_bits = smallest.to_bits() | 0x8000_0000_0000_0000u64;
    let neg_bits = !(-smallest).to_bits();
    assert_eq!(
        u64::from_be_bytes(prefix_of(&dec("1E-2479"))[1..9].try_into().unwrap()),
        pos_bits
    );
    assert_eq!(
        u64::from_be_bytes(prefix_of(&dec("-1E-2479"))[1..9].try_into().unwrap()),
        neg_bits
    );
}

/// The corpus the lanes must agree on.
fn corpus() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "s": dec("-1E-2479") },
        doc! { "_id": 2, "s": dec("1E-2479") },
        doc! { "_id": 3, "s": dec("-9.6E-2479") },
        doc! { "_id": 4, "s": dec("9.6E-2479") },
        doc! { "_id": 5, "s": Bson::Int32(0) },
        doc! { "_id": 6, "s": Bson::Int32(-1) },
        doc! { "_id": 7, "s": Bson::Int32(1) },
        doc! { "_id": 8, "s": dec("5.00") },
        doc! { "_id": 9, "s": dec("-5.00") },
    ]
}

fn engine_with(indexed: bool) -> kryptondb_core::Engine {
    let e = kryptondb_core::Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents("d", "c", corpus()).unwrap();
    if indexed {
        e.create_index("d", "c", &doc! { "s": 1 }).unwrap();
    }
    e
}

fn ids(e: &kryptondb_core::Engine, filter: &Document) -> Vec<i32> {
    let docs = e
        .find_all_documents_in("d", "c", Some(filter), None)
        .expect("find must succeed");
    let mut out: Vec<i32> = docs.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
    out.sort_unstable();
    out
}

/// The indexed lane must answer exactly what the scan lane answers.
#[test]
fn the_index_lane_agrees_with_the_scan_lane() {
    let indexed = engine_with(true);
    let plain = engine_with(false);
    let filters = vec![
        doc! { "s": { "$lt": 0_i32 } },
        doc! { "s": { "$lte": 0_i32 } },
        doc! { "s": { "$gt": 0_i32 } },
        doc! { "s": { "$gte": 0_i32 } },
        doc! { "s": { "$ne": 0_i32 } },
        doc! { "s": 0_i32 },
        doc! { "s": { "$lt": 1_i32 } },
        doc! { "s": { "$gt": -1_i32 } },
    ];
    for f in &filters {
        assert_eq!(
            ids(&indexed, f),
            ids(&plain, f),
            "the lanes must agree on {f:?}"
        );
    }
}

/// The underflowed decimals must actually be found: the predicate that
/// used to lose them.
#[test]
fn the_underflowed_decimals_are_found() {
    let indexed = engine_with(true);
    assert_eq!(
        ids(&indexed, &doc! { "s": { "$lt": 0_i32 } }),
        vec![1, 3, 6, 9]
    );
    assert_eq!(
        ids(&indexed, &doc! { "s": { "$gt": 0_i32 } }),
        vec![2, 4, 7, 8]
    );
}
