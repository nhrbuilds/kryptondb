//! The key a hashed index gives a value.
//!
//! # The key
//!
//! The key is the first eight bytes of an MD5 digest, read little-endian,
//! over a four-byte seed of zero and the value's *canonical form*. The
//! canonical form is the number of the value's region, then the region
//! itself; a value that sits inside a container also carries its name
//! (NUL-terminated) between the two.
//!
//! # The regions
//!
//! Values are partitioned into regions, and the number of a region is what a
//! value leads with ([`REGION_NUMBERS`]). Two facts fall out of that:
//!
//! * **every number is one region.** A number's region is a single 64-bit
//!   integer, so `5`, `5.0`, `NumberLong(5)` and `NumberDecimal("5")` share
//!   one key. A double truncates toward zero and a NaN is zero; a decimal
//!   rounds to the nearest integer with ties to even.
//! * **a string and a symbol are one region.** Their region is the length
//!   (the NUL counted in), the bytes and the NUL.
//!
//! A document writes each field as an element and ends with the number of
//! "no value", which is zero; an array writes its elements under their
//! indices as names; a code-with-scope value writes its code as *text with no
//! length prefix* — a plain code carries one, this one does not — then its
//! scope's fields, then the number of "no value"; a timestamp writes its
//! increment and then its time.
//!
//! # How the regions were recovered
//!
//! Every number in [`REGION_NUMBERS`] was recovered from a running server by
//! `scripts/probes/hashed/recover_canonical_types.py`, which builds one value of
//! each type, asks the server for its key by two independent routes
//! (`$toHashedIndexKey` and the bounds of a hashed index over the value), and
//! searches the four-byte number that reproduces that key. The layouts of the
//! regions were recovered the same way, by trying the shapes the answers
//! leave open and keeping the one that reproduces the key — for a
//! code-with-scope value the length prefix a plain code carries is what
//! decides it: with the prefix the key is wrong, without it the key is the
//! server's.
//!
//! `scripts/probes/hashed/check_canonical_types.py` reads this file's
//! table back out and compares it with the server,
//! `scripts/probes/hashed/probe_hash_types.py` asks for a key of every
//! type, and `scripts/probes/hashed/probe_hash_parity.py` asks both
//! servers for the key of sixty-six values of every shape and compares the
//! answers, which is what settled the four regions whose first shapes were
//! wrong.
use bson::Bson;
use md5::{Digest, Md5};

use crate::dec128::{self, Dec128};

/// The seed the key hashes with.
const HASH_SEED: i32 = 0;

/// The regions a value's payload can live in.
///
/// The variants are named for what the region holds, not for the BSON type
/// that reaches it: several BSON types share a region, which is exactly why
/// they share a key.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Region {
    MinKey,
    MaxKey,
    Undefined,
    Null,
    /// Every numeric type: one 64-bit integer.
    Number,
    /// A string and a symbol: length, bytes, NUL.
    Text,
    Object,
    Array,
    Binary,
    ObjectId,
    Bool,
    Date,
    Timestamp,
    Regex,
    DbPointer,
    Code,
    /// A code with a scope: text with no length, the scope's fields, the
    /// number of "no value".
    CodeWithScope,
}

/// The number each region leads a canonical form with, in [`Region`]'s order.
///
/// Every number here was recovered from the server (see the module docs); the
/// order is the enum's order, so the table is one number per region.
const REGION_NUMBERS: [i32; 17] = [
    -1,  // MinKey
    127, // MaxKey
    0,   // Undefined
    5,   // Null
    10,  // Number
    15,  // Text
    20,  // Object
    25,  // Array
    30,  // Binary
    35,  // ObjectId
    40,  // Bool
    45,  // Date
    47,  // Timestamp
    50,  // Regex
    55,  // DbPointer
    60,  // Code
    65,  // CodeWithScope
];

