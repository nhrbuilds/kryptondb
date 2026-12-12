//! The `$percentile` and `$median` accumulators.
//!
//! # What the answer is
//!
//! A percentile of a set of numbers is a *sample*, not an interpolation. The
//! answer for a fraction `p` is the value at the rank `ceil(n * p) - 1`,
//! counted from the smallest, and rank `n - 1` for a `p` of 1: over nine
//! values a `p` of 0.25 answers the third smallest. The count `n` is the
//! number of values that are numbers; anything else is not a sample and is
//! not counted. A set with no number in it answers `null`.
//!
//! Every answer is a double, whatever the input's type is: an integer input
//! answers `4.0` and a decimal input answers `1.5`. Two corners are the
//! server's own, and both were measured rather than assumed:
//!
//! * **A `p` of 0 answers the least value seen, tracked as it arrives.** The
//!   tracking starts at the largest finite double and only moves for a value
//!   strictly below it, so a set whose least value is a positive infinity
//!   answers `1.7976931348623157e308` where every other `p` answers
//!   `infinity` (measured: `$percentile {p: [0.0, 0.5], input: D("1E+4000")}`
//!   answers `[1.7976931348623157e308, inf]`).
//! * **A `p` of 1 never answers below the smallest positive double.** Over
//!   `[-5]` it answers `2.2250738585072014e-308`, and over a negative
//!   infinity the same.
//!
//! # The specification
//!
//! `method`, `input` and — for `$percentile` — `p` are required fields and
//! the only method accepted is `"approximate"`. The `p` values are fractions
//! in `[0.0, 1.0]`, not percentages. Each refusal carries the server's code
//! and wording:
//!
//! | what is wrong | code |
//! | --- | --- |
//! | the specification is not an object | `7429703` (`$percentile`), `7436100` (`$median`) |
//! | a required field is missing | `40414` |
//! | a field has the wrong type | `14` |
//! | `p` is not an array, or is empty | `7750301` |
//! | a `p` value is not a number | `7750302` |
//! | a `p` value is outside `[0.0, 1.0]` | `7750303` |
//! | the method is not `"approximate"` | `2` |
//!
//! The fields are checked in the order `input`, `method`, `p`, and the method's
//! *word* last, so a specification that is wrong twice is refused for the
//! earlier fault.
//!
//! # How this was derived
//!
//! Every rule and every code above is a measured answer: the probes under
//! `scripts/probes/accumulators/` ask a running server, the corpus
//! `scripts/perf-campaign/corpus_accum.py` puts the same questions to both
//! servers through the differential harness, and the vectors at the bottom of
//! this file are recorded from that server.
use bson::{Bson, Document};

/// Which operator a specification belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PercentileOp {
    Percentile,
    Median,
}

impl PercentileOp {
    /// The operator's name and the code its refusals carry, in one place: the
    /// name is what its messages say and the code is what a specification
    /// that is not an object answers.
    fn shape(self) -> (&'static str, i32) {
        match self {
            PercentileOp::Percentile => ("$percentile", 7429703),
            PercentileOp::Median => ("$median", 7436100),
        }
    }

    /// The operator's name, as it appears in the server's messages.
    pub fn name(self) -> &'static str {
        self.shape().0
    }

    /// The code for a specification that is not an object.
    pub fn not_an_object_code(self) -> i32 {
        self.shape().1
    }
}

/// A refusal, with the server's own code and wording.
#[derive(Clone, Debug)]
pub struct PercentileError {
    pub code: i32,
    pub message: String,
}

impl PercentileError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        PercentileError {
            code,
            message: message.into(),
        }
    }
}

/// A parsed specification: the percentiles and the input.
pub struct PercentileSpec {
    /// The requested percentiles, the fractions in `[0.0, 1.0]`.
    pub ps: Vec<f64>,
    /// The expression whose values the percentile runs over.
    pub input: Bson,
}

/// The fields of one operator's specification, read in the server's order.
struct SpecFields<'a> {
    op: PercentileOp,
    fields: &'a Document,
}

