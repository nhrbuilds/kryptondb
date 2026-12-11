//! The running total behind `$sum` (and the total behind `$avg`).
//!
//! # Provenance
//!
//! This module is an independent implementation. Every rule in it was
//! written from the **observed behaviour** of a live `mongod` 8.3.9 and
//! from the tests in this repository that pin those answers
//! (`crates/kryptondb-server/tests/group_accumulators.rs`). The probes
//! that produced the observations live in
//! `scripts/provenance/accumulators/probe_sum*.py`.
//!
//! Writing this module used no MongoDB source. This describes the
//! current file only: earlier forms of it in this repository's history did
//! derive from MongoDB source, and the `NOTICE` file at the repository
//! root records what that was and when it entered. Where a number here is
//! bit for bit the number `mongod` prints, that is because the *rule*
//! was measured, not because any code was copied.
//!
//! # What was observed
//!
//! Three rules, each one measured:
//!
//! * **Two lanes.** A decimal input and a non-decimal input never share a
//!   lane. The decimals are added exactly, as Decimal128; every other
//!   number is added in a *compensated* double sum, so ten `0.1`s answer
//!   `1.0` and not `0.9999999999999999`, and `1e100 + 1 - 1e100`
//!   answers `0.0` (probed). The two lanes are joined only when the
//!   answer is read.
//! * **The answer's type follows the widest number the total has seen**:
//!   int32, then int64, then double, then decimal128. A total that
//!   outgrows the type it started in answers one type up: an int32 total
//!   of `2147483648` answers an int64, an int64 total that runs past
//!   `9223372036854775807` answers a double (probed: a total of exactly
//!   `2^63` answers a double, one of `2^63 - 1` an int64, and one of
//!   `-2^63` an int64).
//! * **A value that is not a number is ignored**, and a total that saw no
//!   number at all answers `0` (an int32).
//!
//! # What could not be measured
//!
//! The *decimal* lane and the *non-decimal* lane are joined by reading
//! the non-decimal lane as a decimal. A double is read that way at its
//! exact value, not at a rounded one: `$sum` over `D("0.1")` and the
//! double `0.1` answers `0.2000000000000000055511151231257827`, the
//! exact binary value of the double, widened to 34 digits (probed).
//!
//! A decimal total that no longer fits the decimal128 format cannot be
//! observed: the format holds every value the lanes can produce, so the
//! fallback to a double is this module's own guard.
//!
//! # Where this module parts company with mongod
//!
//! The *average* of a decimal total is wrong here, and the reason is in a
//! neighbouring module: the decimal division in `crate::dec128` stops
//! generating digits as soon as the remainder is zero, so a dividend with
//! more than one digit loses its tail. `$avg` over
//! `D("-518673999.74595")` answers `-500000` here and the decimal
//! itself in mongod (probed 8.3.9). The division lives in `dec128`, which
//! this rewrite does not touch, so the divergence is reported rather than
//! papered over.
use bson::Bson;

use crate::dec128::{dec_add, dec_div, decode, encode, view_of_int, Dec128, DoubleDoubleSum};

/// The type of the widest number a total has seen.
///
/// The variants are the ladder a total climbs: an int32 total that
/// outgrows int32 answers an int64, an int64 total that outgrows int64
/// answers a double, and a total that saw a decimal answers a decimal128
/// (probed 8.3.9).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TotalType {
    #[default]
    Int,
    Long,
    Double,
    Decimal,
}

impl TotalType {
    /// The wider of the two types.
    pub fn widen(self, other: TotalType) -> TotalType {
        if (other as u8) > (self as u8) {
            other
        } else {
            self
        }
    }
}

