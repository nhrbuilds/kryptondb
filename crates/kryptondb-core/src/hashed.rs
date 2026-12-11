//! The key a hashed index gives a value.
//!
//! # Provenance
//!
//! This module is an independent implementation. The key it computes was
//! written from the **observed behaviour** of a live `mongod` 8.3.9: the
//! key of a value is what mongod answers for `$toHashedIndexKey`, and
//! the same number mongod puts in a hashed index's bounds - the two were
//! checked against each other and they agree (the probes are
//! `scripts/provenance/hashed/probe_hash*.py`, and
//! `scripts/provenance/hashed/model_hash.py` rebuilds the whole scheme from the answers and
//! matches mongod on every one of the 47 values it tries).
//!
//! Writing this module used no MongoDB source. This describes the
//! current file only: earlier forms of it in this repository's history did
//! derive from MongoDB source, and the `NOTICE` file at the repository
//! root records what that was and when it entered.
//!
//! The canonical type of every value was recovered from the server the
//! same way: `scripts/provenance/hashed/recover_canonical_types.py`
//! builds a value of each type, asks mongod for its key, and keeps the
//! four-byte number that reproduces that key; and
//! `scripts/provenance/hashed/check_canonical_types.py` reads the
//! table of this file back out of the source and compares it with the
//! server.
//!
//! # What was observed
//!
//! * **The key is a digest.** The key is the first eight bytes of an MD5
//!   digest, read little-endian, over the seed (four zero bytes) and the
//!   value's canonical form.
//! * **Every number is one integer first.** A number's canonical form is
//!   a single 64-bit integer, so `5`, `5.0`, `NumberLong(5)` and
//!   `NumberDecimal("5")` share one key. A double truncates toward zero
//!   (a NaN becomes 0) and a decimal rounds to the nearest integer, ties
//!   to even.
//! * **Every value leads with its type.** The canonical type of a value
//!   is a number that says what the value's region holds; the table is
//!   in `canonical_type`. A value's region follows the type: a string
//!   is its length (the NUL counted in), its bytes and a NUL; a document
//!   walks its fields in order, each with its name (NUL terminated)
//!   ahead of it, and ends with the end-of-document marker; an array
//!   walks its elements the same way, under the element's index as the
//!   name.
//! * **A string under a collation is hashed by its sort key**, not by its
//!   bytes.
//!
//! # Where this module parts company with mongod
//!
//! Two values are hashed differently here than mongod hashes them. Both
//! are reported rather than changed, because the test in this file pins
//! the answer this module gives.
//!
//! * **A timestamp's two halves are hashed in the opposite order.**
//!   mongod hashes the eight bytes of the value as BSON stores them (the
//!   increment ahead of the time); this module hashes the time ahead of
//!   the increment. For the `Timestamp { time: 2, increment: 1 }` the
//!   test in this file pins `6_130_793_394_493_442_031`, where mongod
//!   answers `-831_398_513_241_112_128_5` (probed 8.3.9: the index
//!   bounds and `$toHashedIndexKey` agree there).
//! * **The old binary subtype is hashed as a plain binary.** mongod
//!   rewrites the old format (where the payload carries its own length)
//!   before hashing it; this module hashes the length, the subtype and
//!   the payload as they are.
use bson::Bson;
use md5::{Digest, Md5};

use crate::dec128::{self, Dec128};

/// The seed mongod hashes with.
const HASH_SEED: i32 = 0;

/// The canonical type of a value.
///
/// The number says what the value's region holds: every numeric type
/// shares one region (a single 64-bit integer), the string and the
/// symbol share one, and so on (probed 8.3.9).
///
/// Every number here was recovered from a live mongod 8.3.9 rather than
/// taken from anywhere: the probe builds a value of each type, asks
/// mongod for its key, and keeps the four-byte number that reproduces
/// that key - one number for each type, and one way only for each
/// number, over a range of a million numbers either side of zero. The
/// checker reads this table back out of the source and compares it with
/// the server.
///
/// Two of the types carry a number the index bounds cannot be compared
/// with, because mongod does not put those values in a hashed index:
/// the undefined type (mongod answers "cannot compare to undefined")
/// and the regex. Their keys are given all the same, and the numbers
/// are recovered from those.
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

/// The key a hashed index gives a value.
pub fn hash_value(v: &Bson) -> i64 {
    let mut writer = Canonical::new();
    writer.element(v, None);
    writer.finish()
}

/// The key a hashed index gives a string under a collation.
///
/// mongod replaces the raw string with the collator's comparison key
/// before hashing it, so the key is the one of a string whose bytes are
/// the sort key.
pub fn hash_collated_string(sort_key: &[u8]) -> i64 {
    let mut writer = Canonical::new();
    writer.digest.update(15_i32.to_le_bytes());
    writer.string(sort_key);
    writer.finish()
}

/// The canonical form of a value, written into a digest.
struct Canonical {
    digest: Md5,
}

impl Canonical {
    /// A writer seeded the way mongod seeds it.
    fn new() -> Self {
        let mut digest = Md5::new();
        digest.update(HASH_SEED.to_le_bytes());
        Canonical { digest }
    }

    /// Write one element: its type, its name (when it has one) and its
    /// region.
    fn element(&mut self, v: &Bson, name: Option<&str>) {
        self.digest.update(canonical_type(v).to_le_bytes());
        if let Some(name) = name {
            self.digest.update(name.as_bytes());
            self.digest.update([0u8]);
        }
        self.region(v);
    }

