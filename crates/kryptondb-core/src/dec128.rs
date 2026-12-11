//! Exact `Decimal128` arithmetic support.
//!
//! A decimal128 is `sign × coefficient × 10^exponent` with up to 34
//! coefficient digits and an exponent in `[-6176, 6111]`. The bson crate
//! stores the raw IEEE 764-2008 bits; this module decodes/encodes them
//! directly and provides:
//!
//! * exact comparison, `cmp_dec128` is total over finite values and agrees
//!   with mongod's numeric ordering across Int32/Int64/Double/Decimal128;
//! * exact equality with doubles, a double equals a decimal only when its
//!   exact binary value has a 34-digit-or-fewer decimal expansion (which is
//!   mongod's rule: `Decimal128("0.1") != Double(0.1)`);
//! * arithmetic via `rust_decimal` (96-bit, half-even). Inputs beyond that
//!   range are rejected loudly, never a silently wrong answer.

use bson::Decimal128;

/// A decoded, normalized-or-not decimal value: `value = sign × coeff × 10^exp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dec128 {
    /// True for negative values (and negative zero, callers normalize).
    pub neg: bool,
    /// True for NaN. `neg` is meaningless for NaN (mongod renders NaN unsigned).
    pub nan: bool,
    /// True for ±Infinity (`neg` selects the sign).
    pub inf: bool,
    /// Coefficient digits, `0..=10^34 - 1`. Zero for NaN/Infinity.
    pub coeff: u128,
    /// Decimal exponent in `[-6176, 6111]` for finite values.
    pub exp: i32,
}

/// Bias of the stored 14-bit exponent field.
const EXP_BIAS: i32 = 6176;
/// Maximum exponent the "small" coefficient form can store (probed: mongod
/// encodes up to E+6144 through the "large" form, whose exponent range is
/// [−32, 6144]).
const EXP_MAX: i32 = 6111;
/// Maximum exponent overall (large form).
const EXP_MAX_LARGE: i32 = 6144;
/// Minimum exponent the format can store.
const EXP_MIN: i32 = -6176;
/// Minimum exponent of the "large" coefficient form.
const EXP_MIN_LARGE: i32 = -32;
/// Maximum coefficient magnitude (34 decimal digits).
const COEFF_MAX: u128 = 10_u128.pow(34) - 1;
/// 2^113, the largest coefficient the "small" form holds.
const COEFF_SMALL_MAX: u128 = 1u128 << 113;

impl Dec128 {
    pub fn zero(neg: bool) -> Self {
        Dec128 {
            neg,
            nan: false,
            inf: false,
            coeff: 0,
            exp: 0,
        }
    }

    pub fn is_zero(&self) -> bool {
        !self.nan && !self.inf && self.coeff == 0
    }

    /// Strip trailing zero digit pairs so equal values compare by
    /// coefficient alone; zero normalizes to `exp = 0`.
    pub fn normalized(mut self) -> Self {
        if self.nan || self.inf {
            return self;
        }
        if self.coeff == 0 {
            self.exp = 0;
            return self;
        }
        while self.coeff.is_multiple_of(10) {
            self.coeff /= 10;
            self.exp += 1;
        }
        self
    }
}

/// Decode the raw IEEE 764-2008 bits of a BSON decimal128.
///
/// Layout (spec bit order, MSB first): 1 sign, 5-bit combination, 8-bit
/// exponent continuation, 113-bit coefficient continuation. The bson crate
/// stores the spec value little-endian, so `u128::from_le_bytes` yields the
/// spec-order bits directly.
pub fn decode(d: &Decimal128) -> Dec128 {
    let v = u128::from_le_bytes(d.bytes());
    let neg = v >> 127 == 1;
    let comb = (v >> 122) & 0x1F;
    // Combination 11111 = NaN, 11110 = Infinity (mongod renders NaN
    // unsigned; the sign bit is ignored for them).
    if comb == 0b11111 {
        return Dec128 {
            neg,
            nan: true,
            inf: false,
            coeff: 0,
            exp: 0,
        };
    }
    if comb == 0b11110 {
        return Dec128 {
            neg,
            nan: false,
            inf: true,
            coeff: 0,
            exp: 0,
        };
    }
    let (exp, coeff) = if comb & 0b1_1000 == 0b1_1000 {
        // "Large" encoding: the coefficient's leading bits are 100, the
        // exponent is 14 bits starting two positions earlier.
        let exp = (((v >> 111) & 0x3FFF) as i32) - EXP_BIAS;
        let coeff = (4u128 << 111) | (v & ((1u128 << 111) - 1));
        (exp, coeff)
    } else {
        let exp = (((v >> 113) & 0x3FFF) as i32) - EXP_BIAS;
        let coeff = v & ((1u128 << 113) - 1);
        (exp, coeff)
    };
    // A coefficient wider than the 34 digits a decimal128 is defined to hold
    // is NOT representable, and mongod reads such a value as ZERO. Probed
    // 8.3.9: a document holding a decimal128 whose coefficient is 10**34
    // matches `{a: {$eq: 0}}` and `{a: {$lte: 0}}` and does NOT match
    // `{a: {$gt: 0}}` — the value behaves as zero, not as a huge number.
    // The canonical `bson` crate agrees: its coefficient parser rejects a
    // coefficient above 10**34 - 1 and `ParsedDecimal128::new` replaces it
    // with zero ("Invalid coefficients get silently replaced with zero",
    // bson 3.1.0 `src/decimal128.rs`).
    //
    // The bytes are still stored verbatim — mongod round-trips them — so
    // this is a READING rule, not a storage rule.
    let coeff = if coeff > COEFF_MAX { 0 } else { coeff };
    Dec128 {
        neg,
        nan: false,
        inf: false,
        coeff,
        exp,
    }
}

/// Encode back to BSON bits. `None` when the value cannot be represented
/// (coefficient too large, exponent out of range).
///
/// The IEEE decimal128 layout has two finite forms:
/// * **small**, the coefficient fits in 113 bits and the exponent is in
///   `[−6176, 6111]`;
/// * **large**, the coefficient's leading bits are `100` (114 bits total)
///   and the exponent is in `[−32, 6144]`.
///
/// mongod (Intel BID128) encodes up to E+6144, so the large form must be
/// reachable for exponents above 6111, probed: 1E+6144 round-trips,
/// 1E+6145 is rejected as an overflow.
pub fn encode(d: &Dec128) -> Option<Decimal128> {
    let mut v: u128 = 0;
    if d.nan {
        // Quiet NaN (signalling bit clear); mongod renders NaN unsigned.
        v = 0b11111u128 << 122;
    } else if d.inf {
        v = 0b11110u128 << 122;
        if d.neg {
            v |= 1 << 127;
        }
    } else {
        if d.coeff > COEFF_MAX {
            return None;
        }
        let biased = ((d.exp + EXP_BIAS) as u128) & 0x3FFF;
        let large_coeff = d.coeff >= COEFF_SMALL_MAX;
        let needs_large = large_coeff || d.exp > EXP_MAX;
        if needs_large {
            // Large form: coefficient's top three bits are `100`, so the
            // stored value is `2^113 + low 111 bits`.
            if !(EXP_MIN_LARGE..=EXP_MAX_LARGE).contains(&d.exp) {
                return None;
            }
            if !large_coeff {
                // Exponent alone forces the large form: the coefficient must
                // then be scaled to carry the `100` prefix, only possible
                // when it is a multiple of 2^113's factor... in practice
                // BID128 keeps such values in the small form by construction,
                // so this combination cannot arise from our arithmetic.
                return None;
            }
            v |= (0b11u128 << 126) | (biased << 111) | (d.coeff & ((1u128 << 111) - 1));
        } else {
            if !(EXP_MIN..=EXP_MAX).contains(&d.exp) {
                return None;
            }
            v |= (biased << 113) | d.coeff;
        }
        if d.neg {
            v |= 1 << 127;
        }
    }
    Some(Decimal128::from_bytes(v.to_le_bytes()))
}