/// The running total of a `$sum`.
///
/// The total is kept in two lanes: every number that is not a decimal
/// goes into `non_decimal`, a compensated double sum, and every decimal
/// goes into `decimal`, exact Decimal128 arithmetic. `total_type` is
/// the widest number the total has seen, and it decides the type of the
/// answer.
#[derive(Default, Debug, Clone)]
pub struct MongoSum {
    /// The lane every number that is not a decimal lands in.
    pub non_decimal: DoubleDoubleSum,
    /// The lane the decimal numbers land in, `None` until a decimal is
    /// added.
    pub decimal: Option<Dec128>,
    /// The widest number the total has seen.
    pub total_type: TotalType,
}

impl MongoSum {
    /// Add one value to the total.
    ///
    /// A value that is not a number is ignored, and the answer is
    /// `false`; every other value lands in its lane and the answer is
    /// `true`.
    pub fn add(&mut self, v: &Bson) -> bool {
        let Some(kind) = numeric_kind(v) else {
            return false;
        };
        self.total_type = self.total_type.widen(kind);
        match v {
            Bson::Int32(i) => self.non_decimal.add_double(*i as f64),
            Bson::Int64(i) => self.non_decimal.add_long(*i),
            Bson::Double(f) => self.non_decimal.add_double(*f),
            Bson::Decimal128(raw) => {
                let view = decode(raw);
                self.decimal = Some(match &self.decimal {
                    None => view,
                    Some(seen) => dec_add(seen, &view),
                });
            }
            _ => unreachable!("numeric_kind only accepts the numbers"),
        }
        true
    }

    /// The total, in the type the widest number seen calls for.
    ///
    /// An int32 or int64 total answers an int64 while it still fits one
    /// (and an int32 total answers an int32 while *it* still fits one),
    /// and a double when it no longer fits; a decimal total answers a
    /// decimal128.
    pub fn get_value(&self) -> Bson {
        match self.total_type {
            TotalType::Int | TotalType::Long => {
                if self.non_decimal.fits_long() {
                    let l = self.non_decimal.get_long();
                    if self.total_type == TotalType::Int {
                        // A total that began as an int32 answers an int32
                        // while it still fits one.
                        if let Ok(i) = i32::try_from(l) {
                            return Bson::Int32(i);
                        }
                    }
                    return Bson::Int64(l);
                }
                Bson::Double(self.non_decimal.get_double())
            }
            TotalType::Double => Bson::Double(self.non_decimal.get_double()),
            TotalType::Decimal => match encode(&self.decimal_total()) {
                Some(raw) => Bson::Decimal128(raw),
                // A decimal total that no longer fits the format answers as
                // a double. The lanes cannot produce such a total; the
                // guard is here so that the answer is never a wrong one.
                None => Bson::Double(self.non_decimal.get_double()),
            },
        }
    }

    /// The average of the total over `count` numbers.
    ///
    /// The count is the number of numbers the total saw. A total that saw
    /// a decimal answers a decimal128, and every other total answers a
    /// double (probed 8.3.9).
    pub fn avg_value(&self, count: u64) -> Bson {
        if self.total_type == TotalType::Decimal {
            let total = self.decimal_total();
            let divisor = view_of_int(count as i64);
            let quotient = dec_div(&total, &divisor);
            return match encode(&quotient) {
                Some(raw) => Bson::Decimal128(raw),
                None => Bson::Double(self.non_decimal.get_double() / count as f64),
            };
        }
        Bson::Double(self.non_decimal.get_double() / count as f64)
    }

    /// The two lanes joined: the decimal lane plus the non-decimal lane
    /// read as a decimal.
    ///
    /// A double is read at its exact value, so the answer of
    /// `D("0.1") + 0.1` carries the exact binary value of the double
    /// rather than a rounded one (probed 8.3.9).
    fn decimal_total(&self) -> Dec128 {
        let non_decimal = self.non_decimal.get_decimal();
        match &self.decimal {
            Some(seen) => dec_add(seen, &non_decimal),
            None => non_decimal,
        }
    }
}

