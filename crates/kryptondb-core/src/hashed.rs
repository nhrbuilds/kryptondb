//! mongod's hashed-index key function.
//!
//! mongod keys a hashed index with `BSONElementHasher::hash64` (mongo/db/
//! hasher.cpp): an MD5 digest over a seed followed by a recursive walk of the
//! element, read back as the first 8 bytes little-endian. The walk feeds each
//! element's canonical type (mongod's `canonicalizeBSONType` table, mongo/db/
//! bsontypes.h), then either the squashed 64-bit number, the raw value region
//! (strings include their length prefix and terminator, objects recurse with
//! field names and a final EOO element), or, for strings under a collation,
//! the collator's comparison key in place of the raw string. Every numeric
//! type squashes to the same 64-bit integer (`safeNumberLongForHash`), so
//! `5`, `5.0`, `NumberLong(5)` and `NumberDecimal("5")` share one hash bucket.
//!
//! Every pinned value below was produced by a live mongod 8.3.9 via
//! `explain` index bounds on a hashed index (probe12/12b/12c, `<probe-workspace>`).

use bson::Bson;
use md5::{Digest, Md5};

use crate::dec128::{self, Dec128};

const HASH_SEED: i32 = 0;

/// mongod's canonical type for a value (bsontypes.h `canonicalizeBSONType`).
pub(crate) fn canonical_type(v: &Bson) -> i32 {
    match v {
        Bson::MinKey => -1,
        Bson::MaxKey => 127,
        Bson::Undefined => 0,
        Bson::Null => 5,
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => 10,
        Bson::String(_) | Bson::Symbol(_) => 15,
        Bson::Document(_) => 20,
        Bson::Array(_) => 25,
        Bson::Binary(_) => 30,
        Bson::ObjectId(_) => 35,
        Bson::Boolean(_) => 40,
        Bson::DateTime(_) => 45,
        Bson::Timestamp(_) => 47,
        Bson::RegularExpression(_) => 50,
        Bson::DbPointer(_) => 55,
        Bson::JavaScriptCode(_) => 60,
        Bson::JavaScriptCodeWithScope(_) => 65,
    }
}

/// `safeNumberLongForHash`: every numeric type becomes one 64-bit integer.
/// Doubles truncate toward zero; NaN becomes 0; overflow clamps to i64::MIN /
/// i64::MAX with mongod's historical special case (double 2^63 -> i64::MIN).
/// Decimals round half-to-even (`Decimal128::toLong`, bid128 rnint).
fn squash_number(v: &Bson) -> i64 {
    match v {
        Bson::Int32(n) => *n as i64,
        Bson::Int64(n) => *n,
        Bson::Double(d) => squash_double(*d),
        Bson::Decimal128(d) => squash_decimal(d),
        _ => 0,
    }
}

fn squash_double(d: f64) -> i64 {
    if d.is_nan() {
        return 0;
    }
    const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
    if d == TWO_POW_63 {
        // Historical overflow behavior, preserved by safeNumberLongForHash.
        return i64::MIN;
    }
    if d >= TWO_POW_63 {
        return i64::MAX;
    }
    if d < i64::MIN as f64 {
        return i64::MIN;
    }
    d as i64
}

fn squash_decimal(d: &bson::Decimal128) -> i64 {
    let dec = dec128::decode(d);
    if dec.nan {
        return 0;
    }
    if dec.inf {
        return if dec.neg { i64::MIN } else { i64::MAX };
    }
    // Clamp against the exact i64 bounds as decimals, like mongod's
    // isGreater/isLess against Decimal128(long long max/min).
    let max = Dec128 {
        neg: false,
        nan: false,
        inf: false,
        coeff: i64::MAX as u128,
        exp: 0,
    };
    let min = Dec128 {
        neg: true,
        nan: false,
        inf: false,
        coeff: (i64::MAX as u128) + 1, // magnitude of i64::MIN
        exp: 0,
    };
    use std::cmp::Ordering;
    match dec128::cmp_finite(&dec, &max) {
        Ordering::Greater | Ordering::Equal => return i64::MAX,
        Ordering::Less => {}
    }
    if dec128::cmp_finite(&dec, &min) == Ordering::Less {
        return i64::MIN;
    }
    // Round half-to-even to an integer within range.
    let magnitude = decimal_round_half_even(&dec);
    if dec.neg {
        -magnitude
    } else {
        magnitude
    }
}

/// Round the finite decimal's magnitude to an integer (ties to even).
fn decimal_round_half_even(d: &Dec128) -> i64 {
    if d.exp >= 0 {
        // An integer value already; the clamp above bounds it to i64::MAX.
        let mut mag = d.coeff;
        for _ in 0..d.exp {
            mag = mag.saturating_mul(10);
        }
        return mag.min(i64::MAX as u128) as i64;
    }
    let k = (-d.exp) as u32;
    if k >= 39 {
        // |value| < 0.5 for any 34-digit coefficient: rounds to zero.
        return 0;
    }
    let div = 10_u128.pow(k);
    let q = d.coeff / div;
    let r = d.coeff % div;
    let q = match r.saturating_mul(2).cmp(&div) {
        std::cmp::Ordering::Greater => q + 1,
        std::cmp::Ordering::Equal => {
            if q % 2 == 1 {
                q + 1
            } else {
                q
            }
        }
        std::cmp::Ordering::Less => q,
    };
    q.min(i64::MAX as u128) as i64
}