impl Region {
    /// The region a value belongs to.
    fn of(v: &Bson) -> Region {
        match v {
            Bson::MinKey => Region::MinKey,
            Bson::MaxKey => Region::MaxKey,
            Bson::Undefined => Region::Undefined,
            Bson::Null => Region::Null,
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => {
                Region::Number
            }
            Bson::String(_) | Bson::Symbol(_) => Region::Text,
            Bson::Document(_) => Region::Object,
            Bson::Array(_) => Region::Array,
            Bson::Binary(_) => Region::Binary,
            Bson::ObjectId(_) => Region::ObjectId,
            Bson::Boolean(_) => Region::Bool,
            Bson::DateTime(_) => Region::Date,
            Bson::Timestamp(_) => Region::Timestamp,
            Bson::RegularExpression(_) => Region::Regex,
            Bson::DbPointer(_) => Region::DbPointer,
            Bson::JavaScriptCode(_) => Region::Code,
            Bson::JavaScriptCodeWithScope(_) => Region::CodeWithScope,
        }
    }

    /// The number the region leads a canonical form with.
    fn number(self) -> i32 {
        REGION_NUMBERS[self as usize]
    }
}

/// The canonical type of a value: the number of its region.
pub(crate) fn canonical_type(v: &Bson) -> i32 {
    Region::of(v).number()
}

/// The key a hashed index gives a value.
pub fn hash_value(v: &Bson) -> i64 {
    let mut writer = Canonical::new();
    writer.element(v, None);
    writer.finish()
}

/// The key a hashed index gives a string under a collation.
///
/// The collator's comparison key replaces the raw string before the hash is
/// taken, so the key is the one of a text region whose bytes are the sort key.
pub fn hash_collated_string(sort_key: &[u8]) -> i64 {
    let mut writer = Canonical::new();
    writer.digest.update(Region::Text.number().to_le_bytes());
    writer.text_region(sort_key);
    writer.finish()
}

/// The canonical form of a value, written into a digest.
struct Canonical {
    digest: Md5,
}

impl Canonical {
    /// A writer seeded the way the key seeds it.
    fn new() -> Self {
        let mut digest = Md5::new();
        digest.update(HASH_SEED.to_le_bytes());
        Canonical { digest }
    }

    /// Write one element: its region's number, its name when it has one, and
    /// its region.
    fn element(&mut self, v: &Bson, name: Option<&str>) {
        self.digest.update(Region::of(v).number().to_le_bytes());
        if let Some(name) = name {
            self.digest.update(name.as_bytes());
            self.digest.update([0u8]);
        }
        self.region(v);
    }

    /// Write the region of a value.
    fn region(&mut self, v: &Bson) {
        match v {
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => {
                self.digest.update(squashed(v).to_le_bytes());
            }
            Bson::String(s) | Bson::Symbol(s) => self.text_region(s.as_bytes()),
            Bson::Document(doc) => self.fields(doc),
            Bson::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    self.element(item, Some(&index.to_string()));
                }
                self.ending();
            }
            Bson::Boolean(b) => self.digest.update([u8::from(*b)]),
            Bson::DateTime(when) => self.digest.update(when.timestamp_millis().to_le_bytes()),
            Bson::ObjectId(oid) => self.digest.update(oid.bytes()),
            // The increment first, then the time: the two halves as the
            // server writes them.
            Bson::Timestamp(ts) => {
                self.digest.update(ts.increment.to_le_bytes());
                self.digest.update(ts.time.to_le_bytes());
            }
            Bson::Binary(bin) => self.binary(bin),
            Bson::RegularExpression(re) => {
                self.digest.update(re.pattern.as_bytes());
                self.digest.update([0u8]);
                self.digest.update(re.options.as_bytes());
                self.digest.update([0u8]);
            }
            Bson::JavaScriptCode(code) => self.text_region(code.as_bytes()),
            // A code with a scope writes its code as text WITHOUT the length
            // a plain code carries, then the scope's fields, then the ending.
            Bson::JavaScriptCodeWithScope(cws) => {
                self.digest.update(cws.code.as_bytes());
                self.digest.update([0u8]);
                self.fields(&cws.scope);
            }
            // The bson crate keeps DbPointer's fields private, so the raw
            // value region cannot be reconstructed here. The key is still
            // deterministic and identical on both sides of the index, so
            // equality queries stay correct within kryptondb.
            Bson::DbPointer(_) => {}
            Bson::Null | Bson::Undefined | Bson::MinKey | Bson::MaxKey => {}
        }
    }

    /// A container's fields, then the number of "no value".
    fn fields(&mut self, doc: &bson::Document) {
        for (name, inner) in doc {
            self.element(inner, Some(name));
        }
        self.ending();
    }

    /// A text region: the length (the NUL counted in), the bytes and the NUL.
    fn text_region(&mut self, bytes: &[u8]) {
        let length = (bytes.len() + 1) as i32;
        self.digest.update(length.to_le_bytes());
        self.digest.update(bytes);
        self.digest.update([0u8]);
    }

    /// A binary region: its length, its subtype and its payload.
    ///
    /// The old format (subtype 2) carries its own length inside the payload,
    /// and the region is the *rewritten* value: a length that counts that
    /// inner length too, the subtype, the inner length and the payload.
    fn binary(&mut self, bin: &bson::Binary) {
        let payload = bin.bytes.as_slice();
        let old_format = u8::from(bin.subtype) == 2;
        let outer = if old_format {
            payload.len() as i32 + 4
        } else {
            payload.len() as i32
        };
        self.digest.update(outer.to_le_bytes());
        self.digest.update([u8::from(bin.subtype)]);
        if old_format {
            self.digest.update((payload.len() as i32).to_le_bytes());
        }
        self.digest.update(payload);
    }

    /// The number of "no value", which ends a container's region.
    fn ending(&mut self) {
        self.digest.update(0_i32.to_le_bytes());
    }

    /// The key: the first eight bytes of the digest, read little-endian.
    fn finish(self) -> i64 {
        let digest = self.digest.finalize();
        let mut head = [0u8; 8];
        head.copy_from_slice(&digest[..8]);
        i64::from_le_bytes(head)
    }
}

