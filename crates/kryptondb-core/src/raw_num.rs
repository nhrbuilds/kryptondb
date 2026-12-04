//! A number as it sits in the record's bytes, and the comparison of two
//! of them, without building a `Bson` value.
//!
//! The answers are the reference comparator's answers: the rules live in
//! [`crate::document::cmp_numeric_total`] and the helpers it uses, and
//! this module only skips the boxing. A predicate over a large collection
//! pays the boxing once per document, and the boxing is most of its cost.

use crate::raw::Element;
use std::cmp::Ordering;

/// A number read off the record's bytes.
///
/// `Int` covers the BSON `int32` and `int64` types, `Double` the `double`
/// type. The `decimal128` type is not here: its value is a 16-byte payload
/// whose comparison goes through the decimal module, and the byte lane
/// keeps that path as it was.
#[derive(Clone, Copy, Debug)]
pub enum RawNumber {
    Int(i64),
    Double(f64),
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
        _ => None,
    }
}

/// The comparison of two numbers, the reference comparator's answer.
///
/// The rules are mongod's numeric rules, and they are the ones
/// [`crate::document::cmp_numeric_total`] applies: the numbers compare by
/// value and not by representation, the comparison is exact, a `NaN`
/// equals a `NaN` and sorts below every number.
pub fn cmp_raw_numbers(a: RawNumber, b: RawNumber) -> Ordering {
    let nan = |n: RawNumber| matches!(n, RawNumber::Double(d) if d.is_nan());
    match (nan(a), nan(b)) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }
    match (a, b) {
        (RawNumber::Int(x), RawNumber::Int(y)) => x.cmp(&y),
        (RawNumber::Double(x), RawNumber::Double(y)) => {
            // Two doubles that both hold an exact integer compare as
            // integers; the rest compare as doubles.
            match (exact_int(x), exact_int(y)) {
                (Some(i), Some(j)) => i.cmp(&j),
                _ => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
            }
        }
        (RawNumber::Int(x), RawNumber::Double(y)) => match exact_int(y) {
            Some(j) => x.cmp(&j),
            None => crate::document::cmp_double_against_integer(y, x).unwrap_or(Ordering::Equal),
        },
        (RawNumber::Double(x), RawNumber::Int(y)) => match exact_int(x) {
            Some(i) => i.cmp(&y),
            None => crate::document::cmp_double_against_integer(x, y)
                .map(|o| o.reverse())
                .unwrap_or(Ordering::Equal),
        },
    }
}

/// The exact integer a double holds, when it holds an integral value that
/// fits in an `i64`.
fn exact_int(d: f64) -> Option<i64> {
    crate::document::exact_int_f64(d)
}