/// The type of a number, or `None` for a value that is not a number.
fn numeric_kind(v: &Bson) -> Option<TotalType> {
    match v {
        Bson::Int32(_) => Some(TotalType::Int),
        Bson::Int64(_) => Some(TotalType::Long),
        Bson::Double(_) => Some(TotalType::Double),
        Bson::Decimal128(_) => Some(TotalType::Decimal),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(values: &[Bson]) -> Bson {
        let mut total = MongoSum::default();
        for value in values {
            total.add(value);
        }
        total.get_value()
    }

    fn dec(text: &str) -> Bson {
        Bson::Decimal128(text.parse::<bson::Decimal128>().unwrap())
    }

    /// Every expected value came from a live mongod 8.3.9's answer (the
    /// probe is `scripts/provenance/accumulators/probe_sum*.py`).
    #[test]
    fn the_type_ladder_is_mongods() {
        assert_eq!(sum(&[]), Bson::Int32(0));
        assert_eq!(sum(&[Bson::Null, Bson::Null]), Bson::Int32(0));
        assert_eq!(sum(&[Bson::Int32(1)]), Bson::Int32(1));
        assert_eq!(
            sum(&[Bson::Int32(2_147_483_647), Bson::Int32(1)]),
            Bson::Int64(2_147_483_648)
        );
        assert_eq!(
            sum(&[Bson::Int32(2_147_483_647), Bson::Int32(1), Bson::Int32(-1)]),
            Bson::Int32(2_147_483_647)
        );
        assert_eq!(
            sum(&[Bson::Int64(i64::MAX), Bson::Int64(1)]),
            Bson::Double(9_223_372_036_854_776_000.0)
        );
        assert_eq!(
            sum(&[Bson::Int64(i64::MAX), Bson::Int64(1), Bson::Int64(-1)]),
            Bson::Int64(i64::MAX)
        );
        assert_eq!(sum(&[Bson::Int64(i64::MIN)]), Bson::Int64(i64::MIN));
        assert_eq!(
            sum(&[Bson::Int64(i64::MIN), Bson::Int64(-1)]),
            Bson::Double(-9_223_372_036_854_776_000.0)
        );
        assert_eq!(sum(&[Bson::Double(1.5)]), Bson::Double(1.5));
        assert_eq!(sum(&[Bson::Int32(1), Bson::Double(2.5)]), Bson::Double(3.5));
        assert_eq!(sum(&[dec("0.5")]), dec("0.5"));
        assert_eq!(sum(&[dec("0.5"), Bson::Int32(1)]), dec("1.5"));
    }

    /// The non-decimal lane is a compensated sum: the answers are the
    /// ones a naive double sum gets wrong (probed 8.3.9).
    #[test]
    fn the_non_decimal_lane_is_compensated() {
        assert_eq!(
            sum(&(0..10).map(|_| Bson::Double(0.1)).collect::<Vec<_>>()),
            Bson::Double(1.0)
        );
        assert_eq!(
            sum(&[
                Bson::Double(1e16),
                Bson::Double(1.0),
                Bson::Double(1.0),
                Bson::Double(-1e16)
            ]),
            Bson::Double(2.0)
        );
        assert_eq!(
            sum(&[Bson::Double(1e100), Bson::Double(1.0), Bson::Double(-1e100)]),
            Bson::Double(0.0)
        );
        assert_eq!(
            sum(&[
                Bson::Double(1e100),
                Bson::Double(1.0),
                Bson::Double(-1e100),
                Bson::Double(1.0)
            ]),
            Bson::Double(2.0)
        );
    }

    /// A decimal total joins the non-decimal lane at the double's exact
    /// value (probed 8.3.9).
    #[test]
    fn the_decimal_lane_joins_at_the_exact_value() {
        let joined = sum(&[dec("0.1"), Bson::Double(0.1)]);
        let Bson::Decimal128(raw) = joined else {
            panic!("expected a decimal total")
        };
        let view = crate::dec128::decode(&raw);
        assert_eq!(view.coeff, 2_000_000_000_000_000_055_511_151_231_257_827);
        assert_eq!(view.exp, -34);
    }
}
