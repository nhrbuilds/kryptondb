//! The running total behind `$sum`, and the means built on it.
//!
//! # The two lanes
//!
//! A total is kept in two lanes that are joined only when the answer is read.
//! Every number that is not a decimal lands in a compensated double sum, so
//! ten `0.1`s answer `1.0` rather than `0.9999999999999999` and
//! `1e100 + 1 - 1e100` answers `0.0`; every decimal lands in exact
//! `Decimal128` arithmetic. [MongoSum::get_value] reads the answer, and
//! [MongoSum::avg_value] reads the mean.
//!
//! Joining the lanes means reading the double lane as a decimal, and a double
//! is read at its **exact** value: `$sum` over `Decimal128("0.1")` and the
//! double `0.1` answers `0.2000000000000000055511151231257827`, the exact
//! binary value of the double widened to 34 digits.
//!
//! # The width of the answer
//!
//! The answer's type follows the widest number the total has seen, and a
//! total climbs that ladder only when it has to:
//!
//! * an int32 total answers an int32 while the total still fits one, and an
//!   int64 once it does not;
//! * an int64 total answers an int64 while it still fits one — a total of
//!   exactly `-2^63` is still an int64 — and a double once it runs past
//!   `2^63 - 1` (the boundary was measured on both sides);
//! * a total that has seen a double answers a double;
//! * a total that has seen a decimal answers a decimal128, and its mean is
//!   the decimal total divided by the count of numbers.
//!
//! A value that is not a number is not counted and does not move the ladder;
//! a total that has seen no number at all answers the int32 `0`, and its mean
//! is null.
//!
//! # The mean
//!
//! [MongoSum::avg_value] divides the total by the number of values that went
//! into it. The division is the shared decimal division
//! ([`crate::dec128::dec_div`]) when the total is a decimal and an f64
//! division otherwise, so `$avg` over `Decimal128("1")` and the double `0.1`
//! answers `0.5500000000000000027755575615628915` — the decimal total
//! `1.100000000000000005551115123125783`, divided exactly by two.
//!
//! # How this was derived
//!
//! Every rule above is a measured answer from a live server (mongod 9.0.9 for
//! the current revision): `scripts/probes/accumulators/probe_sum*.py`
//! asks the questions, `scripts/perf-campaign/corpus_accum.py` puts the same
//! questions to both servers, and the in-module vectors below are recorded
//! from those answers. No MongoDB source was read, and the arithmetic a total
//! uses lives in `crate::dec128`.
use bson::Bson;

use crate::dec128::{
    dec_add, dec_div, dec_to_f64, decode, encode, view_of_int, Dec128, DoubleDoubleSum,
};

/// The type of the widest number a total has seen.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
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
        self.max(other)
    }
}