impl<'a> SpecFields<'a> {
    /// The field named `field`, or the refusal for a missing one.
    fn required(&self, field: &str) -> Result<&'a Bson, PercentileError> {
        self.fields.get(field).ok_or_else(|| {
            PercentileError::new(
                40414,
                format!(
                    "BSON field '{}.{field}' is missing but a required field",
                    self.op.name()
                ),
            )
        })
    }

    /// The field read as a string, or the refusal for its type.
    fn text(&self, field: &str) -> Result<&'a str, PercentileError> {
        let value = self.required(field)?;
        value.as_str().ok_or_else(|| {
            PercentileError::new(
                14,
                format!(
                    "BSON field '{}.{field}' is the wrong type '{}', expected type 'string'",
                    self.op.name(),
                    type_name(value)
                ),
            )
        })
    }

    /// The refusal for a `p` the server will not take.
    fn bad_p(&self, code: i32, shown: &Bson) -> PercentileError {
        PercentileError::new(
            code,
            format!(
                "The {} 'p' field must be an array of numbers from [0.0, 1.0], but found: {}",
                self.op.name(),
                render(shown)
            ),
        )
    }

    /// The `p` values of a `$percentile` specification.
    fn fractions(&self) -> Result<Vec<f64>, PercentileError> {
        let field = self.required("p")?;
        let Some(items) = field.as_array() else {
            return Err(self.bad_p(7750301, field));
        };
        if items.is_empty() {
            return Err(self.bad_p(7750301, field));
        }
        let mut fractions = Vec::with_capacity(items.len());
        for item in items {
            let Some(fraction) = fraction_of(item) else {
                return Err(self.bad_p(7750302, item));
            };
            if !(0.0..=1.0).contains(&fraction) {
                return Err(self.bad_p(7750303, item));
            }
            fractions.push(fraction);
        }
        Ok(fractions)
    }
}

/// Parse and validate a `$percentile` / `$median` specification.
pub fn parse_spec(op: PercentileOp, spec: &Bson) -> Result<PercentileSpec, PercentileError> {
    let Some(fields) = spec.as_document() else {
        return Err(PercentileError::new(
            op.not_an_object_code(),
            format!(
                "specification must be an object; found {name}: {}",
                render(spec),
                name = op.name()
            ),
        ));
    };
    let read = SpecFields { op, fields };
    let input = read.required("input")?.clone();
    let method = read.text("method")?;
    let ps = match op {
        // The median is the 0.5 percentile and takes no `p`.
        PercentileOp::Median => vec![0.5],
        PercentileOp::Percentile => read.fractions()?,
    };
    if method != "approximate" {
        return Err(PercentileError::new(
            2,
            "Currently only 'approximate' can be used as a percentile 'method'.",
        ));
    }
    Ok(PercentileSpec { ps, input })
}

/// The rank of the sample that answers a percentile.
///
/// `ceil(n * p) - 1`, and `n - 1` for a `p` of 1; a set with no values has
/// only rank zero to offer.
pub fn true_rank(n: usize, p: f64) -> usize {
    if n == 0 {
        return 0;
    }
    if p >= 1.0 {
        return n - 1;
    }
    let covered = (n as f64 * p).ceil();
    let rank = covered as i64 - 1;
    rank.clamp(0, n as i64 - 1) as usize
}

/// A set of values, read as the numbers a percentile runs over.
///
/// The numbers are ordered once, least first, and the least of them is kept
/// as it arrives: the two are different questions, because the running least
/// starts at the largest finite double and a positive infinity never moves it.
struct Sample {
    ordered: Vec<f64>,
    least: f64,
}

impl Sample {
    /// Read a list of values into a sample.
    fn read(values: &[Bson]) -> Sample {
        let mut ordered = Vec::with_capacity(values.len());
        let mut least = f64::MAX;
        for value in values {
            let Some(number) = number_of(value) else {
                continue;
            };
            if number.is_nan() {
                continue;
            }
            if number < least {
                least = number;
            }
            ordered.push(number);
        }
        ordered.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Sample { ordered, least }
    }

    /// The answer for one fraction.
    fn at(&self, p: f64) -> Bson {
        if self.ordered.is_empty() {
            return Bson::Null;
        }
        if p <= 0.0 {
            return Bson::Double(self.least);
        }
        let sample = self.ordered[true_rank(self.ordered.len(), p)];
        if p >= 1.0 {
            // The largest sample, but never below the smallest positive
            // double.
            return Bson::Double(sample.max(f64::MIN_POSITIVE));
        }
        Bson::Double(sample)
    }
}

/// The answers for a set of values: one value per requested percentile.
pub fn compute(values: &[Bson], ps: &[f64]) -> Vec<Bson> {
    let sample = Sample::read(values);
    ps.iter().map(|p| sample.at(*p)).collect()
}

/// The median of a set: the `0.5` percentile, as a double.
pub fn median(values: &[Bson]) -> Bson {
    Sample::read(values).at(0.5)
}

/// The value of a BSON number as a double, or `None` when the value is not a
/// number at all.
fn number_of(v: &Bson) -> Option<f64> {
    match v {
        Bson::Int32(i) => Some(f64::from(*i)),
        Bson::Int64(i) => Some(*i as f64),
        Bson::Double(d) => Some(*d),
        Bson::Decimal128(d) => Some(crate::dec128::dec_to_f64(&crate::dec128::decode(d))),
        _ => None,
    }
}

/// A `p` value: a BSON number, as the fraction it stands for.
fn fraction_of(v: &Bson) -> Option<f64> {
    number_of(v)
}