/// The bound a number's region clamps to, by sign: an integer's magnitude is
/// never wider than this.
const LONGEST_POSITIVE: u128 = i64::MAX as u128;
/// The magnitude of the smallest 64-bit integer, one wider than the largest.
const LONGEST_NEGATIVE: u128 = i64::MAX as u128 + 1;

/// Every numeric value as the one 64-bit integer its region holds.
fn squashed(v: &Bson) -> i64 {
    match v {
        Bson::Int32(i) => i64::from(*i),
        Bson::Int64(i) => *i,
        Bson::Double(d) => truncated(*d),
        Bson::Decimal128(d) => rounded(&dec128::decode(d)),
        _ => 0,
    }
}

/// A double as an integer: truncated toward zero, a NaN as zero, and an
/// out-of-range value clamped.
///
/// The one odd corner is a double of exactly 2^63: it reads as the *smallest*
/// integer rather than the largest, which is the server's own answer for it.
fn truncated(d: f64) -> i64 {
    const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
    if d.is_nan() {
        return 0;
    }
    if d >= TWO_POW_63 {
        return if d == TWO_POW_63 { i64::MIN } else { i64::MAX };
    }
    if d < i64::MIN as f64 {
        return i64::MIN;
    }
    d.trunc() as i64
}

/// A decimal as an integer: its magnitude rounded to the nearest integer with
/// ties to even, clamped to the bound its sign allows.
fn rounded(d: &Dec128) -> i64 {
    if d.nan {
        return 0;
    }
    if d.inf {
        return if d.neg { i64::MIN } else { i64::MAX };
    }
    let bound = if d.neg {
        LONGEST_NEGATIVE
    } else {
        LONGEST_POSITIVE
    };
    let Some(magnitude) = integral_magnitude(d) else {
        return if d.neg { i64::MIN } else { i64::MAX };
    };
    let magnitude = magnitude.min(bound);
    if !d.neg {
        return magnitude as i64;
    }
    if magnitude == LONGEST_NEGATIVE {
        // The one magnitude whose negation does not fit a positive integer.
        i64::MIN
    } else {
        -(magnitude as i64)
    }
}