/// Exact comparison of two finite decimals (callers handle NaN/Infinity
/// first). Coefficients are at most 34 digits and exponents differ by at
/// most ~12300, so alignment arithmetic stays inside u128 whenever it is
/// needed to decide the comparison: when the exponent gap exceeds 34, the
/// magnitude order is already settled by the digit count + exponent.
pub fn cmp_finite(a: &Dec128, b: &Dec128) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a, b) = (a.clone().normalized(), b.clone().normalized());
    // Zeros are equal regardless of sign; otherwise sign decides.
    let az = a.coeff == 0;
    let bz = b.coeff == 0;
    match (az, bz) {
        (true, true) => return Ordering::Equal,
        (true, false) => {
            return if b.neg {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (false, true) => {
            return if a.neg {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        _ => {}
    }
    if a.neg != b.neg {
        return if a.neg {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let mag = cmp_magnitude(&a, &b);
    if a.neg {
        mag.reverse()
    } else {
        mag
    }
}

/// Compare positive magnitudes `a.coeff × 10^a.exp` vs `b.coeff × 10^b.exp`.
fn cmp_magnitude(a: &Dec128, b: &Dec128) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    // floor(log10(magnitude)) = digits(coeff) - 1 + exp. A gap of 2+ in the
    // adjusted exponent settles the comparison (coefficients are < 10^34,
    // so a 2-gap cannot be closed by the coefficient).
    let adj_a = digits10(a.coeff) as i64 - 1 + a.exp as i64;
    let adj_b = digits10(b.coeff) as i64 - 1 + b.exp as i64;
    match adj_a.cmp(&adj_b) {
        Ordering::Less if adj_b - adj_a >= 2 => return Ordering::Less,
        Ordering::Greater if adj_a - adj_b >= 2 => return Ordering::Greater,
        // Equal, or a 1-gap that could go either way (9.9E0 vs 1.0E1):
        // align exactly below.
        _ => {}
    }
    // Align exponents: multiply the smaller-exponent side up by 10^gap. The
    // gap is bounded here (≤ 35: bigger gaps were settled by adj above, and
    // equal-or-1-gap plus 34-digit coefficients keeps the product ≤ 10^38ish
    //, checked, falling back to the adj decision on overflow).
    let gap = a.exp - b.exp;
    match gap.cmp(&0) {
        std::cmp::Ordering::Equal => a.coeff.cmp(&b.coeff),
        std::cmp::Ordering::Less => {
            let shifted = checked_pow10(b.coeff, (-gap) as u32);
            match shifted {
                Some(x) => a.coeff.cmp(&x),
                // b's coefficient times the gap overflowed u128: b is much
                // larger in magnitude (bigger exp, ≥10× per step).
                None => Ordering::Less,
            }
        }
        std::cmp::Ordering::Greater => {
            let shifted = checked_pow10(a.coeff, gap as u32);
            match shifted {
                Some(x) => x.cmp(&b.coeff),
                None => Ordering::Greater,
            }
        }
    }
}

fn digits10(mut v: u128) -> u32 {
    let mut n = 1;
    while v >= 10 {
        v /= 10;
        n += 1;
    }
    n
}

/// `v × 10^k`, or None on u128 overflow.
fn checked_pow10(v: u128, k: u32) -> Option<u128> {
    let mut out = v;
    let mut left = k;
    while left > 0 {
        let step = left.min(19);
        out = out.checked_mul(10u128.pow(step))?;
        left -= step;
    }
    Some(out)
}

/// Compare a decoded decimal against any other numeric BSON value exactly.
/// Returns None only for NaN-vs-non-NaN (incomparable, like doubles) or the
/// measure-zero tie where the double's exact decimal needs > 34 digits and
/// the decimal sits within half an ulp of it.
pub fn cmp_dec_vs_bson(d: &Dec128, other: &BsonNum) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if d.nan {
        // NaN never orders against a number (mongod: NaN sorts lowest via
        // the total-order fallback; $gt/$lt never match).
        return None;
    }
    if d.inf {
        // ±Infinity equals the other side's same-signed infinity; ordering
        // against anything finite is settled by the sign.
        let other_inf = match other {
            BsonNum::Double(x) if x.is_infinite() => Some(x.is_sign_negative()),
            BsonNum::Dec(o) if o.inf => Some(o.neg),
            _ => None,
        };
        return Some(match (d.neg, other_inf) {
            (true, Some(true)) | (false, Some(false)) => Ordering::Equal,
            (true, _) => Ordering::Less,
            (false, _) => Ordering::Greater,
        });
    }
    if d.is_zero() {
        // Zero orders by the other side's sign; 0 == -0 == 0.0.
        return Some(match other {
            BsonNum::Int(i) => i.cmp(&0),
            BsonNum::Double(x) => {
                if *x > 0.0 {
                    Ordering::Less
                } else if *x < 0.0 {
                    Ordering::Greater
                } else {
                    Ordering::Equal
                }
            }
            BsonNum::Dec(o) => {
                if o.nan {
                    return None;
                }
                if o.is_zero() {
                    Ordering::Equal
                } else if o.neg {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
        });
    }
    match other {
        BsonNum::Int(i) => {
            let o = Dec128 {
                neg: *i < 0,
                nan: false,
                inf: false,
                coeff: i.unsigned_abs() as u128,
                exp: 0,
            };
            Some(cmp_finite(d, &o))
        }
        BsonNum::Double(x) => {
            if x.is_nan() {
                return None;
            }
            if x.is_infinite() {
                return Some(if *x < 0.0 {
                    Ordering::Greater
                } else {
                    Ordering::Less
                });
            }
            // The double's exact decimal expansion decides whenever it fits
            // in 34 digits, which covers every "normal" comparison. (mongod
            // compares against the double's exact value too.)
            if let Some(exact) = exact_decimal_of_f64(*x) {
                return Some(cmp_finite(d, &exact));
            }
            // Expansion needs > 34 digits: decimal vs double can still be
            // ordered by rounding the decimal to its nearest f64, exact
            // unless they land on the same double (then incomparable here).
            let d64 = dec_to_f64(d);
            if d64 == *x {
                None
            } else {
                d64.partial_cmp(x)
            }
        }
        BsonNum::Dec(o) => {
            if o.nan {
                return None;
            }
            Some(match (d.inf, o.inf) {
                (true, true) => d.neg.cmp(&o.neg),
                (true, false) => {
                    if d.neg {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    }
                }
                (false, true) => {
                    if o.neg {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    }
                }
                _ => cmp_finite(d, o),
            })
        }
    }
}

/// Numeric operand view used by the comparison helpers above.
pub enum BsonNum {
    Int(i64),
    Double(f64),
    Dec(Dec128),
}

/// Exact decimal expansion of a finite double, when it fits 34 digits.
///
/// `x = m × 2^q` with m odd-normalized. For q ≥ 0 the value is the integer
/// `m × 2^q`; for q < 0 it is `m × 5^(-q) × 10^(q)`, both exact in u128
/// while the expansion stays ≤ 34 digits (which is every double within the
/// decimal128 "common" range: q down to −22 keeps m·5^k ≤ 2^104).
pub fn exact_decimal_of_f64(x: f64) -> Option<Dec128> {
    if x == 0.0 {
        return Some(Dec128::zero(x.is_sign_negative()));
    }
    if !x.is_finite() {
        return Some(Dec128 {
            neg: x < 0.0,
            nan: false,
            inf: true,
            coeff: 0,
            exp: 0,
        });
    }
    let bits = x.to_bits();
    let neg = bits >> 63 == 1;
    let raw_exp = ((bits >> 52) & 0x7FF) as i64;
    let (mut m, mut q) = if raw_exp == 0 {
        // Subnormal: no hidden bit.
        (((bits & ((1u64 << 52) - 1)) as u128), -1074i64)
    } else {
        (
            ((bits & ((1u64 << 52) - 1)) | (1u64 << 52)) as u128,
            raw_exp - 1075,
        )
    };
    // Pull factors of two into the exponent (m was already odd-adjusted
    // above only for normals; subnormals may be even).
    while m % 2 == 0 && m > 0 {
        m /= 2;
        q += 1;
    }
    if q >= 0 {
        // Integer value m × 2^q.
        let shifted = checked_pow2(m, q as u32)?;
        if shifted > COEFF_MAX {
            return None;
        }
        return Some(Dec128 {
            neg,
            nan: false,
            inf: false,
            coeff: shifted,
            exp: 0,
        });
    }
    let k = (-q) as u32;
    if k > 25 {
        // The expansion m × 5^k would exceed 34 significant digits, the
        // double is not exactly representable as a decimal128 coefficient
        // (mongod rounds such conversions to 34 digits instead).
        return None;
    }
    let coeff = m.checked_mul(pow5(k))?;
    if coeff > COEFF_MAX {
        return None;
    }
    Some(Dec128 {
        neg,
        nan: false,
        inf: false,
        coeff,
        exp: -(k as i32),
    })
}

fn pow5(k: u32) -> u128 {
    // 5^k for k ≤ 25 fits u128 (5^25 ≈ 2.98e17).
    let mut out = 1u128;
    for _ in 0..k {
        out *= 5;
    }
    out
}

fn checked_pow2(v: u128, k: u32) -> Option<u128> {
    v.checked_shl(k.min(127))
        .filter(|_| k < 128 && v << k.min(127) >> k.min(127) == v)
}

/// Nearest-f64 rendering of a decimal (used where a double approximation is
/// explicitly acceptable, mongod's `$toDouble` behaves the same way).
pub fn dec_to_f64(d: &Dec128) -> f64 {
    if d.nan {
        return f64::NAN;
    }
    if d.inf {
        return if d.neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let sign = if d.neg && d.coeff != 0 { -1.0 } else { 1.0 };
    sign * render_finite_magnitude(d)
}

/// The int32 a decimal rounds to, the way mongod converts a text index
/// weight: round half to even, then saturate at the int32 range.
///
/// Probed against mongod 8.3.9: 2.5 → 2, 3.5 → 4, 99999.5 → 100000,
/// 1E20 → 2147483647, NaN → 0, ±Infinity → the int32 bounds.
pub fn dec_to_i32_half_even(d: &Decimal128) -> i32 {
    let v = decode(d);
    if v.nan {
        return 0;
    }
    if v.inf {
        return if v.neg { i32::MIN } else { i32::MAX };
    }
    let Some(magnitude) = rounded_magnitude(v.coeff, v.exp) else {
        // The value does not fit a u128, so it is past the int32 range.
        return if v.neg { i32::MIN } else { i32::MAX };
    };
    if magnitude > i32::MAX as u128 {
        return if v.neg { i32::MIN } else { i32::MAX };
    }
    let value = magnitude as i32;
    if v.neg && value != 0 {
        -value
    } else {
        value
    }
}

/// The magnitude of a decimal, rounded to an integer half to even.
/// `None` when the value does not fit a u128.
fn rounded_magnitude(coeff: u128, exp: i32) -> Option<u128> {
    if coeff == 0 {
        return Some(0);
    }
    if exp >= 0 {
        // An exact integer: coeff × 10^exp.
        let mut value = coeff;
        for _ in 0..exp {
            value = value.checked_mul(10)?;
        }
        return Some(value);
    }
    let scale = (-exp) as u32;
    if scale > 38 {
        // Below one tenth: the value rounds to zero (10^38 already exceeds
        // every decimal128 coefficient, so the half case cannot happen).
        return Some(0);
    }
    let p = 10u128.pow(scale);
    let q = coeff / p;
    let r = coeff % p;
    let twice = r.checked_mul(2)?;
    // Round half to even: a remainder above half rounds away, a remainder
    // of exactly half rounds to the even neighbour.
    if twice > p || (twice == p && q % 2 == 1) {
        Some(q + 1)
    } else {
        Some(q)
    }
}

fn render_finite_magnitude(d: &Dec128) -> f64 {
    // The exact path first: it computes the SAME nearest f64 the string
    // path's parser computes, without the string round-trip.
    if let Some(v) = exact_f64(d.coeff, d.exp) {
        return v;
    }
    // Render the coefficient + exponent to a decimal string and let the
    // f64 parser round to nearest, exact per IEEE-754 parsing rules.
    let s = format!("{}e{}", d.coeff, d.exp);
    s.parse::<f64>()
        .unwrap_or(if d.exp >= 0 { f64::INFINITY } else { 0.0 })
}

/// The powers of ten that are EXACT doubles (10^22 is the largest: 10^23
/// needs more than 53 bits of significand).
const EXACT_POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// The nearest f64 to the exact value `coeff × 10^exp`, computed without
/// the decimal string round-trip, or `None` when the exact path cannot
/// PROVE it lands on the same double the string path's parser would pick.
///
/// The string path renders `"coeffeexp"` and parses it, and Rust's parser
/// is correctly rounded: the answer is the nearest f64 to the exact value.
/// The exact path reaches the same answer without a `String` and a
/// `strtod`:
///
/// - a non-negative exponent is an exact integer, scaled while it fits a
///   `u128`, and one `u128 → f64` conversion rounds it to nearest once;
/// - a negative exponent is an exact division, and it is only taken when
///   the coefficient is an exact double and the power of ten is an exact
///   double, so the IEEE division rounds the exact quotient to nearest
///   once.
///
/// Every other case (a coefficient too wide for an exact double, an
/// exponent whose power of ten is not exact, a scaling that overflows)
/// returns `None` and the string path answers.
fn exact_f64(coeff: u128, exp: i32) -> Option<f64> {
    if coeff == 0 {
        return Some(0.0);
    }
    if exp >= 0 {
        // 10^39 does not fit a u128 with a coefficient of one, so a larger
        // exponent cannot be scaled exactly.
        if exp > 38 {
            return None;
        }
        let mut value = coeff;
        for _ in 0..exp {
            value = value.checked_mul(10)?;
        }
        return Some(value as f64);
    }
    let k = (-exp) as u32;
    if k > 22 {
        return None;
    }
    // 2^53 is the largest integer an f64 holds exactly.
    if coeff > (1u128 << 53) {
        return None;
    }
    Some((coeff as f64) / EXACT_POW10[k as usize])
}

/// Convert to `rust_decimal` for arithmetic. `None` when the value exceeds
/// the 96-bit mantissa / 28-digit scale window, callers must then fail
/// loudly rather than lose precision silently.
pub fn to_rust_decimal(d: &Dec128) -> Option<rust_decimal::Decimal> {
    use rust_decimal::Decimal;
    if d.nan || d.inf {
        return None;
    }
    // rust_decimal's mantissa is a 96-bit signed integer; its maximum
    // magnitude is 2^96 - 1 = 79228162514264337593543950335.
    const DEC_MAX_MANTISSA: u128 = 79_228_162_514_264_337_593_543_950_335;
    let signed = if d.neg {
        -(d.coeff as i128)
    } else {
        d.coeff as i128
    };
    if d.exp >= 0 {
        let scaled = checked_pow10(d.coeff, d.exp as u32)?;
        if scaled > DEC_MAX_MANTISSA {
            return None;
        }
        Some(Decimal::from_i128_with_scale(scaled as i128, 0))
    } else {
        let scale = (-(d.exp)) as u32;
        if scale > 28 || d.coeff > DEC_MAX_MANTISSA {
            return None;
        }
        Some(Decimal::from_i128_with_scale(signed, scale))
    }
}

/// From `rust_decimal` back to a decoded decimal (mantissa + scale).
pub fn from_rust_decimal(x: rust_decimal::Decimal) -> Dec128 {
    let mantissa = x.mantissa();
    let neg = mantissa < 0;
    let coeff = mantissa.unsigned_abs();
    let exp = -(x.scale() as i32);
    Dec128 {
        neg,
        nan: false,
        inf: false,
        coeff,
        exp,
    }
}

/// Exact equality of a decimal against another numeric value. mongod's rule:
/// a double equals a decimal only when its exact binary value is exactly
/// representable as that decimal; NaN equals NaN.
pub fn dec_eq_bson(d: &Dec128, other: &BsonNum) -> bool {
    if d.nan {
        return match other {
            BsonNum::Double(x) if x.is_nan() => true,
            BsonNum::Dec(o) => o.nan,
            _ => false,
        };
    }
    if d.inf {
        return match other {
            BsonNum::Double(x) if x.is_infinite() => x.is_sign_negative() == d.neg,
            BsonNum::Dec(o) => o.inf && o.neg == d.neg,
            _ => false,
        };
    }
    match other {
        BsonNum::Int(i) => cmp_dec_vs_bson(d, &BsonNum::Int(*i)) == Some(std::cmp::Ordering::Equal),
        BsonNum::Double(x) => {
            if x.is_nan() {
                return false;
            }
            if !x.is_finite() {
                return false;
            }
            match exact_decimal_of_f64(*x) {
                Some(exact) => cmp_finite(d, &exact) == std::cmp::Ordering::Equal,
                // The double's expansion needs > 34 digits, so no decimal128
                // can equal it.
                None => false,
            }
        }
        BsonNum::Dec(o) => {
            if o.nan {
                return false;
            }
            if o.inf {
                return false;
            }
            cmp_finite(d, o) == std::cmp::Ordering::Equal
        }
    }
}

// ---------------------------------------------------------------------------
// Canonical numeric views, the shared model that makes Int32, Int64,
// Double and Decimal128 compare and encode identically.
// ---------------------------------------------------------------------------

impl Dec128 {
    /// Canonical form for equality and encoding: trailing zeros stripped,
    /// zero normalized to exp 0 and sign dropped.
    pub fn canonical(mut self) -> Self {
        if self.nan {
            return Dec128 {
                neg: false,
                nan: true,
                inf: false,
                coeff: 0,
                exp: 0,
            };
        }
        if self.inf {
            return self;
        }
        if self.coeff == 0 {
            return Dec128::zero(false);
        }
        while self.coeff.is_multiple_of(10) {
            self.coeff /= 10;
            self.exp += 1;
        }
        self
    }

    /// Adjusted exponent: the power of ten of the leading digit
    /// (`digits(coeff) - 1 + exp`).
    pub fn adj_exp(&self) -> i32 {
        (digits10(self.coeff) as i32) - 1 + self.exp
    }

    /// The 34-ASCII-digit big-endian encoding of the coefficient, fixed
    /// width so byte order equals digit order.
    pub fn digits34(&self) -> [u8; 34] {
        let mut out = [b'0'; 34];
        self.digits34_into(&mut out);
        out
    }

    /// The same 34 digits, written into `out`, no allocation.
    ///
    /// The coefficient of a decimal128 is at most 34 digits — [`decode`]
    /// maps an over-wide coefficient to zero, exactly as mongod reads it — so
    /// the digits fill the buffer from its right end.
    pub fn digits34_into(&self, out: &mut [u8]) {
        assert_eq!(out.len(), 34, "the digit buffer is 34 bytes wide");
        out.fill(b'0');
        let mut value = self.coeff;
        let mut i = 34;
        while value > 0 && i > 0 {
            i -= 1;
            out[i] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
}

/// The exact value of an integer as a decimal.
pub fn view_of_int(i: i64) -> Dec128 {
    Dec128 {
        neg: i < 0,
        nan: false,
        inf: false,
        coeff: i.unsigned_abs() as u128,
        exp: 0,
    }
    .canonical()
}

/// The decimal view of a double that keeps 15 significant digits.
///
/// # Provenance
///
/// This view is an independent implementation, written from the
/// **observed behaviour** of a live `mongod` 8.3.9: mongod turns a
/// double into a decimal by taking the double's value to 15 significant
/// digits, half-even, and writing the result with a coefficient of
/// exactly 15 digits. The probes are
/// `scripts/provenance/accumulators/probe_dec_view.py`:
///
/// * `$toDecimal` of `0.1` is `0.100000000000000`, of `1.5` is
///   `1.50000000000000`, of `1e308` is `1.00000000000000E+308` and of
///   `5e-324` is `4.94065645841247E-324`;
/// * `$add` of a decimal and a double adds the double's 15-digit view
///   (`D("1") + 0.1` is `1.100000000000000`, not the exact binary
///   expansion).
///
/// The exact binary64 value is rounded once, at the 15th digit. A NaN, an
/// infinity and a zero have nothing to round and keep the exact view.
pub fn double_view_15(x: f64) -> Dec128 {
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return view_of_double(x);
    }
    let (digits, appended) = exact_expansion(x);
    // The value is `digits × 10^(-2·appended)`; a coefficient of 15
    // digits puts the exponent that much away from the digit string.
    let mut exp = -2 * appended as i32 + digits.len() as i32 - 15;
    let mut coeff: u128 = 0;
    for &digit in digits.iter().take(15) {
        coeff = coeff * 10 + digit as u128;
    }
    if digits.len() > 15 {
        // Round at the 15th digit, half-even; the digits beyond it break
        // a tie.
        let round_digit = digits[15];
        let sticky = digits[16..].iter().any(|&digit| digit != 0);
        let round_up = round_digit > 5 || (round_digit == 5 && (sticky || coeff % 2 == 1));
        if round_up {
            if coeff == 999_999_999_999_999 {
                // 99..9 carries into 100..0: the leading digit moves one
                // power of ten up.
                coeff = 100_000_000_000_000;
                exp += 1;
            } else {
                coeff += 1;
            }
        }
    } else {
        // Fewer than 15 digits: pad the coefficient with zeros.
        coeff *= 10u128.pow((15 - digits.len()) as u32);
    }
    Dec128 {
        neg: x < 0.0,
        nan: false,
        inf: false,
        coeff,
        exp,
    }
}

/// The exact decimal digits of a double.
///
/// The value is `digits × 10^(-2·appended)`: the digit string of the
/// double's exact binary expansion, with the zeros that fall below the
/// decimal point appended to it.
fn exact_expansion(x: f64) -> (Vec<u8>, i64) {
    let bits = x.to_bits();
    let raw_exp = ((bits >> 52) & 0x7FF) as i64;
    let (mantissa, exponent) = if raw_exp == 0 {
        // A subnormal: the mantissa carries no implicit bit.
        ((bits & ((1u64 << 52) - 1)) as u128, -1074i64)
    } else {
        (
            ((bits & ((1u64 << 52) - 1)) | (1u64 << 52)) as u128,
            raw_exp - 1075,
        )
    };
    expansion_digits(mantissa, exponent)
}

/// A number held as two doubles: the leading one, and the rest of it.
///
/// Two doubles hold more precision than one does, so a total kept this
/// way can answer with more digits than the numbers that went into it:
/// ten `0.1`s come to `1.0`, not to the `0.9999999999999999` a plain
/// double sum gives (probed 8.3.9).
///
/// # Provenance
///
/// The two steps that keep the pair exact are the published algorithms:
/// the two-sum of Möller and Knuth ("Accurate calculation of sum of
/// floating-point numbers", Software: Practice and Experience, 1997),
/// which is exact for any two doubles, and Dekker's fast two-sum as Knuth
/// sets it out (The Art of Computer Programming, volume 2, section
/// 4.2.2), which is exact when the first operand is the larger in
/// magnitude. Both have been in the open literature for decades; what is
/// written here is this crate's own arrangement of them.
#[derive(Clone, Copy, Debug, Default)]
struct DoubleDouble {
    /// The leading double of the number.
    leading: f64,
    /// The rest of the number: what the leading double could not hold.
    rest: f64,
}

impl DoubleDouble {
    /// Fold one number into the pair.
    ///
    /// The rest of the pair is folded into the new number first, so that
    /// the pair keeps standing for the whole total, and the pair is then
    /// rebuilt around it.
    fn absorb(&mut self, x: f64) {
        let (folded, leftover) = fast_two_sum(x, self.rest);
        let (leading, dropped) = two_sum(self.leading, folded);
        self.leading = leading;
        self.rest = leftover + dropped;
    }
}

/// The two-sum of Möller and Knuth: the exact sum of two doubles, as an
/// unevaluated pair (the leading part, the rest).
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let a_prime = s - b;
    let b_prime = s - a_prime;
    (s, (a - a_prime) + (b - b_prime))
}

/// Dekker's fast two-sum: the same pair, exact when the first operand is
/// the larger in magnitude.
fn fast_two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let z = s - a;
    (s, b - z)
}

/// A running total that keeps more precision than one double holds.
///
/// The total is kept as a pair of doubles -- the leading one and the rest
/// of it -- and the plain running sum is kept beside it. A total whose
/// leading double is a NaN cannot be held in two doubles at all, and the
/// plain running sum answers for it then: it is the only part of the
/// total that can still say something (probed 8.3.9: `$sum` over
/// `[NaN, 1]` answers NaN).
#[derive(Clone, Debug)]
pub struct DoubleDoubleSum {
    /// The total, as a pair of doubles.
    ///
    /// `None` once the total has become a NaN: a NaN is not a number a
    /// pair of doubles can hold.
    total: Option<DoubleDouble>,
    /// The plain running sum: the answer when the total is a NaN.
    plain: f64,
}

impl Default for DoubleDoubleSum {
    fn default() -> DoubleDoubleSum {
        DoubleDoubleSum {
            total: Some(DoubleDouble::default()),
            plain: 0.0,
        }
    }
}

impl DoubleDoubleSum {
    /// Add one double to the total.
    pub fn add_double(&mut self, x: f64) {
        self.plain += x;
        let Some(total) = self.total.as_mut() else {
            // The total is already a NaN: the plain running sum is all
            // that is left of it.
            return;
        };
        total.absorb(x);
        if total.leading.is_nan() {
            self.total = None;
        }
    }

    /// Add one 64-bit integer to the total.
    ///
    /// The integer is split into two halves that are each exact as a
    /// double, and the halves are added one at a time.
    pub fn add_long(&mut self, x: i64) {
        const HALF: i64 = 1i64 << 32;
        let high = (x / HALF) * HALF;
        let low = x - high;
        self.add_double(low as f64);
        self.add_double(high as f64);
    }

    /// The total as one double.
    ///
    /// The plain running sum answers when the total is a NaN.
    pub fn get_double(&self) -> f64 {
        match &self.total {
            Some(total) => total.leading,
            None => self.plain,
        }
    }

    /// The total as the pair it is held as.
    pub fn get_pair(&self) -> (f64, f64) {
        match &self.total {
            Some(total) => (total.leading, total.rest),
            None => (self.plain, 0.0),
        }
    }

    /// The total as a decimal: the two halves added exactly, each read
    /// at its exact 34-digit decimal value.
    pub fn get_decimal(&self) -> Dec128 {
        match &self.total {
            Some(total) => dec_add(&view_of_double(total.leading), &view_of_double(total.rest)),
            None => view_of_double(self.plain),
        }
    }

    /// Does the total fit in a 64-bit integer?
    ///
    /// The boundaries are the probed ones: a total of exactly 2^63 is out
    /// of range (mongod answers a double there) and a total of exactly
    /// -2^63 is in it (mongod answers an int64).
    pub fn fits_long(&self) -> bool {
        const MIN: f64 = i64::MIN as f64;
        const MAX_AS_DOUBLE: f64 = 9_223_372_036_854_775_808.0; // 2^63, what `max()` casts to
        let Some(total) = &self.total else {
            return false;
        };
        if total.leading > MIN && total.leading < MAX_AS_DOUBLE {
            return true;
        }
        if total.leading == MAX_AS_DOUBLE {
            return total.rest < -0.5;
        }
        if total.leading == MIN {
            return total.rest >= -0.5;
        }
        false
    }

    /// The total as a 64-bit integer, rounded to nearest and halfway away
    /// from zero.
    pub fn get_long(&self) -> i64 {
        debug_assert!(self.fits_long());
        const MAX_AS_DOUBLE: f64 = 9_223_372_036_854_775_808.0;
        let Some(total) = &self.total else {
            return 0;
        };
        if total.leading == MAX_AS_DOUBLE {
            // The rest is below -0.5: the total rounds down to the
            // int64's maximum.
            let r = llround(total.rest) as i128 - i64::MIN as i128;
            return r as i64;
        }
        let sum_r = llround(total.leading);
        sum_r + llround((total.leading - sum_r as f64) + total.rest)
    }
}

/// `llround`: round to nearest, halfway away from zero (C99 llround).
fn llround(x: f64) -> i64 {
    x.round() as i64
}

/// The mongod model of a double as a decimal128: the exact binary expansion,
/// rounded to 34 significant digits, half-even. This is exactly how mongod
/// compares a Decimal128 against a Double and how `$toDecimal` converts.
pub fn view_of_double(x: f64) -> Dec128 {
    if x.is_nan() {
        return Dec128 {
            neg: false,
            nan: true,
            inf: false,
            coeff: 0,
            exp: 0,
        };
    }
    if x.is_infinite() {
        return Dec128 {
            neg: x < 0.0,
            nan: false,
            inf: true,
            coeff: 0,
            exp: 0,
        };
    }
    if x == 0.0 {
        return Dec128::zero(false);
    }
    let bits = x.to_bits();
    let neg = bits >> 63 == 1;
    let raw_exp = ((bits >> 52) & 0x7FF) as i64;
    let (m, q) = if raw_exp == 0 {
        ((bits & ((1u64 << 52) - 1)) as u128, -1074i64)
    } else {
        (
            ((bits & ((1u64 << 52) - 1)) | (1u64 << 52)) as u128,
            raw_exp - 1075,
        )
    };
    let (digits, appended) = expansion_digits(m, q);
    round_digits_to_dec128(digits, appended, neg)
}

/// The full decimal digit string of `m × 2^q` (no sign, no leading zeros),
/// plus the count of appended trailing zeros below the decimal point, computed
/// with a tiny base-10^9 bignum. Exact by construction.
///
/// The value equals `digits_int × 10^(-2·appended)`.
fn expansion_digits(m: u128, q: i64) -> (Vec<u8>, i64) {
    const BASE: u64 = 1_000_000_000;
    // Start from m in base 10^9 limbs (little-endian).
    let mut limbs: Vec<u64> = {
        let mut v = m;
        let mut out = Vec::new();
        while v > 0 {
            out.push((v % BASE as u128) as u64);
            v /= BASE as u128;
        }
        if out.is_empty() {
            out.push(0);
        }
        out
    };
    let mut appended: i64 = 0;
    if q >= 0 {
        // Integer: multiply by 2 q times.
        for _ in 0..q {
            mul_small(&mut limbs, 2, BASE);
        }
    } else {
        // m × 2^q = (m × 5^k) × 10^(-k): multiply by 5^k, then the appended
        // zeros account for the ÷10^k.
        for _ in 0..(-q) {
            mul_small(&mut limbs, 5, BASE);
        }
        appended = -q;
    }
    // Flatten to decimal digits.
    let mut digits = Vec::new();
    for (i, limb) in limbs.iter().enumerate().rev() {
        let chunk = if i == limbs.len() - 1 {
            format!("{}", limb)
        } else {
            format!("{:09}", limb)
        };
        for b in chunk.bytes() {
            digits.push(b - b'0');
        }
    }
    // Strip leading zeros (keep at least one digit).
    let first = digits
        .iter()
        .position(|&d| d != 0)
        .unwrap_or(digits.len() - 1);
    digits.drain(..first);
    // Append the k zeros below the decimal point: value = digits_int ×
    // 10^(-2·appended) with digits_int now the full digit string.
    digits.resize(digits.len() + appended as usize, 0);
    (digits, appended)
}

fn mul_small(limbs: &mut Vec<u64>, factor: u64, base: u64) {
    let mut carry: u64 = 0;
    for limb in limbs.iter_mut() {
        let v = (*limb as u128) * (factor as u128) + carry as u128;
        *limb = (v % base as u128) as u64;
        carry = (v / base as u128) as u64;
    }
    while carry > 0 {
        limbs.push(carry % base);
        carry /= base;
    }
}

/// Round the digit string of `m × 2^q` to 34 significant digits, half-even,
/// and pack into a Dec128. `value = digits_int × 10^(-2·appended)`.
fn round_digits_to_dec128(digits: Vec<u8>, appended: i64, neg: bool) -> Dec128 {
    const KEEP: usize = 34;
    if digits.iter().all(|&d| d == 0) {
        return Dec128::zero(false);
    }
    if digits.len() <= KEEP {
        let mut coeff: u128 = 0;
        for &d in &digits {
            coeff = coeff * 10 + d as u128;
        }
        // Value = coeff × 10^(-2·appended); trailing zeros strip in canonical.
        let dec = Dec128 {
            neg,
            nan: false,
            inf: false,
            coeff,
            exp: -2 * appended as i32,
        };
        return dec.canonical();
    }
    // Round at digit KEEP; the tie rule needs to know whether anything
    // nonzero follows the round digit.
    let round_digit = digits[KEEP];
    let sticky = digits[KEEP + 1..].iter().any(|&d| d != 0);
    let mut coeff: u128 = 0;
    for &d in &digits[..KEEP] {
        coeff = coeff * 10 + d as u128;
    }
    // Adjusted exponent: leading digit position = (len-1) + (-2·appended).
    let mut adj = (digits.len() as i32 - 1) - 2 * appended as i32;
    let round_up = round_digit > 5 || (round_digit == 5 && (sticky || coeff % 2 == 1));
    if round_up {
        if coeff == 10u128.pow(KEEP as u32) - 1 {
            // 99..9 → 100..0: the leading digit moves one power up.
            coeff = 10u128.pow(KEEP as u32 - 1);
            adj += 1;
        } else {
            coeff += 1;
        }
    }
    let dec = Dec128 {
        neg,
        nan: false,
        inf: false,
        coeff,
        exp: adj - (KEEP as i32 - 1),
    };
    dec.canonical()
}

/// Total comparison of two decimal views, NaN == NaN and NaN < everything,
/// infinities order by sign, finites by cmp_finite. This is mongod's numeric
/// total order.
pub fn cmp_views(a: &Dec128, b: &Dec128) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.nan, b.nan) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }
    match (a.inf, b.inf) {
        (true, true) => return a.neg.cmp(&b.neg),
        (true, false) => {
            return if a.neg {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (false, true) => {
            return if b.neg {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        _ => {}
    }
    cmp_finite(a, b)
}

// ---------------------------------------------------------------------------
// Native arithmetic, mongod's BID128 semantics, probed on 8.3.9
// (probe20/20b/20c: grid exponent rules, half-even quantization, ±Inf on
// overflow, clamp-with-rounding underflow, per-op zero-exponent adoption)
// ---------------------------------------------------------------------------

/// Little-endian decimal digits: `digits[i]` sits at `10^(exp + i)`. The
/// grid position of the lowest digit is semantic, BID128 results keep
/// their zeros (0.5 + 0.5 → coefficient 10 at exp −1, printed "1.0").
type Digits = Vec<u8>;

/// Coefficient → little-endian digit vector (a zero yields `[0]`).
fn coeff_digits(mut c: u128) -> Digits {
    let mut out = Vec::with_capacity(34);
    if c == 0 {
        out.push(0);
    }
    while c > 0 {
        out.push((c % 10) as u8);
        c /= 10;
    }
    out
}

/// Drop the most-significant zero digits; true when the value is zero.
fn trim_high(digits: &mut Digits) -> bool {
    while digits.len() > 1 && *digits.last().unwrap() == 0 {
        digits.pop();
    }
    digits.len() == 1 && digits[0] == 0
}

/// Pack little-endian digits into a coefficient (`None` when > 34 digits).
fn digits_to_coeff(digits: &[u8]) -> Option<u128> {
    if digits.len() > 34 {
        return None;
    }
    let mut c: u128 = 0;
    for d in digits.iter().rev() {
        c = c * 10 + *d as u128;
    }
    Some(c)
}

fn nan_view() -> Dec128 {
    Dec128 {
        neg: false,
        nan: true,
        inf: false,
        coeff: 0,
        exp: 0,
    }
}

fn inf_view(neg: bool) -> Dec128 {
    Dec128 {
        neg,
        nan: false,
        inf: true,
        coeff: 0,
        exp: 0,
    }
}

/// Clamp an exact (coefficient, exponent) into a representable Dec128:
/// adjusted exponent > 6144 → ±Infinity; exponent < −6176 → shift up with
/// half-even coefficient rounding (total underflow → zero at −6176); a zero
/// coefficient clamps its exponent into range.
fn finish_finite(neg: bool, coeff: u128, exp: i64) -> Dec128 {
    if coeff == 0 {
        return Dec128 {
            neg,
            nan: false,
            inf: false,
            coeff: 0,
            exp: exp.clamp(-6176, 6144) as i32,
        };
    }
    let adj = exp + digits10(coeff) as i64 - 1;
    if adj > 6144 {
        return inf_view(neg);
    }
    if exp < -6176 {
        // Only representable at exp ≥ −6176: scale the coefficient down,
        // half-even with sticky from the dropped digits.
        let shift = (-6176 - exp) as u32;
        let mut dropped = 0u8;
        let mut sticky = false;
        let mut c = coeff;
        for _ in 0..shift.min(40) {
            dropped = (c % 10) as u8;
            sticky = sticky || dropped != 0;
            c /= 10;
            if c == 0 {
                break;
            }
        }
        let round_up = dropped > 5 || (dropped == 5 && (sticky || c % 2 == 1));
        if round_up {
            c += 1;
        }
        return Dec128 {
            neg,
            nan: false,
            inf: false,
            coeff: c,
            exp: -6176,
        };
    }
    Dec128 {
        neg,
        nan: false,
        inf: false,
        coeff,
        exp: exp as i32,
    }
}

/// Round an exact magnitude to 34 significant digits, half-even, into the
/// 34-digit-normalized form (`exp = adj − 33`). `digits` is little-endian
/// with its lowest digit at `exp`; overflow beyond adj 6144 → ±Infinity.
fn quantize34(neg: bool, digits: &[u8], exp: i64) -> Dec128 {
    let total = digits.len() as i64;
    let keep = total.min(34) as usize;
    let mut coeff: u128 = 0;
    for &d in digits[total as usize - keep..].iter().rev() {
        coeff = coeff * 10 + d as u128;
    }
    let round_digit = if total > 34 {
        digits[total as usize - 35]
    } else {
        0
    };
    let sticky = total > 35 && digits[..total as usize - 35].iter().any(|&d| d != 0);
    let mut adj = exp + total - 1;
    let round_up = round_digit > 5 || (round_digit == 5 && (sticky || coeff % 2 == 1));
    if round_up {
        if coeff == 10u128.pow(keep as u32) - 1 {
            coeff = 10u128.pow(keep as u32 - 1);
            adj += 1;
        } else {
            coeff += 1;
        }
    }
    finish_finite(neg, coeff, adj - 33)
}

/// BID128 add/sub (probed): the result lives on the `min(e1, e2)` grid; the
/// grid form is kept while the adjusted exponent stays below 34 and the
/// grid span fits 34 digits; otherwise quantize to 34 digits (9E+33 +
/// 9E+33 → 1.800…0E+34). Zero results adopt the grid (9E+100 − 9E+100 →
/// 0E+100).
fn add_sub_views(a: &Dec128, b: &Dec128, sub: bool) -> Dec128 {
    if a.nan || b.nan {
        return nan_view();
    }
    if a.inf || b.inf {
        let a_neg = a.neg;
        let b_neg = b.neg != sub;
        if a.inf && b.inf {
            if a_neg == b_neg {
                return inf_view(a_neg);
            }
            return nan_view();
        }
        return inf_view(if a.inf { a_neg } else { b_neg });
    }
    let x_neg = a.neg;
    let y_neg = b.neg != sub;
    let grid = (a.exp as i64).min(b.exp as i64);
    // Align both to the grid: zeros occupy the low digit positions.
    let align = |coeff: u128, exp: i64| -> Digits {
        let mut d = vec![0u8; (exp - grid) as usize];
        d.extend(coeff_digits(coeff));
        d
    };
    let xd = align(a.coeff, a.exp as i64);
    let yd = align(b.coeff, b.exp as i64);
    let width = xd.len().max(yd.len());
    if x_neg == y_neg {
        let mut digits = Vec::with_capacity(width + 1);
        let mut carry = 0u8;
        for i in 0..width {
            let s = xd.get(i).copied().unwrap_or(0) + yd.get(i).copied().unwrap_or(0) + carry;
            digits.push(s % 10);
            carry = s / 10;
        }
        if carry > 0 {
            digits.push(carry);
        }
        if trim_high(&mut digits) {
            return Dec128 {
                neg: false,
                nan: false,
                inf: false,
                coeff: 0,
                exp: grid as i32,
            };
        }
        fit_add(x_neg, digits, grid)
    } else {
        // Magnitude compare: same-width vectors, so lexical order is value
        // order. u128 arithmetic would overflow at ~12k-digit grids.
        let mut ord = std::cmp::Ordering::Equal;
        for i in (0..width).rev() {
            let av = xd.get(i).copied().unwrap_or(0);
            let bv = yd.get(i).copied().unwrap_or(0);
            if av != bv {
                ord = av.cmp(&bv);
                break;
            }
        }
        if ord == std::cmp::Ordering::Equal {
            return Dec128 {
                neg: false,
                nan: false,
                inf: false,
                coeff: 0,
                exp: grid as i32,
            };
        }
        let (big, small, neg) = if ord == std::cmp::Ordering::Greater {
            (&xd, &yd, x_neg)
        } else {
            (&yd, &xd, y_neg)
        };
        let mut digits = vec![0u8; width];
        let mut borrow = 0i8;
        for (i, digit) in digits.iter_mut().enumerate().take(width) {
            let d = big.get(i).copied().unwrap_or(0) as i8
                - small.get(i).copied().unwrap_or(0) as i8
                - borrow;
            if d < 0 {
                *digit = (d + 10) as u8;
                borrow = 1;
            } else {
                *digit = d as u8;
                borrow = 0;
            }
        }
        debug_assert_eq!(borrow, 0);
        if trim_high(&mut digits) {
            return Dec128 {
                neg: false,
                nan: false,
                inf: false,
                coeff: 0,
                exp: grid as i32,
            };
        }
        fit_add(neg, digits, grid)
    }
}

/// Add/sub fit: grid form while adj < 34 and the span fits; 34-digit grid
/// padding when adj ≥ 34 with short digits; quantize34 when the span
/// overflows 34 digits (1 + 1E−6176 → 1.000…0).
fn fit_add(neg: bool, digits: Digits, exp: i64) -> Dec128 {
    debug_assert!(!trim_high(&mut digits.clone()));
    let d = digits.len() as i64;
    let adj = exp + d - 1;
    if d <= 34 && adj < 34 {
        match digits_to_coeff(&digits) {
            Some(c) => Dec128 {
                neg,
                nan: false,
                inf: false,
                coeff: c,
                exp: exp as i32,
            },
            None => quantize34(neg, &digits, exp),
        }
    } else if d <= 34 {
        // Adjusted exponent ≥ 34 with short digits: BID128 pads the
        // coefficient down to the 34-digit grid (zeros BELOW the value).
        let mut padded = vec![0u8; (34 - d) as usize];
        padded.extend_from_slice(&digits);
        let coeff = digits_to_coeff(&padded).unwrap();
        Dec128 {
            neg,
            nan: false,
            inf: false,
            coeff,
            exp: (adj - 33) as i32,
        }
    } else {
        quantize34(neg, &digits, exp)
    }
}

/// BID128 multiply (probed): exact coefficient product at `e1 + e2`, no
/// zero-stripping (0.5 × 2 → "1.0"); a 35+-digit product rounds half-even
/// to 34 digits; a zero result adopts `e1 + e2` (0 × 9.9E+6111 → 0E+6110).
fn mul_views(a: &Dec128, b: &Dec128) -> Dec128 {
    if a.nan || b.nan {
        return nan_view();
    }
    let neg = a.neg != b.neg;
    if a.inf || b.inf {
        if a.is_zero() || b.is_zero() {
            return nan_view();
        }
        return inf_view(neg);
    }
    if a.is_zero() || b.is_zero() {
        return finish_finite(neg, 0, a.exp as i64 + b.exp as i64);
    }
    let x = coeff_digits(a.coeff);
    let y = coeff_digits(b.coeff);
    let mut digits = vec![0u8; x.len() + y.len()];
    for (i, &xi) in x.iter().enumerate() {
        if xi == 0 {
            continue;
        }
        let mut carry = 0u8;
        for (j, &yj) in y.iter().enumerate() {
            let v = digits[i + j] + xi * yj + carry;
            digits[i + j] = v % 10;
            carry = v / 10;
        }
        let mut k = i + y.len();
        while carry > 0 {
            let v = digits[k] + carry;
            digits[k] = v % 10;
            carry = v / 10;
            k += 1;
        }
    }
    let exp = a.exp as i64 + b.exp as i64;
    trim_high(&mut digits);
    match digits_to_coeff(&digits) {
        Some(c) => finish_finite(neg, c, exp),
        None => quantize34(neg, &digits, exp),
    }
}

/// Division. Callers reject a zero divisor first (mongod: "can't $divide by
/// zero"); this path still handles it as IEEE ±Inf for internal uses.
/// Exact quotients take the smallest-exponent integer form (3/2 → 1.5);
/// inexact quotients quantize to 34 digits (1/3 → 34 threes).
fn div_views(a: &Dec128, b: &Dec128) -> Dec128 {
    if a.nan || b.nan {
        return nan_view();
    }
    let neg = a.neg != b.neg;
    if a.inf && b.inf {
        return nan_view();
    }
    if a.inf {
        return inf_view(neg);
    }
    if b.inf {
        return finish_finite(neg, 0, 0);
    }
    if b.is_zero() {
        return inf_view(neg);
    }
    if a.is_zero() {
        return finish_finite(neg, 0, a.exp as i64 - b.exp as i64);
    }
    // value = (N × 10^shift) / D, with N = a.coeff, D = b.coeff.
    let d_val = b.coeff;
    let shift = a.exp as i64 - b.exp as i64;
    let mut nd = coeff_digits(a.coeff);
    if shift > 0 {
        let mut z = vec![0u8; shift as usize];
        z.extend_from_slice(&nd);
        nd = z;
    }
    let bottom = a.exp as i64; // exp of nd[0]
    let top = bottom + nd.len() as i64 - 1;
    let mut rem: u128 = 0;
    let mut quo: Vec<u8> = Vec::new(); // generation order: high → low
    let mut first_sig: Option<i64> = None;
    let mut p_last: i64 = 0;
    let mut exact = false;
    let mut gen = 0usize;
    let digit_at = |p: i64| -> u128 {
        let idx = p - bottom;
        if idx < 0 || idx >= nd.len() as i64 {
            0
        } else {
            nd[idx as usize] as u128
        }
    };
    for p in (bottom..=top).rev() {
        let cur = rem * 10 + digit_at(p);
        let qd = cur / d_val;
        rem = cur % d_val;
        if first_sig.is_none() && qd != 0 {
            first_sig = Some(p);
        }
        if first_sig.is_some() {
            quo.push(qd as u8);
            p_last = p;
            gen += 1;
        }
        if rem == 0 && first_sig.is_some() {
            exact = true;
            break;
        }
        if gen >= 36 {
            break;
        }
    }
    if !exact && gen < 36 {
        // Fractional zeros below N's grid until the remainder dies or we
        // have enough digits (34 keep + guard + sticky knowledge).
        let mut p = bottom - 1;
        while p > bottom - 40 && gen < 36 {
            let cur = rem * 10;
            let qd = cur / d_val;
            rem = cur % d_val;
            if first_sig.is_none() && qd != 0 {
                first_sig = Some(p);
            }
            if first_sig.is_some() {
                quo.push(qd as u8);
                p_last = p;
                gen += 1;
            }
            if rem == 0 && first_sig.is_some() {
                exact = true;
                break;
            }
            p -= 1;
        }
    }
    let Some(first) = first_sig else {
        // Quotient < 10^(bottom − 40): underflows to zero at the clamp.
        return finish_finite(neg, 0, bottom - 40);
    };
    let _ = first;
    if exact {
        // Strip the quotient's lowest zero digits: minimal integer form
        // (probed: 3/2 → 1.5, 1/4 → 0.25, 2/1 → 2).
        while quo.len() > 1 && *quo.last().unwrap() == 0 {
            quo.pop();
            p_last += 1;
        }
    }
    // To little-endian: digits[0] at p_last.
    let mut le: Digits = quo;
    le.reverse();
    if exact {
        match digits_to_coeff(&le) {
            Some(c) => finish_finite(neg, c, p_last),
            None => quantize34(neg, &le, p_last),
        }
    } else {
        quantize34(neg, &le, p_last)
    }
}

/// BID128 remainder (probed): truncated-division remainder, sign follows
/// the DIVIDEND, result in natural minimal form (−7.5 % 2 → −1.5).
fn mod_views(a: &Dec128, b: &Dec128) -> Dec128 {
    if a.nan || b.nan {
        return nan_view();
    }
    if a.inf {
        return nan_view();
    }
    if b.inf {
        // IEEE fmod(x, ±Inf) = x.
        return a.clone();
    }
    if b.is_zero() {
        return nan_view();
    }
    if a.is_zero() {
        return finish_finite(false, 0, a.exp as i64);
    }
    let ga = a.exp as i64;
    let gb = b.exp as i64;
    let (rem, exp) = if ga >= gb {
        // r = (A × 10^(ga−gb)) mod B, at exponent gb. Digit-wise to keep the
        // running remainder < B (≤ 10^34 fits u128).
        let mut r: u128 = 0;
        let digits = coeff_digits(a.coeff);
        for &d in digits.iter().rev() {
            r = (r * 10 + d as u128) % b.coeff;
        }
        for _ in 0..(ga - gb) {
            r = (r * 10) % b.coeff;
        }
        (r, gb)
    } else {
        // a = A×10^ga with ga < gb: r = A mod (B×10^(gb−ga)) at ga, when the
        // lifted divisor fits u128; otherwise |b| > |a| and r = a.
        match checked_pow10(b.coeff, (gb - ga) as u32) {
            Some(lifted) => (a.coeff % lifted, ga),
            None => return a.clone(),
        }
    };
    finish_finite(a.neg, rem, exp)
}

/// Public arithmetic entry points. NaN/Infinity shapes are handled inside.
pub fn dec_add(a: &Dec128, b: &Dec128) -> Dec128 {
    add_sub_views(a, b, false)
}

/// mongod's `$add` accumulates into an EMPTY decimal accumulator, so the
/// first operand is added to zero. BID128's `0 + y` path returns `y` with the
/// "preferred exponent": the coefficient is expanded toward 34 digits and the
/// exponent pulled toward zero by
/// `scale = min(34 − digits(y), y.exp − 0)` (bid128_add.c's zero branch).
/// Probed: 9E+32 + 9E+32 → 1.8…0E+33 (34-digit coefficient), while
/// 0.5 + 0.5 stays 1.0 (a negative exponent is left alone).
pub fn expand_zero_add(y: &Dec128) -> Dec128 {
    if y.nan || y.inf || y.is_zero() {
        return y.clone();
    }
    if y.exp <= 0 {
        // The zero's exponent (0) is not below y's, y is returned as is.
        return y.clone();
    }
    let digits = digits10(y.coeff) as i64;
    let scale = (34 - digits).min(y.exp as i64);
    if scale <= 0 {
        return y.clone();
    }
    let coeff = match checked_pow10(y.coeff, scale as u32) {
        Some(c) => c,
        None => return y.clone(),
    };
    Dec128 {
        neg: y.neg,
        nan: false,
        inf: false,
        coeff,
        exp: y.exp - scale as i32,
    }
}

pub fn dec_sub(a: &Dec128, b: &Dec128) -> Dec128 {
    add_sub_views(a, b, true)
}

pub fn dec_mul(a: &Dec128, b: &Dec128) -> Dec128 {
    mul_views(a, b)
}

pub fn dec_div(a: &Dec128, b: &Dec128) -> Dec128 {
    div_views(a, b)
}

pub fn dec_mod(a: &Dec128, b: &Dec128) -> Dec128 {
    mod_views(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d128(s: &str) -> Decimal128 {
        s.parse::<Decimal128>().unwrap()
    }

    fn dec(s: &str) -> Dec128 {
        decode(&d128(s))
    }

    /// Every expectation below is a probe20/20b/20c output from the live
    /// mongod 8.3.9 reference, the exact string mongod returned.
    fn show(v: Dec128) -> String {
        match encode(&v) {
            Some(e) => e.to_string(),
            None => format!("unencodable {:?}", v),
        }
    }

    /// mongod's text index weight conversion, probed against mongod
    /// 8.3.9: round half to even, then saturate at the int32 range.
    #[test]
    fn a_weight_rounds_half_to_even_and_saturates() {
        assert_eq!(dec_to_i32_half_even(&d128("2.5")), 2);
        assert_eq!(dec_to_i32_half_even(&d128("3.5")), 4);
        assert_eq!(dec_to_i32_half_even(&d128("0.5")), 0);
        assert_eq!(dec_to_i32_half_even(&d128("99.5")), 100);
        assert_eq!(dec_to_i32_half_even(&d128("99999.5")), 100000);
        assert_eq!(dec_to_i32_half_even(&d128("1E20")), i32::MAX);
        assert_eq!(dec_to_i32_half_even(&d128("-1.5")), -2);
        assert_eq!(dec_to_i32_half_even(&d128("NaN")), 0);
        assert_eq!(dec_to_i32_half_even(&d128("Infinity")), i32::MAX);
        assert_eq!(dec_to_i32_half_even(&d128("-Infinity")), i32::MIN);
    }

    #[test]
    fn probed_over_wide_coefficient_reads_as_zero() {
        // A decimal128's coefficient is at most 10**34 - 1 (34 digits). A
        // wider one is not representable, and mongod READS such a value as
        // ZERO. Probed 8.3.9 with raw OP_MSG bytes (mongosh cannot write an
        // over-wide coefficient): a document holding a decimal128 whose
        // coefficient is 10**34 matches `{a: {$eq: 0}}` and
        // `{a: {$lte: 0}}`, and does NOT match `{a: {$gt: 0}}`.
        //
        // The canonical `bson` crate agrees: its coefficient parser rejects a
        // coefficient above 10**34 - 1 and replaces it with zero
        // ("Invalid coefficients get silently replaced with zero",
        // bson 3.1.0 `src/decimal128.rs`).
        let over = Decimal128::from_bytes(
            // small form, exponent 0, coefficient 10**34
            {
                let mut b = [0u8; 16];
                let v: u128 = (6176u128 << 113) | 10u128.pow(34);
                b.copy_from_slice(&v.to_le_bytes());
                b
            },
        );
        let d = decode(&over);
        assert_eq!(d.coeff, 0, "an over-wide coefficient reads as zero");
        assert_eq!(d.exp, 0, "the exponent is untouched");

        // The largest LEGAL coefficient (34 nines) is untouched.
        let legal = Decimal128::from_bytes({
            let mut b = [0u8; 16];
            let v: u128 = (6176u128 << 113) | (10u128.pow(34) - 1);
            b.copy_from_slice(&v.to_le_bytes());
            b
        });
        assert_eq!(decode(&legal).coeff, 10u128.pow(34) - 1);

        // The LARGE form carries the coefficient prefix `100` plus 111 low
        // bits, so its coefficient is always >= 2**113 = 1.038e34, which is
        // over the 34-digit limit too — mongod reads it as zero as well.
        // Probed 8.3.9: a large-form value matches `{a: {$eq: 0}}` and
        // `{a: {$lte: 0}}` and does not match `{a: {$gt: 0}}`.
        let large = Decimal128::from_bytes({
            let mut b = [0u8; 16];
            let v: u128 = (1u128 << 126) | (1u128 << 125) | (6176u128 << 111);
            b.copy_from_slice(&v.to_le_bytes());
            b
        });
        let d = decode(&large);
        assert_eq!(d.coeff, 0, "a large-form coefficient is over-wide too");
        assert_eq!(d.exp, 0, "the exponent is untouched");
    }

    #[test]
    fn probed_add_sub_grid_rules() {
        // grid form when adj < 34 and span fits
        assert_eq!(show(dec_add(&dec("123"), &dec("123"))), "246");
        assert_eq!(show(dec_add(&dec("1"), &dec("2"))), "3");
        assert_eq!(show(dec_add(&dec("0.5"), &dec("0.5"))), "1.0");
        assert_eq!(show(dec_add(&dec("0.1"), &dec("0.2"))), "0.3");
        assert_eq!(show(dec_sub(&dec("0.3"), &dec("0.2"))), "0.1");
        assert_eq!(show(dec_add(&dec("9E-10"), &dec("9E-10"))), "1.8E-9");
        // mongod's shell renders coeff 18 exp 30 as a plain integer; the
        // encoding (what the wire carries) is what must match.
        let v = dec_add(&dec("9E+30"), &dec("9E+30"));
        assert_eq!((v.coeff, v.exp), (18, 30));
        // adj ≥ 34 → 34-digit grid padding
        assert_eq!(
            show(dec_add(&dec("9E+33"), &dec("9E+33"))),
            "1.800000000000000000000000000000000E+34"
        );
        assert_eq!(
            show(dec_add(&dec("1E+34"), &dec("1E+34"))),
            "2.000000000000000000000000000000000E+34"
        );
        assert_eq!(
            show(dec_add(&dec("9E+100"), &dec("9E+100"))),
            "1.800000000000000000000000000000000E+101"
        );
        assert_eq!(
            show(dec_add(&dec("9E+6111"), &dec("9E+6111"))),
            "1.800000000000000000000000000000000E+6112"
        );
        assert_eq!(
            show(dec_add(&dec("9E+6111"), &dec("1E+6111"))),
            "1.000000000000000000000000000000000E+6112"
        );
        // grid span > 34 → quantize
        assert_eq!(
            show(dec_add(&dec("1"), &dec("1E-6176"))),
            "1.000000000000000000000000000000000"
        );
        assert_eq!(
            show(dec_sub(&dec("1E+6000"), &dec("1"))),
            "1.000000000000000000000000000000000E+6000"
        );
        // zero adopts the grid
        assert_eq!(show(dec_sub(&dec("9E+100"), &dec("9E+100"))), "0E+100");
        // far-exponent add keeps 34 digits
        assert_eq!(
            show(dec_add(
                &dec("1234567890123456789012345678901234"),
                &dec("1")
            )),
            "1234567890123456789012345678901235"
        );
    }

    #[test]
    fn probed_mul_rules() {
        // natural minimal coefficient, no zero-stripping of the product form
        assert_eq!(show(dec_mul(&dec("3"), &dec("2"))), "6");
        assert_eq!(show(dec_mul(&dec("0.5"), &dec("2"))), "1.0");
        assert_eq!(show(dec_mul(&dec("0.05"), &dec("2"))), "0.10");
        assert_eq!(show(dec_mul(&dec("1E+2"), &dec("1E+2"))), "1E+4");
        assert_eq!(show(dec_mul(&dec("1E-10"), &dec("2"))), "2E-10");
        assert_eq!(show(dec_mul(&dec("9E+33"), &dec("2"))), "1.8E+34");
        assert_eq!(show(dec_mul(&dec("1E+100"), &dec("2"))), "2E+100");
        assert_eq!(show(dec_mul(&dec("9E+6110"), &dec("2"))), "1.8E+6111");
        assert_eq!(show(dec_mul(&dec("1.5E+6111"), &dec("2"))), "3.0E+6111");
        // 35-digit product rounds half-even
        assert_eq!(
            show(dec_mul(
                &dec("9999999999999999999999999999999999"),
                &dec("9")
            )),
            "8.999999999999999999999999999999999E+34"
        );
        // zero result adopts e1+e2
        assert_eq!(show(dec_mul(&dec("0"), &dec("9.9E+6111"))), "0E+6110");
        // underflow clamp
        assert_eq!(show(dec_mul(&dec("1E-6176"), &dec("0.001"))), "0E-6176");
        // overflow → Infinity
        assert_eq!(
            show(dec_mul(
                &dec("9.999999999999999999999999999999999E+6111"),
                &dec("9.9E+6111")
            )),
            "Infinity"
        );
    }

    #[test]
    fn probed_div_rules() {
        assert_eq!(show(dec_div(&dec("3"), &dec("2"))), "1.5");
        assert_eq!(show(dec_div(&dec("1"), &dec("4"))), "0.25");
        assert_eq!(show(dec_div(&dec("1"), &dec("8"))), "0.125");
        assert_eq!(show(dec_div(&dec("2"), &dec("1"))), "2");
        assert_eq!(
            show(dec_div(&dec("1"), &dec("3"))),
            "0.3333333333333333333333333333333333"
        );
        assert_eq!(
            show(dec_div(&dec("10"), &dec("3"))),
            "3.333333333333333333333333333333333"
        );
        assert_eq!(show(dec_div(&dec("1E+6111"), &dec("1E-6111"))), "Infinity");
    }

    #[test]
    fn probed_mod_rules() {
        assert_eq!(show(dec_mod(&dec("7.5"), &dec("2"))), "1.5");
        assert_eq!(show(dec_mod(&dec("10.5"), &dec("3.2"))), "0.9");
        assert_eq!(show(dec_mod(&dec("-7.5"), &dec("2"))), "-1.5");
        assert_eq!(show(dec_mod(&dec("7.5"), &dec("-2"))), "1.5");
        assert_eq!(show(dec_mod(&dec("1E+6111"), &dec("3"))), "1");
        assert_eq!(show(dec_mod(&dec("10"), &dec("3"))), "1");
        assert_eq!(show(dec_mod(&dec("0"), &dec("5"))), "0");
        // sign follows the dividend
        assert_eq!(show(dec_mod(&dec("15"), &dec("10"))), "5");
    }

    #[test]
    fn probed_specials_and_encode_range() {
        // NaN/Inf propagation (probed)
        assert!(dec_add(&dec("NaN"), &dec("1")).nan);
        assert!(dec_mul(&dec("NaN"), &dec("2")).nan);
        assert!(dec_sub(&dec("Infinity"), &dec("Infinity")).nan);
        assert!(dec_div(&dec("Infinity"), &dec("Infinity")).nan);
        assert_eq!(show(dec_add(&dec("Infinity"), &dec("1"))), "Infinity");
        assert_eq!(
            show(dec_add(&dec("-Infinity"), &dec("-Infinity"))),
            "-Infinity"
        );
        // exponent 6112 encodes (mongod's BID128 range is [-6176, 6144])
        assert_eq!(show(dec_mul(&dec("9.9E+6111"), &dec("10"))), "9.90E+6112");
        // partial underflow keeps what it can
        assert_eq!(show(dec_sub(&dec("1E-6176"), &dec("1E-6175"))), "-9E-6176");
    }

    #[test]
    fn probed_double_view_15() {
        // mongod's double-to-decimal coercion: the 15-digit quantize of the
        // exact binary value (the default 15-digit rounding of a double).
        let v = double_view_15(0.1);
        assert_eq!((v.coeff, v.exp), (100_000_000_000_000, -15));
        // 1e308's 15-digit view keeps 15 significant digits.
        assert_eq!(show(double_view_15(1e308)), "1.00000000000000E+308");
        // The exact 34-digit view is a different thing, it is what the
        // double-double summation and decimal/double COMPARISON use.
        let exact = view_of_double(0.1);
        assert_eq!(exact.coeff, 1_000_000_000_000_000_055_511_151_231_257_827);
    }

    #[test]
    fn probed_double_double_sum() {
        // $sum [0.1 (double), 1 (decimal)] (probe): the double lane is
        // summed with mongod's compensated double-double sum, converted with
        // the exact 34-digit view, then added to the decimal lane.
        let mut dd = DoubleDoubleSum::default();
        dd.add_double(0.1);
        let v = dec_add(&dd.get_decimal(), &dec("1"));
        assert_eq!(show(v), "1.100000000000000005551115123125783");
        // longs stay exact through the split path
        let mut dd = DoubleDoubleSum::default();
        dd.add_long(i64::MAX);
        dd.add_long(i64::MAX);
        assert_eq!(dd.get_double(), 18446744073709551616.0);
        // 2×i64::MAX overflows the long lane: mongod promotes to double.
        assert!(!dd.fits_long());
        // getLong rounds half-away-from-zero, then the compensation step
        // subtracts (mongod's getLong returns 2 for a sum of 2.5).
        let mut dd = DoubleDoubleSum::default();
        dd.add_double(2.5);
        assert_eq!(dd.get_long(), 2);
    }

    #[test]
    fn probed_byte_parity_with_mongod() {
        // Every expectation is the RAW BSON bytes mongod 8.3.9 returned for the
        // same expression (probe: decprobe.rs over the official driver).
        // Byte parity, not just value parity.
        fn hexbytes(s: &str) -> Vec<u8> {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        }
        fn check(label: &str, got: Dec128, want_hex: &str) {
            let want = hexbytes(want_hex);
            let got_bytes = encode(&got).expect("encodable").bytes().to_vec();
            assert_eq!(
                got_bytes, want,
                "{label}: kryptondb {:?} vs mongod bytes {want_hex}",
                got
            );
        }
        fn d(s: &str) -> Dec128 {
            dec(s)
        }

        // ---- add: the sum expands the first operand (0 + y) ----
        check(
            "add 9E33+9E33",
            dec_add(&expand_zero_add(&d("9E+33")), &d("9E+33")),
            "0000000012d728666f98ae31bf584230",
        );
        check(
            "add 5E33+5E33",
            dec_add(&expand_zero_add(&d("5E+33")), &d("5E+33")),
            "000000000a5bc138938d44c64d314230",
        );
        check(
            "add 1E33+1E33",
            dec_add(&expand_zero_add(&d("1E+33")), &d("1E+33")),
            "0000000014b68271261b898c9b624030",
        );
        check(
            "add 9E32+9E32",
            dec_add(&expand_zero_add(&d("9E+32")), &d("9E+32")),
            "0000000012d728666f98ae31bf584030",
        );
        check(
            "add 123+123",
            dec_add(&expand_zero_add(&d("123")), &d("123")),
            "f6000000000000000000000000004030",
        );
        check(
            "add 0.5+0.5",
            dec_add(&expand_zero_add(&d("0.5")), &d("0.5")),
            "0a000000000000000000000000003e30",
        );
        check(
            "add 0.1+0.2",
            dec_add(&expand_zero_add(&d("0.1")), &d("0.2")),
            "03000000000000000000000000003e30",
        );
        check(
            "add 9E-10+9E-10",
            dec_add(&expand_zero_add(&d("9E-10")), &d("9E-10")),
            "12000000000000000000000000002c30",
        );
        check(
            "add 1+1E-6176",
            dec_add(&expand_zero_add(&d("1")), &d("1E-6176")),
            "000000000a5bc138938d44c64d31fe2f",
        );
        check(
            "add 1E6111+1E6111",
            dec_add(&expand_zero_add(&d("1E+6111")), &d("1E+6111")),
            "0000000014b68271261b898c9b62bc5f",
        );
        check(
            "add 9E6111+9E6111",
            dec_add(&expand_zero_add(&d("9E+6111")), &d("9E+6111")),
            "0000000012d728666f98ae31bf58be5f",
        );
        check(
            "add 1234..34+1",
            dec_add(
                &expand_zero_add(&d("1234567890123456789012345678901234")),
                &d("1"),
            ),
            "f3af967ed05c82de3297ff6fde3c4030",
        );
        // ---- subtract: plain BID128 subtraction, no expansion ----
        check(
            "sub 9E100-9E100",
            dec_sub(&d("9E+100"), &d("9E+100")),
            "00000000000000000000000000000831",
        );
        check(
            "sub 1E6000-1",
            dec_sub(&d("1E+6000"), &d("1")),
            "000000000a5bc138938d44c64d31de5e",
        );
        // ---- multiply: exact product, no expansion ----
        check(
            "mul 0.5*2",
            dec_mul(&d("0.5"), &d("2")),
            "0a000000000000000000000000003e30",
        );
        check(
            "mul 0.05*2",
            dec_mul(&d("0.05"), &d("2")),
            "0a000000000000000000000000003c30",
        );
        check(
            "mul 1E2*1E2",
            dec_mul(&d("1E+2"), &d("1E+2")),
            "01000000000000000000000000004830",
        );
        check(
            "mul 1E-10*2",
            dec_mul(&d("1E-10"), &d("2")),
            "02000000000000000000000000002c30",
        );
        check(
            "mul 9E33*2",
            dec_mul(&d("9E+33"), &d("2")),
            "12000000000000000000000000008230",
        );
        check(
            "mul 0*9.9E6111",
            dec_mul(&d("0"), &d("9.9E+6111")),
            "0000000000000000000000000000fc5f",
        );
        check(
            "mul 1E-6176*0.001",
            dec_mul(&d("1E-6176"), &d("0.001")),
            "00000000000000000000000000000000",
        );
        check(
            "mul big*9",
            dec_mul(&d("9999999999999999999999999999999999"), &d("9")),
            "ffffffff5933ccfe2cfa68f8bbbb4330",
        );
        check(
            "mul overflow",
            dec_mul(
                &d("9.999999999999999999999999999999999E+6111"),
                &d("9.9E+6111"),
            ),
            "00000000000000000000000000000078",
        );
        // ---- divide ----
        check(
            "div 3/2",
            dec_div(&d("3"), &d("2")),
            "0f000000000000000000000000003e30",
        );
        check(
            "div 1/4",
            dec_div(&d("1"), &d("4")),
            "19000000000000000000000000003c30",
        );
        check(
            "div 1/3",
            dec_div(&d("1"), &d("3")),
            "5555555521dad9679582e49458a4fc2f",
        );
        check(
            "div 10/3",
            dec_div(&d("10"), &d("3")),
            "5555555521dad9679582e49458a4fe2f",
        );
        // ---- remainder ----
        check(
            "mod 7.5%2",
            dec_mod(&d("7.5"), &d("2")),
            "0f000000000000000000000000003e30",
        );
        check(
            "mod 10.5%3.2",
            dec_mod(&d("10.5"), &d("3.2")),
            "09000000000000000000000000003e30",
        );
        check(
            "mod -7.5%2",
            dec_mod(&d("-7.5"), &d("2")),
            "0f000000000000000000000000003eb0",
        );
        check(
            "mod 1E6111%3",
            dec_mod(&d("1E+6111"), &d("3")),
            "01000000000000000000000000004030",
        );
    }

    #[test]
    fn probed_double_coercion_bytes() {
        // mongod's double-to-decimal coercion (Decimal128(double), 15 digits).
        fn hexbytes(s: &str) -> Vec<u8> {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        }
        let got = encode(&double_view_15(0.1)).unwrap().bytes().to_vec();
        assert_eq!(got, hexbytes("00407a10f35a00000000000000002230"));
        let got = encode(&double_view_15(1.5)).unwrap().bytes().to_vec();
        assert_eq!(got, hexbytes("0060b7986c8800000000000000002430"));
        // The double-double summation's exact 34-digit view (used by $sum):
        let mut dd = DoubleDoubleSum::default();
        dd.add_double(0.1);
        let v = dd.get_decimal();
        assert_eq!(v.coeff, 1_000_000_000_000_000_055_511_151_231_257_827);
        assert_eq!(v.exp, -34);
        // …and mongod's $sum adds the decimal lane on top of it (probe bytes):
        let sum = dec_add(&v, &dec("1"));
        assert_eq!(
            encode(&sum).unwrap().bytes().to_vec(),
            hexbytes("176e05b5400382beeeceb1f33b36fe2f")
        );
    }

    #[test]
    fn round_trip_display_formats() {
        for s in [
            "0",
            "-0",
            "1",
            "-1",
            "3.14159",
            "0.00123",
            "12.34",
            "1E+3",
            "1.05E+3",
            "-1.05E+3",
            "9.9",
            "10",
            "99999",
            "1E-7",
            "1234567890123456789012345678901234",
            "0.0000001",
            "100",
        ] {
            let d = dec(s);
            let re = encode(&d).unwrap();
            let rendered = format!("{}", re);
            assert_eq!(d128(&rendered), d128(s), "round trip of {s} → {rendered}");
        }
    }

    #[test]
    fn specials() {
        assert!(dec("NaN").nan);
        assert!(dec("Infinity").inf);
        assert!(!dec("Infinity").neg);
        assert!(dec("-Infinity").inf);
        assert!(dec("-Infinity").neg);
        let zero = dec("0");
        assert!(zero.is_zero());
        let neg_zero = dec("-0");
        assert!(neg_zero.is_zero());
        assert_eq!(cmp_finite(&zero, &neg_zero), std::cmp::Ordering::Equal);
    }

    #[test]
    fn ordering() {
        assert_eq!(
            cmp_finite(&dec("1.5"), &dec("1.50")),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            cmp_finite(&dec("1.5"), &dec("1.5000001")),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            cmp_finite(&dec("-1.5"), &dec("-1.5000001")),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            cmp_finite(&dec("9.9"), &dec("1E+1")),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            cmp_finite(&dec("10"), &dec("9.99")),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            cmp_finite(&dec("-10"), &dec("-9.99")),
            std::cmp::Ordering::Less
        );
        // Huge exponent gaps settle by magnitude.
        assert_eq!(
            cmp_finite(&dec("1E+6111"), &dec("1E+6110")),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            cmp_finite(&dec("9E+6110"), &dec("1E+6111")),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn exact_double_equality() {
        // 0.5 is exactly representable in binary, decimal 0.5 == double 0.5.
        assert!(dec_eq_bson(&dec("0.5"), &BsonNum::Double(0.5)));
        // 0.1 is NOT exactly representable, mongod treats them as unequal.
        assert!(!dec_eq_bson(&dec("0.1"), &BsonNum::Double(0.1)));
        // The exact expansion of double 0.1 needs 55 digits, no decimal128
        // equals it, so even the "rounded" decimal 0.1 is unequal.
        assert!(exact_decimal_of_f64(0.1).is_none());
        assert!(!dec_eq_bson(&dec("0.1"), &BsonNum::Double(0.1)));
        // 0.5 IS exactly representable and round-trips through the
        // expansion helper.
        let exact = exact_decimal_of_f64(0.5).unwrap();
        assert_eq!(exact.coeff, 5);
        assert_eq!(exact.exp, -1);
        // 2^100 is an exact 31-digit decimal.
        let e = exact_decimal_of_f64(2f64.powi(100)).unwrap();
        assert_eq!(e.coeff, 1u128 << 100);
        assert_eq!(e.exp, 0);
        assert!(dec_eq_bson(&e, &BsonNum::Double(2f64.powi(100))));
        // Integers compare exactly across widths.
        assert!(dec_eq_bson(
            &dec("9007199254740993"),
            &BsonNum::Int(9007199254740993)
        ));
        assert!(!dec_eq_bson(
            &dec("9007199254740992.0"),
            &BsonNum::Int(9007199254740993)
        ));
        // NaN == NaN.
        assert!(dec_eq_bson(&dec("NaN"), &BsonNum::Double(f64::NAN)));
        assert!(!dec_eq_bson(&dec("NaN"), &BsonNum::Int(1)));
    }

    #[test]
    fn rust_decimal_window() {
        // 28 digits fit; 29+ digits of coefficient with scale 0 do not.
        let small = dec("1234567890123456789012345678");
        assert!(to_rust_decimal(&small).is_some());
        let big = dec("1234567890123456789012345678901");
        assert!(to_rust_decimal(&big).is_none());
        let x = to_rust_decimal(&dec("1.5")).unwrap();
        let y = to_rust_decimal(&dec("2.25")).unwrap();
        let sum = x.checked_add(y).unwrap();
        assert_eq!(from_rust_decimal(sum).coeff, 375);
        assert_eq!(from_rust_decimal(sum).exp, -2);
    }

    #[test]
    fn double_views_mongod_semantics() {
        use std::cmp::Ordering;
        // double 0.1 > decimal 0.1 (exact expansion exceeds 34 digits after
        // rounding, and its 34-digit form is strictly greater).
        let d01 = dec("0.1");
        let v01 = view_of_double(0.1);
        assert_eq!(cmp_finite(&v01, &d01), Ordering::Greater);
        // decimal 0.5 == double 0.5.
        assert_eq!(
            cmp_finite(&view_of_double(0.5), &dec("0.5")),
            Ordering::Equal
        );
        // 2^100 exactly.
        assert_eq!(view_of_double(2f64.powi(100)).coeff, 1u128 << 100);
        // Subnormal 5e-324 = 2^-1074: exact expansion is 5^1074 × 10^-1074
        // (750 significant digits), rounded to 34.
        let tiny = view_of_double(5e-324);
        assert_eq!(tiny.coeff.to_string(), "4940656458412465441765687928682214");
        assert_eq!(tiny.exp, -357); // 4.94e33 × 10^-357 = 4.94...×10^-324
                                    // Round-half-even at the 34th digit.
        let pi = view_of_double(std::f64::consts::PI);
        assert_eq!(pi.coeff.to_string().len(), 34);
    }

    #[test]
    fn canonical_and_digits34() {
        assert_eq!(dec("5.00").canonical().coeff, 5);
        assert_eq!(dec("5.00").canonical().exp, 0);
        assert_eq!(dec("0").canonical(), Dec128::zero(false));
        assert_eq!(view_of_int(-42).coeff, 42);
        assert!(view_of_int(-42).neg);
        let ds = dec("123").digits34();
        assert_eq!(&ds[31..], b"123");
        assert_eq!(ds[30], b'0');
        assert_eq!(dec("123").adj_exp(), 2);
        assert_eq!(dec("0.099").adj_exp(), -2);
    }

    /// The exact f64 path and the string path must land on the SAME double.
    /// The exact path only answers when it can prove it, so every answer it
    /// gives is compared against the string path's parser, bit for bit.
    #[test]
    fn exact_f64_agrees_with_the_string_path() {
        fn string_path(coeff: u128, exp: i32) -> f64 {
            let s = format!("{}e{}", coeff, exp);
            s.parse::<f64>()
                .unwrap_or(if exp >= 0 { f64::INFINITY } else { 0.0 })
        }
        let mut coeffs: Vec<u128> = vec![
            0,
            1,
            2,
            5,
            9,
            10,
            99,
            100,
            12345,
            1_000_000_000,
            u64::MAX as u128,
            (1u128 << 53) - 1,
            1u128 << 53,
            (1u128 << 53) + 1,
            u128::MAX / 10,
            u128::MAX,
            10_000_000_000_000_000_000,
            1_234_567_890_123_456_789_012_345_678_901_234,
        ];
        // Pseudo-random coefficients, wide and narrow.
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..500 {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            coeffs.push(((x as u128) << 64) | (x.rotate_left(17) as u128));
            coeffs.push((x as u128) % 1_000_000_000_007);
        }
        let mut answered = 0usize;
        for coeff in &coeffs {
            for exp in -45i32..=45 {
                let fast = exact_f64(*coeff, exp);
                let slow = string_path(*coeff, exp);
                if let Some(v) = fast {
                    answered += 1;
                    assert_eq!(
                        v.to_bits(),
                        slow.to_bits(),
                        "coeff={coeff} exp={exp}: exact {v} vs string {slow}"
                    );
                }
            }
        }
        // The fast path must answer the common cases, or it is not a fast path.
        assert!(
            answered > 1000,
            "the exact path answered only {answered} cases"
        );
        assert_eq!(exact_f64(5, 0), Some(5.0));
        assert_eq!(exact_f64(123, 2), Some(12300.0));
        assert_eq!(exact_f64(0, -5), Some(0.0));
    }

    #[test]
    fn inf_ordering() {
        use std::cmp::Ordering;
        assert_eq!(
            cmp_dec_vs_bson(&dec("-Infinity"), &BsonNum::Int(i64::MIN)),
            Some(Ordering::Less)
        );
        assert_eq!(
            cmp_dec_vs_bson(&dec("Infinity"), &BsonNum::Double(f64::INFINITY)),
            Some(Ordering::Equal)
        );
    }
}

// ── quantize: mongod's rounding family needs decNumber's quantize ──────────

/// decNumber rounding modes, the subset mongod's `$round` family uses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QuantizeMode {
    /// Round to nearest, ties to even (`$round`).
    HalfEven,
    /// Toward negative infinity (`$floor`).
    Floor,
    /// Toward positive infinity (`$ceil`).
    Ceiling,
    /// Toward zero (`$trunc`).
    Down,
}

/// decNumber quantize: the same value with the exponent set to `target`,
/// rounded per `mode`. `None` is decNumber's invalid operation: the result
/// would need more than the 34 coefficient digits (or the input is not
/// finite). Callers pick mongod's fallback per operator, probed 8.3.9:
/// `$round`/`$trunc` keep the value (padded to 34 digits), `$floor`/`$ceil`
/// yield NaN, and decimal Infinity flows through round/trunc untouched.
pub fn quantize(d: &Dec128, target: i32, mode: QuantizeMode) -> Option<Dec128> {
    if d.exp >= target {
        // Raise the exponent: pad the coefficient with zeros (exact).
        let shift = (d.exp - target) as u32;
        if shift > 0 {
            if digits10(d.coeff) as i64 + shift as i64 > 34 {
                return None;
            }
            let c = d.coeff.checked_mul(10u128.checked_pow(shift)?)?;
            return Some(Dec128 {
                neg: d.neg,
                nan: false,
                inf: false,
                coeff: c,
                exp: target,
            });
        }
        return Some(d.clone());
    }
    // Lower the exponent: drop `k` low-order digits with rounding.
    let k = (target - d.exp) as u32;
    // k may exceed any u128 power; 10^38 is the widest divisor we need,
    // beyond it the whole coefficient drops and is far below half.
    let p = 10u128.pow(k.min(38));
    let keep = d.coeff / p;
    let dropped = d.coeff % p;
    let mut keep = match mode {
        QuantizeMode::HalfEven => match dropped.checked_mul(2) {
            Some(t) if t > p => keep + 1,
            Some(t) if t == p => keep + (keep & 1),
            _ => keep,
        },
        QuantizeMode::Floor => {
            if d.neg && dropped != 0 {
                keep + 1
            } else {
                keep
            }
        }
        QuantizeMode::Ceiling => {
            if !d.neg && dropped != 0 {
                keep + 1
            } else {
                keep
            }
        }
        QuantizeMode::Down => keep,
    };
    let _ = &mut keep;
    // A rounding carry past 34 digits is decNumber's invalid operation.
    if digits10(keep) > 34 {
        return None;
    }
    Some(Dec128 {
        neg: d.neg,
        nan: false,
        inf: false,
        coeff: keep,
        exp: target,
    })
}

/// The value unchanged with the coefficient padded to 34 digits, the form
/// mongod's `$round`/`$trunc` return when quantize would be invalid (probed:
/// round of NumberDecimal("1e40") is "1.000000000000000000000000000000000E+40").
pub fn pad34(d: &Dec128) -> Dec128 {
    let digits = digits10(d.coeff);
    match (34u32).checked_sub(digits) {
        Some(0) | None => d.clone(),
        Some(pad) => match 10u128.checked_pow(pad) {
            Some(p) => Dec128 {
                neg: d.neg,
                nan: d.nan,
                inf: d.inf,
                coeff: d.coeff * p,
                exp: d.exp - pad as i32,
            },
            None => d.clone(),
        },
    }
}

/// The exact integer value of a finite decimal, when it is one.
pub fn dec_to_int_exact(d: &Dec128) -> Option<i64> {
    if d.nan || d.inf {
        return None;
    }
    let mag: i128 = if d.exp >= 0 {
        let shifted = d.coeff.checked_mul(10u128.checked_pow(d.exp as u32)?)?;
        if shifted > i64::MAX as u128 + 1 {
            return None;
        }
        shifted as i128
    } else {
        let p = 10u128.checked_pow((-d.exp) as u32)?;
        if !d.coeff.is_multiple_of(p) {
            return None;
        }
        let q = d.coeff / p;
        if q > i64::MAX as u128 {
            return None;
        }
        q as i128
    };
    let signed = if d.neg { -mag } else { mag };
    if signed < i64::MIN as i128 || signed > i64::MAX as i128 {
        return None;
    }
    Some(signed as i64)
}
