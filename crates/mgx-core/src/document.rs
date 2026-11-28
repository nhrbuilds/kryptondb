//! BSON document helpers and query predicate matching.

use bson::{Bson, Document};
use std::cmp::Ordering;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

static OID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Fast ObjectId: 4-byte epoch seconds + 5-byte random prefix (once) + 3-byte counter.
/// Avoids OS CSPRNG per doc (bson::ObjectId::new is ~µs per doc).
pub fn fast_object_id() -> bson::oid::ObjectId {
    static PREFIX: std::sync::OnceLock<[u8; 5]> = std::sync::OnceLock::new();
    let prefix = *PREFIX.get_or_init(|| {
        let mut b = [0u8; 5];
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            if f.read_exact(&mut b).is_ok() {
                return b;
            }
        }
        // Cross-platform OS-seeded fallback (RandomState uses OS CSPRNG on Windows/macOS/Linux).
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        let mut h = RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        let v = h.finish().to_le_bytes();
        b.copy_from_slice(&v[0..5]);
        b
    });
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() & 0xFFFF_FFFF) as u32)
        .unwrap_or(0);
    let ctr = OID_COUNTER.fetch_add(1, AtomicOrdering::Relaxed) & 0xFF_FFFF;
    let mut bytes = [0u8; 12];
    bytes[0..4].copy_from_slice(&secs.to_be_bytes());
    bytes[4..9].copy_from_slice(&prefix);
    bytes[9..12].copy_from_slice(&(ctr as u32).to_be_bytes()[1..]);
    bson::oid::ObjectId::from_bytes(bytes)
}

/// Return nested Bson by dot-path e.g. "metadata.userId".
pub fn get_nested<'a>(doc: &'a Document, path: &str) -> Option<&'a Bson> {
    if !path.contains('.') {
        return doc.get(path);
    }
    if path.split('.').count() > 32 {
        return None;
    }
    let mut cur = doc;
    let parts: Vec<&str> = path.split('.').collect();
    for (i, part) in parts.iter().enumerate() {
        if i + 1 == parts.len() {
            return cur.get(*part);
        }
        match cur.get(*part) {
            Some(Bson::Document(inner)) => cur = inner,
            _ => return None,
        }
    }
    None
}

