//! Exact `Decimal128` arithmetic, comparison and conversion.
//!
//! A decimal128 is `sign × coefficient × 10^exponent`: a coefficient of up to
//! 34 decimal digits, an exponent in `[-6176, 6111]` for values whose
//! coefficient fits 2^113, a slightly wider exponent window for the few bit
//! patterns that carry a wider coefficient, and the two specials, NaN and
//! ±Infinity. `bson::Decimal128` stores the raw IEEE 754-2008 bits; this
//! module reads and writes that layout itself and never goes through a
//! decimal string for arithmetic.
//!
//! What lives here:
//!
//! * **order and equality**, total over the seven numeric BSON type pairs:
//!   a decimal sorts against an int32, an int64, a double and another decimal
//!   by exact value, and a double equals a decimal only when the double's
//!   exact binary value is itself a decimal128 (`Decimal128("0.1")` is not
//!   `Double(0.1)`);
//! * **arithmetic in the shape BID128 gives it**: the result sits on the
//!   operands' common exponent where that fits, is padded onto the 34-digit
//!   grid where it does not, and rounds half to even at 34 significant
//!   digits; overflow becomes ±Infinity and underflow lands on the signed
//!   zero at the smallest exponent;
//! * **conversions and views**: a double read at its exact 34-digit value (for
//!   comparison and for `$sum`'s decimal lane) or at 15 significant digits
//!   (for mongod's double-to-decimal coercion), the nearest double to a
//!   decimal (for index keys and `$toDouble`), `rust_decimal` for the callers
//!   that want its arithmetic, and the `$round` family's quantize.
//!
//! # What pins the behaviour
//!
//! Three layers, none of them this file's opinion:
//!
//! * the `probed_*` vectors at the bottom of the file — raw BSON bytes a live
//!   mongod returned for named expressions, so a change that moves a bit fails
//!   here;
//! * the crate's own tests: `decimal_index_lane` pins the sign of a decimal
//!   that underflows an f64 (a tiny negative must key below zero, not on
//!   zero's prefix), `expression_parity::arithmetic_family_matches_mongod` pins
//!   the widening ladder and the type each expression answers, and the
//!   accumulator, percentile and hashed-index suites pin the views;
//! * the probe programs under `scripts/probes/accumulators/` and
//!   `scripts/perf-campaign/`, which ask a running server and compare answers.
//!
//! # Provenance
//!
//! Earlier revisions of this file were derived from MongoDB's decimal128
//! behaviour and several of their bodies followed that implementation closely.
//! This revision states the rules as this crate's own code: it is written from
//! the behaviour the layers above pin, restructured around one magnitude type,
//! one rounding routine and one place where a result is placed into range, and
//! every answer it gives for the whole public surface was compared, case by
//! case, with both the earlier revision and a live mongod 9.0.9.
//!
//! Where the two disagreed the server's answer won. Ten behaviours moved:
//! division's exponent placement, its early stop, its trailing zeros and its
//! answer for an infinite divisor; the subnormal clamp's half-to-even rule
//! (and its zero for a value far below it); the exponent a result may carry
//! above 6111 and the exponent a zero may carry; the grid an add or subtract
//! keeps (nothing is padded out to 34 digits); the sign and grid of a `$mod`
//! whose dividend is zero; and quantize reaching any exponent with a zero
//! coefficient. Each is named in the commit that carries this file, and
//! `crates/kryptondb-core/tests/decimal_round_family.rs` pins the rounding
//! family against recorded server bytes.

use bson::Decimal128;
use std::cmp::Ordering;

/// A decoded decimal: `value = ±coeff × 10^exp`, or NaN, or ±Infinity.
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

/// The bias added to the stored exponent field.
const EXPONENT_BIAS: i32 = 6176;
/// The largest exponent a finite value may carry.
const MAX_EXPONENT: i32 = 6111;
/// The smallest exponent a finite value may carry.
const MIN_EXPONENT: i32 = -6176;
/// Largest adjusted exponent a value may reach before it is an overflow: a
/// value of 10^6145 and above is ±Infinity.
const MAX_ADJUSTED: i64 = 6144;
/// Largest coefficient a decimal128 denotes: 34 nines.
const COEFFICIENT_LIMIT: u128 = 10u128.pow(34) - 1;
/// 2^113: at or above it a coefficient no longer fits the narrow form.
const WIDE_COEFFICIENT: u128 = 1u128 << 113;
/// The exponent window of the narrow form, and of the wide one.
const MAX_EXPONENT_WIDE: i32 = 6144;
const MIN_EXPONENT_WIDE: i32 = -32;
/// The combination field values that carry a special.
const COMBINATION_INFINITY: u128 = 0b11110;
const COMBINATION_NAN: u128 = 0b11111;

// --------------------------------------------------------------------------
// The value itself
// --------------------------------------------------------------------------

impl Dec128 {
    /// A finite value: `±coeff × 10^exp`.
    fn finite(neg: bool, coeff: u128, exp: i32) -> Self {
        Dec128 {
            neg,
            nan: false,
            inf: false,
            coeff,
            exp,
        }
    }

    pub fn zero(neg: bool) -> Self {
        Dec128::finite(neg, 0, 0)
    }

    pub fn is_zero(&self) -> bool {
        !self.nan && !self.inf && self.coeff == 0
    }

    /// Drop the trailing zero digits of the coefficient, raising the exponent
    /// by one per digit dropped; a zero keeps its sign and sits at exponent 0.
    pub fn normalized(self) -> Self {
        self.with_trailing_zeros_dropped().0
    }

    /// The same stripping, reporting whether the value was a zero.
    fn with_trailing_zeros_dropped(mut self) -> (Self, bool) {
        if self.nan || self.inf {
            return (self, false);
        }
        if self.coeff == 0 {
            self.exp = 0;
            return (self, true);
        }
        while self.coeff.is_multiple_of(10) {
            self.coeff /= 10;
            self.exp += 1;
        }
        (self, false)
    }

    /// The same, for ordering: a NaN or an Infinity carries a zero
    /// coefficient, so it reads as zero here — callers order the specials
    /// themselves (`cmp_views`, `cmp_dec_vs_bson`) and never ask for this.
    fn zero_like(d: &Dec128) -> (Self, bool) {
        if d.coeff == 0 {
            return (d.clone(), true);
        }
        d.clone().with_trailing_zeros_dropped()
    }

    /// Canonical form for equality and encoding: trailing zeros stripped, an
    /// unsigned zero at exponent 0, and a NaN with no sign.
    pub fn canonical(self) -> Self {
        if self.nan {
            return nanos();
        }
        if self.inf {
            return self;
        }
        if self.coeff == 0 {
            return Dec128::zero(false);
        }
        let (coeff, exp) = strip_zeros(self.coeff, self.exp as i64);
        Dec128::finite(self.neg, coeff, exp as i32)
    }

    /// Adjusted exponent: the power of ten of the leading digit.
    pub fn adj_exp(&self) -> i32 {
        digits_of(self.coeff) as i32 - 1 + self.exp
    }

    /// The coefficient as 34 ASCII digits, most significant first.
    pub fn digits34(&self) -> [u8; 34] {
        let mut out = [b'0'; 34];
        self.digits34_into(&mut out);
        out
    }