/// The running total of a `$sum`.
///
/// The two lanes, and the type of the widest number seen; the lanes are
/// joined only when the answer is read.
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
    /// A value that is not a number is ignored, and the answer is `false`;
    /// every other value lands in its lane and the answer is `true`.
    pub fn add(&mut self, v: &Bson) -> bool {
        match v {
            Bson::Decimal128(raw) => {
                let view = decode(raw);
                self.total_type = self.total_type.widen(TotalType::Decimal);
                self.decimal = Some(match self.decimal.take() {
                    Some(seen) => dec_add(&seen, &view),
                    None => view,
                });
            }
            Bson::Int32(i) => {
                self.total_type = self.total_type.widen(TotalType::Int);
                self.non_decimal.add_double(f64::from(*i));
            }
            Bson::Int64(i) => {
                self.total_type = self.total_type.widen(TotalType::Long);
                self.non_decimal.add_long(*i);
            }
            Bson::Double(f) => {
                self.total_type = self.total_type.widen(TotalType::Double);
                self.non_decimal.add_double(*f);
            }
            _ => return false,
        }
        true
    }

    /// The total, in the type the widest number seen calls for.
    pub fn get_value(&self) -> Bson {
        if self.total_type == TotalType::Decimal {
            return match encode(&self.decimal_total()) {
                Some(raw) => Bson::Decimal128(raw),
                // A decimal total that no longer fits the format answers as
                // a double. The lanes cannot produce such a total; the
                // guard is here so that the answer is never a wrong one.
                None => Bson::Double(dec_to_f64(&self.decimal_total())),
            };
        }
        self.whole_total()
    }

    /// The total of a sum that has seen no decimal: an int32 while it fits
    /// one, an int64 while it fits that, and a double otherwise.
    fn whole_total(&self) -> Bson {
        if self.total_type == TotalType::Double {
            return Bson::Double(self.non_decimal.get_double());
        }
        if !self.non_decimal.fits_long() {
            return Bson::Double(self.non_decimal.get_double());
        }
        let whole = self.non_decimal.get_long();
        match (self.total_type, i32::try_from(whole)) {
            // A total that began as an int32 answers an int32 while it still
            // fits one.
            (TotalType::Int, Ok(small)) => Bson::Int32(small),
            _ => Bson::Int64(whole),
        }
    }

    /// The mean of the total over `count` numbers.
    ///
    /// The count is the number of numbers the total saw. A total that saw a
    /// decimal answers a decimal128, and every other total answers a double.
    ///
    /// A total of integers is carried into the division at its EXACT value,
    /// rounded once to a double; a total that saw a double is carried at the
    /// leading double of the compensated pair, the same value `$sum` answers.
    /// The two are not the same number for a large integer total — the pair
    /// holds the error beside the leading half, and `$avg` of
    /// `NumberLong(-8993446460436439359)` and
    /// `NumberLong(7833846713778621066)` is one ulp away from mongod's
    /// `-5.797998733289092e+17` when the leading half alone is divided.
    pub fn avg_value(&self, count: u64) -> Bson {
        if self.total_type != TotalType::Decimal {
            let total = if self.total_type == TotalType::Double {
                self.non_decimal.get_double()
            } else {
                self.non_decimal.get_integral()
            };
            return Bson::Double(total / count as f64);
        }
        let mean = dec_div(&self.decimal_total(), &view_of_int(count as i64));
        match encode(&mean) {
            Some(raw) => Bson::Decimal128(raw),
            None => Bson::Double(dec_to_f64(&mean)),
        }
    }

    /// The two lanes joined: the decimal lane plus the non-decimal lane read
    /// as a decimal, at the exact value of each double it holds.
    fn decimal_total(&self) -> Dec128 {
        let carried = self.non_decimal.get_decimal();
        match &self.decimal {
            Some(seen) => dec_add(seen, &carried),
            None => carried,
        }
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

    fn mean(values: &[Bson]) -> Bson {
        let mut total = MongoSum::default();
        let mut count = 0;
        for value in values {
            if total.add(value) {
                count += 1;
            }
        }
        total.avg_value(count)
    }

    fn dec(text: &str) -> Bson {
        Bson::Decimal128(text.parse::<bson::Decimal128>().unwrap())
    }

    /// The ladder, and every boundary of it, as a live mongod answers it
    /// (mongod 9.0.9; the questions are in
    /// `scripts/probes/accumulators/probe_sum*.py`).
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

    /// The non-decimal lane is compensated: these are the answers a plain
    /// double sum gets wrong.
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
    /// value, so the answer carries all 34 digits of that value.
    #[test]
    fn the_decimal_lane_joins_at_the_exact_value() {
        let joined = sum(&[dec("0.1"), Bson::Double(0.1)]);
        let Bson::Decimal128(raw) = joined else {
            panic!("expected a decimal total")
        };
        let view = decode(&raw);
        assert_eq!(view.coeff, 2_000_000_000_000_000_055_511_151_231_257_827);
        assert_eq!(view.exp, -34);
    }

    /// The decimal mean divides exactly and rounds once, at 34 digits. Every
    /// answer here is mongod 9.0.9's.
    #[test]
    fn the_decimal_mean_is_mongods() {
        // $avg [D("1"), 0.1] — the total rounds to 1.1000…783 when the two
        // lanes are joined, and the division is then exact.
        assert_eq!(
            mean(&[dec("1"), Bson::Double(0.1)]),
            dec("0.5500000000000000027755575615628915")
        );
        // $avg of a single many-digit decimal is the decimal itself.
        assert_eq!(mean(&[dec("123456.7890123456")]), dec("123456.7890123456"));
        // $avg [D("-518673999.74595"), D("-518673999.74595")]
        assert_eq!(
            mean(&[dec("-518673999.74595"), dec("-518673999.74595")]),
            dec("-518673999.74595")
        );
        // $avg [D("1"), D("1"), 0.1]
        assert_eq!(
            mean(&[dec("1"), dec("1"), Bson::Double(0.1)]),
            dec("0.7000000000000000018503717077085943")
        );
        // $avg [D("1E+4000"), D("2E+4000")]
        assert_eq!(
            mean(&[dec("1E+4000"), dec("2E+4000")]),
            dec("1.500000000000000000000000000000000E+4000")
        );
        // A total of int32s answers a double.
        assert_eq!(mean(&[Bson::Int32(1), Bson::Int32(2)]), Bson::Double(1.5));
    }

    /// An integer total is carried into the mean at its exact value, and a
    /// double total at the leading half of the compensated pair. Both
    /// answers are mongod 9.0.9's, and the corpus holds the same cases.
    #[test]
    fn the_mean_carries_an_integer_total_exactly() {
        let pair = [
            Bson::Int64(-8993446460436439359),
            Bson::Int64(7833846713778621066),
        ];
        // The total needs 60 bits: below the int64 ladder's top, above a
        // double's 53.
        assert_eq!(sum(&pair), Bson::Int64(-1159599746657818293));
        // Dividing the leading half of the pair alone answers …093e+17.
        assert_eq!(mean(&pair), Bson::Double(-5.797998733289092e17));
        // A total that saw a double answers the leading half, so the term a
        // plain sum loses stays lost — exactly as `$sum` answers it.
        assert_eq!(
            mean(&[Bson::Double(1e100), Bson::Double(1.0), Bson::Double(-1e100)]),
            Bson::Double(0.0)
        );
    }
}
