//! The `$percentile` and `$median` accumulators.
//!
//! # Provenance
//!
//! This module is an independent implementation. Every rule in it was
//! written from the **observed behaviour** of a live `mongod` 8.3.9 and
//! from the tests in this repository that pin those answers
//! (`crates/kryptondb-server/tests/group_accumulators.rs`). The probes
//! that produced the observations live in
//! `scripts/provenance/accumulators/probe_percentile*.py`.
//!
//! Writing this module used no MongoDB source. This describes the
//! current file only: earlier forms of it in this repository's history did
//! derive from MongoDB source, and the `NOTICE` file at the repository
//! root records what that was and when it entered.
//!
//! # What was observed
//!
//! * **`p` holds fractions.** The `p` values are numbers in `[0.0, 1.0]`,
//!   not percentages: a `p` of `50` is refused, and a `p` of `0.5` is the
//!   median.
//! * **The specification carries three fields.** `method`, `input` and -
//!   for `$percentile` - `p` are all required, and the only method mongod
//!   accepts is `"approximate"`. `$median` takes no `p`.
//! * **The answer is a sample, not an interpolation.** The value that
//!   answers a percentile is the sample at the rank
//!   `max(0, ceil(n * p) - 1)`, where `n` is the number of numbers the
//!   accumulator saw: over nine values a `p` of `0.25` has the rank `2`
//!   and answers the third smallest value.
//! * **The answer is always a double**, whatever the input's type is: an
//!   integer input answers `4.0`, a decimal input answers `1.5`.
//! * **A value that is not a number does not count.** It is not part of
//!   `n` and it is never a sample; an accumulator that saw no number at
//!   all answers `null`.
//!
//! # The refusals
//!
//! Each refusal carries mongod's own code and wording (probed 8.3.9):
//!
//! * the specification is not an object: code `7429703` for
//!   `$percentile`, `7436100` for `$median`;
//! * a required field is missing: code `40414`;
//! * a field has the wrong type: code `14`;
//! * `p` is not an array, or is empty: code `7750301`;
//! * a `p` value is not a number: code `7750302`;
//! * a `p` value is outside `[0.0, 1.0]`: code `7750303`;
//! * the method is not `"approximate"`: code `2`.
//!
//! # Where this module parts company with mongod
//!
//! One rule mongod answers that this module does not. It is reported
//! rather than changed, because the rule could not be derived from the
//! answers mongod gives:
//!
//! * **A decimal infinity sorts.** mongod answers `-Infinity` for the
//!   `p = 0.0` percentile over a decimal infinity and `Infinity` for the
//!   rest, where this module answers `Infinity` for all of them (probed
//!   8.3.9).
use bson::{Bson, Document};

/// Which operator a specification belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PercentileOp {
    Percentile,
    Median,
}

impl PercentileOp {
    /// The operator's name, as it appears in mongod's messages.
    pub fn name(self) -> &'static str {
        match self {
            PercentileOp::Percentile => "$percentile",
            PercentileOp::Median => "$median",
        }
    }

    /// The code mongod gives when the specification is not an object
    /// (probed 8.3.9).
    pub fn not_an_object_code(self) -> i32 {
        match self {
            PercentileOp::Percentile => 7429703,
            PercentileOp::Median => 7436100,
        }
    }
}

/// A refusal, with mongod's own code and wording.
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

/// Parse and validate a `$percentile` / `$median` specification.
///
/// The checks run in mongod's own order (probed 8.3.9): the specification
/// must be an object, then the required fields are looked for (`input`,
/// then `method`, then `p` for `$percentile`), the `p` values are read,
/// and the method is checked last.
pub fn parse_spec(op: PercentileOp, spec: &Bson) -> Result<PercentileSpec, PercentileError> {
    let name = op.name();
    let Some(fields) = spec.as_document() else {
        return Err(PercentileError::new(
            op.not_an_object_code(),
            format!(
                "specification must be an object; found {name}: {}",
                render(spec)
            ),
        ));
    };
    let input = required(op, fields, "input")?;
    let method = required(op, fields, "method")?;
    let Some(method) = method.as_str() else {
        return Err(PercentileError::new(
            14,
            format!(
                "BSON field '{name}.method' is the wrong type '{}', expected type 'string'",
                type_name(method)
            ),
        ));
    };
    let ps = match op {
        // The median is the 0.5 percentile.
        PercentileOp::Median => vec![0.5],
        PercentileOp::Percentile => percentiles(op, fields)?,
    };
    if method != "approximate" {
        return Err(PercentileError::new(
            2,
            "Currently only 'approximate' can be used as a percentile 'method'.",
        ));
    }
    Ok(PercentileSpec {
        ps,
        input: input.clone(),
    })
}

/// A required field of the specification, or mongod's refusal.
fn required<'a>(
    op: PercentileOp,
    fields: &'a Document,
    field: &str,
) -> Result<&'a Bson, PercentileError> {
    fields.get(field).ok_or_else(|| {
        PercentileError::new(
            40414,
            format!(
                "BSON field '{}.{field}' is missing but a required field",
                op.name()
            ),
        )
    })
}