    /// The same digits written into `out`.
    ///
    /// A decoded coefficient never has more than 34 digits — [`decode`] reads
    /// an over-wide coefficient as zero, which is how mongod reads it — so the
    /// digits always fill the buffer from its right end.
    pub fn digits34_into(&self, out: &mut [u8]) {
        assert_eq!(out.len(), 34, "the digit buffer is 34 bytes wide");
        out.fill(b'0');
        let mut value = self.coeff;
        for place in (0..out.len()).rev() {
            if value == 0 {
                break;
            }
            out[place] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
}

/// The number of decimal digits of a non-negative integer (`0` has one).
fn digits_of(value: u128) -> u32 {
    let mut digits = 1;
    let mut rest = value / 10;
    while rest > 0 {
        rest /= 10;
        digits += 1;
    }
    digits
}

/// `value × 10^k`, or `None` when it does not fit a `u128`.
fn pow10_checked(value: u128, k: u32) -> Option<u128> {
    let mut out = value;
    let mut left = k;
    while left > 0 {
        let step = left.min(19);
        out = out.checked_mul(10u128.pow(step))?;
        left -= step;
    }
    Some(out)
}

/// `5^k` for the small exponents a double's binary expansion needs.
const fn five_to(k: u32) -> u128 {
    let mut out = 1u128;
    let mut i = 0;
    while i < k {
        out *= 5;
        i += 1;
    }
    out
}

/// `value × 2^k`, or `None` when it does not fit a `u128`.
fn pow2_checked(value: u128, k: u32) -> Option<u128> {
    if k >= 128 {
        return None;
    }
    let shifted = value << k;
    if shifted >> k == value {
        Some(shifted)
    } else {
        None
    }
}

// --------------------------------------------------------------------------
// The wire layout
// --------------------------------------------------------------------------

/// Read the IEEE 754-2008 decimal128 bits.
///
/// The 128 bits, most significant first: a sign, a 5-bit combination field, an
/// exponent field and a coefficient field. The combination field decides the
/// form: `11111` is NaN and `11110` is Infinity; a leading `11` otherwise means
/// the coefficient's top bits are `100` and the exponent field starts two bits
/// earlier ("wide form"); anything else is the narrow form, whose coefficient
/// is the low 113 bits.
///
/// A coefficient wider than 34 digits — which the wide form always is, and the
/// narrow form can be — is not a value decimal128 defines, and mongod reads it
/// as zero: a document holding one matches `{a: {$eq: 0}}` and does not match
/// `{a: {$gt: 0}}` (probed, and the canonical `bson` crate parses such a
/// coefficient the same way). The bytes are kept verbatim, so this is a rule
/// about reading, not about storage.
pub fn decode(value: &Decimal128) -> Dec128 {
    let bits = u128::from_le_bytes(value.bytes());
    let neg = bits >> 127 == 1;
    let combination = (bits >> 122) & 0x1F;
    if combination == COMBINATION_NAN {
        return Dec128 {
            neg,
            nan: true,
            inf: false,
            coeff: 0,
            exp: 0,
        };
    }
    if combination == COMBINATION_INFINITY {
        return Dec128 {
            neg,
            nan: false,
            inf: true,
            coeff: 0,
            exp: 0,
        };
    }
    let wide = combination & 0b1_1000 == 0b1_1000;
    let (exponent_field, coefficient) = if wide {
        (
            (bits >> 111) & 0x3FFF,
            (bits & ((1u128 << 111) - 1)) | (4u128 << 111),
        )
    } else {
        ((bits >> 113) & 0x3FFF, bits & ((1u128 << 113) - 1))
    };
    Dec128 {
        neg,
        nan: false,
        inf: false,
        coeff: if coefficient > COEFFICIENT_LIMIT {
            0
        } else {
            coefficient
        },
        exp: exponent_field as i32 - EXPONENT_BIAS,
    }
}

/// Write the bits back, or `None` when the value has no decimal128 form: a
/// coefficient above 34 digits, an exponent outside both windows, or a
/// coefficient that only the narrow form can hold paired with an exponent that
/// only the wide form can.
pub fn encode(value: &Dec128) -> Option<Decimal128> {
    if value.nan {
        // A quiet NaN with no sign: mongod renders NaN unsigned.
        return Some(Decimal128::from_bytes(
            (COMBINATION_NAN << 122).to_le_bytes(),
        ));
    }
    if value.inf {
        let sign = if value.neg { 1u128 << 127 } else { 0 };
        return Some(Decimal128::from_bytes(
            ((COMBINATION_INFINITY << 122) | sign).to_le_bytes(),
        ));
    }
    if value.coeff > COEFFICIENT_LIMIT {
        return None;
    }
    let sign = if value.neg { 1u128 << 127 } else { 0 };
    let exponent = (value.exp as i64 + EXPONENT_BIAS as i64) as u128;
    let wide_coefficient = value.coeff >= WIDE_COEFFICIENT;
    if wide_coefficient || value.exp > MAX_EXPONENT {
        if !wide_coefficient {
            // Only the wide form reaches above the narrow exponent window, and
            // it carries the coefficient's `100` prefix, so a short coefficient
            // cannot be written there.
            return None;
        }
        if !(MIN_EXPONENT_WIDE..=MAX_EXPONENT_WIDE).contains(&value.exp) {
            return None;
        }
        let bits = (0b11u128 << 126)
            | ((exponent & 0x3FFF) << 111)
            | (value.coeff & ((1u128 << 111) - 1))
            | sign;
        return Some(Decimal128::from_bytes(bits.to_le_bytes()));
    }
    if !(MIN_EXPONENT..=MAX_EXPONENT).contains(&value.exp) {
        return None;
    }
    Some(Decimal128::from_bytes(
        (((exponent & 0x3FFF) << 113) | value.coeff | sign).to_le_bytes(),
    ))
}

// --------------------------------------------------------------------------
// Magnitudes
// --------------------------------------------------------------------------

/// A non-negative integer held as decimal digits, least significant first.
///
/// Coefficients are at most 34 digits, but the intermediates here are wider: a
/// sum can span the whole twelve-thousand-wide exponent range, a product of two
/// coefficients reaches 68 digits, and a double's exact binary value reaches
/// 750. Nothing in this type is bounded by a machine word.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mag {
    /// The units digit first. The top digit is never zero unless the whole
    /// value is zero, which is held as the single digit `0`.
    digits: Vec<u8>,
}

impl Mag {
    fn zero() -> Mag {
        Mag { digits: vec![0] }
    }