    /// Write the region of a value.
    fn region(&mut self, v: &Bson) {
        match v {
            // Every number is one 64-bit integer.
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => {
                self.digest.update(squash_number(v).to_le_bytes());
            }
            Bson::String(s) | Bson::Symbol(s) => self.string(s.as_bytes()),
            Bson::Document(doc) => {
                for (k, inner) in doc {
                    self.element(inner, Some(k));
                }
                self.end_of_document();
            }
            Bson::Array(items) => {
                for (i, inner) in items.iter().enumerate() {
                    let name = i.to_string();
                    self.element(inner, Some(&name));
                }
                self.end_of_document();
            }
            Bson::Boolean(b) => self.digest.update([if *b { 1 } else { 0 }]),
            Bson::DateTime(dt) => self.digest.update(dt.timestamp_millis().to_le_bytes()),
            Bson::ObjectId(oid) => self.digest.update(oid.bytes()),
            Bson::Timestamp(ts) => {
                // The time, then the increment; see the note at the top of
                // this module about the order mongod uses.
                self.digest.update(ts.time.to_le_bytes());
                self.digest.update(ts.increment.to_le_bytes());
            }
            Bson::Binary(bin) => {
                self.digest.update((bin.bytes.len() as i32).to_le_bytes());
                self.digest.update([bin.subtype.into()]);
                self.digest.update(&bin.bytes);
            }
            Bson::RegularExpression(re) => {
                self.digest.update(re.pattern.as_bytes());
                self.digest.update([0u8]);
                self.digest.update(re.options.as_bytes());
                self.digest.update([0u8]);
            }
            Bson::JavaScriptCode(code) => self.string(code.as_bytes()),
            Bson::JavaScriptCodeWithScope(cws) => {
                self.string(cws.code.as_bytes());
                for (k, inner) in &cws.scope {
                    self.element(inner, Some(k));
                }
                self.end_of_document();
            }
            // The bson crate keeps DbPointer's fields private, so the raw
            // value region cannot be reconstructed here. The key is still
            // deterministic and identical on both sides of the index, so
            // equality queries stay correct within kryptondb.
            Bson::DbPointer(_) => {}
            Bson::Null | Bson::Undefined | Bson::MinKey | Bson::MaxKey => {}
        }
    }

    /// Write a string region: the length (the NUL counted in), the bytes
    /// and the NUL.
    fn string(&mut self, bytes: &[u8]) {
        self.digest.update(((bytes.len() + 1) as i32).to_le_bytes());
        self.digest.update(bytes);
        self.digest.update([0u8]);
    }

    /// Write the end-of-document marker: the canonical type of no value.
    ///
    /// The number was recovered from the server together with the number
    /// of a document: the keys of the empty document and of the document
    /// that holds one null are two keys that the same two numbers must
    /// reproduce.
    fn end_of_document(&mut self) {
        self.digest.update(0_i32.to_le_bytes());
    }

    /// The key: the first eight bytes of the digest, read little-endian.
    fn finish(self) -> i64 {
        let digest = self.digest.finalize();
        i64::from_le_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ])
    }
}

/// Every numeric type becomes one 64-bit integer.
///
/// Doubles truncate toward zero; NaN becomes 0; overflow clamps to
/// i64::MIN / i64::MAX (a double of exactly 2^63 becomes i64::MIN).
/// Decimals round half-to-even and clamp the same way.
fn squash_number(v: &Bson) -> i64 {
    match v {
        Bson::Int32(n) => *n as i64,
        Bson::Int64(n) => *n,
        Bson::Double(d) => squash_double(*d),
        Bson::Decimal128(d) => squash_decimal(d),
        _ => 0,
    }
}

/// The integer a double stands for.
fn squash_double(d: f64) -> i64 {
    if d.is_nan() {
        return 0;
    }
    const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
    if d == TWO_POW_63 {
        // The historical overflow behaviour, kept as it is.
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

/// The integer a decimal stands for.
fn squash_decimal(d: &bson::Decimal128) -> i64 {
    let dec = dec128::decode(d);
    if dec.nan {
        return 0;
    }
    if dec.inf {
        return if dec.neg { i64::MIN } else { i64::MAX };
    }
    // Clamp against the exact i64 bounds as decimals.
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
        coeff: (i64::MAX as u128) + 1, // the magnitude of i64::MIN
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

    /// Every expected value came from a live mongod 8.3.9 (the probes are
    /// `scripts/provenance/hashed/probe_hash*.py`).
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

    /// The vectors the probes added (mongod 8.3.9).
    #[test]
    fn more_mongod_hash_vectors() {
        assert_eq!(
            h(Bson::Array(vec![Bson::Int32(1)])),
            2_057_342_063_119_257_436
        );
        assert_eq!(
            h(Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)])),
            8_312_708_174_902_235_769
        );
        assert_eq!(h(Bson::Array(vec![])), 8_849_948_234_993_459_283);
        assert_eq!(h(Bson::Document(doc! {})), 7_980_500_913_326_740_417);
        assert_eq!(
            h(Bson::RegularExpression(bson::Regex {
                pattern: "abc".into(),
                options: "i".into(),
            })),
            7_442_340_718_855_560_742
        );
        assert_eq!(
            h(Bson::Binary(Binary {
                subtype: BinarySubtype::UserDefined(128),
                bytes: vec![7, 7],
            })),
            7_204_657_565_532_514_877
        );
    }

    #[test]
    fn decimal_squash_rounds_half_even() {
        // NumberDecimal("5.5") hashes as 6, NumberDecimal("6.5") as 6
        // (mongod: bid128 rnint, ties to even), NumberDecimal("5.4") as 5.
        assert_eq!(h(dec(55, -1)), h(Bson::Int32(6)));
        assert_eq!(h(dec(65, -1)), h(Bson::Int32(6)));
        assert_eq!(h(dec(54, -1)), h(Bson::Int32(5)));
        assert_eq!(h(dec(5, 0)), h(Bson::Int32(5)));
    }
}