/// The server's rendering of a BSON value inside a message.
fn render(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("{s:?}"),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(d) => format!("{d}"),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".to_string(),
        Bson::Document(d) => {
            let inner = d
                .iter()
                .map(|(k, val)| format!("{k}: {}", render(val)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{inner}}}")
        }
        Bson::Array(a) => {
            let inner = a.iter().map(render).collect::<Vec<_>>().join(", ");
            format!("[{inner}]")
        }
        other => format!("{other:?}"),
    }
}

/// The server's name for a BSON type.
fn type_name(v: &Bson) -> &'static str {
    match v {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::Symbol(_) => "symbol",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::DbPointer(_) => "dbPointer",
        Bson::Undefined => "undefined",
        Bson::Timestamp(_) => "timestamp",
        Bson::Decimal128(_) => "decimal",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ints(count: i32) -> Vec<Bson> {
        (0..count).map(Bson::Int32).collect()
    }

    fn doubles(values: &[f64]) -> Vec<Bson> {
        values.iter().map(|v| Bson::Double(*v)).collect()
    }

    fn dec(text: &str) -> Bson {
        Bson::Decimal128(text.parse::<bson::Decimal128>().unwrap())
    }

    /// The ranks a live mongod answers for nine values, 10.0 to 90.0.
    #[test]
    fn the_rank_is_mongods() {
        let nine = doubles(&[10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0]);
        let cases = [
            (0.0, 10.0),
            (0.1, 10.0),
            (0.25, 30.0),
            (0.3, 30.0),
            (0.5, 50.0),
            (0.75, 70.0),
            (0.9, 90.0),
            (1.0, 90.0),
        ];
        for (p, want) in cases {
            assert_eq!(compute(&nine, &[p]), vec![Bson::Double(want)], "p = {p}");
        }
        assert_eq!(
            compute(&nine, &[0.25, 0.5]),
            vec![Bson::Double(30.0), Bson::Double(50.0)]
        );
        assert_eq!(median(&nine), Bson::Double(50.0));
        // Two values: the 0.5 percentile is the smaller one.
        assert_eq!(compute(&ints(2), &[0.5]), vec![Bson::Double(0.0)]);
        assert_eq!(compute(&ints(2), &[0.75]), vec![Bson::Double(1.0)]);
        // One value answers every percentile with itself.
        assert_eq!(compute(&ints(1), &[0.5]), vec![Bson::Double(0.0)]);
        // Twenty values: the 0.5 percentile is the tenth.
        assert_eq!(compute(&ints(20), &[0.5]), vec![Bson::Double(9.0)]);
        assert_eq!(compute(&ints(20), &[1.0]), vec![Bson::Double(19.0)]);
        // A set with no numbers answers null.
        assert_eq!(compute(&[], &[0.5]), vec![Bson::Null]);
        // A NaN is not a sample.
        assert_eq!(
            compute(&[Bson::Double(f64::NAN), Bson::Double(1.0)], &[0.0, 1.0]),
            vec![Bson::Double(1.0), Bson::Double(1.0)]
        );
    }

    /// The two corners a `p` of 0 and a `p` of 1 answer, as the server
    /// answers them (mongod 9.0.9): the least value is tracked as it arrives
    /// and never takes a positive infinity, and a `p` of 1 never answers
    /// below the smallest positive double.
    #[test]
    fn the_edges_of_the_unit_interval_are_mongods() {
        // $percentile {p: [0.0, 0.5, 1.0], input: D("1E+4000")}
        assert_eq!(
            compute(&[dec("1E+4000")], &[0.0, 0.5, 1.0]),
            vec![
                Bson::Double(f64::MAX),
                Bson::Double(f64::INFINITY),
                Bson::Double(f64::INFINITY)
            ]
        );
        // $percentile {p: [0.0, 0.5, 1.0], input: D("-Infinity")}
        assert_eq!(
            compute(&[dec("-Infinity")], &[0.0, 0.5, 1.0]),
            vec![
                Bson::Double(f64::NEG_INFINITY),
                Bson::Double(f64::NEG_INFINITY),
                Bson::Double(f64::MIN_POSITIVE)
            ]
        );
        // A hard value is still the least one.
        assert_eq!(
            compute(&[dec("5"), dec("1E+4000")], &[0.0, 0.5, 1.0]),
            vec![
                Bson::Double(5.0),
                Bson::Double(5.0),
                Bson::Double(f64::INFINITY)
            ]
        );
        // $percentile {p: [0.0, 1.0], input: D("-5")}
        assert_eq!(
            compute(&[dec("-5")], &[0.0, 1.0]),
            vec![Bson::Double(-5.0), Bson::Double(f64::MIN_POSITIVE)]
        );
    }
}