/// Resolve a dot-path the way MongoDB queries do: after an array, a segment
/// descends into every document element of the array, and a numeric segment
/// indexes the array. One path may therefore resolve to several values —
/// `{a: [{b: 1}, {b: 2}]}` resolves `a.b` to `[1, 2]`.
///
/// Unlike [`get_nested`] (documents-only), this is the query-semantics
/// resolver used by the matcher, distinct and sort. Index-key encoding uses
/// the same resolution so indexed and scanned queries always agree.
pub fn get_path_values<'a>(doc: &'a Document, path: &str) -> Vec<&'a Bson> {
    if !path.contains('.') {
        return match doc.get(path) {
            Some(v) => vec![v],
            None => Vec::new(),
        };
    }
    if path.split('.').count() > 32 {
        return Vec::new();
    }
    let mut parts = path.split('.');
    let first = parts.next().unwrap_or("");
    let mut frontier: Vec<&Bson> = match doc.get(first) {
        Some(v) => vec![v],
        None => Vec::new(),
    };
    for part in parts {
        let mut next: Vec<&Bson> = Vec::new();
        for v in &frontier {
            match v {
                Bson::Document(d) => {
                    if let Some(nv) = d.get(part) {
                        next.push(nv);
                    }
                }
                Bson::Array(items) => {
                    // A numeric segment indexes the array; a field-name
                    // segment descends into every document element.
                    if let Ok(idx) = part.parse::<usize>() {
                        if let Some(nv) = items.get(idx) {
                            next.push(nv);
                        }
                    }
                    for item in items {
                        if let Bson::Document(d) = item {
                            if let Some(nv) = d.get(part) {
                                next.push(nv);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    frontier
}

/// Numeric-aware equality across Int32/Int64/Double.
/// NOTE: real MongoDB equality is type-sensitive for Int64 values > 2^53
/// queried as Double and vice-versa; we use f64 EPSILON comparison like the
/// original scratchpad, which is wrong for huge ints but acceptable for
/// ephemeral testing. The index key encoding (see encoded_key) is exact.
pub fn bson_equal(a: &Bson, b: &Bson) -> bool {
    if a == b {
        return true;
    }
    // Null and undefined are equal values to MongoDB's matcher: {a: null}
    // matches {a: undefined} and {a: undefined} matches {a: null} (probed
    // 8.3.9 — both queries return the same document set).
    if matches!(a, Bson::Null | Bson::Undefined) && matches!(b, Bson::Null | Bson::Undefined) {
        return true;
    }
    // Numeric cross-type: exact comparison, as MongoDB does. A double and an
    // integer are equal only when they denote the same exact number, so
    // 9007199254740993 (int64) and 9007199254740992.0 (double) are NOT equal.
    numeric_eq_exact(a, b).unwrap_or_default()
}

/// mongod's equality for a QUERY's value: an embedded document compares
/// field by field IN ORDER (probed 8.3.9: a query for `{x: 1, y: 2}` does
/// not match a document whose field is `{y: 2, x: 1}`), and an array
/// compares element by element. Numbers compare across their types, and
/// null equals undefined, exactly as [`bson_equal`] has it.
pub fn bson_equal_ordered(a: &Bson, b: &Bson) -> bool {
    match (a, b) {
        (Bson::Document(x), Bson::Document(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|((kx, vx), (ky, vy))| kx == ky && bson_equal_ordered(vx, vy))
        }
        (Bson::Array(x), Bson::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(vx, vy)| bson_equal_ordered(vx, vy))
        }
        _ => bson_equal(a, b),
    }
}

/// Exact numeric equality, or `None` when the values are not both numeric.
/// Delegates to the shared numeric total order so Int32/Int64/Double/
/// Decimal128 all agree (mongod: NaN equals NaN numerically).
fn numeric_eq_exact(a: &Bson, b: &Bson) -> Option<bool> {
    if !(is_numeric(a) && is_numeric(b)) {
        return None;
    }
    Some(cmp_numeric_total(a, b) == Ordering::Equal)
}

/// The exact integer value of a numeric BSON value, if it has one.
///
/// A double is an exact integer only when it holds an integral value that
/// fits in an i64.
fn exact_integer(v: &Bson) -> Option<i64> {
    match v {
        Bson::Int32(i) => Some(*i as i64),
        Bson::Int64(i) => Some(*i),
        Bson::Double(d) => {
            if d.fract() == 0.0 && *d >= -(2f64.powi(63)) && *d < 2f64.powi(63) {
                Some(*d as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn as_i64_exact(v: &Bson) -> Option<i64> {
    match v {
        Bson::Int32(i) => Some(*i as i64),
        Bson::Int64(i) => Some(*i),
        _ => None,
    }
}

pub fn as_f64(v: &Bson) -> Option<f64> {
    match v {
        Bson::Int32(i) => Some(*i as f64),
        Bson::Int64(i) => Some(*i as f64),
        Bson::Double(d) => Some(*d),
        Bson::Decimal128(d) => Some(crate::dec128::dec_to_f64(&crate::dec128::decode(d))),
        _ => None,
    }
}

/// Deepest container nesting of a BSON value, the way mongod counts depth:
/// a document or array contributes one level, scalar fields sit at their
/// container's depth, so `{"leaf": 1}` is depth 1 and a scalar alone is 1.
pub fn bson_depth(v: &Bson) -> usize {
    enum Frame<'a> {
        Doc {
            doc: &'a Document,
            i: usize,
            max_inner: usize,
        },
        Arr {
            arr: &'a Vec<Bson>,
            i: usize,
            max_inner: usize,
        },
    }

    let mut stack = match v {
        Bson::Document(d) => vec![Frame::Doc {
            doc: d,
            i: 0,
            max_inner: 0,
        }],
        Bson::Array(a) => vec![Frame::Arr {
            arr: a,
            i: 0,
            max_inner: 0,
        }],
        _ => return 1,
    };

    loop {
        let finished = match stack.last_mut() {
            Some(Frame::Doc { doc, i, max_inner }) => {
                if *i < doc.len() {
                    let (_, child) = doc.iter().nth(*i).unwrap();
                    *i += 1;
                    match child {
                        Bson::Document(d) => {
                            stack.push(Frame::Doc {
                                doc: d,
                                i: 0,
                                max_inner: 0,
                            });
                        }
                        Bson::Array(a) => {
                            stack.push(Frame::Arr {
                                arr: a,
                                i: 0,
                                max_inner: 0,
                            });
                        }
                        _ => {}
                    }
                    continue;
                }
                let d = 1 + *max_inner;
                stack.pop();
                d
            }
            Some(Frame::Arr { arr, i, max_inner }) => {
                if *i < arr.len() {
                    let child = &arr[*i];
                    *i += 1;
                    match child {
                        Bson::Document(d) => {
                            stack.push(Frame::Doc {
                                doc: d,
                                i: 0,
                                max_inner: 0,
                            });
                        }
                        Bson::Array(a) => {
                            stack.push(Frame::Arr {
                                arr: a,
                                i: 0,
                                max_inner: 0,
                            });
                        }
                        _ => {}
                    }
                    continue;
                }
                let d = 1 + *max_inner;
                stack.pop();
                d
            }
            None => return 1,
        };
        match stack.last_mut() {
            Some(Frame::Doc { max_inner, .. } | Frame::Arr { max_inner, .. }) => {
                *max_inner = (*max_inner).max(finished);
            }
            None => return finished,
        }
    }
}

/// [`bson_depth`] for a top-level document without wrapping it in a Bson.
pub fn bson_depth_doc(doc: &Document) -> usize {
    1 + doc.iter().map(|(_, x)| bson_depth(x)).max().unwrap_or(0)
}

/// mongod's user-storage nesting limit: the wire depth cap (200) minus the
/// system-reserved headroom (20) — `BSONDepth::getMaxDepthForUserStorage()`.
/// An insert deeper than this fails per document ("cannot insert document
/// because it exceeds 180 levels of nesting", probed 8.3.9); an update
/// result deeper than this fails per statement ("Document exceeds maximum
/// nesting depth of 180" inside a Plan executor error).
pub const MAX_USER_DOC_DEPTH: usize = 180;

/// mongod's PARSE-side nesting limit for documents carried in an insert
/// command (probed 8.3.9): documents nested deeper than 199 fail the WHOLE
/// command (ok:0, code 15 "BSONObj exceeds maximum nested object depth",
/// nothing written — ordered or not). Documents between the storage limit
/// (180) and this limit parse but fail per document in writeErrors.
pub const MAX_INSERT_DOC_DEPTH: usize = 199;

/// The dotted path (relative to the document) of the deepest container
/// chain, when that chain nests deeper than `limit` — mongod's depth error
/// names this path element by element ("v.n.n.n…"). None when within limit.
pub fn bson_depth_violation(doc: &Document, limit: usize) -> Option<String> {
    enum Frame<'a> {
        Doc {
            doc: &'a Document,
            i: usize,
            depth: usize,
            path: String,
            best: (usize, String),
        },
        Arr {
            arr: &'a Vec<Bson>,
            i: usize,
            depth: usize,
            path: String,
            best: (usize, String),
        },
    }

    enum Next<'a> {
        DescendDoc {
            doc: &'a Document,
            depth: usize,
            path: String,
        },
        DescendArr {
            arr: &'a Vec<Bson>,
            depth: usize,
            path: String,
        },
        Scalar {
            depth: usize,
            path: String,
        },
    }

    fn better(a: (usize, String), b: (usize, String)) -> (usize, String) {
        // Tie-break toward the last deepest child (`max_by_key` order).
        if b.0 >= a.0 {
            b
        } else {
            a
        }
    }

    let mut stack = vec![Frame::Doc {
        doc,
        i: 0,
        depth: 1,
        path: String::new(),
        best: (1, String::new()),
    }];

    loop {
        if stack.is_empty() {
            return None;
        }
        let top = stack.len() - 1;

        let next = match &stack[top] {
            Frame::Doc {
                doc,
                i,
                depth,
                path,
                ..
            } if *i < doc.len() => {
                let (k, child) = doc.iter().nth(*i).unwrap();
                let child_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                let child_depth = *depth + 1;
                Some(match child {
                    Bson::Document(d) => Next::DescendDoc {
                        doc: d,
                        depth: child_depth,
                        path: child_path,
                    },
                    Bson::Array(a) => Next::DescendArr {
                        arr: a,
                        depth: child_depth,
                        path: child_path,
                    },
                    _ => Next::Scalar {
                        depth: *depth,
                        path: child_path,
                    },
                })
            }
            Frame::Arr {
                arr,
                i,
                depth,
                path,
                ..
            } if *i < arr.len() => {
                let idx = *i;
                let child = &arr[idx];
                let child_path = format!("{path}.{idx}");
                let child_depth = *depth + 1;
                Some(match child {
                    Bson::Document(d) => Next::DescendDoc {
                        doc: d,
                        depth: child_depth,
                        path: child_path,
                    },
                    Bson::Array(a) => Next::DescendArr {
                        arr: a,
                        depth: child_depth,
                        path: child_path,
                    },
                    _ => Next::Scalar {
                        depth: *depth,
                        path: child_path,
                    },
                })
            }
            _ => None,
        };

        if let Some(step) = next {
            match &mut stack[top] {
                Frame::Doc { i, .. } | Frame::Arr { i, .. } => *i += 1,
            }
            match step {
                Next::DescendDoc { doc, depth, path } => {
                    stack.push(Frame::Doc {
                        doc,
                        i: 0,
                        depth,
                        path: path.clone(),
                        best: (depth, path),
                    });
                }
                Next::DescendArr { arr, depth, path } => {
                    stack.push(Frame::Arr {
                        arr,
                        i: 0,
                        depth,
                        path: path.clone(),
                        best: (depth, path),
                    });
                }
                Next::Scalar { depth, path } => {
                    if let Frame::Doc { best, .. } | Frame::Arr { best, .. } = &mut stack[top] {
                        let candidate = (depth, path);
                        *best = better(best.clone(), candidate);
                    }
                }
            }
            continue;
        }

        let done = match stack.pop().unwrap() {
            Frame::Doc { best, .. } | Frame::Arr { best, .. } => best,
        };
        match stack.last_mut() {
            Some(Frame::Doc { best, .. } | Frame::Arr { best, .. }) => {
                *best = better(best.clone(), done);
            }
            None => return (done.0 > limit).then_some(done.1),
        }
    }
}

pub fn cmp_values(a: &Bson, b: &Bson) -> Option<Ordering> {
    // Numeric types compare by value, not by representation: Int32(1),
    // Int64(1), Double(1.0) and Decimal128("1") are the same number.
    if is_numeric(a) && is_numeric(b) {
        return Some(cmp_numeric_total(a, b));
    }
    match (a, b) {
        (Bson::String(x), Bson::String(y)) => x.partial_cmp(y),
        (Bson::Boolean(x), Bson::Boolean(y)) => x.partial_cmp(y),
        (Bson::DateTime(x), Bson::DateTime(y)) => x.partial_cmp(&y),
        (Bson::ObjectId(x), Bson::ObjectId(y)) => x.bytes().partial_cmp(&y.bytes()),
        (Bson::Binary(x), Bson::Binary(y)) => {
            let xs: u8 = x.subtype.into();
            let ys: u8 = y.subtype.into();
            Some(xs.cmp(&ys).then_with(|| x.bytes.cmp(&y.bytes)))
        }
        (Bson::Timestamp(x), Bson::Timestamp(y)) => {
            (x.time, x.increment).partial_cmp(&(y.time, y.increment))
        }
        (Bson::Document(x), Bson::Document(y)) => Some(
            value_bytes(&Bson::Document(x.clone())).cmp(&value_bytes(&Bson::Document(y.clone()))),
        ),
        (Bson::Array(x), Bson::Array(y)) => {
            Some(value_bytes(&Bson::Array(x.clone())).cmp(&value_bytes(&Bson::Array(y.clone()))))
        }
        (Bson::RegularExpression(x), Bson::RegularExpression(y)) => {
            Some((&x.pattern, &x.options).cmp(&(&y.pattern, &y.options)))
        }
        (Bson::Null, Bson::Null) => Some(Ordering::Equal),
        // Null and undefined tie in the value order (canonicalizeBSONType
        // 0 vs 5 with the matcher treating them equal); the INDEX keeps them
        // as distinct keys, but sorts see one value.
        (Bson::Null, Bson::Undefined) | (Bson::Undefined, Bson::Null) => Some(Ordering::Equal),
        (Bson::Undefined, Bson::Undefined) => Some(Ordering::Equal),
        _ => None,
    }
}

/// True for the BSON types MongoDB compares numerically.
/// True for the BSON types MongoDB compares numerically (group-key
/// window bucketing shares this with the scan-side numeric paths).
pub fn is_numeric(v: &Bson) -> bool {
    matches!(
        v,
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
    )
}

/// Compare two numeric values exactly, the way MongoDB does.
///
/// Numeric types compare by value, not by representation, and the
/// comparison is exact: `Int64(9007199254740993)` and
/// `Double(9007199254740992.0)` are different numbers. This matters
/// because the index encodes a value into a byte key — if the comparison
/// and the encoding disagreed, an index lookup could miss a document that
/// a collection scan would have found.
fn cmp_numeric_exact(a: &Bson, b: &Bson) -> Option<Ordering> {
    match (exact_integer(a), exact_integer(b)) {
        (Some(x), Some(y)) => return Some(x.cmp(&y)),
        (None, None) => {
            let x = as_f64(a)?;
            let y = as_f64(b)?;
            if x.is_nan() || y.is_nan() {
                return None;
            }
            return x.partial_cmp(&y);
        }
        _ => {}
    }
    // Exactly one side is an integer; the other is a double that is not an
    // exact integer (or is out of i64 range).
    let (i, d) = match (exact_integer(a), as_f64(b)) {
        (Some(i), Some(d)) => (i, d),
        _ => {
            let (i, d) = match (exact_integer(b), as_f64(a)) {
                (Some(i), Some(d)) => (i, d),
                _ => return None,
            };
            return cmp_double_against_integer(d, i).map(|o| o.reverse());
        }
    };
    cmp_double_against_integer(d, i)
}

/// Order a double against an exact integer that the double cannot hold.
fn cmp_double_against_integer(d: f64, i: i64) -> Option<Ordering> {
    if d.is_nan() {
        return None;
    }
    if d.is_infinite() {
        return Some(if d > 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    if d.fract() == 0.0 {
        // Integral but outside i64 range, so it is larger in magnitude than
        // any i64 (or smaller, when negative).
        return Some(if d > 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    // A fractional double: the integer is exactly representable here (a
    // fractional double only exists below 2^53, where every integer is
    // exact), so the f64 comparison is exact.
    (i as f64).partial_cmp(&d)
}

/// Total numeric ordering across Int32/Int64/Double/Decimal128 — mongod's
/// model. Pure int/double pairs compare exactly (matching every mongod
/// numeric comparison); pairs involving a decimal route the double side
/// through its mongod decimal view (exact expansion rounded to 34 digits).
/// NaN equals NaN and sorts below every number.
fn cmp_numeric_total(a: &Bson, b: &Bson) -> Ordering {
    use crate::dec128::{cmp_views, decode, view_of_double, Dec128};
    let nan = |v: &Bson| {
        matches!(v, Bson::Double(d) if d.is_nan())
            || matches!(v, Bson::Decimal128(d) if decode(d).nan)
    };
    match (nan(a), nan(b)) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }
    let view = |v: &Bson| -> Dec128 {
        match v {
            Bson::Decimal128(d) => decode(d),
            Bson::Double(d) => view_of_double(*d),
            Bson::Int32(i) => crate::dec128::view_of_int(*i as i64),
            Bson::Int64(i) => crate::dec128::view_of_int(*i),
            _ => unreachable!(),
        }
    };
    match (a, b) {
        // No decimal involved: exact comparison, as mongod does for
        // int/double pairs.
        (Bson::Decimal128(_), _) | (_, Bson::Decimal128(_)) => cmp_views(&view(a), &view(b)),
        _ => cmp_numeric_exact(a, b).unwrap_or(Ordering::Equal),
    }
}

/// Deterministic bytes for a BSON value, used as the final tie-breaker in the
/// total ordering (BSON cannot serialize a bare scalar).
fn value_bytes(v: &Bson) -> Vec<u8> {
    let mut d = Document::new();
    d.insert("v", v.clone());
    bson::to_vec(&d).unwrap_or_default()
}

/// Like `cmp_values` but defined for all pairs (used for sorting docs with
/// mixed/missing types). Falls back to MongoDB's canonical BSON type order:
/// MinKey < Null < Numbers < String < Object < Array < Binary < ObjectId <
/// Boolean < Date < Timestamp < Regex < MaxKey.
///
/// An empty array takes the ARRAY rank here: mongod orders an empty array
/// that is one ELEMENT of a sorted sequence as an array (probed 8.3.9: the
/// distinct of a field holding `[1, []]` reports the empty array after the
/// string). An empty array that is the field's own VALUE sorts below
/// undefined and null instead — that is the sort's rule, not the value
/// order's, and it lives in [`crate::collection::apply_sort_collated`].
pub fn cmp_values_total(a: &Bson, b: &Bson) -> Ordering {
    if let Some(o) = cmp_values(a, b) {
        return o;
    }
    // Both non-comparable: order by discriminant rank like Mongo's BSON sort order.
    fn rank(v: &Bson) -> u8 {
        bson_type_rank(v)
    }
    let ra = rank(a);
    let rb = rank(b);
    match ra.cmp(&rb) {
        Ordering::Equal => value_bytes(a).cmp(&value_bytes(b)),
        other => other,
    }
}

/// MongoDB's canonical type rank for cross-type ordering (sorts, `$min`,
/// `$max`, index walks). Null sorts before numbers; MinKey is the global
/// minimum and MaxKey the global maximum.
pub fn bson_type_rank(v: &Bson) -> u8 {
    match v {
        Bson::MinKey => 0,
        // Undefined ties null in the VALUE order (canonicalizeBSONType
        // Undefined=0 < Null=5 with the matcher equating them); the index
        // keeps them as distinct keys (KeyString kUndefined < kNullish).
        Bson::Undefined | Bson::Null => 1,
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => 2,
        Bson::String(_) => 3,
        Bson::Document(_) => 4,
        Bson::Array(_) => 5,
        Bson::Binary(_) => 6,
        Bson::ObjectId(_) => 7,
        Bson::Boolean(_) => 8,
        Bson::DateTime(_) => 9,
        Bson::Timestamp(_) => 10,
        Bson::RegularExpression(_) => 11,
        Bson::MaxKey => 12,
        _ => 13,
    }
}

/// Try e.g. {tags:"rust"} against ["rust","db"]: scalar/array transparent matching.
fn scalar_or_array_any(actual: &Bson, mut pred: impl FnMut(&Bson) -> bool) -> bool {
    if pred(actual) {
        return true;
    }
    if let Bson::Array(arr) = actual {
        return arr.iter().any(pred);
    }
    false
}

use crate::collation::MongodCollator;
use std::cmp::Ordering as CmpOrdering;

/// `$all` with `{$elemMatch: ...}` clauses: returns the clause documents
/// when every element is an $elemMatch operator doc (mongod's array-of-
/// $elemMatch form); None for the plain scalar form.
fn elem_match_all_clauses(arr: &[Bson]) -> Option<Vec<&Document>> {
    let mut out = Vec::new();
    for e in arr {
        let d = e.as_document()?;
        let inner = d.get("$elemMatch")?.as_document()?;
        out.push(inner);
    }
    Some(out)
}

/// The bitmask operand of a `$bits*` operator: an integer (bit numbers set
/// in the mask) or an array of bit positions.
fn bit_mask(expected: &Bson) -> Option<u64> {
    match expected {
        Bson::Int32(n) => Some(*n as u64),
        Bson::Int64(n) => Some(*n as u64),
        Bson::Double(n) if n.fract() == 0.0 && *n >= 0.0 && *n <= u64::MAX as f64 => {
            Some(*n as u64)
        }
        Bson::Array(arr) => {
            let mut mask = 0u64;
            for v in arr {
                let pos = match v {
                    Bson::Int32(n) => *n as i64,
                    Bson::Int64(n) => *n,
                    _ => return None,
                };
                if !(0..64).contains(&pos) {
                    return None;
                }
                mask |= 1u64 << pos;
            }
            Some(mask)
        }
        _ => None,
    }
}

/// `$bits*` predicate over a numeric or Binary value.
fn bits_match(actual: &Bson, mask: &u64, op: &str) -> bool {
    let value = match actual {
        Bson::Int32(n) => *n as u64,
        Bson::Int64(n) => *n as u64,
        Bson::Double(n) => {
            // mongod: only integral doubles participate.
            if n.fract() != 0.0 || *n < 0.0 || *n >= 2f64.powi(64) {
                return false;
            }
            *n as u64
        }
        Bson::Binary(b) => {
            // Byte 0 is the least significant in mongod's semantics.
            let mut v = 0u64;
            for (i, byte) in b.bytes.iter().enumerate().take(8) {
                v |= (*byte as u64) << (8 * i);
            }
            v
        }
        _ => return false,
    };
    match op {
        "$bitsAllSet" => value & mask == *mask,
        "$bitsAnySet" => value & mask != 0,
        "$bitsAllClear" => value & mask == 0,
        _ => value & mask != *mask, // $bitsAnyClear
    }
}

/// String comparisons honor the query collation when one is active.
fn cmp_coll(coll: Option<&MongodCollator>, a: &Bson, b: &Bson) -> Option<CmpOrdering> {
    if let Some(c) = coll {
        if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
            return Some(c.compare_strs(x, y));
        }
    }
    cmp_values(a, b)
}

fn eq_coll(coll: Option<&MongodCollator>, a: &Bson, b: &Bson) -> bool {
    if let Some(c) = coll {
        if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
            return c.compare_strs(x, y) == CmpOrdering::Equal;
        }
    }
    bson_equal_ordered(a, b)
}

fn op_matches_collated(
    actual_opt: Option<&Bson>,
    op: &str,
    expected: &Bson,
    coll: Option<&MongodCollator>,
) -> bool {
    // `$not` inverts the whole predicate, including its missing-field behavior.
    if op == "$not" {
        return !value_matches(actual_opt, expected);
    }
    // $exists needs presence check, not element unwrap
    if op == "$exists" {
        // MongoDB coerces the operand to bool: any truthy value means
        // "must exist" — not just literal 1.
        let want = match expected {
            Bson::Boolean(b) => *b,
            Bson::Int32(n) => *n != 0,
            Bson::Int64(n) => *n != 0,
            Bson::Double(n) => *n != 0.0,
            Bson::Null => false,
            _ => true,
        };
        return actual_opt.is_some() == want;
    }
    let Some(actual) = actual_opt else {
        // MongoDB's missing-field rules are null-aware: {a: null},
        // {a: {$eq: null}} and {a: {$in: [null, ...]}} match missing fields,
        // and their negations ($ne null, $nin [null, ...]) exclude them.
        return match op {
            "$eq" => expected == &Bson::Null,
            "$ne" => expected != &Bson::Null,
            "$in" => matches!(expected, Bson::Array(arr) if arr.iter().any(|e| e == &Bson::Null)),
            "$nin" => match expected {
                Bson::Array(arr) => !arr.iter().any(|e| e == &Bson::Null),
                _ => true,
            },
            _ => false,
        };
    };
    match op {
        "$eq" => scalar_or_array_any(actual, |a| eq_coll(coll, a, expected)),
        "$ne" => !scalar_or_array_any(actual, |a| eq_coll(coll, a, expected)),
        "$gt" => scalar_or_array_any(actual, |a| {
            cmp_coll(coll, a, expected) == Some(Ordering::Greater)
        }),
        "$gte" => scalar_or_array_any(actual, |a| {
            matches!(
                cmp_coll(coll, a, expected),
                Some(Ordering::Greater) | Some(Ordering::Equal)
            )
        }),
        "$lt" => scalar_or_array_any(actual, |a| {
            cmp_coll(coll, a, expected) == Some(Ordering::Less)
        }),
        "$lte" => scalar_or_array_any(actual, |a| {
            matches!(
                cmp_coll(coll, a, expected),
                Some(Ordering::Less) | Some(Ordering::Equal)
            )
        }),
        "$in" => {
            if let Bson::Array(arr) = expected {
                if arr.len() > 1000 {
                    return false;
                }
                scalar_or_array_any(actual, |a| arr.iter().any(|e| eq_coll(coll, a, e)))
            } else {
                false
            }
        }
        // `$all` is an AND over elements; scalar-vs-array semantics apply.
        // `{$all: [{$elemMatch: {...}}]}` requires ONE element matching
        // every clause (mongod: the clauses AND over one element).
        "$all" => {
            if let Bson::Array(arr) = expected {
                if arr.is_empty() {
                    return false;
                }
                if let Some(clauses) = elem_match_all_clauses(arr) {
                    let Bson::Array(items) = actual else {
                        return false;
                    };
                    // mongod applies each clause to the array on its own:
                    // two clauses may be satisfied by two different
                    // elements (probed 8.3.9).
                    return clauses.iter().all(|c| {
                        items
                            .iter()
                            .any(|item| elem_matches_collated(item, c, coll))
                    });
                }
                arr.iter()
                    .all(|e| scalar_or_array_any(actual, |a| eq_coll(coll, a, e)))
            } else {
                false
            }
        }
        "$size" => match (actual, expected) {
            (Bson::Array(items), Bson::Int32(n)) => items.len() as i64 == *n as i64,
            (Bson::Array(items), Bson::Int64(n)) => items.len() as i64 == *n,
            _ => false,
        },
        "$nin" => {
            if let Bson::Array(arr) = expected {
                if arr.len() > 1000 {
                    return true;
                }
                !scalar_or_array_any(actual, |a| arr.iter().any(|e| bson_equal_ordered(a, e)))
            } else {
                true
            }
        }
        "$regex" => {
            let (pattern, options) = match expected {
                Bson::String(p) => (p.as_str(), ""),
                Bson::RegularExpression(r) => (r.pattern.as_str(), r.options.as_str()),
                _ => return false,
            };
            scalar_or_array_any(actual, |a| regex_matches(a, pattern, options))
        }
        "$elemMatch" => {
            let Bson::Document(spec) = expected else {
                return false;
            };
            let Bson::Array(items) = actual else {
                return false;
            };
            items
                .iter()
                .any(|item| elem_matches_collated(item, spec, coll))
        }
        "$mod" => {
            // mongod: [divisor, remainder]; both must be numbers. Zero
            // divisor fails the query loudly (validation).
            let Some(arr) = expected.as_array().filter(|a| a.len() == 2) else {
                return false;
            };
            let (Some(d), Some(r)) = (as_f64(&arr[0]), as_f64(&arr[1])) else {
                return false;
            };
            scalar_or_array_any(actual, |a| {
                let Some(x) = as_f64(a) else { return false };
                if d == 0.0 {
                    return false;
                }
                // mongod truncates toward zero before taking the remainder
                // (numeric semantics, not integer-only).
                let q = (x / d).trunc();
                (x - q * d) == r
            })
        }
        "$bitsAllSet" | "$bitsAnySet" | "$bitsAllClear" | "$bitsAnyClear" => {
            let Some(mask) = bit_mask(expected) else {
                return false;
            };
            scalar_or_array_any(actual, |a| bits_match(a, &mask, op))
        }
        "$type" => {
            let Some(codes) = type_codes(expected) else {
                return false;
            };
            value_has_type(actual, &codes)
                || matches!(actual, Bson::Array(items) if items.iter().any(|v| value_has_type(v, &codes)))
        }
        "$where" | "$expr" | "$text" => false,
        _ => false,
    }
}

/// `$elemMatch`: operator documents apply to the element itself, plain documents
/// use full query semantics on element documents.
fn elem_matches_collated(item: &Bson, spec: &Document, coll: Option<&MongodCollator>) -> bool {
    if is_operator_doc(spec) {
        return spec_matches_value(Some(item), spec, coll);
    }
    match item {
        Bson::Document(d) => matches_inner_collated(d, spec, 0, coll),
        _ => false,
    }
}

pub(crate) fn is_operator_doc(d: &Document) -> bool {
    !d.is_empty() && d.keys().all(|k| k.starts_with('$'))
}

/// Apply a complete operator document, honoring the `$regex`/`$options` pair.
fn spec_matches_value(
    actual_opt: Option<&Bson>,
    spec: &Document,
    coll: Option<&MongodCollator>,
) -> bool {
    let options = spec.get_str("$options").ok();
    spec.iter().all(|(op, val)| {
        if op == "$options" {
            true
        } else if op == "$regex" {
            let (pattern, inline) = match val {
                Bson::String(p) => (p.as_str(), ""),
                Bson::RegularExpression(r) => (r.pattern.as_str(), r.options.as_str()),
                _ => return false,
            };
            let opts = options.unwrap_or(inline);
            match actual_opt {
                Some(actual) => scalar_or_array_any(actual, |a| regex_matches(a, pattern, opts)),
                None => false,
            }
        } else {
            op_matches_collated(actual_opt, op, val, coll)
        }
    })
}

/// mongod's PCRE has no inline `u`: UTF mode is set from `$options` at
/// compile time only, so `(?u` — set or unset — is an unrecognized group
/// opening and fails the query (probed 8.3.9: 51091, "unrecognized
/// character after (? or (?-"). PCRE's other named-group spelling,
/// `(?'name'…`, IS accepted beside `(?P<name>…`. The scan skips character
/// classes, where those bytes are literals.
fn normalize_query_regex_pattern(pattern: &str) -> Result<String, String> {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.push(c);
            if let Some(n) = chars.next() {
                out.push(n);
            }
            continue;
        }
        if in_class {
            if c == ']' {
                in_class = false;
            }
            out.push(c);
            continue;
        }
        if c == '[' {
            in_class = true;
            out.push(c);
            continue;
        }
        if c == '(' && chars.peek() == Some(&'?') {
            // The bytes after "(?" decide everything: 'u' is mongod's
            // unrecognized inline flag, "-u" its unset, "'" opens a named
            // group.
            let mut look = chars.clone();
            look.next();
            match (look.next(), look.next()) {
                (Some('u'), _) => {
                    return Err(
                        "Regular expression is invalid: unrecognized character after (? or (?-"
                            .to_string(),
                    )
                }
                (Some('-'), Some('u')) => {
                    return Err(
                        "Regular expression is invalid: unrecognized character after (? or (?-"
                            .to_string(),
                    )
                }
                (Some('\''), _) => {
                    // (?'name'  ->  (?P<name>: consume the "?", the opening
                    // quote, then the name up to the closing quote.
                    chars.next();
                    chars.next();
                    let mut name = String::new();
                    let mut closed = false;
                    for n in chars.by_ref() {
                        if n == '\'' {
                            closed = true;
                            break;
                        }
                        name.push(n);
                    }
                    if !closed || name.is_empty() {
                        // Let the compiler name the malformation.
                        out.push_str("(?'");
                        out.push_str(&name);
                        continue;
                    }
                    out.push_str("(?P<");
                    out.push_str(&name);
                    out.push('>');
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    Ok(out)
}

/// Compile a query `$regex` value with mongod's error shape. mongod compiles
/// query regexes eagerly (even against an empty collection) and fails with
/// code 51091; fancy-regex keeps PCRE parity (backreferences, look-around),
/// which mongod's PCRE engine supports.
pub fn compile_query_regex(pattern: &str, options: &str) -> Result<fancy_regex::Regex, String> {
    // fancy-regex's builder case_insensitive flag only feeds the "fancy"
    // syntax options and does not reach the delegated plain regex (0.14), so
    // all flags are applied as inline groups, which apply to the whole
    // pattern from the front — exactly how PCRE scopes them. `u` rides along:
    // the engine is Unicode-native, so PCRE's UTF mode is already its default.
    let mut inline = String::new();
    for c in options.chars() {
        match c {
            'i' | 'm' | 's' | 'x' | 'u' => inline.push(c),
            // Unknown options fail closed instead of being silently ignored
            // (mongod 8.3.9: 51108, note the leading space in its assertion).
            _ => return Err(format!(" invalid flag in regex options: {}", c)),
        }
    }
    let pattern = normalize_query_regex_pattern(pattern)?;
    let pattern = if inline.is_empty() {
        pattern
    } else {
        format!("(?{}){}", inline, pattern)
    };
    fancy_regex::Regex::new(&pattern).map_err(|e| format!("Regular expression is invalid: {e}"))
}

/// Compile `$regex` patterns once per (pattern, options) instead of once per
/// scanned document. Bounded so hostile queries cannot grow the cache forever.
fn regex_matches(actual: &Bson, pattern: &str, options: &str) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<(String, String), fancy_regex::Regex>>> = OnceLock::new();

    let Bson::String(text) = actual else {
        return false;
    };
    let key = (pattern.to_string(), options.to_string());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = match cache.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some(re) = guard.get(&key) {
        return re.is_match(text).unwrap_or(false);
    }
    // Query paths validate patterns eagerly (validate_filter), so a compile
    // failure here cannot be reached from a validated filter; treat it and a
    // runtime backtracking failure as a non-match.
    let Ok(re) = compile_query_regex(pattern, options) else {
        return false;
    };
    let matched = re.is_match(text).unwrap_or(false);
    if guard.len() >= 256 {
        guard.clear();
    }
    guard.insert(key, re);
    matched
}

fn bson_type_code(v: &Bson) -> i32 {
    match v {
        Bson::Double(_) => 1,
        Bson::String(_) => 2,
        Bson::Document(_) => 3,
        Bson::Array(_) => 4,
        Bson::Binary(_) => 5,
        Bson::Undefined => 6,
        Bson::ObjectId(_) => 7,
        Bson::Boolean(_) => 8,
        Bson::DateTime(_) => 9,
        Bson::Null => 10,
        Bson::RegularExpression(_) => 11,
        Bson::DbPointer(_) => 12,
        Bson::JavaScriptCode(_) => 13,
        Bson::Symbol(_) => 14,
        Bson::JavaScriptCodeWithScope(_) => 15,
        Bson::Int32(_) => 16,
        Bson::Timestamp(_) => 17,
        Bson::Int64(_) => 18,
        Bson::Decimal128(_) => 19,
        Bson::MinKey => -1,
        Bson::MaxKey => 127,
    }
}

fn value_has_type(v: &Bson, codes: &[i32]) -> bool {
    codes.iter().any(|code| match code {
        -2 => as_f64(v).is_some(), // "number" alias
        other => bson_type_code(v) == *other,
    })
}

fn type_codes(expected: &Bson) -> Option<Vec<i32>> {
    fn code(v: &Bson) -> Option<i32> {
        match v {
            Bson::Int32(i) => Some(*i),
            Bson::Int64(i) => i32::try_from(*i).ok(),
            Bson::Double(d) if d.fract() == 0.0 => Some(*d as i32),
            Bson::String(s) => type_name_code(s),
            _ => None,
        }
    }
    match expected {
        Bson::Array(items) => {
            if items.is_empty() {
                return None;
            }
            items.iter().map(code).collect()
        }
        other => code(other).map(|c| vec![c]),
    }
}

/// The BSON type codes mongod's `$type` accepts (probed 8.3.9): 1..=19,
/// plus -1 (minKey) and 127 (maxKey). Every other number is an invalid
/// code — including -2, which mongod's own "number" alias uses internally
/// but never accepts as an argument.
fn is_valid_type_code(code: i32) -> bool {
    matches!(code, -1 | 1..=19 | 127)
}

/// mongod's `$type` argument check (probed 8.3.9). The argument is a
/// number, a type name, or a list of them; a list mixes freely, but an
/// empty list names the field it applies to and fails to parse.
fn validate_type_argument(arg: &Bson, path: &str) -> Result<(), String> {
    match arg {
        Bson::Array(items) => {
            if items.is_empty() {
                return Err(format!("{path} must match at least one type"));
            }
            for item in items {
                validate_type_code(item)?;
            }
            Ok(())
        }
        other => validate_type_code(other),
    }
}

/// mongod's error code for a `$type` argument failure (probed 8.3.9): an
/// empty type list fails to parse, an argument that is neither a number
/// nor a string is a type mismatch, and everything else is a bad value.
pub fn type_error_code(message: &str) -> Option<(i32, &'static str)> {
    if message.ends_with(" must match at least one type") {
        Some((9, "FailedToParse"))
    } else if message == "type must be represented as a number or a string" {
        Some((14, "TypeMismatch"))
    } else {
        None
    }
}

/// The path mongod names in a `$type` failure. A path that is not bound to
/// a field — an operator document with no field behind it — answers
/// "(None)" (probed 8.3.9).
pub(crate) const NO_FIELD_PATH: &str = "(None)";

fn validate_type_code(value: &Bson) -> Result<(), String> {
    match value {
        Bson::Int32(i) => check_type_code(*i),
        Bson::Int64(i) => check_type_code(i32::try_from(*i).unwrap_or(i32::MAX)),
        Bson::Double(d) => {
            if d.fract() == 0.0 && *d >= i32::MIN as f64 && *d <= i32::MAX as f64 {
                check_type_code(*d as i32)
            } else {
                // mongod renders the value it was given, not a rounded one.
                Err(format!("Invalid numerical type code: {d}"))
            }
        }
        Bson::String(name) => {
            if type_name_code(name).is_some() {
                Ok(())
            } else {
                Err(format!("Unknown type name alias: {name}"))
            }
        }
        _ => Err("type must be represented as a number or a string".into()),
    }
}

fn check_type_code(code: i32) -> Result<(), String> {
    if is_valid_type_code(code) {
        Ok(())
    } else if code == 0 {
        Err("Invalid numerical type code: 0. Instead use {$exists:false}.".into())
    } else {
        Err(format!("Invalid numerical type code: {code}"))
    }
}

fn type_name_code(name: &str) -> Option<i32> {
    Some(match name {
        "double" => 1,
        "string" => 2,
        "object" => 3,
        "array" => 4,
        "binData" => 5,
        "undefined" => 6,
        "objectId" => 7,
        "bool" => 8,
        "date" => 9,
        "null" => 10,
        "regex" => 11,
        "dbPointer" => 12,
        "javascript" => 13,
        "symbol" => 14,
        "javascriptWithScope" => 15,
        "int" => 16,
        "timestamp" => 17,
        "long" => 18,
        "decimal" => 19,
        "minKey" => -1,
        "maxKey" => 127,
        "number" => -2,
        _ => return None,
    })
}

pub(crate) fn value_matches(actual_opt: Option<&Bson>, expected: &Bson) -> bool {
    value_matches_collated(actual_opt, expected, None)
}

pub(crate) fn value_matches_collated(
    actual_opt: Option<&Bson>,
    expected: &Bson,
    coll: Option<&MongodCollator>,
) -> bool {
    if let Bson::Document(ops) = expected {
        if is_operator_doc(ops) {
            return spec_matches_value(actual_opt, ops, coll);
        }
    }
    // A regex in the value position is a match expression, not an equality:
    // strings matching the regex match, and only a regex with the identical
    // pattern+options equals a regex value (mongod semantics).
    if let Bson::RegularExpression(re) = expected {
        return match actual_opt {
            Some(a) => scalar_or_array_any(a, |x| match x {
                Bson::String(_) => regex_matches(x, &re.pattern, &re.options),
                Bson::RegularExpression(r2) => r2.pattern == re.pattern && r2.options == re.options,
                _ => false,
            }),
            None => false,
        };
    }
    // Exact: missing field only matches if expected is Null? MongoDB null matches missing.
    // For scratchpad we require present unless expected is null.
    // Scalar-vs-array: {tags:"rust"} matches tags:["rust","db"] (MongoDB semantics).
    match actual_opt {
        Some(a) => scalar_or_array_any(a, |x| eq_coll(coll, x, expected)),
        None => match expected {
            // Missing fields still satisfy operators like `$ne`, `$nin`, `$not`.
            Bson::Document(ops) if is_operator_doc(ops) => ops
                .iter()
                .all(|(op, val)| op_matches_collated(None, op, val, coll)),
            _ => matches!(expected, Bson::Null),
        },
    }
}

/// Top-level predicate: returns true if `doc` satisfies `filter`.
pub fn matches(doc: &Document, filter: &Document) -> bool {
    // The command's maxTimeMS deadline has passed: nothing matches any
    // more, which stops per-document match loops (the router answers the
    // whole command with mongod's 50 anyway).
    if crate::deadline::exceeded() {
        return false;
    }
    matches_inner_collated(doc, filter, 0, None)
}

/// Like [`matches()`] with a query collation for string comparisons.
pub fn matches_collated(doc: &Document, filter: &Document, coll: Option<&MongodCollator>) -> bool {
    if crate::deadline::exceeded() {
        return false;
    }
    matches_inner_collated(doc, filter, 0, coll)
}

/// [`matches()`] over a stored document's raw bytes: the same filter walk,
/// with the candidate's fields read off the record's bytes the way mongod
/// matches against a `BSONObj` — no parsed copy of the document is built.
/// Only the fields a predicate touches are materialized (numeric scalars
/// are stack values), and every operator hands off to the same comparison
/// helpers the parsed matcher uses, so the semantics are shared, not
/// duplicated. Filters that need the whole document at once — a collation,
/// `$expr`, `$where`, `$text`, `$jsonSchema`, `$sampleRate` — fall back to
/// [`matches_collated`] over the parsed record.
pub fn matches_raw(raw: &[u8], filter: &Document) -> bool {
    matches_raw_collated(raw, filter, None)
}

/// [`matches_raw`] with a query collation. A collation compares strings
/// under ICU rules, which the byte walk does not implement; the predicate
/// is answered by the parsed matcher.
pub fn matches_raw_collated(raw: &[u8], filter: &Document, coll: Option<&MongodCollator>) -> bool {
    if crate::deadline::exceeded() {
        return false;
    }
    if coll.is_some() {
        return matches_raw_fallback(raw, filter, coll);
    }
    matches_raw_inner(raw, filter, 0)
}

/// The byte matcher's escape hatch: the parsed matcher sees the same
/// document, so any predicate it cannot answer is its to answer.
fn matches_raw_fallback(raw: &[u8], filter: &Document, coll: Option<&MongodCollator>) -> bool {
    match crate::raw::materialize_document(raw) {
        Some(doc) => matches_inner_collated(&doc, filter, 0, coll),
        None => false,
    }
}

fn matches_raw_inner(raw: &[u8], filter: &Document, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    if filter.len() > 64 {
        return false;
    }
    for (key, expected) in filter {
        match key.as_str() {
            "$and" | "$or" | "$nor" => {
                let Bson::Array(arr) = expected else {
                    return false;
                };
                if arr.len() > 100 {
                    return false;
                }
                let hit = |v: &Bson| match v {
                    Bson::Document(d) => matches_raw_inner(raw, d, depth + 1),
                    _ => false,
                };
                let ok = match key.as_str() {
                    "$and" => arr.iter().all(hit),
                    "$or" => arr.iter().any(hit),
                    _ => !arr.iter().any(hit),
                };
                if !ok {
                    return false;
                }
            }
            "$not" => {
                let Bson::Document(inner) = expected else {
                    return false;
                };
                if matches_raw_inner(raw, inner, depth + 1) {
                    return false;
                }
            }
            // Evaluators that read the whole document: the parsed matcher's
            // answer, on the same bytes.
            "$jsonSchema" | "$where" | "$text" | "$sampleRate" | "$expr" => {
                return matches_raw_fallback(raw, filter, None);
            }
            // Stripped before matching, like the parsed matcher's arm.
            "$comment" => {}
            _ => {
                if key.len() > 256 {
                    return false;
                }
                // MongoDB resolves each path through arrays: every value the
                // path reaches must be tried, and a path that reaches
                // nothing keeps missing-field semantics — the same resolver
                // shape as the parsed matcher's `get_path_values`.
                let values = crate::raw::get_path_values_raw(raw, key);
                let matched = if values.is_empty() {
                    value_matches_collated(None, expected, None)
                } else {
                    let owned: Vec<Bson> = values.iter().filter_map(|e| e.to_bson()).collect();
                    if owned.len() != values.len() {
                        // An element that cannot materialize cannot happen
                        // in validated bytes; defer to the parsed matcher
                        // rather than guess.
                        return matches_raw_fallback(raw, filter, None);
                    }
                    owned
                        .iter()
                        .any(|v| value_matches_collated(Some(v), expected, None))
                };
                if !matched {
                    return false;
                }
            }
        }
    }
    true
}

/// One draw from `$sampleRate`'s uniform [0,1) distribution. A small
/// thread-local xorshift is enough: mongod itself is random per document, and
/// no caller may depend on which documents a middle probability selects.
fn sample_rate_hit(p: f64) -> bool {
    use std::cell::Cell;
    thread_local! {
        static STATE: Cell<u64> = Cell::new({
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
                .unwrap_or(0x9E37_79B9_7F4A_7C15);
            nanos | 1
        });
    }
    let x = STATE.with(|s| {
        let mut v = s.get();
        v ^= v << 13;
        v ^= v >> 7;
        v ^= v << 17;
        s.set(v);
        v
    });
    (x >> 11) as f64 / ((1u64 << 53) as f64) < p
}

/// MongoDB truthiness for an evaluated `$expr` result: false, 0, null and
/// missing are false; everything else is true.
fn expr_truthy(v: &Bson) -> bool {
    match v {
        Bson::Boolean(b) => *b,
        Bson::Null => false,
        Bson::Int32(i) => *i != 0,
        Bson::Int64(i) => *i != 0,
        Bson::Double(d) => *d != 0.0,
        _ => true,
    }
}

fn matches_inner(doc: &Document, filter: &Document, depth: usize) -> bool {
    matches_inner_collated(doc, filter, depth, None)
}

fn matches_inner_collated(
    doc: &Document,
    filter: &Document,
    depth: usize,
    coll: Option<&MongodCollator>,
) -> bool {
    if depth > 32 {
        return false;
    }
    if filter.len() > 64 {
        return false;
    }
    for (key, expected) in filter {
        match key.as_str() {
            "$and" => {
                if let Bson::Array(arr) = expected {
                    if arr.len() > 100 {
                        return false;
                    }
                    let all = arr.iter().all(|v| match v {
                        Bson::Document(d) => matches_inner_collated(doc, d, depth + 1, coll),
                        _ => false,
                    });
                    if !all {
                        return false;
                    }
                    continue;
                } else {
                    return false;
                }
            }
            "$or" => {
                if let Bson::Array(arr) = expected {
                    if arr.len() > 100 {
                        return false;
                    }
                    let any = arr.iter().any(|v| match v {
                        Bson::Document(d) => matches_inner_collated(doc, d, depth + 1, coll),
                        _ => false,
                    });
                    if !any {
                        return false;
                    }
                    continue;
                } else {
                    return false;
                }
            }
            "$not" => {
                if let Bson::Document(inner) = expected {
                    if matches_inner_collated(doc, inner, depth + 1, coll) {
                        return false;
                    }
                    continue;
                } else {
                    return false;
                }
            }
            "$nor" => {
                if let Bson::Array(arr) = expected {
                    if arr.len() > 100 {
                        return false;
                    }
                    let any = arr.iter().any(|v| match v {
                        Bson::Document(d) => matches_inner_collated(doc, d, depth + 1, coll),
                        _ => false,
                    });
                    if any {
                        return false;
                    }
                    continue;
                } else {
                    return false;
                }
            }
            "$jsonSchema" => {
                // Top-level schema conformance, mongod-shaped: the whole
                // document must satisfy the schema. Only reads — but the
                // evaluator's value is a Bson, so the candidate document is
                // wrapped once (only $jsonSchema queries pay this).
                if let Bson::Document(schema) = expected {
                    let wrapped = Bson::Document(doc.clone());
                    if crate::json_schema::validate(schema, &wrapped).is_err() {
                        return false;
                    }
                }
            }
            "$where" => {
                // A JavaScript expression evaluated against the document,
                // with the document bound to `this`.
                let Bson::String(code) = expected else {
                    return false;
                };
                match crate::js::eval_where(doc, code) {
                    Ok(truthy) => {
                        if !truthy {
                            return false;
                        }
                    }
                    Err(_) => return false,
                }
            }
            "$text" => return false,
            // A top-level $comment is stripped before matching — it never
            // names a field (that is the field-level `$comment`, which
            // validation already rejects as an unknown operator).
            "$comment" => {}
            "$sampleRate" => {
                // Probabilistic predicate: mongod evaluates it per document.
                // 0 and 1 are exact edges; the middle draws a random double.
                let p = match expected {
                    Bson::Double(d) => *d,
                    Bson::Int32(i) => *i as f64,
                    Bson::Int64(i) => *i as f64,
                    _ => return false,
                };
                if p <= 0.0 {
                    return false;
                }
                if p < 1.0 && !sample_rate_hit(p) {
                    return false;
                }
            }
            "$expr" => {
                // Evaluate the expression against this document; a malformed
                // expression is caught at validation time, so an evaluation
                // error here means the document does not satisfy it.
                let value = match crate::expression::eval_expression(doc, expected) {
                    Ok(v) => v,
                    Err(_) => return false,
                };
                if !expr_truthy(&value) {
                    return false;
                }
            }
            _ => {
                if key.len() > 256 {
                    return false;
                }
                // MongoDB resolves each path through arrays: every value the
                // path reaches must be tried, and a path that reaches nothing
                // keeps missing-field semantics ($ne/$nin/null). Field-level
                // predicates — plain equality AND operator documents — must
                // carry the query collation: with None this is exactly the
                // collation-less value_matches.
                let values = get_path_values(doc, key);
                let matched = if values.is_empty() {
                    value_matches_collated(None, expected, coll)
                } else {
                    values
                        .iter()
                        .any(|v| value_matches_collated(Some(v), expected, coll))
                };
                if !matched {
                    return false;
                }
            }
        }
    }
    true
}

/// Read a dot-path with UPDATE semantics: numeric segments index into arrays,
/// but — unlike queries — there is no implicit traversal into the elements of
/// an array of subdocuments. Updates address one concrete slot, which is what
/// makes `$inc: {"items.0.qty": 1}` read the value it then writes back.
pub fn get_update_path<'a>(doc: &'a Document, path: &str) -> Option<&'a Bson> {
    let mut parts = path.split('.');
    let first = parts.next()?;
    let mut cur = doc.get(first)?;
    for part in parts {
        match cur {
            Bson::Document(d) => cur = d.get(part)?,
            Bson::Array(items) => {
                let idx: usize = part.parse().ok()?;
                cur = items.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

/// Ensure document has an `_id`, generating ObjectId if absent. Returns id.
pub fn ensure_id(doc: &mut Document) -> Bson {
    if let Some(id) = doc.get("_id") {
        return id.clone();
    }
    let id = Bson::ObjectId(fast_object_id());
    doc.insert("_id", id.clone());
    id
}

/// Ordered f64 bit pattern: sign-magnitude flipped so byte order is value
/// order, ±0 collapsed, NaN lowest.
fn ordered_f64_bits(v: f64) -> u64 {
    if v.is_nan() {
        0
    } else if v == 0.0 {
        // Normalize -0.0 and +0.0 to the same representation.
        0x8000_0000_0000_0000u64
    } else if v.is_sign_negative() {
        !v.to_bits()
    } else {
        v.to_bits() | 0x8000_0000_0000_0000u64
    }
}

/// The mongod decimal view of any numeric BSON value — the shared model all
/// four numeric types compare and encode through (see `dec128`).
fn numeric_view(v: &Bson) -> crate::dec128::Dec128 {
    use crate::dec128::{decode, view_of_double, view_of_int};
    match v {
        Bson::Int32(i) => view_of_int(*i as i64),
        Bson::Int64(i) => view_of_int(*i),
        Bson::Double(d) => view_of_double(*d),
        Bson::Decimal128(d) => decode(d),
        _ => unreachable!(),
    }
}

/// Index key type tags — mongod's KeyString type bytes.
///
/// The tag byte IS the type's place in the canonical BSON order, so the byte
/// order of two encoded keys IS the canonical order of the values they
/// encode:
///
/// ```text
/// MinKey < Undefined < Null < Numbers < String < Object < Array < Binary
///         < ObjectId < Boolean < Date < Timestamp < Regex < MaxKey
/// ```
///
/// That is mongod's `canonicalizeBSONType` order (probed 8.3.9), and it is
/// what lets an index walk return mongod's order by reading the keys in
/// byte order — no per-type ranking pass, and no key that can fall outside
/// the type groups (the previous scheme encoded documents, arrays, binary
/// and min/max key as a raw BSON document, whose LENGTH byte collided with
/// the type tags and put them in the wrong group).
pub const TAG_MIN_KEY: u8 = 0x01;
pub const TAG_UNDEFINED: u8 = 0x02;
pub const TAG_NULL: u8 = 0x03;
pub const TAG_NUMBER: u8 = 0x04;
pub const TAG_STRING: u8 = 0x05;
pub const TAG_DOCUMENT: u8 = 0x06;
pub const TAG_ARRAY: u8 = 0x07;
pub const TAG_BINARY: u8 = 0x08;
pub const TAG_OBJECT_ID: u8 = 0x09;
pub const TAG_BOOLEAN: u8 = 0x0A;
pub const TAG_DATE: u8 = 0x0B;
pub const TAG_TIMESTAMP: u8 = 0x0C;
pub const TAG_REGEX: u8 = 0x0D;
pub const TAG_CODE: u8 = 0x0E;
pub const TAG_MAX_KEY: u8 = 0x0F;

/// Unified order-preserving key for every numeric BSON value.
///
/// Layout: `TAG_NUMBER` + ordered f64 prefix + 2-byte biased adjusted exponent +
/// 34-digit coefficient. Every numeric type encodes through its decimal
/// view, so `Int32(5)`, `Int64(5)`, `Double(5.0)` and `Decimal128("5.00")`
/// all produce byte-identical keys, and key order equals the numeric order
/// of `cmp_values` (the matcher/index agreement invariant).
///
/// The f64 prefix places each value in its nearest-double window; the
/// suffix orders exact values that share a window — a decimal like 4.7 and
/// the double 4.7 (whose exact binary expansion is 4.70000000000000017...)
/// share a prefix and the digit suffix orders them correctly, mongod's
/// 0.1-vs-decimal-0.1 semantics included. Negative windows reverse the
/// suffix (bit-complemented) because magnitude order inverts there.
fn numeric_key<S: KeySink>(v: &Bson, out: &mut S) {
    use crate::dec128::dec_to_f64;
    let view = numeric_view(v);
    out.reserve(45);
    out.push(&[TAG_NUMBER]);
    let prefix = if view.nan {
        f64::NAN
    } else {
        dec_to_f64(&view)
    };
    out.push(&ordered_f64_bits(prefix).to_be_bytes());
    if view.nan {
        // NaN sorts lowest among numerics: minimal suffix.
        out.push(&0u16.to_be_bytes());
        out.push(&[b'0'; 34]);
        return;
    }
    let canonical = view.canonical();
    let biased = (canonical.adj_exp() + 8192).clamp(0, u16::MAX as i32) as u16;
    // The suffix is built on the stack: the digit string used to be a
    // `String` allocation and the suffix a `Vec` allocation, both per key.
    let mut suffix = [0u8; 36];
    suffix[..2].copy_from_slice(&biased.to_be_bytes());
    canonical.digits34_into(&mut suffix[2..]);
    if canonical.neg {
        // Negative magnitudes: descending (adj, digits) = ascending value.
        for b in suffix.iter_mut() {
            *b = !*b;
        }
    }
    out.push(&suffix);
}

/// Fast canonical key (no BSON serialisation). 1-byte type tag + ordered payload.
/// - ObjectId: raw 12 bytes
/// - Int32/Int64/Double: order-preserving numeric key (cross-type equal)
/// - String: raw bytes
/// - Bool/Null/DateTime: single byte + payload
pub fn id_key(id: &Bson) -> Vec<u8> {
    encoded_key(id)
}

/// The exact BSON byte length of `doc`, computed by walking the value tree
/// — no serialization, no allocation. The per-element sizes are the BSON
/// spec's, which `bson::to_vec` follows bit for bit (proven element-by-
/// element by `tests/bson_size_parity.rs` over every type and nesting).
/// mongod reads the size off the parsed record the same way: one pass, no
/// encode. `None` when the total exceeds what a BSON document can carry
/// (i32::MAX) — the same condition `bson::to_vec` fails on.
pub fn bson_encoded_len(doc: &Document) -> Option<u64> {
    fn value_len(v: &Bson) -> Option<u64> {
        Some(match v {
            Bson::Double(_) | Bson::Int64(_) | Bson::DateTime(_) | Bson::Timestamp(_) => 8,
            Bson::Int32(_) => 4,
            Bson::Boolean(_) => 1,
            Bson::ObjectId(_) => 12,
            Bson::Decimal128(_) => 16,
            Bson::String(s) | Bson::Symbol(s) => 5 + s.len() as u64,
            Bson::Document(d) => doc_len(d)?,
            Bson::Array(items) => {
                // An array serializes as a document with numeric keys:
                // 4 (header) + Σ(1 type byte + key cstring + value) + 1.
                let mut total = 5u64;
                for (i, item) in items.iter().enumerate() {
                    total += 1 + cstring_len(&i.to_string())? + value_len(item)?;
                }
                total
            }
            Bson::Binary(b) => {
                // The old binary subtype (0x02) adds one more i32 length
                // inside the payload (bson's `write_binary`).
                let extra = matches!(b.subtype, bson::spec::BinarySubtype::BinaryOld) as u64 * 4;
                5 + extra + b.bytes.len() as u64
            }
            Bson::Null | Bson::Undefined | Bson::MinKey | Bson::MaxKey => 0,
            Bson::RegularExpression(r) => {
                // Two cstrings: pattern and (sorted) options.
                1 + r.pattern.len() as u64 + 1 + r.options.len() as u64
            }
            Bson::JavaScriptCode(c) => 5 + c.len() as u64,
            Bson::JavaScriptCodeWithScope(cws) => {
                // i32 total + the code string + the scope document.
                4 + 5 + cws.code.len() as u64 + doc_len(&cws.scope)?
            }
            Bson::DbPointer(_) => {
                // DbPointer is deprecated and its fields are private, so its
                // length cannot be walked. A client can still send one, so
                // the size stays exact by serializing just this value — a
                // once-per-document cost on a type mgx never writes itself.
                // (to_vec refuses bare non-document values, so the value
                // rides in a one-element document; its 3 bytes of element
                // overhead come back off.)
                let mut wrapped = Document::new();
                wrapped.insert("x", v.clone());
                return bson::to_vec(&wrapped).ok().and_then(|b| {
                    // 4 (doc header) + 1 (type byte) + 2 (name cstring) + 1
                    // (terminator) wrap the value.
                    b.len().checked_sub(8).map(|l| l as u64)
                });
            }
        })
    }
    fn cstring_len(s: &str) -> Option<u64> {
        Some(s.len() as u64 + 1)
    }
    fn doc_len(doc: &Document) -> Option<u64> {
        // 4 (i32 header) + Σ(1 type byte + name cstring + value) + 1 terminator.
        let mut total = 5u64;
        for (name, value) in doc.iter() {
            total = total.checked_add(1 + cstring_len(name)? + value_len(value)?)?;
        }
        Some(total)
    }
    doc_len(doc)
}

/// Where an encoded key is written.
///
/// The encoding is written once, into a sink, so the `_id` index's inline
/// key ([`crate::idkey::IdKey`]) and the `Vec<u8>` the secondary indexes
/// and the aggregation keys hold cannot drift apart: same bytes, same
/// order.
pub(crate) trait KeySink {
    /// Reserve room for `n` more bytes.
    fn reserve(&mut self, n: usize);
    /// Append bytes.
    fn push(&mut self, bytes: &[u8]);
}

impl KeySink for Vec<u8> {
    fn reserve(&mut self, n: usize) {
        // EXACT: the encoders below reserve the key's whole length up
        // front, so the allocation is the key's size and not more.
        Vec::reserve_exact(self, n);
    }
    fn push(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

/// The canonical encoded key of a value — mongod's KeyString shape, in
/// mgx's own bytes.
pub fn encoded_key(v: &Bson) -> Vec<u8> {
    let mut k = Vec::new();
    write_key(v, &mut k);
    k
}

/// The canonical encoded key of a value, written into `out`.
pub(crate) fn write_key(v: &Bson, out: &mut impl KeySink) {
    match v {
        Bson::MinKey => {
            out.reserve(1);
            out.push(&[TAG_MIN_KEY]);
        }
        Bson::ObjectId(o) => {
            out.reserve(13);
            out.push(&[TAG_OBJECT_ID]);
            out.push(&o.bytes());
        }
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => {
            numeric_key(v, out)
        }
        Bson::String(s) => {
            out.reserve(1 + s.len());
            out.push(&[TAG_STRING]);
            out.push(s.as_bytes());
        }
        // The undefined key sits below the null key (mongod's KeyString:
        // kUndefined < kNullish), each in a direct tag of its own.
        Bson::Undefined => {
            out.reserve(1);
            out.push(&[TAG_UNDEFINED]);
        }
        Bson::Null => {
            out.reserve(1);
            out.push(&[TAG_NULL]);
        }
        Bson::DateTime(dt) => {
            let millis = dt.timestamp_millis();
            out.reserve(9);
            out.push(&[TAG_DATE]);
            out.push(&((millis ^ i64::MIN) as u64).to_be_bytes());
        }
        Bson::Boolean(b) => {
            out.reserve(2);
            out.push(&[TAG_BOOLEAN, *b as u8]);
        }
        Bson::Timestamp(t) => {
            out.reserve(9);
            out.push(&[TAG_TIMESTAMP]);
            out.push(&t.time.to_be_bytes());
            out.push(&t.increment.to_be_bytes());
        }
        Bson::Binary(b) => {
            out.reserve(2 + b.bytes.len());
            out.push(&[TAG_BINARY]);
            out.push(&[u8::from(b.subtype)]);
            out.push(&b.bytes);
        }
        Bson::RegularExpression(r) => {
            out.reserve(3 + r.pattern.len() + r.options.len());
            out.push(&[TAG_REGEX]);
            out.push(r.pattern.as_bytes());
            out.push(&[0]);
            out.push(r.options.as_bytes());
        }
        Bson::Document(d) => {
            out.reserve(1 + d.len());
            out.push(&[TAG_DOCUMENT]);
            out.push(&bson::to_vec(d).unwrap_or_default());
        }
        Bson::Array(items) => {
            out.reserve(1 + items.len());
            out.push(&[TAG_ARRAY]);
            out.push(&bson::to_vec(&array_as_document(items)).unwrap_or_default());
        }
        Bson::JavaScriptCode(s) => {
            out.reserve(2 + s.len());
            out.push(&[TAG_CODE]);
            out.push(s.as_bytes());
            out.push(&[0]);
        }
        Bson::Symbol(s) => {
            out.reserve(2 + s.len());
            out.push(&[TAG_CODE]);
            out.push(s.as_bytes());
            out.push(&[0]);
        }
        Bson::JavaScriptCodeWithScope(c) => {
            out.reserve(3 + c.code.len());
            out.push(&[TAG_CODE]);
            out.push(c.code.as_bytes());
            out.push(&[0]);
            out.push(&bson::to_vec(&c.scope).unwrap_or_default());
        }
        Bson::DbPointer(_) => {
            // The namespace and id are private in the bson crate: the tag
            // keeps the value in its own group, which is all the ordering
            // needs.
            out.reserve(1);
            out.push(&[TAG_CODE]);
        }
        Bson::MaxKey => {
            out.reserve(1);
            out.push(&[TAG_MAX_KEY]);
        }
    }
}

/// An array's canonical encoding: its elements under their index keys, the
/// shape BSON gives an array inside a document.
fn array_as_document(items: &[Bson]) -> Document {
    let mut d = Document::new();
    for (i, item) in items.iter().enumerate() {
        d.insert(i.to_string(), item.clone());
    }
    d
}

/// The f64 window a numeric value encodes under — `numeric_key`'s leading
/// bits (`ordered_f64_bits(dec_to_f64(view))`), exposed for scans that bucket
/// by the cheap window before paying for the full canonical key. Equal
/// numbers always share the window (all four numeric types convert through
/// the shared decimal view); different numbers in one window are resolved by
/// an exact comparison against the bucket's representatives.
///
/// Panics on non-numeric values (like `numeric_view`).
pub fn numeric_window(v: &Bson) -> u64 {
    match v {
        // The three directly-representable types convert without the
        // decimal detour — `dec_to_f64` of their exact decimal view rounds
        // identically, so the window matches `numeric_key`'s prefix bit
        // for bit.
        Bson::Int32(x) => ordered_f64_bits(*x as f64),
        Bson::Int64(x) => ordered_f64_bits(*x as f64),
        Bson::Double(x) => ordered_f64_bits(*x),
        _ => {
            let view = numeric_view(v);
            ordered_f64_bits(crate::dec128::dec_to_f64(&view))
        }
    }
}

/// Operators understood by [`matches()`]. Anything else is rejected at the
/// wire boundary instead of silently matching or not matching.
pub const QUERY_OPERATORS: &[&str] = &[
    "$eq",
    "$ne",
    "$gt",
    "$gte",
    "$lt",
    "$lte",
    "$in",
    "$nin",
    "$all",
    "$size",
    "$exists",
    "$type",
    "$regex",
    "$not",
    "$elemMatch",
    "$mod",
    "$bitsAllSet",
    "$bitsAnySet",
    "$bitsAllClear",
    "$bitsAnyClear",
    // Geospatial operators: their arguments are validated by the geo
    // module, which reports mongod's shapes.
    "$near",
    "$nearSphere",
    "$geoWithin",
    "$geoIntersects",
    // The distance bounds of $near/$nearSphere; the geo planner validates
    // them against the query's index type.
    "$minDistance",
    "$maxDistance",
];

/// The query operators mongod refuses inside `$all`'s value mode
/// (probed 8.3.9): a document element whose FIRST field is one of these
/// reads as an expression, and `$all` accepts plain values only. The
/// top-level operators (`$not`, `$where`, `$expr`, `$text`, …) and an
/// unknown field are ordinary values there.
const ALL_FORBIDDEN_OPERATORS: &[&str] = &[
    "$eq",
    "$ne",
    "$gt",
    "$gte",
    "$lt",
    "$lte",
    "$in",
    "$nin",
    "$all",
    "$size",
    "$exists",
    "$type",
    "$regex",
    "$options",
    "$mod",
    "$bitsAllSet",
    "$bitsAnySet",
    "$bitsAllClear",
    "$bitsAnyClear",
    "$near",
    "$nearSphere",
    "$geoWithin",
    "$geoIntersects",
    "$within",
    "$geoNear",
    "$elemMatch",
];

/// Operators applied by `apply_update_doc`. `$setOnInsert` is only meaningful
/// during an upsert.
pub const UPDATE_OPERATORS: &[&str] = &[
    "$set",
    "$unset",
    "$inc",
    "$mul",
    "$min",
    "$max",
    "$rename",
    "$currentDate",
    "$push",
    "$addToSet",
    "$pop",
    "$pull",
    "$pullAll",
    "$bit",
    "$setOnInsert",
];

/// Reject filters that `matches` cannot evaluate faithfully. Without this, an
/// unsupported operator like `$foo` would silently match nothing (or worse,
/// produce a different result on the indexed and scan paths).
pub fn validate_filter(filter: &Document) -> Result<(), String> {
    validate_filter_inner(filter, 0)
}

/// Validate the operator names inside an aggregation expression so a typo in
/// `$expr` fails the query instead of silently matching nothing.
fn validate_expression_tree(expr: &Bson) -> Result<(), String> {
    match expr {
        Bson::Document(d) => {
            let Some((first_key, first_arg)) = d.iter().next() else {
                return Ok(());
            };
            if first_key.starts_with('$') {
                if !crate::expression::is_known_operator(first_key) {
                    return Err(format!("unknown operator: {first_key}"));
                }
                // Operator argument: recurse, but `$literal` holds raw data.
                if first_key != "$literal" {
                    validate_expression_tree(first_arg)?;
                }
                // Extra keys of an operator document (e.g. $switch branches)
                // are validated through the same walk.
                for (k, v) in d.iter().skip(1) {
                    if !k.starts_with('$') {
                        validate_expression_tree(v)?;
                    }
                }
            } else {
                for v in d.values() {
                    validate_expression_tree(v)?;
                }
            }
            Ok(())
        }
        Bson::Array(items) => {
            for item in items {
                validate_expression_tree(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Replace `$$var` and `$$var.path` references with the bound values from a
/// command's `let` document (already evaluated to constants by the caller).
///
/// This lets the storage engine stay `let`-free: the wire layer binds the
/// variables once per command, exactly what mongod's per-command `let` means.
pub fn apply_let_variables(expr: &Bson, vars: &Document) -> Bson {
    match expr {
        Bson::String(s) => {
            let Some(rest) = s.strip_prefix("$$") else {
                return expr.clone();
            };
            let (name, path) = match rest.split_once('.') {
                Some((n, p)) => (n, Some(p)),
                None => (rest, None),
            };
            let Some(bound) = vars.get(name) else {
                return expr.clone();
            };
            match path {
                None => bound.clone(),
                Some(path) => resolve_var_path(bound, path).unwrap_or(Bson::Null),
            }
        }
        Bson::Document(d) => {
            let mut out = Document::new();
            for (k, v) in d {
                out.insert(k.clone(), apply_let_variables(v, vars));
            }
            Bson::Document(out)
        }
        Bson::Array(items) => {
            Bson::Array(items.iter().map(|v| apply_let_variables(v, vars)).collect())
        }
        other => other.clone(),
    }
}

fn resolve_var_path(value: &Bson, path: &str) -> Option<Bson> {
    let mut cur = value;
    for part in path.split('.') {
        cur = match cur {
            Bson::Document(inner) => inner.get(part)?,
            Bson::Array(items) => items.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur.clone())
}

fn validate_filter_inner(filter: &Document, depth: usize) -> Result<(), String> {
    if depth > 16 {
        return Err("filter nesting exceeds 16 levels".into());
    }
    if filter.len() > 64 {
        return Err("filter exceeds 64 clauses".into());
    }
    for (key, expected) in filter.iter() {
        if key.starts_with('$') {
            match key.as_str() {
                "$and" | "$or" | "$nor" => {
                    let arr = expected
                        .as_array()
                        .ok_or_else(|| format!("{key} argument must be an array"))?;
                    if arr.is_empty() {
                        return Err(format!("{key} argument must be a non-empty array"));
                    }
                    if arr.len() > 100 {
                        return Err(format!("{key} requires 1..100 clauses"));
                    }
                    for clause in arr {
                        let d = clause
                            .as_document()
                            .ok_or_else(|| format!("{key} argument's entries must be objects"))?;
                        validate_filter_inner(d, depth + 1)?;
                    }
                }
                "$not" => {
                    // A top-level $not is mongod's "unknown top level
                    // operator" — $nor is the way to negate a whole
                    // expression (probed 8.3.9).
                    return Err(
                        "unknown top level operator: $not. If you are trying to negate an entire \
                         expression, use $nor."
                            .to_string(),
                    );
                }
                // mongod strips a top-level $comment of ANY value type
                // before matching (probed 8.3.9: `{$comment: 42}` answers,
                // and the strip happens inside $and/$nor clauses too).
                "$comment" => {}
                "$expr" => validate_expression_tree(expected)?,
                "$where" => {
                    let Bson::String(code) = expected else {
                        return Err("$where got bad type".to_string());
                    };
                    // mongod rejects an empty script before it runs
                    // (probed 8.3.9: BadValue, "code for $where cannot be
                    // empty").
                    if code.is_empty() {
                        return Err("code for $where cannot be empty".to_string());
                    }
                    // A script that does not parse fails the query, like
                    // mongod's.
                    crate::js::check_script(code)?;
                }
                // Full-text search: the shape is checked when the query is
                // planned (it needs the collection's text index).
                "$text" => {}
                // mongod parses the schema up front: an unknown keyword or
                // malformed keyword value is a query error, even with zero
                // documents in the collection.
                "$jsonSchema" => crate::json_schema::schema_error(expected)?,
                "$sampleRate" => {
                    let p = match expected {
                        Bson::Double(d) => Some(*d),
                        Bson::Int32(i) => Some(*i as f64),
                        Bson::Int64(i) => Some(*i as f64),
                        _ => None,
                    };
                    match p {
                        Some(p) if (0.0..=1.0).contains(&p) => {}
                        Some(_) => {
                            return Err(
                                "numeric argument to $sampleRate must be in [0, 1]".to_string()
                            )
                        }
                        None => return Err("$sampleRate requires a numeric argument".to_string()),
                    }
                }
                other => {
                    return Err(format!(
                        "unknown top level operator: {other}. If you have a field name that \
                         starts with a '$' symbol, consider using $getField or $setField."
                    ))
                }
            }
            continue;
        }
        if key.contains('\0') {
            return Err("field name contains NUL".into());
        }
        // A regex in the plain-value position is a regex match in MongoDB —
        // compile it eagerly like every other query regex (mongod: 51091).
        if let Bson::RegularExpression(r) = expected {
            compile_query_regex(&r.pattern, &r.options)?;
        }
        let Bson::Document(spec) = expected else {
            continue;
        };
        if !spec.keys().any(|k| k.starts_with('$')) {
            continue;
        }
        validate_field_ops(spec, depth, key)?;
    }
    Ok(())
}

/// Validate a field-level operator document (also used for `$elemMatch`/`$not`
/// operator forms).
/// True when a path's `$` usage is a legal positional form: `$` (first
/// match), `$[]` (all elements) or `$[identifier]` (arrayFilters).
pub fn is_positional_path(path: &str) -> bool {
    let mut saw_positional = false;
    for seg in path.split('.') {
        if seg == "$"
            || seg == "$[]"
            || (seg.starts_with("$[") && seg.ends_with(']') && seg.len() > 3)
        {
            saw_positional = true;
        } else if seg.starts_with('$') {
            return false;
        }
    }
    saw_positional
}

/// The first index at which each array path satisfies the filter — the
/// element the positional `$` operator addresses. MongoDB resolves `$` from
/// the first matching element of the outermost array on the query path.
pub fn first_matched_indices(
    doc: &Document,
    filter: &Document,
) -> std::collections::HashMap<String, usize> {
    let mut out = std::collections::HashMap::new();
    collect_matched_indices(doc, filter, &mut out);
    out
}

fn collect_matched_indices(
    doc: &Document,
    filter: &Document,
    out: &mut std::collections::HashMap<String, usize>,
) {
    for (key, expected) in filter {
        match key.as_str() {
            "$and" => {
                if let Bson::Array(arr) = expected {
                    for clause in arr {
                        if let Bson::Document(d) = clause {
                            collect_matched_indices(doc, d, out);
                        }
                    }
                }
            }
            "$or" => {
                if let Bson::Array(arr) = expected {
                    for clause in arr {
                        if let Bson::Document(d) = clause {
                            let mut branch = std::collections::HashMap::new();
                            collect_matched_indices(doc, d, &mut branch);
                            for (k, v) in branch {
                                out.entry(k).or_insert(v);
                            }
                        }
                    }
                }
            }
            // Negations and $expr do not identify a positional element.
            "$nor" | "$not" | "$expr" | "$where" | "$text" | "$jsonSchema" => {}
            _ => record_index_for_path(doc, key, expected, out),
        }
    }
}

fn record_index_for_path(
    doc: &Document,
    path: &str,
    cond: &Bson,
    out: &mut std::collections::HashMap<String, usize>,
) {
    let parts: Vec<&str> = path.split('.').collect();
    // The outermost array on the path owns the positional index.
    for cut in 1..=parts.len() {
        let prefix = parts[..cut].join(".");
        if out.contains_key(&prefix) {
            return;
        }
        let rest = parts[cut..].join(".");
        for value in get_path_values(doc, &prefix) {
            let Bson::Array(items) = value else {
                continue;
            };
            for (i, item) in items.iter().enumerate() {
                let hit = if rest.is_empty() {
                    value_matches(Some(item), cond)
                } else {
                    match item {
                        Bson::Document(ed) => matches_inner(
                            ed,
                            &Document::from_iter([(rest.clone(), cond.clone())]),
                            0,
                        ),
                        _ => false,
                    }
                };
                if hit {
                    out.insert(prefix.clone(), i);
                    break;
                }
            }
            if out.contains_key(&prefix) {
                return;
            }
        }
    }
}

/// Does one array element satisfy an arrayFilters entry
/// (`{identifier: cond}` or `{identifier.sub: cond}`)?
pub fn array_filter_matches(element: &Bson, entry: &Document) -> bool {
    let Some(first) = entry.keys().next() else {
        return true;
    };
    let ident = first.split('.').next().unwrap_or(first);
    for (k, v) in entry {
        match k.strip_prefix(ident).and_then(|r| r.strip_prefix('.')) {
            None => {
                // Bare identifier: the condition applies to the element.
                if !value_matches(Some(element), v) {
                    return false;
                }
            }
            Some(rest) => {
                let hit = match element {
                    Bson::Document(d) => {
                        matches(d, &Document::from_iter([(rest.to_string(), v.clone())]))
                    }
                    _ => false,
                };
                if !hit {
                    return false;
                }
            }
        }
    }
    true
}

/// Validate a field-level operator document (also used for `$elemMatch`/
/// `$not` operator forms).
///
/// `path` names the field the operator document applies to — the path
/// mongod writes into its own error messages (probed 8.3.9: an operator
/// document with no field behind it answers "(None)").
fn validate_field_ops(spec: &Document, depth: usize, path: &str) -> Result<(), String> {
    if depth > 16 {
        return Err("filter nesting exceeds 16 levels".into());
    }
    for (op, arg) in spec.iter() {
        if op == "$options" {
            if !matches!(arg, Bson::String(_)) {
                return Err("$options requires a string".into());
            }
            if !spec.contains_key("$regex") {
                return Err("$options requires $regex".into());
            }
            continue;
        }
        if op == "$where" {
            // mongod: `$where` is top-level only, bound to the whole document.
            return Err("$where cannot be applied to a field".to_string());
        }
        if !QUERY_OPERATORS.contains(&op.as_str()) {
            return Err(format!("unknown operator: {op}"));
        }
        match op.as_str() {
            "$in" | "$nin" => {
                let arr = arg
                    .as_array()
                    .ok_or_else(|| format!("{op} requires an array"))?;
                if arr.len() > 1000 {
                    return Err(format!("{op} exceeds 1000 values"));
                }
                if arr.iter().any(|v| {
                    v.as_document()
                        .map(|d| d.keys().next().is_some_and(|k| k.starts_with('$')))
                        .unwrap_or(false)
                }) {
                    // mongod names $in for both operators (probed 8.3.9).
                    return Err("cannot nest $ under $in".to_string());
                }
            }
            "$all" => {
                let arr = arg
                    .as_array()
                    .ok_or_else(|| "$all needs an array".to_string())?;
                // mongod's FIRST element decides the mode (probed 8.3.9):
                // an `$elemMatch` clause first means every clause is one,
                // and anything else means every element is a plain value.
                let elem_match_mode = arr
                    .first()
                    .and_then(|v| v.as_document())
                    .and_then(|d| d.keys().next())
                    .is_some_and(|k| k == "$elemMatch");
                if elem_match_mode {
                    for clause in arr {
                        let Some(d) = clause.as_document() else {
                            return Err("$all/$elemMatch has to be consistent".into());
                        };
                        if d.keys().next().is_none_or(|k| k != "$elemMatch") {
                            return Err("$all/$elemMatch has to be consistent".into());
                        }
                        let inner = d
                            .get("$elemMatch")
                            .and_then(|v| v.as_document())
                            .ok_or_else(|| "$elemMatch needs an Object".to_string())?;
                        if is_operator_doc(inner) {
                            validate_field_ops(inner, depth + 1, NO_FIELD_PATH)?;
                        } else {
                            validate_filter_inner(inner, depth + 1)?;
                        }
                    }
                } else {
                    // Value mode: a document element is a plain value,
                    // matched by exact equality — unless its first field
                    // is a query operator, which `$all` refuses.
                    for elem in arr {
                        let Some(d) = elem.as_document() else {
                            continue;
                        };
                        let Some(first) = d.keys().next() else {
                            continue;
                        };
                        if ALL_FORBIDDEN_OPERATORS.contains(&first.as_str()) {
                            return Err("no $ expressions in $all".into());
                        }
                    }
                }
            }
            "$size" => {
                if !matches!(arg, Bson::Int32(_) | Bson::Int64(_)) {
                    return Err("$size requires an integer".into());
                }
            }
            "$mod" => {
                let arr = arg
                    .as_array()
                    .ok_or_else(|| "$mod requires a numeric array".to_string())?;
                if arr.len() != 2 {
                    return Err("$mod requires a numeric array of exactly 2 items".into());
                }
                if arr.iter().any(|v| as_f64(v).is_none()) {
                    return Err("malformed mod, not a numeric array".into());
                }
                if as_f64(&arr[0]) == Some(0.0) {
                    return Err("divisor must be a nonzero number".into());
                }
            }
            "$bitsAllSet" | "$bitsAnySet" | "$bitsAllClear" | "$bitsAnyClear" => {
                if bit_mask(arg).is_none() {
                    return Err(format!(
                        "{op} requires an integer mask or an array of bit positions"
                    ));
                }
            }
            "$regex" => {
                if !matches!(arg, Bson::String(_) | Bson::RegularExpression(_)) {
                    return Err("$regex requires a string or regex".into());
                }
                // An unknown flag must fail the query loudly, not silently
                // match nothing (mongod 8.3.9: 51108, leading space in the
                // assertion's text).
                let options = match arg {
                    Bson::RegularExpression(r) => r.options.as_str(),
                    _ => spec.get_str("$options").unwrap_or_default(),
                };
                for c in options.chars() {
                    if !matches!(c, 'i' | 'm' | 's' | 'x' | 'u') {
                        return Err(format!(" invalid flag in regex options: {}", c));
                    }
                }
                // mongod compiles the pattern eagerly (even against an empty
                // collection) and fails with code 51091; an invalid pattern
                // must never silently match nothing.
                let pattern = match arg {
                    Bson::String(p) => p.as_str(),
                    Bson::RegularExpression(r) => r.pattern.as_str(),
                    _ => unreachable!(),
                };
                compile_query_regex(pattern, options)?;
            }
            "$elemMatch" => {
                let d = arg
                    .as_document()
                    .ok_or_else(|| "$elemMatch requires a document".to_string())?;
                if is_operator_doc(d) {
                    // The operator form names no field: mongod answers
                    // "(None)" (probed 8.3.9).
                    validate_field_ops(d, depth + 1, NO_FIELD_PATH)?;
                } else {
                    validate_filter_inner(d, depth + 1)?;
                }
            }
            "$not" => {
                // mongod reads $not's argument as an operator document
                // (probed 8.3.9): a field name in it is an unknown
                // operator, and an empty object is refused. A regex is
                // the other shape it accepts.
                match arg {
                    Bson::RegularExpression(r) => {
                        compile_query_regex(&r.pattern, &r.options)?;
                    }
                    Bson::Document(d) => {
                        if d.is_empty() {
                            return Err("$not argument must be a non-empty object".into());
                        }
                        if !is_operator_doc(d) {
                            let bad = d
                                .keys()
                                .find(|k| !k.starts_with('$'))
                                .expect("not an operator document");
                            return Err(format!("unknown operator: {bad}"));
                        }
                        // $not keeps the field it negates.
                        validate_field_ops(d, depth + 1, path)?;
                    }
                    _ => {
                        return Err("$not argument must be a regex or an object".to_string());
                    }
                }
            }
            "$type" => {
                validate_type_argument(arg, path)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Why an update document was rejected. `ImmutableId` is kept distinct so the
/// wire layer can return MongoDB's code 66 (`ImmutableField`) instead of
/// conflating it with a generic `BadValue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateValidationError {
    ImmutableId,
    Invalid(String),
}

impl From<String> for UpdateValidationError {
    fn from(message: String) -> Self {
        Self::Invalid(message)
    }
}

impl From<&str> for UpdateValidationError {
    fn from(message: &str) -> Self {
        Self::Invalid(message.to_string())
    }
}

/// True for a field path rooted at `_id`, including dotted descendants such as
/// `_id.sub`. Any update operator that writes or removes one of these paths
/// would corrupt the primary-key map.
fn path_is_id(path: &str) -> bool {
    path == "_id" || path.starts_with("_id.")
}

pub fn validate_update(update: &Document) -> Result<(), UpdateValidationError> {
    if update.is_empty() {
        return Err("update document must not be empty".into());
    }
    let mut total = 0usize;
    for (op, arg) in update.iter() {
        if !op.starts_with('$') {
            // Replacement document; mixed forms are rejected below.
            continue;
        }
        if !UPDATE_OPERATORS.contains(&op.as_str()) {
            return Err(format!("unsupported update operator {op}").into());
        }
        let d = arg
            .as_document()
            .ok_or_else(|| format!("{op} requires a document"))?;
        total += d.len();
        if total > 256 {
            return Err("update exceeds 256 fields".into());
        }
        for (path, val) in d {
            if path.contains('\0') {
                return Err(format!("invalid update path {path}").into());
            }
            // Positional segments ($, $[], $[identifier]) are legal in update
            // paths; any other leading-$ segment stays rejected.
            if !is_positional_path(path) && path.split('.').any(|seg| seg.starts_with('$')) {
                return Err(format!("invalid update path {path}").into());
            }
            // Reject every operator at the validation boundary, before any CoW
            // copy or index mutation happens. `$setOnInsert` is included: the
            // supported way to choose an upsert's `_id` is an equality filter on
            // `_id`, not a write to the immutable field.
            if path_is_id(path) {
                return Err(UpdateValidationError::ImmutableId);
            }
            if op == "$rename" {
                if let Bson::String(to) = val {
                    if path_is_id(to) {
                        return Err(UpdateValidationError::ImmutableId);
                    }
                }
            }
            match op.as_str() {
                "$inc" | "$mul" => {
                    // A non-numeric argument is mongod's per-document
                    // writeError (code 14, "Cannot increment with
                    // non-numeric argument: {v: \"x\"}"), not a whole
                    // command failure — the engine reports it when the
                    // modifier runs.
                }
                "$rename" => {
                    if !matches!(val, Bson::String(_)) {
                        return Err("$rename values must be field names".into());
                    }
                }
                "$push" | "$addToSet" => {
                    // $each/$slice/$sort/$position are validated by the
                    // engine when the update runs.
                    let _ = (op, val);
                }
                "$pull" => {
                    // Query conditions (operators or element documents) are
                    // applied by the engine.
                    let _ = (op, val);
                }
                "$bit" => {
                    let ok = matches!(val, Bson::Document(d)
                        if d.len() == 1
                            && d.keys().all(|k| matches!(k.as_str(), "and" | "or" | "xor"))
                            && d.values().all(|v| as_f64(v).is_some()));
                    if !ok {
                        return Err("$bit requires {and|or|xor: number}".into());
                    }
                }
                "$pop" => {
                    if !matches!(
                        val,
                        Bson::Int32(-1) | Bson::Int32(1) | Bson::Int64(-1) | Bson::Int64(1)
                    ) {
                        return Err("$pop requires 1 or -1".into());
                    }
                }
                "$pullAll" => {
                    if !matches!(val, Bson::Array(_)) {
                        return Err("$pullAll requires an array".into());
                    }
                }
                _ => {}
            }
        }
    }
    if update.keys().any(|k| k.starts_with('$')) && update.keys().any(|k| !k.starts_with('$')) {
        return Err("cannot mix update operators with replacement fields".into());
    }
    Ok(())
}

pub fn validate_sort(sort: &Document) -> Result<(), String> {
    if sort.len() > 32 {
        return Err("sort exceeds 32 fields".into());
    }
    for (field, dir) in sort {
        // `{$natural: 1 | -1}` is legal (storage order); other $-fields
        // are not sort keys.
        if field == "$natural" {
            let ok = match dir {
                Bson::Int32(v) => *v == 1 || *v == -1,
                Bson::Int64(v) => *v == 1 || *v == -1,
                Bson::Double(v) => *v == 1.0 || *v == -1.0,
                _ => false,
            };
            if !ok {
                return Err("$natural must be 1 or -1".into());
            }
            continue;
        }
        if field.starts_with('$') || field.contains('\0') {
            return Err(format!("unsupported sort field {field}"));
        }
        // `{"score": {"$meta": "textScore"}}` orders by the text score.
        if let Bson::Document(meta) = dir {
            if meta.len() == 1 && meta.get_str("$meta") == Ok("textScore") {
                continue;
            }
            return Err(format!("sort direction for {field} must be 1 or -1"));
        }
        let ok = match dir {
            Bson::Int32(v) => *v == 1 || *v == -1,
            Bson::Int64(v) => *v == 1 || *v == -1,
            Bson::Double(v) => *v == 1.0 || *v == -1.0,
            _ => false,
        };
        if !ok {
            return Err(format!("sort direction for {field} must be 1 or -1"));
        }
    }
    Ok(())
}

pub fn validate_projection(projection: &Document) -> Result<(), String> {
    let mut include = 0usize;
    let mut exclude = 0usize;
    for (field, v) in projection {
        if field.contains('\0') {
            return Err(format!("unsupported projection field {field}"));
        }
        if field.starts_with('$') {
            return Err(format!("unsupported projection field {field}"));
        }
        // Positional projection: {"array.$": 1} — inclusion, value must be 1.
        if field.ends_with(".$") {
            if !matches!(v, Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true)) {
                return Err(format!("positional projection on {field} must be 1"));
            }
            include += 1;
            continue;
        }
        match v {
            Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true) => include += 1,
            Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false) => {
                if field != "_id" {
                    exclude += 1;
                }
            }
            Bson::Document(d) if d.len() == 1 => match d.keys().next().map(|s| s.as_str()) {
                Some("$slice") => {
                    let arg = d.get("$slice").unwrap();
                    let ok = as_i64_exact(arg).is_some()
                        || matches!(arg, Bson::Array(a) if a.len() == 2
                            && a.iter().all(|x| as_i64_exact(x).is_some()));
                    if !ok {
                        return Err(
                            "$slice requires a number or [skip, limit] of numbers".to_string()
                        );
                    }
                }
                Some("$elemMatch") => {
                    if d.get("$elemMatch").and_then(|x| x.as_document()).is_none() {
                        return Err("$elemMatch requires a document".to_string());
                    }
                }
                Some("$meta") => {
                    let field = d.get("$meta").and_then(|x| x.as_str()).unwrap_or("");
                    if !matches!(field, "textScore" | "sortKey" | "indexKey") {
                        return Err(format!("Unsupported $meta field: {field}"));
                    }
                }
                _ => return Err(format!("projection value for {field} must be 0/1")),
            },
            _ => return Err(format!("projection value for {field} must be 0/1")),
        }
    }
    if include > 0 && exclude > 0 {
        return Err("cannot mix inclusion and exclusion in projection".into());
    }
    Ok(())
}
