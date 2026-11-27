//! mongod's `AccumulatorSum` (db/pipeline/accumulator_sum.cpp, v8.0): the
//! decimal lane and the non-decimal lane accumulate separately — the
//! non-decimal values through a `DoubleDoubleSummation`, the decimals in
//! Decimal128 — and join only at `getValue` as
//! `decimalTotal.add(nonDecimalTotal.getDecimal())`.
//!
//! The integral values ride the double-double lane too (`addInt` is
//! `addDouble`), so an Int32 sum that wraps comes back as a Long and a
//! Long sum that overflows comes back as a Double, decided at the end by
//! `fitsLong` against the addend.

use bson::Bson;

use crate::dec128::{dec_add, decode, encode, Dec128, DoubleDoubleSum};

/// `Value::getWidestNumeric` over the numeric types: Int < Long < Double <
/// Decimal.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TotalType {
    #[default]
    Int,
    Long,
    Double,
    Decimal,
}

impl TotalType {
    pub fn widen(self, other: TotalType) -> TotalType {
        if (other as u8) > (self as u8) {
            other
        } else {
            self
        }
    }
}

/// The running total of `AccumulatorSum`'s non-constant path.
#[derive(Default, Debug, Clone)]
pub struct MongoSum {
    pub non_decimal: DoubleDoubleSum,
    pub decimal: Option<Dec128>,
    pub total_type: TotalType,
}

impl MongoSum {
    /// `processInternal` for one non-merge input: non-numeric values are
    /// ignored (returns false).
    pub fn add(&mut self, v: &Bson) -> bool {
        let t = match v {
            Bson::Int32(_) => TotalType::Int,
            Bson::Int64(_) => TotalType::Long,
            Bson::Double(_) => TotalType::Double,
            Bson::Decimal128(_) => TotalType::Decimal,
            _ => return false,
        };
        self.total_type = self.total_type.widen(t);
        match v {
            Bson::Int32(i) => self.non_decimal.add_double(*i as f64),
            Bson::Int64(i) => self.non_decimal.add_long(*i),
            Bson::Double(f) => self.non_decimal.add_double(*f),
            Bson::Decimal128(raw) => {
                let view = decode(raw);
                self.decimal = Some(match &self.decimal {
                    None => view,
                    Some(x) => dec_add(x, &view),
                });
            }
            _ => unreachable!(),
        }
        true
    }

    /// `AccumulatorSum::getValue` — the result type follows the widest
    /// input type seen, with the fitsLong boundary rules deciding between
    /// an exact integer and a Double.
    pub fn get_value(&self) -> Bson {
        match self.total_type {
            TotalType::Int | TotalType::Long => {
                if self.non_decimal.fits_long() {
                    let l = self.non_decimal.get_long();
                    if self.total_type == TotalType::Int {
                        // Value::createIntOrLong: Int32 when it fits.
                        if let Ok(i) = i32::try_from(l) {
                            return Bson::Int32(i);
                        }
                    }
                    return Bson::Int64(l);
                }
                Bson::Double(self.non_decimal.get_double())
            }
            TotalType::Double => Bson::Double(self.non_decimal.get_double()),
            TotalType::Decimal => {
                let total = match &self.decimal {
                    Some(d) => dec_add(d, &self.non_decimal.get_decimal()),
                    None => self.non_decimal.get_decimal(),
                };
                encode(&total)
                    .map(Bson::Decimal128)
                    .unwrap_or(Bson::Double(self.non_decimal.get_double()))
            }
        }
    }

    /// `AccumulatorAvg::getValue` (accumulator_avg.cpp): the accumulated
    /// total divided by the count of numeric inputs — a Decimal128 when a
    /// decimal was seen, else a Double.
    pub fn avg_value(&self, count: u64) -> Bson {
        if self.total_type == TotalType::Decimal {
            let total = match &self.decimal {
                Some(d) => dec_add(d, &self.non_decimal.get_decimal()),
                None => self.non_decimal.get_decimal(),
            };
            let divisor = crate::dec128::view_of_int(count as i64);
            let q = crate::dec128::dec_div(&total, &divisor);
            return encode(&q)
                .map(Bson::Decimal128)
                .unwrap_or(Bson::Double(self.non_decimal.get_double() / count as f64));
        }
        Bson::Double(self.non_decimal.get_double() / count as f64)
    }
}