/// The hashed-index key of a value: mongod's `hash64`, seed 0.
pub fn hash_value(v: &Bson) -> i64 {
    let mut h = Md5::new();
    h.update(HASH_SEED.to_le_bytes());
    feed(&mut h, v, false, "");
    read_digest(h)
}

/// The hashed-index key of a string under a collation: mongod replaces the
/// raw string with the collator's comparison key before hashing
/// (`CollationIndexKey::collationAwareIndexKeyAppend`), producing an element
/// of canonical type String whose value is the sort key.
pub fn hash_collated_string(sort_key: &[u8]) -> i64 {
    let mut h = Md5::new();
    h.update(HASH_SEED.to_le_bytes());
    // Canonical type 15 (String), then the value region: length prefix,
    // key bytes, NUL terminator.
    h.update(15_i32.to_le_bytes());
    h.update(((sort_key.len() + 1) as i32).to_le_bytes());
    h.update(sort_key);
    h.update([0u8]);
    read_digest(h)
}

fn read_digest(h: Md5) -> i64 {
    let d = h.finalize();
    i64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
}

/// One step of the recursive walk. `include_name` is false only at the top
/// level; nested elements feed their field name (NUL-terminated) first.
fn feed(h: &mut Md5, v: &Bson, include_name: bool, name: &str) {
    h.update(canonical_type(v).to_le_bytes());
    if include_name {
        h.update(name.as_bytes());
        h.update([0u8]);
    }
    match v {
        // Numbers squash to one 64-bit integer, all types alike.
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => {
            h.update(squash_number(v).to_le_bytes());
        }
        Bson::String(s) | Bson::Symbol(s) => {
            // Value region: 4-byte length (including the NUL), bytes, NUL.
            h.update(((s.len() + 1) as i32).to_le_bytes());
            h.update(s.as_bytes());
            h.update([0u8]);
        }
        Bson::Document(doc) => {
            for (k, inner) in doc {
                feed(h, inner, true, k);
            }
            // The iterator's final EOO element: canonical type 0, no name,
            // no value.
            h.update(0_i32.to_le_bytes());
        }
        Bson::Array(items) => {
            for (i, inner) in items.iter().enumerate() {
                feed(h, inner, true, &i.to_string());
            }
            h.update(0_i32.to_le_bytes());
        }
        Bson::Boolean(b) => h.update([if *b { 1 } else { 0 }]),
        Bson::DateTime(dt) => h.update(dt.timestamp_millis().to_le_bytes()),
        Bson::ObjectId(oid) => h.update(oid.bytes()),
        Bson::Timestamp(ts) => {
            // The wire's 8-byte value: seconds then increment, both LE
            // (pinned against a live mongod's hashed-index bounds).
            h.update(ts.time.to_le_bytes());
            h.update(ts.increment.to_le_bytes());
        }
        Bson::Binary(bin) => {
            // Value region: 4-byte length, subtype byte, payload.
            h.update((bin.bytes.len() as i32).to_le_bytes());
            h.update([bin.subtype.into()]);
            h.update(&bin.bytes);
        }
        Bson::RegularExpression(re) => {
            h.update(re.pattern.as_bytes());
            h.update([0u8]);
            h.update(re.options.as_bytes());
            h.update([0u8]);
        }
        Bson::JavaScriptCode(code) => {
            h.update(((code.len() + 1) as i32).to_le_bytes());
            h.update(code.as_bytes());
            h.update([0u8]);
        }
        Bson::JavaScriptCodeWithScope(cws) => {
            // The code (length-prefixed, NUL included) precedes the scope
            // object, which recurses with field names and an EOO element.
            h.update(((cws.code.len() + 1) as i32).to_le_bytes());
            h.update(cws.code.as_bytes());
            h.update([0u8]);
            for (k, inner) in &cws.scope {
                feed(h, inner, true, k);
            }
            h.update(0_i32.to_le_bytes());
        }
        // The bson crate keeps DbPointer's fields private, so the raw value
        // region cannot be reconstructed here. The key is still deterministic
        // and identical on both sides of the index, so equality queries stay
        // correct within kryptondb.
        Bson::DbPointer(_) => {}
        Bson::Null | Bson::Undefined | Bson::MinKey | Bson::MaxKey => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::{doc, spec::BinarySubtype, Binary, Timestamp};

    fn h(v: Bson) -> i64 {
        hash_value(&v)
    }

    fn dec(coeff: u128, exp: i32) -> Bson {
        let d = dec128::encode(&Dec128 {
            neg: false,
            nan: false,
            inf: false,
            coeff,
            exp,
        })
        .unwrap();
        Bson::Decimal128(d)
    }

    /// Every expected value came from a live mongod 8.3.9's hashed-index
    /// explain bounds (probe12/12b/12c, `<probe-workspace>`).
    #[test]
    fn pinned_mongod_hash_vectors() {
        assert_eq!(h(Bson::Int32(5)), 4_470_791_281_878_691_347);
        assert_eq!(h(Bson::Int64(5)), 4_470_791_281_878_691_347);
        assert_eq!(h(Bson::Double(5.0)), 4_470_791_281_878_691_347);
        assert_eq!(h(dec(5, 0)), 4_470_791_281_878_691_347);
        assert_eq!(h(Bson::Int32(0)), 4_854_801_880_128_277_513);
        assert_eq!(h(Bson::Double(f64::NAN)), 4_854_801_880_128_277_513);
        assert_eq!(h(Bson::Int32(3)), -1_529_429_926_180_645_992);
        assert_eq!(h(Bson::Double(3.7)), -1_529_429_926_180_645_992);
        assert_eq!(h(Bson::Double(3.99)), -1_529_429_926_180_645_992);
        assert_eq!(h(Bson::Double(-3.7)), -8_041_831_605_014_284_334);
        assert_eq!(h(Bson::Int64(i64::MAX)), 921_523_596_458_303_250);
        assert_eq!(h(Bson::Double(1e300)), 921_523_596_458_303_250);
        assert_eq!(h(Bson::Double(f64::INFINITY)), 921_523_596_458_303_250);
        assert_eq!(h(Bson::Int64(i64::MIN)), 4_532_067_210_535_695_462);
        assert_eq!(
            h(Bson::Double(9_223_372_036_854_775_808.0)),
            4_532_067_210_535_695_462
        );
        assert_eq!(
            h(Bson::Double(-9_223_372_036_854_775_808.0)),
            4_532_067_210_535_695_462
        );
        assert_eq!(h(Bson::String("hello".into())), 5_347_277_839_332_858_538);
        assert_eq!(h(Bson::String(String::new())), 2_049_396_243_249_673_340);
        assert_eq!(h(Bson::String("ünïcode".into())), 4_246_784_142_232_943_597);
        assert_eq!(h(Bson::Null), 2_338_878_944_348_059_895);
        // Undefined carries canonical type 0 (vs null's 5), so a different
        // hash; mongod's live value was not pinned (mongosh normalizes the
        // query-side value), only its distinctness matters.
        assert_ne!(h(Bson::Undefined), h(Bson::Null));
        assert_eq!(
            h(Bson::Document(doc! { "x": Bson::Int32(1) })),
            7_474_495_253_792_072_532
        );
        assert_eq!(
            h(Bson::Document(
                doc! { "b": Bson::Document(doc! { "c": Bson::Int32(1) }) }
            )),
            -5_182_919_596_555_889_210
        );
        assert_eq!(
            h(Bson::Document(
                doc! { "b": Bson::Array(vec![Bson::Int32(1)]) }
            )),
            -1_330_683_001_441_192_421
        );
        assert_eq!(
            h(Bson::DateTime(bson::DateTime::from_millis(
                1_700_000_000_000
            ))),
            8_482_782_861_828_707_861
        );
        assert_eq!(h(Bson::Boolean(true)), 6_405_873_908_747_105_701);
        assert_eq!(h(Bson::Boolean(false)), 6_289_544_573_401_934_092);
        assert_eq!(
            h(Bson::ObjectId(
                bson::oid::ObjectId::parse_str("651234567890abcdef123456").unwrap()
            )),
            -1_029_028_243_823_764_234
        );
        assert_eq!(
            h(Bson::Binary(Binary {
                subtype: BinarySubtype::Generic,
                bytes: vec![0, 0, 0],
            })),
            -6_346_069_502_789_013_185
        );
        assert_eq!(h(Bson::MinKey), 7_961_148_599_568_647_290);
        assert_eq!(h(Bson::MaxKey), 5_504_842_513_779_440_750);
        assert_eq!(
            h(Bson::Timestamp(Timestamp {
                time: 2,
                increment: 1,
            })),
            6_130_793_394_493_442_031
        );
        assert_eq!(
            h(Bson::JavaScriptCode("return 1".into())),
            -5_317_272_875_782_092_607
        );
    }

    #[test]
    fn decimal_squash_rounds_half_even() {
        // NumberDecimal("5.5") hashes as 6, NumberDecimal("5") as 5
        // (mongod: bid128 rnint, ties to even).
        assert_eq!(h(dec(55, -1)), h(Bson::Int32(6)));
        assert_eq!(h(dec(65, -1)), h(Bson::Int32(6)));
        assert_eq!(h(dec(54, -1)), h(Bson::Int32(5)));
        assert_eq!(h(dec(5, 0)), h(Bson::Int32(5)));
    }
}