    fn of(value: u128) -> Mag {
        let mut digits = Vec::with_capacity(34);
        let mut rest = value;
        loop {
            digits.push((rest % 10) as u8);
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        Mag { digits }
    }

    /// Take digits written most significant first; an empty slice is zero.
    fn from_be_digits(digits: &[u8]) -> Mag {
        if digits.is_empty() {
            return Mag::zero();
        }
        let mut value = Mag {
            digits: digits.iter().rev().copied().collect(),
        };
        value.trim();
        value
    }

    fn len(&self) -> usize {
        self.digits.len()
    }

    fn is_zero(&self) -> bool {
        self.digits.len() == 1 && self.digits[0] == 0
    }

    /// The digit at `10^place`, or zero when the value is shorter.
    fn at(&self, place: usize) -> u8 {
        self.digits.get(place).copied().unwrap_or(0)
    }

    /// The value as a coefficient, when it fits the 34 digits a decimal128
    /// coefficient has (every 34-digit integer is below `u128::MAX`).
    fn coefficient(&self) -> Option<u128> {
        if self.len() > 34 {
            return None;
        }
        Some(
            self.digits
                .iter()
                .rev()
                .fold(0u128, |acc, &digit| acc * 10 + digit as u128),
        )
    }

    /// Drop high-order zeros, keeping at least one digit.
    fn trim(&mut self) {
        while self.digits.len() > 1 && *self.digits.last().unwrap() == 0 {
            self.digits.pop();
        }
    }

    /// `self × 10^zeros`.
    fn shifted(&self, zeros: usize) -> Mag {
        if self.is_zero() {
            return self.clone();
        }
        let mut digits = vec![0u8; zeros];
        digits.extend_from_slice(&self.digits);
        Mag { digits }
    }

    /// `self × factor` for a factor below 10^9, which keeps the carry inside a
    /// `u64`.
    fn times_small(&self, factor: u32) -> Mag {
        let mut digits = Vec::with_capacity(self.digits.len() + 10);
        let mut carry: u64 = 0;
        for &digit in &self.digits {
            let scaled = digit as u64 * factor as u64 + carry;
            digits.push((scaled % 10) as u8);
            carry = scaled / 10;
        }
        while carry > 0 {
            digits.push((carry % 10) as u8);
            carry /= 10;
        }
        Mag { digits }
    }

    fn plus(&self, other: &Mag) -> Mag {
        let width = self.len().max(other.len());
        let mut digits = Vec::with_capacity(width + 1);
        let mut carry = 0u8;
        for place in 0..width {
            let sum = self.at(place) + other.at(place) + carry;
            digits.push(sum % 10);
            carry = sum / 10;
        }
        if carry > 0 {
            digits.push(carry);
        }
        Mag { digits }
    }

    /// `self − other`, which the caller only asks for when `self ≥ other`.
    fn minus(&self, other: &Mag) -> Mag {
        let mut digits = Vec::with_capacity(self.len());
        let mut borrow = 0i8;
        for place in 0..self.len() {
            let mut digit = self.at(place) as i8 - other.at(place) as i8 - borrow;
            if digit < 0 {
                digit += 10;
                borrow = 1;
            } else {
                borrow = 0;
            }
            digits.push(digit as u8);
        }
        let mut value = Mag { digits };
        value.trim();
        value
    }

    fn times(&self, other: &Mag) -> Mag {
        let mut columns = vec![0u32; self.len() + other.len()];
        for (i, &left) in self.digits.iter().enumerate() {
            if left == 0 {
                continue;
            }
            for (j, &right) in other.digits.iter().enumerate() {
                columns[i + j] += left as u32 * right as u32;
            }
        }
        let mut digits = Vec::with_capacity(columns.len() + 1);
        let mut carry = 0u32;
        for column in columns {
            let total = column + carry;
            digits.push((total % 10) as u8);
            carry = total / 10;
        }
        while carry > 0 {
            digits.push((carry % 10) as u8);
            carry /= 10;
        }
        let mut value = Mag { digits };
        value.trim();
        value
    }

    fn cmp_mag(&self, other: &Mag) -> Ordering {
        match self.len().cmp(&other.len()) {
            Ordering::Equal => {}
            other_len => return other_len,
        }
        for place in (0..self.len()).rev() {
            match self.digits[place].cmp(&other.digits[place]) {
                Ordering::Equal => {}
                order => return order,
            }
        }
        Ordering::Equal
    }
}

/// `mag × 2^k`, taken in steps small enough for a limb-wide multiply.
fn scaled_by_pow2(mag: &Mag, k: u32) -> Mag {
    const STEP: u32 = 29;
    let mut out = mag.clone();
    let mut left = k;
    while left > 0 {
        let step = left.min(STEP);
        out = out.times_small(1u32 << step);
        left -= step;
    }
    out
}

/// `mag × 5^k`, the factor a negative binary exponent contributes.
fn scaled_by_pow5(mag: &Mag, k: u32) -> Mag {
    const STEP: u32 = 12;
    let mut out = mag.clone();
    let mut left = k;
    while left > 0 {
        let step = left.min(STEP);
        out = out.times_small(5u32.pow(step));
        left -= step;
    }
    out
}

// --------------------------------------------------------------------------
// Rounding, and placing a result in range
// --------------------------------------------------------------------------

/// Round `mag × 10^exp` to at most `keep` significant digits, half to even.
///
/// `below_is_nonzero` reports a nonzero part of the value the digits do not
/// carry — the remainder of a division — which breaks a tie exactly as a
/// nonzero digit would. The answer is a coefficient and the exponent that goes
/// with it; a carry out of the leading digit moves the exponent up one.
fn rounded(mag: &Mag, exp: i64, keep: usize, below_is_nonzero: bool) -> (u128, i64) {
    if mag.len() <= keep {
        return (mag.coefficient().unwrap_or(0), exp);
    }
    let dropped = mag.len() - keep;
    let round_digit = mag.digits[dropped - 1];
    let below = below_is_nonzero || mag.digits[..dropped - 1].iter().any(|&digit| digit != 0);
    let coeff = Mag {
        digits: mag.digits[dropped..].to_vec(),
    }
    .coefficient()
    .unwrap_or(0);
    let round_up = round_digit > 5 || (round_digit == 5 && (below || coeff % 2 == 1));
    let mut coeff = coeff;
    let mut exp = exp + dropped as i64;
    if round_up {
        coeff += 1;
        if coeff == 10u128.pow(keep as u32) {
            coeff = 10u128.pow(keep as u32 - 1);
            exp += 1;
        }
    }
    (coeff, exp)
}

/// The same value with the coefficient padded out to `width` digits, the
/// exponent lowered to match. `None` when the padded coefficient would not
/// fit a `u128`.
fn padded_to(coeff: u128, exp: i64, width: u32) -> Option<(u128, i64)> {
    if coeff == 0 {
        return Some((0, exp));
    }
    let present = digits_of(coeff);
    if present >= width {
        return Some((coeff, exp));
    }
    let scale = width - present;
    let padded = coeff.checked_mul(10u128.checked_pow(scale)?)?;
    Some((padded, exp - scale as i64))
}

/// The 34-significant-digit form results are given when their exact digits
/// would not fit: rounded half to even, then written on the 34-digit grid.
fn quantized(neg: bool, mag: &Mag, exp: i64, below_is_nonzero: bool) -> Dec128 {
    let (coeff, exp) = rounded(mag, exp, 34, below_is_nonzero);
    let (coeff, exp) = padded_to(coeff, exp, 34).unwrap_or((coeff, exp));
    placed(neg, coeff, exp)
}

/// A magnitude scaled down to the smallest exponent, rounded half to even: the
/// answer for a value below the range, which is a signed zero when everything
/// it had is below the last representable place.
fn underflowed(neg: bool, coeff: u128, exp: i64) -> Dec128 {
    let drop = ((MIN_EXPONENT as i64) - exp).min(40) as usize;
    let present = digits_of(coeff) as usize;
    let mut kept = 0u128;
    for place in (drop..present).rev() {
        kept = kept * 10 + ((coeff / 10u128.pow(place as u32)) % 10);
    }
    let round_digit = if drop <= present {
        ((coeff / 10u128.pow((drop - 1) as u32)) % 10) as u8
    } else {
        0
    };
    let below = if drop > present + 1 {
        coeff != 0
    } else {
        let tail = drop.saturating_sub(1).min(present);
        (0..tail).any(|place| !(coeff / 10u128.pow(place as u32)).is_multiple_of(10))
    };
    let round_up = round_digit > 5 || (round_digit == 5 && (below || kept % 2 == 1));
    if round_up {
        kept += 1;
    }
    Dec128 {
        neg,
        nan: false,
        inf: false,
        coeff: kept,
        exp: MIN_EXPONENT,
    }
}

/// Put an exact `±coeff × 10^exp` into the range a decimal128 holds, the way
/// every arithmetic result is placed:
///
/// * an adjusted exponent above 6144 is an overflow and becomes ±Infinity;
/// * an exponent below −6176 is raised to it, rounding the coefficient half to
///   even (mongod: `45E-6176 × 0.1` is `4E-6176`, not `5E-6176`);
/// * an exponent above 6111 is lowered to it by writing zeros onto the
///   coefficient, which is exact: the value's adjusted exponent is at most
///   6144, so at most 33 zeros are needed and the coefficient has room for
///   them (mongod: `1E+6111 × 9.9E+33` is `9.9E+6144`, a 34-digit coefficient
///   at exponent 6111);
/// * a zero keeps its sign and takes the exponent clamped into the range.
fn placed(neg: bool, coeff: u128, exp: i64) -> Dec128 {
    if coeff == 0 {
        return Dec128 {
            neg,
            nan: false,
            inf: false,
            coeff: 0,
            exp: exp.clamp(MIN_EXPONENT as i64, MAX_EXPONENT as i64) as i32,
        };
    }
    if exp + digits_of(coeff) as i64 - 1 > MAX_ADJUSTED {
        return infinity(neg);
    }
    if exp < MIN_EXPONENT as i64 {
        return underflowed(neg, coeff, exp);
    }
    let (coeff, exp) = if exp > MAX_EXPONENT as i64 {
        // Exactly as many zeros as the exponent is above the range: the
        // adjusted exponent is at most 6144, so at most 33 are needed and the
        // coefficient has room for them.
        let shift = (exp - MAX_EXPONENT as i64) as u32;
        match 10u128
            .checked_pow(shift)
            .and_then(|factor| coeff.checked_mul(factor))
        {
            Some(padded) => (padded, MAX_EXPONENT as i64),
            None => (coeff, exp),
        }
    } else {
        (coeff, exp)
    };
    Dec128 {
        neg,
        nan: false,
        inf: false,
        coeff,
        exp: exp as i32,
    }
}

/// An exact sum or difference placed on the grid it was computed on.
///
/// The result keeps that grid: a coefficient of 34 digits or fewer is written
/// as it stands, and only a longer one is rounded. Nothing is padded — mongod
/// answers `$subtract [D("9E+100"), D("-9E+100")]` with `1.8E+101`, not the
/// 34-digit `1.800…E+101`, and `$subtract [D("7E+100"), D("10E+100")]` with
/// `-3E+100` (probed on 9.0.9). The 34-digit form `$add` shows comes from the
/// accumulator's `0 + y` widening ([`expand_zero_add`]) and the rounding of the
/// wider sum that follows, not from padding here.
fn placed_sum(neg: bool, mag: &Mag, exp: i64) -> Dec128 {
    if mag.len() > 34 {
        return quantized(neg, mag, exp, false);
    }
    placed(neg, mag.coefficient().unwrap_or(0), exp)
}

/// The specials, as values.
fn nanos() -> Dec128 {
    Dec128 {
        neg: false,
        nan: true,
        inf: false,
        coeff: 0,
        exp: 0,
    }
}

fn infinity(neg: bool) -> Dec128 {
    Dec128 {
        neg,
        nan: false,
        inf: true,
        coeff: 0,
        exp: 0,
    }
}

/// A zero at `exp`, unsigned.
fn zero_at(exp: i64) -> Dec128 {
    Dec128 {
        neg: false,
        nan: false,
        inf: false,
        coeff: 0,
        exp: placed(false, 0, exp).exp,
    }
}

// --------------------------------------------------------------------------
// Order
// --------------------------------------------------------------------------

/// The order of two finite decimals (callers have already dealt with NaN and
/// Infinity). Zeros are equal whatever their sign; otherwise the sign decides,
/// and same-signed values are ordered by magnitude.
pub fn cmp_finite(a: &Dec128, b: &Dec128) -> Ordering {
    let (left, left_is_zero) = Dec128::zero_like(a);
    let (right, right_is_zero) = Dec128::zero_like(b);
    match (left_is_zero, right_is_zero) {
        (true, true) => return Ordering::Equal,
        (true, false) => {
            return if right.neg {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (false, true) => {
            return if left.neg {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (false, false) => {}
    }
    if left.neg != right.neg {
        return if left.neg {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let magnitude = cmp_magnitude(&left, &right);
    if left.neg {
        magnitude.reverse()
    } else {
        magnitude
    }
}

/// The order of two positive magnitudes.
fn cmp_magnitude(a: &Dec128, b: &Dec128) -> Ordering {
    // A gap of two or more in the adjusted exponent cannot be closed by a
    // coefficient of 34 digits, so it settles the order on its own.
    let gap = a.adj_exp() as i64 - b.adj_exp() as i64;
    if gap >= 2 {
        return Ordering::Greater;
    }
    if gap <= -2 {
        return Ordering::Less;
    }
    // Within one decade: put both on the lower exponent and compare the
    // integers digit for digit, which is exact at any width.
    let grid = (a.exp as i64).min(b.exp as i64);
    let left = Mag::of(a.coeff).shifted((a.exp as i64 - grid) as usize);
    let right = Mag::of(b.coeff).shifted((b.exp as i64 - grid) as usize);
    left.cmp_mag(&right)
}

/// Total order over the decimal views: NaN equals NaN and sits below
/// everything, infinities order by sign, finites by value. This is the order
/// mongod sorts numerics by.
pub fn cmp_views(a: &Dec128, b: &Dec128) -> Ordering {
    match (a.nan, b.nan) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        (false, false) => {}
    }
    match (a.inf, b.inf) {
        (true, true) => a.neg.cmp(&b.neg),
        (true, false) => {
            if a.neg {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (false, true) => {
            if b.neg {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (false, false) => cmp_finite(a, b),
    }
}

// --------------------------------------------------------------------------
// A decimal against the other numeric BSON types
// --------------------------------------------------------------------------

/// The other side of a cross-type comparison.
pub enum BsonNum {
    Int(i64),
    Double(f64),
    Dec(Dec128),
}

/// Order a decimal against any numeric BSON value, exactly.
///
/// `None` means the two are incomparable the way NaN is: with a NaN on either
/// side, or — in the one measure-zero case — where the double's exact decimal
/// needs more than 34 digits and the decimal rounds onto that same double, so
/// no decimal128 can be said to be above or below it.
pub fn cmp_dec_vs_bson(d: &Dec128, other: &BsonNum) -> Option<Ordering> {
    if d.nan {
        return None;
    }
    if d.inf {
        let other_sign = match other {
            BsonNum::Double(x) if x.is_infinite() => Some(x.is_sign_negative()),
            BsonNum::Dec(o) if o.inf => Some(o.neg),
            _ => None,
        };
        return Some(match (d.neg, other_sign) {
            (true, Some(true)) | (false, Some(false)) => Ordering::Equal,
            (true, _) => Ordering::Less,
            (false, _) => Ordering::Greater,
        });
    }
    if d.is_zero() {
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
        BsonNum::Int(i) => Some(cmp_finite(d, &view_of_int(*i))),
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
            // A double's exact value decides whenever it is a decimal128, which
            // covers every ordinary comparison. Otherwise the nearest double to
            // the decimal still separates them, unless they land on the same
            // one.
            if let Some(exact) = exact_decimal_of_f64(*x) {
                return Some(cmp_finite(d, &exact));
            }
            let nearest = dec_to_f64(d);
            if nearest == *x {
                None
            } else {
                nearest.partial_cmp(x)
            }
        }
        BsonNum::Dec(o) => {
            if o.nan {
                return None;
            }
            if o.inf {
                return Some(if o.neg {
                    Ordering::Greater
                } else {
                    Ordering::Less
                });
            }
            Some(cmp_finite(d, o))
        }
    }
}

/// Whether a decimal equals another numeric BSON value.
///
/// mongod's rule: a double equals a decimal only when the double's exact binary
/// value is itself a decimal128, so `Decimal128("0.1")` does not equal
/// `Double(0.1)` while `Decimal128("0.5")` does. NaN equals NaN.
pub fn dec_eq_bson(d: &Dec128, other: &BsonNum) -> bool {
    if d.nan {
        return match other {
            BsonNum::Double(x) => x.is_nan(),
            BsonNum::Dec(o) => o.nan,
            BsonNum::Int(_) => false,
        };
    }
    if d.inf {
        return match other {
            BsonNum::Double(x) => x.is_infinite() && x.is_sign_negative() == d.neg,
            BsonNum::Dec(o) => o.inf && o.neg == d.neg,
            BsonNum::Int(_) => false,
        };
    }
    match other {
        BsonNum::Int(i) => cmp_finite(d, &view_of_int(*i)) == Ordering::Equal,
        BsonNum::Double(x) => {
            if !x.is_finite() {
                return false;
            }
            match exact_decimal_of_f64(*x) {
                Some(exact) => cmp_finite(d, &exact) == Ordering::Equal,
                None => false,
            }
        }
        BsonNum::Dec(o) => {
            if o.nan || o.inf {
                return false;
            }
            cmp_finite(d, o) == Ordering::Equal
        }
    }
}

// --------------------------------------------------------------------------
// Doubles, as decimals and back
// --------------------------------------------------------------------------

/// The sign-free binary form of a finite double: `|x| = m × 2^q`. A subnormal
/// carries no hidden bit, so its `m` is the stored fraction.
fn binary_parts(x: f64) -> (u128, i64) {
    let bits = x.to_bits();
    let biased = ((bits >> 52) & 0x7FF) as i64;
    let fraction = (bits & ((1u64 << 52) - 1)) as u128;
    if biased == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1u128 << 52), biased - 1075)
    }
}

/// The exact value of a finite double as `mag × 10^exp`.
fn exact_magnitude(x: f64) -> (Mag, i64) {
    let (mantissa, binary_exp) = binary_parts(x);
    let mantissa = Mag::of(mantissa);
    if binary_exp >= 0 {
        (scaled_by_pow2(&mantissa, binary_exp as u32), 0)
    } else {
        (scaled_by_pow5(&mantissa, (-binary_exp) as u32), binary_exp)
    }
}

/// The exact value of a double as a decimal, when it is one: a double is
/// `m × 2^q`, and its decimal form exists when that product fits 34 digits.
pub fn exact_decimal_of_f64(x: f64) -> Option<Dec128> {
    if x == 0.0 {
        return Some(Dec128::zero(x.is_sign_negative()));
    }
    if !x.is_finite() {
        return Some(infinity(x < 0.0));
    }
    let (mut mantissa, mut binary_exp) = binary_parts(x);
    // Move every factor of two into the exponent, so a power of two that
    // cancels against 2^q does so.
    while mantissa.is_multiple_of(2) {
        mantissa /= 2;
        binary_exp += 1;
    }
    let (coeff, exp) = if binary_exp >= 0 {
        (pow2_checked(mantissa, binary_exp as u32)?, 0)
    } else {
        // |x| = m × 5^k × 10^-k, and m × 5^k is exact while it fits.
        let k = (-binary_exp) as u32;
        if k > 25 {
            return None;
        }
        (mantissa.checked_mul(five_to(k))?, -(k as i32))
    };
    if coeff > COEFFICIENT_LIMIT {
        return None;
    }
    Some(Dec128 {
        neg: x < 0.0,
        nan: false,
        inf: false,
        coeff,
        exp,
    })
}

/// The decimal128 mongod sees in a double: the exact binary value rounded to
/// 34 significant digits, half to even, with trailing zeros dropped. This is
/// what a decimal is compared against, and what `$sum`'s decimal lane converts
/// each double to.
pub fn view_of_double(x: f64) -> Dec128 {
    if x.is_nan() {
        return nanos();
    }
    if x.is_infinite() {
        return infinity(x < 0.0);
    }
    if x == 0.0 {
        return Dec128::zero(false);
    }
    let (mag, exp) = exact_magnitude(x);
    let (coeff, exp) = rounded(&mag, exp, 34, false);
    let (coeff, exp) = strip_zeros(coeff, exp);
    Dec128 {
        neg: x < 0.0,
        nan: false,
        inf: false,
        coeff,
        exp: exp as i32,
    }
}

/// The decimal mongod makes of a double *inside arithmetic*: the same value
/// kept at 15 significant digits, half to even, with the coefficient written
/// out to 15 digits and the exponent that needs.
///
/// Probed: `$toDecimal` of `0.1` is `0.100000000000000`, of `1e308` is
/// `1.00000000000000E+308`, of `5e-324` is `4.94065645841247E-324`, and
/// `Decimal128("1") + 0.1` is `1.100000000000000` rather than the exact binary
/// expansion.
pub fn double_view_15(x: f64) -> Dec128 {
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return view_of_double(x);
    }
    let (mag, exp) = exact_magnitude(x);
    let (coeff, exp) = rounded(&mag, exp, 15, false);
    let (coeff, exp) = padded_to(coeff, exp, 15).unwrap_or((coeff, exp));
    Dec128 {
        neg: x < 0.0,
        nan: false,
        inf: false,
        coeff,
        exp: exp as i32,
    }
}

/// Drop the trailing zeros of a coefficient and exponent pair.
fn strip_zeros(coeff: u128, exp: i64) -> (u128, i64) {
    if coeff == 0 {
        return (0, exp);
    }
    let mut coeff = coeff;
    let mut exp = exp;
    while coeff.is_multiple_of(10) {
        coeff /= 10;
        exp += 1;
    }
    (coeff, exp)
}

/// The nearest double to a decimal.
///
/// The sign is applied separately so that a value too small for a double still
/// answers `-0.0` when it is negative: an index key that lost that sign would
/// place a tiny negative decimal above zero.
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
    let magnitude = nearest_double(d.coeff, d.exp);
    if d.neg && d.coeff != 0 {
        -magnitude
    } else {
        magnitude
    }
}

/// The nearest double to `coeff × 10^exp`, correctly rounded.
fn nearest_double(coeff: u128, exp: i32) -> f64 {
    if let Some(exact) = exact_f64(coeff, exp) {
        return exact;
    }
    // Hand the value to the f64 parser as a decimal literal: Rust's parser is
    // correctly rounded, so this is the nearest double by IEEE-754's rule.
    let literal = format!("{}e{}", coeff, exp);
    literal
        .parse::<f64>()
        .unwrap_or(if exp >= 0 { f64::INFINITY } else { 0.0 })
}

/// The powers of ten a double holds exactly (10^22 is the largest: 10^23 needs
/// 54 bits of significand).
const EXACT_POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// `coeff × 10^exp` as a double, computed without the decimal string, and only
/// when the arithmetic PROVES it lands on the same double the parser would pick.
///
/// One rounding step, never two:
///
/// * a non-negative exponent is an exact integer, scaled while it fits a
///   `u128` and converted to a double once;
/// * a negative exponent is a division, taken only when the coefficient and the
///   power of ten are both exact doubles, so IEEE division rounds the exact
///   quotient once.
///
/// Anything else answers `None` and the parser's path answers instead.
fn exact_f64(coeff: u128, exp: i32) -> Option<f64> {
    if coeff == 0 {
        return Some(0.0);
    }
    match u32::try_from(exp) {
        // A whole number of places: scale the coefficient up in a `u128`,
        // which stays exact, and convert to a double once. Past 38 places even
        // a coefficient of one leaves the `u128`, and the string answers.
        Ok(places) => {
            let scaled = (0..places).try_fold(coeff, |value, _| value.checked_mul(10))?;
            Some(scaled as f64)
        }
        // A fraction: exact only when the power of ten is a double AND the
        // coefficient is an integer a double holds, so the one division is the
        // one rounding.
        Err(_) => {
            let places = exp.unsigned_abs();
            let provable = places <= 22 && coeff <= 1u128 << 53;
            provable.then(|| coeff as f64 / EXACT_POW10[places as usize])
        }
    }
}

// --------------------------------------------------------------------------
// A total kept in two doubles
// --------------------------------------------------------------------------

/// The exact sum of two doubles as an unevaluated pair: the leading part, and
/// the rest of it (Möller and Knuth's two-sum, exact for any two doubles).
fn exact_sum(a: f64, b: f64) -> (f64, f64) {
    let sum = a + b;
    let a_part = sum - b;
    let b_part = sum - a_part;
    (sum, (a - a_part) + (b - b_part))
}

/// Dekker's fast two-sum: the same pair, exact when `a` is the larger in
/// magnitude (Knuth, The Art of Computer Programming, volume 2, §4.2.2).
fn quick_sum(a: f64, b: f64) -> (f64, f64) {
    let sum = a + b;
    let shifted = sum - a;
    (sum, b - shifted)
}

/// Fold one more double into a pair without losing what the pair holds: the
/// pair's rest joins the new number first, then the pair is rebuilt around it.
fn folded(pair: (f64, f64), x: f64) -> (f64, f64) {
    let (joined, leftover) = quick_sum(x, pair.1);
    let (leading, dropped) = exact_sum(pair.0, joined);
    (leading, leftover + dropped)
}

/// A running total with more precision than one double has.
///
/// The total is kept as a pair of doubles and the plain running sum beside it.
/// Ten `0.1`s come to `1.0`, not the `0.9999999999999999` a plain double sum
/// gives (probed). A total whose leading double has become a NaN cannot be
/// held as a pair at all, and the plain sum answers for it then — it is the
/// only part of the total that can still say anything (probed: `$sum` over
/// `[NaN, 1]` is NaN).
#[derive(Clone, Debug)]
pub struct DoubleDoubleSum {
    /// The total as (leading, rest), or `None` once it has become a NaN.
    total: Option<(f64, f64)>,
    /// The plain running sum, which answers when the pair is gone.
    plain: f64,
}

impl Default for DoubleDoubleSum {
    fn default() -> DoubleDoubleSum {
        DoubleDoubleSum {
            total: Some((0.0, 0.0)),
            plain: 0.0,
        }
    }
}

impl DoubleDoubleSum {
    /// Add one double to the total.
    pub fn add_double(&mut self, x: f64) {
        self.plain += x;
        let Some(pair) = self.total else {
            return;
        };
        let next = folded(pair, x);
        self.total = if next.0.is_nan() { None } else { Some(next) };
    }

    /// Add one 64-bit integer, as two halves that are each exact as a double.
    pub fn add_long(&mut self, x: i64) {
        const HALF: i64 = 1i64 << 32;
        let high = (x / HALF) * HALF;
        let low = x - high;
        self.add_double(low as f64);
        self.add_double(high as f64);
    }

    /// The total as one double: the leading half, as mongod answers it.
    ///
    /// The rest is deliberately NOT added in. A double total keeps its
    /// residual, and mongod answers the leading double: `$sum` over
    /// `[1e100, 1.0, -1e100]` is `0.0` although the pair still holds `1.0`,
    /// and `$avg` over the same values is `0.0` for the same reason. An
    /// INTEGER total is carried differently — see [Self::get_integral] — so
    /// the residual is never the whole answer there.
    pub fn get_double(&self) -> f64 {
        match self.total {
            Some((leading, _)) => leading,
            None => self.plain,
        }
    }

    /// The total as one double when it is a whole number, rounded once from
    /// both halves of the pair.
    ///
    /// A total of integers is exact, so the double it is read as must be the
    /// nearest double to that exact total; the leading half alone can be one
    /// ulp below it (the pair holds the error and one half of it is not the
    /// answer). `$avg` of `NumberLong(-8993446460436439359)` and
    /// `NumberLong(7833846713778621066)` is the case that showed it: the
    /// exact total is `-1159599746657818293`, mongod answers
    /// `-5.797998733289092e+17`, and the leading half alone halves to
    /// `…093e+17`.
    pub fn get_integral(&self) -> f64 {
        match self.total {
            Some((leading, rest)) => leading + rest,
            None => self.plain,
        }
    }

    /// The total as the pair it is held as.
    pub fn get_pair(&self) -> (f64, f64) {
        match self.total {
            Some(pair) => pair,
            None => (self.plain, 0.0),
        }
    }

    /// The total as a decimal: both halves added exactly, each read at its
    /// exact 34-digit value.
    pub fn get_decimal(&self) -> Dec128 {
        match self.total {
            Some((leading, rest)) => dec_add(&view_of_double(leading), &view_of_double(rest)),
            None => view_of_double(self.plain),
        }
    }

    /// Whether the total fits a 64-bit integer.
    ///
    /// The boundaries are the probed ones: a total of exactly 2^63 is out of
    /// range (mongod answers a double there) and one of exactly −2^63 is in it
    /// (mongod answers an int64).
    pub fn fits_long(&self) -> bool {
        const MAX_AS_DOUBLE: f64 = 9_223_372_036_854_775_808.0;
        let Some((leading, rest)) = self.total else {
            return false;
        };
        if leading > i64::MIN as f64 && leading < MAX_AS_DOUBLE {
            return true;
        }
        if leading == MAX_AS_DOUBLE {
            return rest < -0.5;
        }
        if leading == i64::MIN as f64 {
            return rest >= -0.5;
        }
        false
    }

    /// The total as a 64-bit integer, to nearest with halves away from zero.
    pub fn get_long(&self) -> i64 {
        debug_assert!(self.fits_long());
        const MAX_AS_DOUBLE: f64 = 9_223_372_036_854_775_808.0;
        let Some((leading, rest)) = self.total else {
            return 0;
        };
        if leading == MAX_AS_DOUBLE {
            // The rest is below −0.5, so the total rounds down to the int64's
            // maximum.
            return (round_half_away(rest) as i128 - i64::MIN as i128) as i64;
        }
        let whole = round_half_away(leading);
        whole + round_half_away((leading - whole as f64) + rest)
    }
}

/// Round to nearest with halves away from zero, as C99's `llround` does.
fn round_half_away(x: f64) -> i64 {
    x.round() as i64
}

// --------------------------------------------------------------------------
// Arithmetic
// --------------------------------------------------------------------------

/// A running total and the exponent it sits on, plus the sign, while a sum is
/// being built: `total × 10^exp`, negated when `neg`.
struct Accumulated {
    neg: bool,
    total: Mag,
    exp: i64,
}

/// The public `$add`.
pub fn dec_add(a: &Dec128, b: &Dec128) -> Dec128 {
    add_or_subtract(a, b, false)
}

/// The public `$subtract`.
pub fn dec_sub(a: &Dec128, b: &Dec128) -> Dec128 {
    add_or_subtract(a, b, true)
}

/// The public `$multiply`.
pub fn dec_mul(a: &Dec128, b: &Dec128) -> Dec128 {
    multiply(a, b)
}

/// The public `$divide`.
pub fn dec_div(a: &Dec128, b: &Dec128) -> Dec128 {
    divide(a, b)
}

/// The public `$mod`.
pub fn dec_mod(a: &Dec128, b: &Dec128) -> Dec128 {
    remainder(a, b)
}

/// `a + b`, or `a − b` when `subtract` is set.
///
/// The result sits on the operands' lower exponent while its adjusted exponent
/// stays below 34 and the span fits a coefficient (so `0.5 + 0.5` is `1.0`, not
/// `1`); a sum whose adjusted exponent has reached 34 is written on the
/// 34-digit grid (`9E+33 + 9E+33` is `1.800…E+34`); a span wider than a
/// coefficient rounds to 34 digits (`1 + 1E-6176`). A zero result keeps the
/// grid (`9E+100 − 9E+100` is `0E+100`).
fn add_or_subtract(a: &Dec128, b: &Dec128, subtract: bool) -> Dec128 {
    if a.nan || b.nan {
        return nanos();
    }
    let left_neg = a.neg;
    let right_neg = b.neg != subtract;
    if a.inf || b.inf {
        if a.inf && b.inf {
            return if left_neg == right_neg {
                infinity(left_neg)
            } else {
                nanos()
            };
        }
        return infinity(if a.inf { left_neg } else { right_neg });
    }
    let grid = (a.exp as i64).min(b.exp as i64);
    let left = Mag::of(a.coeff).shifted((a.exp as i64 - grid) as usize);
    let right = Mag::of(b.coeff).shifted((b.exp as i64 - grid) as usize);
    let sum = if left_neg == right_neg {
        Accumulated {
            neg: left_neg,
            total: left.plus(&right),
            exp: grid,
        }
    } else {
        match left.cmp_mag(&right) {
            Ordering::Equal => return zero_at(grid),
            Ordering::Greater => Accumulated {
                neg: left_neg,
                total: left.minus(&right),
                exp: grid,
            },
            Ordering::Less => Accumulated {
                neg: right_neg,
                total: right.minus(&left),
                exp: grid,
            },
        }
    };
    if sum.total.is_zero() {
        return zero_at(grid);
    }
    placed_sum(sum.neg, &sum.total, sum.exp)
}

/// `$add` accumulates into an empty decimal, so its first operand is added to
/// zero, and BID128's `0 + y` does not return `y` unchanged: it widens the
/// coefficient toward 34 digits and pulls the exponent toward zero as far as
/// that leaves room (`scale = min(34 − digits(y), y.exp)`).
///
/// Probed: `9E+32 + 9E+32` is `1.8…E+33` with a 34-digit coefficient, while
/// `0.5 + 0.5` stays `1.0` because a negative exponent is left alone.
pub fn expand_zero_add(y: &Dec128) -> Dec128 {
    if y.nan || y.inf || y.is_zero() || y.exp <= 0 {
        return y.clone();
    }
    let scale = (34 - digits_of(y.coeff) as i64).min(y.exp as i64);
    if scale <= 0 {
        return y.clone();
    }
    match pow10_checked(y.coeff, scale as u32) {
        Some(coeff) => Dec128 {
            neg: y.neg,
            nan: false,
            inf: false,
            coeff,
            exp: y.exp - scale as i32,
        },
        None => y.clone(),
    }
}

/// `a × b`: the exact product on the sum of the exponents, kept as it comes
/// (`0.5 × 2` is `1.0`) and rounded to 34 digits only when the product has more.
fn multiply(a: &Dec128, b: &Dec128) -> Dec128 {
    if a.nan || b.nan {
        return nanos();
    }
    let neg = a.neg != b.neg;
    if a.inf || b.inf {
        return if a.is_zero() || b.is_zero() {
            nanos()
        } else {
            infinity(neg)
        };
    }
    let exp = a.exp as i64 + b.exp as i64;
    if a.is_zero() || b.is_zero() {
        return placed(neg, 0, exp);
    }
    let product = Mag::of(a.coeff).times(&Mag::of(b.coeff));
    match product.coefficient() {
        Some(coeff) => placed(neg, coeff, exp),
        None => quantized(neg, &product, exp, false),
    }
}

/// What a long division produced.
struct Quotient {
    /// The significant digits, least significant first.
    digits: Mag,
    /// The power of ten the lowest digit sits on.
    place: i64,
    /// What was left over; zero when the division came out exact.
    remainder: u128,
}

/// A 34-digit coefficient needs at most a guard digit and a sticky digit to
/// round correctly; two more keep a tie honest.
const QUOTIENT_DIGITS: usize = 36;

/// Divide a magnitude by a coefficient, digit by digit.
///
/// Digits come out from the most significant down, each with the power of ten
/// it sits on, and the loop stops at the first of: an exact remainder, as many
/// significant digits as rounding can use, or a position so far below the range
/// that only a zero can come out. `floor` is that last boundary.
fn long_divide(numer: &Mag, divisor: u128, floor: i64) -> Quotient {
    let mut digits: Vec<u8> = Vec::with_capacity(QUOTIENT_DIGITS);
    let mut rest: u128 = 0;
    let mut place: i64 = 0;
    let mut position = numer.len() as i64 - 1;
    loop {
        if position >= 0 {
            rest = rest * 10 + numer.digits[position as usize] as u128;
        } else {
            rest *= 10;
        }
        let digit = (rest / divisor) as u8;
        rest %= divisor;
        if digit != 0 || !digits.is_empty() {
            digits.push(digit);
            place = position;
        }
        // Exact, but only once every digit of the numerator has been folded
        // in: a zero remainder part-way through the integer part says nothing
        // about the digits still to come.
        if !digits.is_empty() && rest == 0 && position <= 0 {
            return Quotient {
                digits: Mag::from_be_digits(&digits),
                place,
                remainder: 0,
            };
        }
        if digits.len() >= QUOTIENT_DIGITS || position <= floor {
            break;
        }
        position -= 1;
    }
    Quotient {
        digits: Mag::from_be_digits(&digits),
        place,
        remainder: rest,
    }
}

/// `a ÷ b`, on the exponents the operands carry: `(A ÷ B) × 10^(e1 − e2)`.
///
/// An exact quotient keeps the digits the division produced (`3 ÷ 2` is
/// `1.5`, `6E+2 ÷ 3` is `2E+2`); an inexact one rounds to 34 significant
/// digits (`1 ÷ 3` is 34 threes).
fn divide(a: &Dec128, b: &Dec128) -> Dec128 {
    if a.nan || b.nan {
        return nanos();
    }
    let neg = a.neg != b.neg;
    if a.inf && b.inf {
        return nanos();
    }
    if a.inf {
        return infinity(neg);
    }
    if b.inf {
        // Dividing by an infinity gives the signed zero at the smallest
        // exponent, not at zero's own: mongod answers `0E-6176`.
        return placed(neg, 0, MIN_EXPONENT as i64);
    }
    if b.is_zero() {
        // Callers refuse a zero divisor first ("can't $divide by zero"); this
        // is IEEE's answer for the internal uses that do not.
        return infinity(neg);
    }
    let scale = a.exp as i64 - b.exp as i64;
    if a.is_zero() {
        return placed(neg, 0, scale);
    }
    // A digit this far down contributes nothing to a value at the bottom of the
    // range, so there is no point producing it.
    let floor = -6210 - scale;
    let quotient = long_divide(&Mag::of(a.coeff), b.coeff, floor);
    let (digits, place) = (quotient.digits, quotient.place);
    let exp = place + scale;
    match (quotient.remainder, digits.coefficient()) {
        (0, Some(coeff)) => placed(neg, coeff, exp),
        (0, None) => quantized(neg, &digits, exp, false),
        (_, _) => quantized(neg, &digits, exp, true),
    }
}

/// `a mod b`: the remainder of truncating division, with the sign of the
/// dividend (`−7.5 mod 2` is `−1.5`, `7.5 mod −2` is `1.5`).
fn remainder(a: &Dec128, b: &Dec128) -> Dec128 {
    if a.nan || b.nan {
        return nanos();
    }
    if a.inf {
        return nanos();
    }
    if b.inf {
        // IEEE remainder of a finite value by an infinity is the value.
        return a.clone();
    }
    if b.is_zero() {
        return nanos();
    }
    let grid_a = a.exp as i64;
    let grid_b = b.exp as i64;
    if grid_a >= grid_b {
        // r = A × 10^(ga − gb) mod B, folded digit by digit so the running
        // remainder never leaves a u128.
        let mut rest = 0u128;
        for place in (0..34).rev() {
            rest = (rest * 10 + ((a.coeff / 10u128.pow(place)) % 10)) % b.coeff;
        }
        for _ in 0..(grid_a - grid_b) {
            rest = (rest * 10) % b.coeff;
        }
        placed(a.neg, rest, grid_b)
    } else {
        // A divisor lifted to the dividend's exponent, when it still fits a
        // u128: r = A mod (B × 10^(gb − ga)). When it does not fit, the divisor
        // is larger than the dividend and the remainder is the dividend.
        match pow10_checked(b.coeff, (grid_b - grid_a) as u32) {
            Some(lifted) => placed(a.neg, a.coeff % lifted, grid_a),
            None => a.clone(),
        }
    }
}

// --------------------------------------------------------------------------
// Conversions
// --------------------------------------------------------------------------

/// An integer as a decimal, in canonical form.
pub fn view_of_int(i: i64) -> Dec128 {
    Dec128::finite(i.is_negative(), i.unsigned_abs() as u128, 0).canonical()
}

/// The int32 a decimal rounds to, the way mongod converts a text index weight:
/// to nearest with halves to even, then saturated at the int32 range.
///
/// Probed: 2.5 → 2, 3.5 → 4, 99999.5 → 100000, 1E20 → 2147483647, NaN → 0,
/// ±Infinity → the int32 bounds.
pub fn dec_to_i32_half_even(d: &Decimal128) -> i32 {
    let value = decode(d);
    if value.nan {
        return 0;
    }
    if value.inf {
        return if value.neg { i32::MIN } else { i32::MAX };
    }
    let Some(magnitude) = rounded_magnitude(value.coeff, value.exp) else {
        return if value.neg { i32::MIN } else { i32::MAX };
    };
    if magnitude > i32::MAX as u128 {
        return if value.neg { i32::MIN } else { i32::MAX };
    }
    let rounded = magnitude as i32;
    if value.neg {
        -rounded
    } else {
        rounded
    }
}

/// The magnitude of a decimal rounded to an integer, half to even; `None` when
/// the value is too large for a `u128` and therefore far past an int32.
fn rounded_magnitude(coeff: u128, exp: i32) -> Option<u128> {
    if coeff == 0 {
        return Some(0);
    }
    if exp >= 0 {
        let mut scaled = coeff;
        for _ in 0..exp {
            scaled = scaled.checked_mul(10)?;
        }
        return Some(scaled);
    }
    let places = (-exp) as u32;
    if places > 38 {
        // Below a tenth: the value rounds to zero, and no decimal128
        // coefficient is large enough to make it exactly a half.
        return Some(0);
    }
    let unit = 10u128.pow(places);
    let whole = coeff / unit;
    let fraction = coeff % unit;
    let doubled = fraction * 2;
    if doubled > unit || (doubled == unit && whole % 2 == 1) {
        Some(whole + 1)
    } else {
        Some(whole)
    }
}

/// A decimal as a `rust_decimal` value, or `None` when it does not fit that
/// type's 96-bit mantissa and 28-digit scale: callers must then fail loudly
/// rather than lose digits silently.
pub fn to_rust_decimal(d: &Dec128) -> Option<rust_decimal::Decimal> {
    use rust_decimal::Decimal;
    if d.nan || d.inf {
        return None;
    }
    const DECIMAL_MAX_MANTISSA: u128 = 79_228_162_514_264_337_593_543_950_335;
    if d.exp >= 0 {
        let scaled = pow10_checked(d.coeff, d.exp as u32)?;
        if scaled > DECIMAL_MAX_MANTISSA {
            return None;
        }
        return Some(Decimal::from_i128_with_scale(scaled as i128, 0));
    }
    let scale = (-d.exp) as u32;
    if scale > 28 || d.coeff > DECIMAL_MAX_MANTISSA {
        return None;
    }
    let signed = if d.neg {
        -(d.coeff as i128)
    } else {
        d.coeff as i128
    };
    Some(Decimal::from_i128_with_scale(signed, scale))
}

/// A `rust_decimal` value as a decoded decimal.
pub fn from_rust_decimal(x: rust_decimal::Decimal) -> Dec128 {
    let mantissa = x.mantissa();
    Dec128 {
        neg: mantissa < 0,
        nan: false,
        inf: false,
        coeff: mantissa.unsigned_abs(),
        exp: -(x.scale() as i32),
    }
}

/// The exact integer value of a finite decimal, when it has one.
pub fn dec_to_int_exact(d: &Dec128) -> Option<i64> {
    if d.nan || d.inf {
        return None;
    }
    let magnitude: i128 = if d.exp >= 0 {
        let scaled = d.coeff.checked_mul(10u128.checked_pow(d.exp as u32)?)?;
        if scaled > i64::MAX as u128 + 1 {
            return None;
        }
        scaled as i128
    } else {
        let unit = 10u128.checked_pow((-d.exp) as u32)?;
        if !d.coeff.is_multiple_of(unit) {
            return None;
        }
        let whole = d.coeff / unit;
        if whole > i64::MAX as u128 {
            return None;
        }
        whole as i128
    };
    let signed = if d.neg { -magnitude } else { magnitude };
    if !(i64::MIN as i128..=i64::MAX as i128).contains(&signed) {
        return None;
    }
    Some(signed as i64)
}

// --------------------------------------------------------------------------
// The quantize family, for `$round`, `$trunc`, `$floor`, `$ceil`
// --------------------------------------------------------------------------

/// How a quantization breaks a tie.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QuantizeMode {
    /// To nearest, ties to even (`$round`).
    HalfEven,
    /// Toward negative infinity (`$floor`).
    Floor,
    /// Toward positive infinity (`$ceil`).
    Ceiling,
    /// Toward zero (`$trunc`).
    Down,
}

/// The same value with its exponent set to `target`, rounded per `mode`.
///
/// `None` is decNumber's invalid operation: the result would not fit 34
/// coefficient digits. NaN and Infinity never arrive here — the rounding
/// family handles them before quantizing, and mongod's fallbacks for a result
/// that will not fit (`$round` and `$trunc` keep the value padded to 34
/// digits, `$floor` and `$ceil` answer NaN) are the caller's to choose.
pub fn quantize(d: &Dec128, target: i32, mode: QuantizeMode) -> Option<Dec128> {
    if d.exp >= target {
        // Raising the exponent only appends zeros to the coefficient.
        let shift = (d.exp - target) as u32;
        if shift == 0 {
            return Some(d.clone());
        }
        // Only a nonzero coefficient runs out of digits: a zero is exactly
        // representable at every exponent, and mongod keeps the one asked for
        // (probed: `$round` of `NumberDecimal("0")` at place 100 is `0E-100`).
        let coeff = if d.coeff == 0 {
            0
        } else {
            if digits_of(d.coeff) + shift > 34 {
                return None;
            }
            d.coeff.checked_mul(10u128.checked_pow(shift)?)?
        };
        return Some(Dec128 {
            neg: d.neg,
            nan: false,
            inf: false,
            coeff,
            exp: target,
        });
    }
    // Lowering the exponent drops the low digits with rounding. A drop wider
    // than 10^38 is past every coefficient, so 10^38 stands for it.
    let drop = (target - d.exp) as u32;
    let unit = 10u128.pow(drop.min(38));
    let whole = d.coeff / unit;
    let dropped = d.coeff % unit;
    let round_up = match mode {
        QuantizeMode::HalfEven => dropped * 2 > unit || (dropped * 2 == unit && whole % 2 == 1),
        QuantizeMode::Floor => d.neg && dropped != 0,
        QuantizeMode::Ceiling => !d.neg && dropped != 0,
        QuantizeMode::Down => false,
    };
    let coeff = whole + round_up as u128;
    if digits_of(coeff) > 34 {
        return None;
    }
    Some(Dec128 {
        neg: d.neg,
        nan: false,
        inf: false,
        coeff,
        exp: target,
    })
}

/// The value unchanged with its coefficient padded out to 34 digits: the form
/// `$round` and `$trunc` answer in when quantize would be invalid (probed:
/// `$round` of `NumberDecimal("1e40")` is
/// `1.000000000000000000000000000000000E+40`).
pub fn pad34(d: &Dec128) -> Dec128 {
    let mut out = d.clone();
    let digits = digits_of(d.coeff);
    if digits == 0 || digits >= 34 {
        return out;
    }
    let pad = 34 - digits;
    if let Some(coeff) = 10u128
        .checked_pow(pad)
        .and_then(|factor| d.coeff.checked_mul(factor))
    {
        out.coeff = coeff;
        out.exp -= pad as i32;
    }
    out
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
    /// mongod 9.0.9 reference, the exact string mongod returned.
    fn show(v: Dec128) -> String {
        match encode(&v) {
            Some(e) => e.to_string(),
            None => format!("unencodable {:?}", v),
        }
    }

    /// mongod's text index weight conversion, probed against mongod
    /// 9.0.9: round half to even, then saturate at the int32 range.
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
        // ZERO. Probed 9.0.9 with raw OP_MSG bytes (mongosh cannot write an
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
        // Probed 9.0.9: a large-form value matches `{a: {$eq: 0}}` and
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
        // A result keeps the grid it was computed on: nothing is padded out
        // to 34 digits. mongod 9.0.9 answers the same values through its
        // direct lane (probed; `$add` widens its first operand first, which is
        // `expand_zero_add`'s job):
        //   $subtract [D("9E+33"),   D("-9E+33")]   -> "1.8E+34"
        //   $subtract [D("1E+34"),   D("-1E+34")]   -> "2E+34"
        //   $subtract [D("9E+100"),  D("-9E+100")]  -> "1.8E+101"
        //   $subtract [D("9E+6111"), D("-9E+6111")] -> "1.8E+6112"
        //   $subtract [D("9E+6111"), D("-1E+6111")] -> "1.0E+6112"
        assert_eq!(show(dec_add(&dec("9E+33"), &dec("9E+33"))), "1.8E+34");
        assert_eq!(show(dec_add(&dec("1E+34"), &dec("1E+34"))), "2E+34");
        assert_eq!(show(dec_add(&dec("9E+100"), &dec("9E+100"))), "1.8E+101");
        assert_eq!(show(dec_add(&dec("9E+6111"), &dec("9E+6111"))), "1.8E+6112");
        assert_eq!(show(dec_add(&dec("9E+6111"), &dec("1E+6111"))), "1.0E+6112");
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
        // Every expectation is the RAW BSON bytes mongod 9.0.9 returned for the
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