/// The `p` values of a `$percentile` specification.
fn percentiles(op: PercentileOp, fields: &Document) -> Result<Vec<f64>, PercentileError> {
    let name = op.name();
    let p = required(op, fields, "p")?;
    let refusal = |value: &Bson| {
        PercentileError::new(
            7750301,
            format!(
                "The {name} 'p' field must be an array of numbers from [0.0, 1.0], but found: {}",
                render(value)
            ),
        )
    };
    let Some(items) = p.as_array() else {
        return Err(refusal(p));
    };
    if items.is_empty() {
        return Err(refusal(p));
    }
    let mut ps = Vec::with_capacity(items.len());
    for item in items {
        let Some(value) = numeric_value(item) else {
            return Err(PercentileError::new(
                7750302,
                format!(
                    "The {name} 'p' field must be an array of numbers from [0.0, 1.0], but found: {}",
                    render(item)
                ),
            ));
        };
        if !(0.0..=1.0).contains(&value) {
            return Err(PercentileError::new(
                7750303,
                format!(
                    "The {name} 'p' field must be an array of numbers from [0.0, 1.0], but found: {}",
                    render(item)
                ),
            ));
        }
        ps.push(value);
    }
    Ok(ps)
}

/// The rank of the sample that answers a percentile.
///
/// The rank is `max(0, ceil(n * p) - 1)`, where `n` is the number of
/// numbers: the definition of a percentile is ambiguous by one rank and
/// mongod resolves it towards the lower rank (probed 8.3.9).
pub fn true_rank(n: usize, p: f64) -> usize {
    if n == 0 {
        return 0;
    }
    if p >= 1.0 {
        return n - 1;
    }
    let rank = (n as f64 * p).ceil() as i64 - 1;
    rank.max(0) as usize
}

/// The answers for a set of numbers: one value per requested percentile.
///
/// The value is always a double, whatever the input's type is, and a set
/// with no numbers in it answers null for every percentile (probed 8.3.9).
///
/// A NaN is not a value: mongod drops it from the values the percentile
/// runs over, so it counts neither towards the number of values nor as a
/// sample (probed 8.3.9: over `[NaN, 1.0]` every percentile answers
/// `1.0`).
pub fn compute(values: &[Bson], ps: &[f64]) -> Vec<Bson> {
    let numbers: Vec<&Bson> = values.iter().filter(|v| !is_nan(v)).collect();
    if numbers.is_empty() {
        return ps.iter().map(|_| Bson::Null).collect();
    }
    let mut sorted = numbers;
    sorted.sort_by(|a, b| compare(a, b));
    ps.iter()
        .map(|p| {
            let value = as_f64(sorted[true_rank(sorted.len(), *p)]);
            if *p >= 1.0 {
                // The p = 1.0 answer is the largest value, but never below
                // the smallest normal double (probed 8.3.9: over `[-5.0]`
                // it answers 2.2250738585072014e-308).
                return Bson::Double(value.max(f64::MIN_POSITIVE));
            }
            Bson::Double(value)
        })
        .collect()
}

/// Is the value a NaN? A decimal NaN counts as one.
fn is_nan(v: &Bson) -> bool {
    match v {
        Bson::Double(d) => d.is_nan(),
        Bson::Decimal128(d) => crate::dec128::decode(d).nan,
        _ => false,
    }
}

/// The median of a set: the `0.5` percentile, as a double.
pub fn median(values: &[Bson]) -> Bson {
    compute(values, &[0.5])
        .into_iter()
        .next()
        .unwrap_or(Bson::Null)
}

/// The order of two numbers.
fn compare(a: &Bson, b: &Bson) -> std::cmp::Ordering {
    let x = as_f64(a);
    let y = as_f64(b);
    x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
}

/// The numeric value of a BSON number, or `None` for a value that is not
/// a number.
fn numeric_value(v: &Bson) -> Option<f64> {
    match v {
        Bson::Int32(i) => Some(*i as f64),
        Bson::Int64(i) => Some(*i as f64),
        Bson::Double(d) => Some(*d),
        Bson::Decimal128(d) => Some(crate::dec128::dec_to_f64(&crate::dec128::decode(d))),
        _ => None,
    }
}

/// The numeric value of a BSON number. A value that is not a number reads
/// as NaN, which sorts as equal to everything else.
fn as_f64(v: &Bson) -> f64 {
    match v {
        Bson::Int32(i) => *i as f64,
        Bson::Int64(i) => *i as f64,
        Bson::Double(d) => *d,
        Bson::Decimal128(d) => crate::dec128::dec_to_f64(&crate::dec128::decode(d)),
        _ => f64::NAN,
    }
}

/// mongod's rendering of a BSON value inside an error message.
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

