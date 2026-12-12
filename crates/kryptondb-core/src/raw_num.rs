//! A number as it sits in the record's bytes, and the comparison of two
//! of them, without building a `Bson` value.
//!
//! The answers are the reference comparator's answers: the rules live in
//! [`crate::document::cmp_numeric_total`] and the helpers it uses, and
//! this module only skips the boxing. A predicate over a large collection
//! pays the boxing once per document, and the boxing is most of its cost.

use crate::dec128::{cmp_views, decode, view_of_double, view_of_int, Dec128};
use crate::raw::Element;
use std::cmp::Ordering;

/// A number read off the record's bytes.
///
/// `Int` covers the BSON `int32` and `int64` types, `Double` the `double`
/// type, and `Dec` the `decimal128` type, decoded into the view the
/// decimal module compares.
#[derive(Clone, Debug)]
pub enum RawNumber {
    Int(i64),
    Double(f64),
    Dec(Dec128),
}

/// The number an element holds, read off the element's bytes.
///
/// `None` for every other type: the caller then takes the general path,
/// so the fast path can only ever answer what the general path would.
pub fn raw_number_of(el: Element<'_>) -> Option<RawNumber> {
    match el.ty() {
        // int32.
        0x10 => Some(RawNumber::Int(
            i32::from_le_bytes(el.raw_value().try_into().ok()?) as i64,
        )),
        // int64.
        0x12 => Some(RawNumber::Int(i64::from_le_bytes(
            el.raw_value().try_into().ok()?,
        ))),
        // double.
        0x01 => Some(RawNumber::Double(f64::from_le_bytes(
            el.raw_value().try_into().ok()?,
        ))),
        // decimal128.
        0x13 => {
            let bytes: [u8; 16] = el.raw_value().try_into().ok()?;
            Some(RawNumber::Dec(decode(&bson::Decimal128::from_bytes(bytes))))
        }
        _ => None,
    }
}

/// The number a `Bson` value holds, read off the value itself.
///
/// `None` for every other type: the caller then takes the general path,
/// so the fast path can only ever answer what the general path would.
pub fn raw_number_of_bson(v: &bson::Bson) -> Option<RawNumber> {
    match v {
        bson::Bson::Int32(i) => Some(RawNumber::Int(*i as i64)),
        bson::Bson::Int64(i) => Some(RawNumber::Int(*i)),
        bson::Bson::Double(d) => Some(RawNumber::Double(*d)),
        bson::Bson::Decimal128(d) => Some(RawNumber::Dec(decode(d))),
        _ => None,
    }
}

/// The comparison of two numbers, the reference comparator's answer.
///
/// The rules are mongod's numeric rules, and they are the ones
/// [`crate::document::cmp_numeric_total`] applies: the numbers compare by
/// value and not by representation, the comparison is exact, a `NaN`
/// equals a `NaN` and sorts below every number.
pub fn cmp_raw_numbers(a: &RawNumber, b: &RawNumber) -> Ordering {
    match (is_nan(a), is_nan(b)) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }
    match (a, b) {
        (RawNumber::Int(x), RawNumber::Int(y)) => x.cmp(y),
        (RawNumber::Double(x), RawNumber::Double(y)) => {
            // Two doubles that both hold an exact integer compare as
            // integers; the rest compare as doubles.
            match (exact_int(*x), exact_int(*y)) {
                (Some(i), Some(j)) => i.cmp(&j),
                _ => x.partial_cmp(y).unwrap_or(Ordering::Equal),
            }
        }
        (RawNumber::Int(x), RawNumber::Double(y)) => match exact_int(*y) {
            Some(j) => x.cmp(&j),
            None => crate::document::cmp_double_against_integer(*y, *x).unwrap_or(Ordering::Equal),
        },
        (RawNumber::Double(x), RawNumber::Int(y)) => match exact_int(*x) {
            Some(i) => i.cmp(y),
            None => crate::document::cmp_double_against_integer(*x, *y)
                .map(|o| o.reverse())
                .unwrap_or(Ordering::Equal),
        },
        (RawNumber::Dec(x), RawNumber::Dec(y)) => cmp_raw_decimals(x, y),
        (RawNumber::Dec(x), RawNumber::Int(y)) => cmp_views(x, &view_of_int(*y)),
        (RawNumber::Dec(x), RawNumber::Double(y)) => cmp_views(x, &view_of_double(*y)),
        (RawNumber::Int(x), RawNumber::Dec(y)) => cmp_views(&view_of_int(*x), y),
        (RawNumber::Double(x), RawNumber::Dec(y)) => cmp_views(&view_of_double(*x), y),
    }
}

/// The comparison of two decimals.
///
/// Two decimals with the same exponent and the same sign compare by their
/// coefficients, which is the comparison the decimal module makes and
/// reaches without its digit arithmetic. Every other pair goes to the
/// decimal module, which owns the exponent arithmetic.
fn cmp_raw_decimals(a: &Dec128, b: &Dec128) -> Ordering {
    if !a.nan
        && !b.nan
        && !a.inf
        && !b.inf
        && a.neg == b.neg
        && a.exp == b.exp
        && a.coeff != 0
        && b.coeff != 0
    {
        // The coefficients are the magnitudes, and a negative value's
        // order is the reverse of its magnitude's order.
        let magnitude = a.coeff.cmp(&b.coeff);
        return if a.neg {
            magnitude.reverse()
        } else {
            magnitude
        };
    }
    cmp_views(a, b)
}

/// Whether a number is a `NaN`, the one value the numeric order sorts
/// below every other.
fn is_nan(v: &RawNumber) -> bool {
    match v {
        RawNumber::Double(d) => d.is_nan(),
        RawNumber::Dec(d) => d.nan,
        RawNumber::Int(_) => false,
    }
}

/// The exact integer a double holds, when it holds an integral value that
/// fits in an `i64`.
fn exact_int(d: f64) -> Option<i64> {
    crate::document::exact_int_f64(d)
}