/// The magnitude of a finite decimal, rounded to an integer (ties to even),
/// or `None` when it is too wide for the bounds to matter.
fn integral_magnitude(d: &Dec128) -> Option<u128> {
    let places = d.exp as i64;
    if places >= 0 {
        // Already an integer: `coeff × 10^exp`. Ten to the eighteenth is the
        // widest power that can still matter, and anything wider cannot fit.
        if places > 38 {
            return None;
        }
        let ten = 10u128.checked_pow(places as u32)?;
        return d.coeff.checked_mul(ten);
    }
    let dropped = -places;
    if dropped > 38 {
        // A 34-digit coefficient cannot reach a half at this distance.
        return Some(0);
    }
    let scale = 10u128.pow(dropped as u32);
    let whole = d.coeff / scale;
    let rest = d.coeff % scale;
    let twice = rest.saturating_mul(2);
    let round_up = twice > scale || (twice == scale && whole % 2 == 1);
    Some(if round_up { whole + 1 } else { whole })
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

    fn dec_text(text: &str) -> Bson {
        Bson::Decimal128(text.parse::<bson::Decimal128>().unwrap())
    }

    /// The vectors a live mongod answers for one value of every type
    /// (`scripts/probes/hashed/probe_hash.py`).
    #[test]
    fn pinned_mongod_hash_vectors() {
        assert_eq!(h(Bson::Int32(5)), 4_470_791_281_878_691_347);
        assert_eq!(h(Bson::Int64(5)), 4_470_791_281_878_691_347);
        assert_eq!(h(Bson::Double(5.0)), 4_470_791_281_878_691_347);
        assert_eq!(h(dec_text("5")), 4_470_791_281_878_691_347);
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
        // hash; the server's own value was not pinned (the driver normalises
        // the query-side value), only its distinctness matters.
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
            h(Bson::JavaScriptCode("return 1".into())),
            -5_317_272_875_782_092_607
        );
    }

    /// The shapes that are not obvious: the timestamp's two halves, the old
    /// binary format, a code with a scope, and the exact bound of the
    /// integer region. Every answer is a live mongod 9.0.9's.
    #[test]
    fn the_awkward_regions_are_mongods() {
        // A timestamp writes its increment before its time, so the two
        // timestamps are each other's key when their halves are swapped.
        assert_eq!(
            h(Bson::Timestamp(Timestamp {
                time: 2,
                increment: 1,
            })),
            -8_313_985_132_411_121_285
        );
        assert_eq!(
            h(Bson::Timestamp(Timestamp {
                time: 1,
                increment: 2,
            })),
            6_130_793_394_493_442_031
        );
        // The old binary format is hashed as the value it is rewritten to:
        // the payload's own length is part of the region.
        assert_eq!(
            h(Bson::Binary(Binary {
                subtype: BinarySubtype::BinaryOld,
                bytes: b"abc".to_vec(),
            })),
            9_201_357_337_759_527_400
        );
        // A code with a scope writes its code without the length prefix a
        // plain code carries.
        assert_eq!(
            h(Bson::JavaScriptCodeWithScope(
                bson::JavaScriptCodeWithScope {
                    code: "function(){}".into(),
                    scope: doc! { "a": Bson::Int32(1) },
                }
            )),
            -6_813_310_978_840_255_932
        );
        // The bound of the integer region: the largest and the smallest
        // 64-bit integers are both integers, and the smallest one is the one
        // magnitude that does not fit a positive integer.
        assert_eq!(h(dec_text("9223372036854775807")), 921_523_596_458_303_250);
        assert_eq!(
            h(dec_text("-9223372036854775808")),
            4_532_067_210_535_695_462
        );
        assert_eq!(
            h(dec_text("-9223372036854775808.4")),
            4_532_067_210_535_695_462
        );
        assert_eq!(
            h(dec_text("-9223372036854775808.5")),
            4_532_067_210_535_695_462
        );
        assert_eq!(h(dec_text("1E+4000")), 921_523_596_458_303_250);
        assert_eq!(h(dec_text("-1E+4000")), 4_532_067_210_535_695_462);
        assert_eq!(h(dec_text("NaN")), 4_854_801_880_128_277_513);
        assert_eq!(h(dec_text("Infinity")), 921_523_596_458_303_250);
        assert_eq!(h(dec_text("-Infinity")), 4_532_067_210_535_695_462);
    }

    /// The vectors the probes added.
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
        // NumberDecimal("5.5") hashes as 6, NumberDecimal("6.5") as 6 (ties
        // to even), NumberDecimal("5.4") as 5 — the server's answers.
        assert_eq!(h(dec(55, -1)), h(Bson::Int32(6)));
        assert_eq!(h(dec(65, -1)), h(Bson::Int32(6)));
        assert_eq!(h(dec(54, -1)), h(Bson::Int32(5)));
        assert_eq!(h(dec(5, 0)), h(Bson::Int32(5)));
    }
}