/// mongod's name for a BSON type.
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

    fn values(count: i32) -> Vec<Bson> {
        (0..count).map(Bson::Int32).collect()
    }

    /// The ranks mongod answers, read off a live mongod 8.3.9 (the probe
    /// is `target/probe-scratch/small-ports/probe_percentile.py`).
    #[test]
    fn the_rank_is_mongods() {
        // Nine values, 10.0 to 90.0.
        let nine = vec![
            Bson::Double(10.0),
            Bson::Double(20.0),
            Bson::Double(30.0),
            Bson::Double(40.0),
            Bson::Double(50.0),
            Bson::Double(60.0),
            Bson::Double(70.0),
            Bson::Double(80.0),
            Bson::Double(90.0),
        ];
        assert_eq!(compute(&nine, &[0.0]), vec![Bson::Double(10.0)]);
        assert_eq!(compute(&nine, &[0.1]), vec![Bson::Double(10.0)]);
        assert_eq!(compute(&nine, &[0.25]), vec![Bson::Double(30.0)]);
        assert_eq!(compute(&nine, &[0.3]), vec![Bson::Double(30.0)]);
        assert_eq!(compute(&nine, &[0.5]), vec![Bson::Double(50.0)]);
        assert_eq!(compute(&nine, &[0.75]), vec![Bson::Double(70.0)]);
        assert_eq!(compute(&nine, &[0.9]), vec![Bson::Double(90.0)]);
        assert_eq!(compute(&nine, &[1.0]), vec![Bson::Double(90.0)]);
        assert_eq!(
            compute(&nine, &[0.25, 0.5]),
            vec![Bson::Double(30.0), Bson::Double(50.0)]
        );
        assert_eq!(median(&nine), Bson::Double(50.0));
        // Two values: the 0.5 percentile is the smaller one.
        assert_eq!(compute(&values(2), &[0.5]), vec![Bson::Double(0.0)]);
        assert_eq!(compute(&values(2), &[0.75]), vec![Bson::Double(1.0)]);
        // One value answers every percentile with itself.
        assert_eq!(compute(&values(1), &[0.5]), vec![Bson::Double(0.0)]);
        // Twenty values: the 0.5 percentile is the tenth.
        assert_eq!(compute(&values(20), &[0.5]), vec![Bson::Double(9.0)]);
        assert_eq!(compute(&values(20), &[1.0]), vec![Bson::Double(19.0)]);
        // A set with no numbers answers null.
        assert_eq!(compute(&[], &[0.5]), vec![Bson::Null]);
    }

    /// The answer is a double whatever the input's type is (probed 8.3.9).
    #[test]
    fn the_answer_is_always_a_double() {
        assert_eq!(compute(&values(4), &[0.5]), vec![Bson::Double(1.0)]);
        assert_eq!(
            compute(&[Bson::Int64(1), Bson::Int64(2), Bson::Int64(3)], &[0.5]),
            vec![Bson::Double(2.0)]
        );
        assert_eq!(
            compute(
                &[
                    Bson::Decimal128("1.5".parse::<bson::Decimal128>().unwrap()),
                    Bson::Decimal128("2.5".parse::<bson::Decimal128>().unwrap()),
                ],
                &[0.5]
            ),
            vec![Bson::Double(1.5)]
        );
    }

    /// mongod's refusals, with their own codes and wording (probed 8.3.9).
    #[test]
    fn the_refusals_are_mongods() {
        use bson::doc;

        /// The code and the wording of the refusal a specification earns.
        fn err(op: PercentileOp, spec: impl Into<Bson>) -> (i32, String) {
            match parse_spec(op, &spec.into()) {
                Ok(_) => panic!("expected a refusal"),
                Err(e) => (e.code, e.message),
            }
        }
        assert_eq!(
            err(PercentileOp::Percentile, doc! { "p": [0.5], "input": "$v" }),
            (
                40414,
                "BSON field '$percentile.method' is missing but a required field".to_string()
            )
        );
        assert_eq!(
            err(
                PercentileOp::Percentile,
                doc! { "p": [0.5], "method": "approximate" }
            ),
            (
                40414,
                "BSON field '$percentile.input' is missing but a required field".to_string()
            )
        );
        assert_eq!(
            err(
                PercentileOp::Percentile,
                doc! { "input": "$v", "method": "approximate" }
            ),
            (
                40414,
                "BSON field '$percentile.p' is missing but a required field".to_string()
            )
        );
        assert_eq!(
            err(
                PercentileOp::Percentile,
                doc! { "input": "$v", "method": "approximate", "p": 0.5 }
            ),
            (
                7750301,
                "The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: 0.5"
                    .to_string()
            )
        );
        assert_eq!(
            err(
                PercentileOp::Percentile,
                doc! { "input": "$v", "method": "approximate", "p": [50.0] }
            ),
            (
                7750303,
                "The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: 50"
                    .to_string()
            )
        );
        assert_eq!(
            err(
                PercentileOp::Percentile,
                doc! { "input": "$v", "method": "exact", "p": [0.5] }
            ),
            (
                2,
                "Currently only 'approximate' can be used as a percentile 'method'.".to_string()
            )
        );
        assert_eq!(
            err(PercentileOp::Median, Bson::String("x".into())),
            (
                7436100,
                "specification must be an object; found $median: \"x\"".to_string()
            )
        );
    }
}
