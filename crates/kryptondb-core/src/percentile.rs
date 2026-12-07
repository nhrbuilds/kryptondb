//! mongod's `$percentile` / `$median` (db/pipeline/accumulator_percentile.cpp,
//! db/pipeline/percentile_algo.h).
//!
//! Two things make mongod's percentile different from a naive one:
//!
//!  - the `p` values are FRACTIONS in [0.0, 1.0] (not percentages), and the
//!    spec must carry `method: "approximate"`, mongod's IDL requires the
//!    field, and only "approximate" is implemented;
//!  - the percentile itself is the sample at the "true rank"
//!    `max(0, ceil(n * p) - 1)` (and `n - 1` for `p >= 1.0`), resolving the
//!    definition's ambiguity towards the LOWER rank. The result keeps the
//!    input's BSON type.

use bson::Bson;

/// Which operator a spec belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PercentileOp {
    Percentile,
    Median,
}

impl PercentileOp {
    pub fn name(self) -> &'static str {
        match self {
            PercentileOp::Percentile => "$percentile",
            PercentileOp::Median => "$median",
        }
    }

    /// mongod's "specification must be an object" codes (probed 8.3.9).
    pub fn not_an_object_code(self) -> i32 {
        match self {
            PercentileOp::Percentile => 7429703,
            PercentileOp::Median => 7436100,
        }
    }
}

/// A validation failure with mongod's own code and message.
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

/// The parsed specification: the percentiles (fractions) and the input.
pub struct PercentileSpec {
    /// The requested percentiles, in [0.0, 1.0].
    pub ps: Vec<f64>,
    /// The expression whose values the percentile runs over.
    pub input: Bson,
}

/// Parse and validate a `$percentile` / `$median` specification the way
/// mongod does (probed 8.3.9), in mongod's order: the IDL's required
/// fields (`method`, `input`, `p`), then the `p` values, then the method.
pub fn parse_spec(op: PercentileOp, spec: &Bson) -> Result<PercentileSpec, PercentileError> {
    let name = op.name();
    let Some(obj) = spec.as_document() else {
        return Err(PercentileError::new(
            op.not_an_object_code(),
            format!(
                "specification must be an object; found {}: {}",
                name,
                bson_repr(spec)
            ),
        ));
    };
    // mongod's IDL checks the required fields in the order `input`,
    // `method`, `p` (probed 8.3.9: a spec missing both `input` and
    // `method` names the input).
    let Some(input) = obj.get("input") else {
        return Err(PercentileError::new(
            40414,
            format!("BSON field '{name}.input' is missing but a required field"),
        ));
    };
    let Some(method) = obj.get("method") else {
        return Err(PercentileError::new(
            40414,
            format!("BSON field '{name}.method' is missing but a required field"),
        ));
    };
    let Some(method) = method.as_str() else {
        return Err(PercentileError::new(
            14,
            format!(
                "BSON field '{name}.method' is the wrong type '{}', expected type 'string'",
                bson_type_name(method)
            ),
        ));
    };
    let ps = match op {
        PercentileOp::Median => vec![0.5],
        PercentileOp::Percentile => {
            let Some(p) = obj.get("p") else {
                return Err(PercentileError::new(
                    40414,
                    format!("BSON field '{name}.p' is missing but a required field"),
                ));
            };
            let Some(items) = p.as_array() else {
                return Err(PercentileError::new(
                    7750301,
                    format!(
                        "The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: {}",
                        bson_repr(p)
                    ),
                ));
            };
            if items.is_empty() {
                return Err(PercentileError::new(
                    7750301,
                    "The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: []",
                ));
            }
            let mut ps = Vec::with_capacity(items.len());
            for item in items {
                let Some(p) = numeric_value(item) else {
                    return Err(PercentileError::new(
                        7750302,
                        format!(
                            "The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: {}",
                            bson_repr(item)
                        ),
                    ));
                };
                if !(0.0..=1.0).contains(&p) {
                    return Err(PercentileError::new(
                        7750303,
                        format!(
                            "The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: {}",
                            bson_repr(item)
                        ),
                    ));
                }
                ps.push(p);
            }
            ps
        }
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

/// mongod's `PercentileAlgorithm::computeTrueRank`: the 0-based rank of the
/// sample that answers the percentile, resolving the definition's ambiguity
/// towards the lower rank.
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

/// The percentile values of a set: one sampled value per requested
/// percentile. The value is always a DOUBLE, whatever the input's type is
/// (probed on mongod 8.3.9 and mongod 9.0.8: an integer input answers
/// 7.0, a decimal input answers 3.5 -- both doubles). An empty set
/// answers null.
pub fn compute(values: &[Bson], ps: &[f64]) -> Vec<Bson> {
    if values.is_empty() {
        return ps.iter().map(|_| Bson::Null).collect();
    }
    let mut sorted: Vec<&Bson> = values.iter().collect();
    sorted.sort_by(|a, b| numeric_order(a, b));
    ps.iter()
        .map(|p| Bson::Double(as_f64(sorted[true_rank(sorted.len(), *p)])))
        .collect()
}

/// The median of a set (the 0.5 percentile), as a double (mongod's rule).
pub fn median(values: &[Bson]) -> Bson {
    compute(values, &[0.5])
        .into_iter()
        .next()
        .unwrap_or(Bson::Null)
}

/// mongod's ordering of the accumulated numbers.
fn numeric_order(a: &Bson, b: &Bson) -> std::cmp::Ordering {
    let x = as_f64(a);
    let y = as_f64(b);
    x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
}

/// The numeric value of a BSON number (the `bson` crate's `as_f64` only
/// matches doubles).
fn numeric_value(v: &Bson) -> Option<f64> {
    match v {
        Bson::Int32(i) => Some(*i as f64),
        Bson::Int64(i) => Some(*i as f64),
        Bson::Double(d) => Some(*d),
        Bson::Decimal128(d) => Some(crate::dec128::dec_to_f64(&crate::dec128::decode(d))),
        _ => None,
    }
}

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
fn bson_repr(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("\"{s}\""),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(d) => format!("{d}"),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".to_string(),
        Bson::Document(d) => {
            let inner = d
                .iter()
                .map(|(k, val)| format!("{k}: {}", bson_repr(val)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{inner}}}")
        }
        Bson::Array(a) => {
            let inner = a.iter().map(bson_repr).collect::<Vec<_>>().join(", ");
            format!("[{inner}]")
        }
        other => format!("{other:?}"),
    }
}

/// mongod's BSON type name.
fn bson_type_name(v: &Bson) -> &'static str {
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
