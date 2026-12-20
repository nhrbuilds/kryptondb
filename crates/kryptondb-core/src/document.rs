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

/// The deepest path an update or an aggregation expression may address.
pub const MAX_PATH_DEPTH: usize = 32;

/// Write `val` at a dot-path with AGGREGATION semantics, the way `$set`,
/// `$addFields` and `$unwind` write: a named segment that is missing is
/// created as a document, a segment that holds something else is replaced by
/// a document, and a segment that must pass THROUGH an array is refused --
/// unlike an update path, an aggregation path has no way to name one array
/// element, so mongod reports it rather than guessing.
pub fn set_dotted(doc: &mut Document, path: &str, val: Bson) -> Result<(), String> {
    let parts: Vec<&str> = path.split('.').collect();
    if parts.len() > MAX_PATH_DEPTH {
        return Err(format!(
            "the path {path} is deeper than the maximum of {MAX_PATH_DEPTH} segments"
        ));
    }
    if path.is_empty() || parts.iter().any(|p| p.is_empty()) {
        return Err(format!("the path {path} has an empty segment"));
    }
    set_dotted_rec(doc, &parts, val)
}

fn set_dotted_rec(doc: &mut Document, parts: &[&str], val: Bson) -> Result<(), String> {
    let head = parts[0];
    if parts.len() == 1 {
        doc.insert(head.to_string(), val);
        return Ok(());
    }
    let tail = &parts[1..];
    if !doc.contains_key(head) {
        doc.insert(head.to_string(), Bson::Document(Document::new()));
    }
    match doc.get_mut(head) {
        Some(Bson::Document(inner)) => set_dotted_rec(inner, tail, val),
        Some(Bson::Array(_)) => Err(format!(
            "cannot create field '{}' on the path {head}: it holds an array",
            tail[0]
        )),
        Some(other) => {
            *other = Bson::Document(Document::new());
            match other {
                Bson::Document(inner) => set_dotted_rec(inner, tail, val),
                _ => unreachable!("just replaced by a document"),
            }
        }
        None => unreachable!("just inserted"),
    }
}

/// Remove the value at a dot-path and answer it. A segment that holds
/// anything but a document on the way makes the path absent, which is what
/// `$unwind` reads as missing.
pub fn take_dotted(doc: &mut Document, path: &str) -> Option<Bson> {
    let parts: Vec<&str> = path.split('.').collect();
    if parts.len() > MAX_PATH_DEPTH || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    take_dotted_rec(doc, &parts)
}

fn take_dotted_rec(doc: &mut Document, parts: &[&str]) -> Option<Bson> {
    let head = parts[0];
    if parts.len() == 1 {
        return doc.remove(head);
    }
    match doc.get_mut(head) {
        Some(Bson::Document(inner)) => take_dotted_rec(inner, &parts[1..]),
        _ => None,
    }
}

/// One leaf a query path resolves to: the value a field holds (`Some`), or a
/// place the path reaches that cannot hold it (`None`) - a field a document
/// element lacks, or a value that is neither a document nor an array.
pub type PathLeaf<'a> = Option<&'a Bson>;

/// What a query path resolved to, and how the walk ended.
pub struct PathResolution<'a> {
    /// One entry per document element of a fanned-out array.
    pub leaves: Vec<PathLeaf<'a>>,
    /// The walk ended in an array with nothing to descend into: no element
    /// is a document and no numeric index names one. Nothing is at the leaf,
    /// and the "a missing field is null" rule does NOT apply - probed
    /// 9.0.9, `{a: []}` answers neither `{"a.b": null}` nor
    /// `{"a.b": {$lte: null}}` while a document that has no `a` at all
    /// answers both; it does answer `{"a.b": {$exists: false}}` and
    /// `{"a.b": {$ne: null}}`.
    pub ended_in_array: bool,
}

/// Resolve a dot-path the way MongoDB queries do: after an array, a segment
/// descends into every document element of the array, and a numeric segment
/// indexes the array. One path may therefore resolve to several values,
/// `{a: [{b: 1}, {b: 2}]}` resolves `a.b` to `[1, 2]`.
///
/// Unlike [`get_nested`] (documents-only), this is the query-semantics
/// resolver used by the matcher, distinct and sort. Index-key encoding uses
/// the same resolution so indexed and scanned queries always agree.
pub fn resolve_path<'a>(doc: &'a Document, path: &str) -> PathResolution<'a> {
    if !path.contains('.') {
        return PathResolution {
            leaves: vec![doc.get(path)],
            ended_in_array: false,
        };
    }
    if path.split('.').count() > 32 {
        return PathResolution {
            leaves: Vec::new(),
            ended_in_array: false,
        };
    }
    let mut parts = path.split('.');
    let first = parts.next().unwrap_or("");
    let mut frontier: Vec<PathLeaf<'a>> = vec![doc.get(first)];
    let mut ended_in_array = false;
    for part in parts {
        let mut next: Vec<PathLeaf<'a>> = Vec::new();
        let mut array_here = false;
        for leaf in &frontier {
            match leaf {
                // A leaf that cannot hold a field stays one: a document
                // element without the field, or a value that is not a
                // container, makes the leaf MISSING rather than absent.
                None => next.push(None),
                Some(Bson::Document(d)) => next.push(d.get(part)),
                Some(Bson::Array(items)) => {
                    // A numeric segment indexes the array; a field-name
                    // segment descends into every document element. An
                    // element that is neither is not a leaf at all.
                    array_here = true;
                    if let Ok(idx) = part.parse::<usize>() {
                        if let Some(nv) = items.get(idx) {
                            next.push(Some(nv));
                        }
                    }
                    for item in items {
                        if let Bson::Document(d) = item {
                            next.push(d.get(part));
                        }
                    }
                }
                Some(_) => next.push(None),
            }
        }
        if next.is_empty() {
            ended_in_array = array_here;
            frontier = next;
            break;
        }
        frontier = next;
    }
    PathResolution {
        leaves: frontier,
        ended_in_array,
    }
}

/// The path's VALUES, the leaves that hold one: what distinct, sort and the
/// index-key lane read.
pub fn get_path_values<'a>(doc: &'a Document, path: &str) -> Vec<&'a Bson> {
    resolve_path(doc, path)
        .leaves
        .into_iter()
        .flatten()
        .collect()
}

/// Numeric-aware equality across Int32/Int64/Double.
///
/// MongoDB's equality is type-sensitive across the numeric types, and this
/// is EXACT: a double and an integer are equal only when they denote the
/// same exact number, so 9007199254740993 (int64) and 9007199254740992.0
/// (double) are NOT equal. An earlier note here said the comparison used an
/// f64 EPSILON and was "wrong for huge ints but acceptable for ephemeral
/// testing"; it no longer does — `numeric_eq_exact` is exact, and the index
/// key encoding (see `encoded_key`) agrees with it.
pub fn bson_equal(a: &Bson, b: &Bson) -> bool {
    if a == b {
        return true;
    }
    // `undefined` and `null` are NOT equal, and an earlier comment here said
    // they were. Probed 9.0.9 with a raw OP_MSG client — mongosh serialises
    // JavaScript `undefined` as BSON **null**, so no shell probe can reach
    // this: on a corpus holding an explicit undefined, an explicit null and a
    // missing field, `{s: null}` returned the null and the missing one and NOT
    // the undefined, and `{$ne: null}` returned the undefined. The index
    // already keys them apart (`null_undef_keys`), so the matcher and the
    // index now agree.
    //
    // Numeric cross-type: exact comparison, as MongoDB does. A double and an
    // integer are equal only when they denote the same exact number, so
    // 9007199254740993 (int64) and 9007199254740992.0 (double) are NOT equal.
    numeric_eq_exact(a, b).unwrap_or_default()
}

/// mongod's equality for a QUERY's value: an embedded document compares
/// field by field IN ORDER (probed 9.0.9: a query for `{x: 1, y: 2}` does
/// not match a document whose field is `{y: 2, x: 1}`), and an array
/// compares element by element. Numbers compare across their types, exactly
/// as [`bson_equal`] has it — and so do `null` and `undefined` NOT: an
/// explicit `undefined` and an explicit `null` are different values.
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

/// Two values compared the way mongod compares the value an operator
/// update writes with the value that is stored: the TYPES count, and the
/// documents inside compare IN THEIR ORDER (probed 9.0.9: a
/// `$set` of the value the field already holds changes nothing, while a
/// `$set` of an int 1 over a stored long 1 is a change, and a `$set` of
/// `{b: 2, a: 1}` over a stored `{a: 1, b: 2}` is a change too).
pub fn bson_equal_exact_ordered(a: &Bson, b: &Bson) -> bool {
    bson_values_equal_ordered(a, b)
}

/// Two values compared the way mongod compares the `_id` of an update
/// PIPELINE's output with the `_id` it started from: the numbers compare
/// across their types (a double 1.0 and an int 1 are the same number),
/// and the documents inside compare WITHOUT their order (probed 9.0.9
/// and 9.0.9: a pipeline that only reorders the fields of the `_id`
/// changes nothing).
pub fn bson_equal_unordered(a: &Bson, b: &Bson) -> bool {
    match (a, b) {
        (Bson::Document(x), Bson::Document(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|other| bson_equal_unordered(v, other)))
        }
        (Bson::Array(x), Bson::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(vx, vy)| bson_equal_unordered(vx, vy))
        }
        _ => bson_equal(a, b),
    }
}

/// Two documents compared the way mongod compares a record with the
/// result of a CLASSIC update (an update document or a replacement): the
/// same fields, in the same order, with the same values, and the TYPES
/// included (an int 1 and a double 1.0 are different values, so a write
/// that changes the type of a field IS a change). A replacement that only
/// reorders the fields IS a change here (probed 9.0.9).
pub fn documents_equal_ordered(a: &Document, b: &Document) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, va), (kb, vb))| ka == kb && bson_values_equal_ordered(va, vb))
}

/// Two values, compared the way documents_equal_ordered compares two
/// documents: the types count, the documents inside compare in their
/// order, the arrays element by element.
fn bson_values_equal_ordered(a: &Bson, b: &Bson) -> bool {
    match (a, b) {
        (Bson::Document(x), Bson::Document(y)) => documents_equal_ordered(x, y),
        (Bson::Array(x), Bson::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(vx, vy)| bson_values_equal_ordered(vx, vy))
        }
        _ => a == b,
    }
}

/// Two documents compared the way mongod compares an update PIPELINE's
/// output with the document it started from: the same fields with the
/// same values, the field ORDER ignored (probed 9.0.9: a
/// pipeline that only reorders the fields changes nothing), and the TYPES
/// included (an int 1 and a double 1.0 are different values, so a write
/// that changes the type of a field IS a change).
pub fn documents_equal_unordered(a: &Document, b: &Document) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, v)| b.get(k).is_some_and(|other| bson_values_equal(v, other)))
}

/// Two values, compared the way documents_equal_unordered compares two
/// documents: the types count, the documents inside compare without
/// their order, the arrays element by element.
fn bson_values_equal(a: &Bson, b: &Bson) -> bool {
    match (a, b) {
        (Bson::Document(x), Bson::Document(y)) => documents_equal_unordered(x, y),
        (Bson::Array(x), Bson::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(vx, vy)| bson_values_equal(vx, vy))
        }
        _ => a == b,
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
        Bson::Double(d) => exact_int_f64(*d),
        _ => None,
    }
}

/// The exact integer a double holds, when it holds an integral value that
/// fits in an `i64`.
///
/// The byte lane's numeric comparison needs the same rule for a value it
/// reads off the bytes, so the rule lives here and both call it.
pub(crate) fn exact_int_f64(d: f64) -> Option<i64> {
    if d.fract() == 0.0 && d >= -(2f64.powi(63)) && d < 2f64.powi(63) {
        Some(d as i64)
    } else {
        None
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
/// system-reserved headroom (20), `BSONDepth::getMaxDepthForUserStorage()`.
/// An insert deeper than this fails per document ("cannot insert document
/// because it exceeds 180 levels of nesting", probed 9.0.9); an update
/// result deeper than this fails per statement ("Document exceeds maximum
/// nesting depth of 180" inside a Plan executor error).
pub const MAX_USER_DOC_DEPTH: usize = 180;

/// mongod's PARSE-side nesting limit for documents carried in an insert
/// command (probed 9.0.9): documents nested deeper than 199 fail the WHOLE
/// command (ok:0, code 15 "BSONObj exceeds maximum nested object depth",
/// nothing written, ordered or not). Documents between the storage limit
/// (180) and this limit parse but fail per document in writeErrors.
pub const MAX_INSERT_DOC_DEPTH: usize = 199;

/// The dotted path (relative to the document) of the deepest container
/// chain, when that chain nests deeper than `limit`, mongod's depth error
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
        (Bson::Binary(x), Bson::Binary(y)) => Some(
            // Binary data orders by LENGTH first, then subtype, then bytes:
            // a shorter value sorts before a longer one whatever its
            // subtype. Comparing (subtype, bytes) first put a 1-byte
            // subtype-0 value after a 100-byte subtype-0 one whenever the
            // subtype differed, which is not the documented order.
            x.bytes
                .len()
                .cmp(&y.bytes.len())
                .then_with(|| u8::from(x.subtype).cmp(&u8::from(y.subtype)))
                .then_with(|| x.bytes.cmp(&y.bytes)),
        ),
        (Bson::Timestamp(x), Bson::Timestamp(y)) => {
            (x.time, x.increment).partial_cmp(&(y.time, y.increment))
        }
        (Bson::Document(x), Bson::Document(y)) => Some(
            // A document compares by its ENCODED bytes, which is the order
            // the index key gives it: the key must decode back into the value
            // it was written from (a covered find reads the value out of it),
            // and a field-by-field key is not self-delimiting. Parsed and
            // byte lanes therefore agree on this one encoding.
            value_bytes(&Bson::Document(x.clone())).cmp(&value_bytes(&Bson::Document(y.clone()))),
        ),
        (Bson::Array(x), Bson::Array(y)) => {
            // mongod compares two arrays ELEMENT BY ELEMENT, and a prefix is
            // the smaller one. Probed 9.0.9: `[undefined]` sorted before
            // `[undefined, null]`. This used to compare the arrays' raw BSON
            // bytes, which orders them by their type tag instead.
            for (a, b) in x.iter().zip(y.iter()) {
                match cmp_values_total(a, b) {
                    Ordering::Equal => continue,
                    other => return Some(other),
                }
            }
            Some(x.len().cmp(&y.len()))
        }
        (Bson::RegularExpression(x), Bson::RegularExpression(y)) => {
            Some((&x.pattern, &x.options).cmp(&(&y.pattern, &y.options)))
        }
        (Bson::Null, Bson::Null) => Some(Ordering::Equal),
        (Bson::Undefined, Bson::Undefined) => Some(Ordering::Equal),
        // `undefined` sorts strictly BEFORE `null` (probed 9.0.9 with a raw
        // OP_MSG client; an earlier comment here had them tie). The index
        // already ordered them this way, so sorts and index walks now agree.
        (Bson::Undefined, Bson::Null) => Some(Ordering::Less),
        (Bson::Null, Bson::Undefined) => Some(Ordering::Greater),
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
/// because the index encodes a value into a byte key, if the comparison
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
pub(crate) fn cmp_double_against_integer(d: f64, i: i64) -> Option<Ordering> {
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

/// Total numeric ordering across Int32/Int64/Double/Decimal128, mongod's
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
/// that is one ELEMENT of a sorted sequence as an array (probed 9.0.9: the
/// distinct of a field holding `[1, []]` reports the empty array after the
/// string). An empty array that is the field's own VALUE sorts below
/// undefined and null instead, that is the sort's rule, not the value
/// order's, and it lives in [`crate::collection::apply_sort_collated`].
pub fn cmp_values_total(a: &Bson, b: &Bson) -> Ordering {
    if let Some(o) = cmp_values(a, b) {
        return o;
    }
    // An array against a NON-array ranks by TYPE, not by its smallest element.
    // Probed 9.0.9 on `$cmp`: `[1,2]` against `null` and against `1` both
    // answered `1` (the array is greater), while two arrays compare element by
    // element (see `cmp_values`). mongod's SORT does order an array where its
    // minimum element sits; that is a different rule, the sort path orders by
    // encoded key, and this comparator is not the place for it.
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
        // `undefined` sorts strictly BEFORE `null` and they are not equal.
        // Probed 9.0.9 with a raw OP_MSG client — mongosh serialises
        // JavaScript `undefined` as null, so no shell probe reaches this.
        // The index already ordered them this way (`null_undef_keys`), so
        // value sorts and index walks now agree.
        Bson::Undefined => 1,
        Bson::Null => 2,
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => 3,
        Bson::String(_) => 4,
        Bson::Document(_) => 5,
        Bson::Array(_) => 6,
        Bson::Binary(_) => 7,
        Bson::ObjectId(_) => 8,
        Bson::Boolean(_) => 9,
        Bson::DateTime(_) => 10,
        Bson::Timestamp(_) => 11,
        Bson::RegularExpression(_) => 12,
        Bson::MaxKey => 13,
        _ => 14,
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
    if let Some(o) = cmp_values(a, b) {
        return Some(o);
    }
    // MinKey is below every value and MaxKey above every value, so a range
    // bound naming one orders against anything. `cmp_values` has no arm for
    // them, and without this `{$gte: MinKey}`, `{$gt: MinKey}` and
    // `{$lt: MaxKey}` answered NOTHING where mongod answers every document
    // (probed 9.0.9 — a silent wrong answer the randomised differential
    // found).
    //
    // The rule is ASYMMETRIC, and only the OPERAND side gets it. `b` is the
    // query operand and `a` the document's field value (see
    // `op_matches_collated`), and mongod's comparison is TYPE-BRACKETED: an
    // ordinary bound compares only against fields of its own type. Probed
    // 9.0.9 on a corpus holding MinKey, MaxKey, an int, a string, null and a
    // missing field:
    //
    //   `{$gte: 5}`   -> the int only        (NOT the MaxKey field)
    //   `{$lt: 5}`    -> nothing             (NOT the MinKey field)
    //   `{$gte: MinKey}` -> every document   (the operand IS the minimum)
    //   `{$lte: MaxKey}` -> every document  (the operand IS the maximum)
    //
    // So a document whose FIELD is MinKey/MaxKey does not match an ordinary
    // bound — only a bound naming MinKey/MaxKey compares against it.
    if matches!(b, Bson::MinKey | Bson::MaxKey) {
        return Some(cmp_values_total(a, b));
    }
    None
}

fn eq_coll(coll: Option<&MongodCollator>, a: &Bson, b: &Bson) -> bool {
    if let Some(c) = coll {
        if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
            return c.equals_strs(x, y);
        }
    }
    bson_equal_ordered(a, b)
}

/// Whether a predicate's answer depends on the WHOLE leaf set rather
/// than on one leaf at a time: the negations (`$ne`, `$nin`, `$not`) and
/// `$exists: false` do, every other form does not.
fn predicate_reads_leaf_set(expected: &Bson) -> bool {
    let Bson::Document(ops) = expected else {
        return false;
    };
    if !is_operator_doc(ops) || is_dbref(ops) {
        return false;
    }
    ops.iter().any(|(op, val)| match op.as_str() {
        "$ne" | "$nin" | "$not" => true,
        "$exists" => !exists_wants(val),
        _ => false,
    })
}

/// Whether the leaves a dotted path resolved to satisfy a field predicate.
///
/// A POSITIVE operator (`$eq`, `$gt`, `$all`, `$size`, ...) matches when some
/// leaf matches it. The NEGATED ones are mongod's negation of the whole leaf
/// SET, not a per-leaf test: probed 9.0.9 on `{a: [{b: 1}, {b: 2}]}`, the
/// reference answers `{"a.b": {$ne: 1}}` and `{"a.b": {$ne: 2}}` with
/// nothing, `{"a.b": {$ne: null}}` with the document, and
/// `{"a.b": {$exists: false}}` with nothing for `{a: [{b: 1}, {}]}` even
/// though one element lacks `b`. So a document matches `$ne`/`$nin`/`$not`
/// only when NO leaf matches the positive form, and `$exists` asks whether
/// ANY leaf carries the field.
fn leaves_match_collated(
    leaves: &[PathLeaf<'_>],
    expected: &Bson,
    coll: Option<&MongodCollator>,
) -> bool {
    // One leaf against one predicate: a `None` leaf keeps the missing-field
    // rules (`$eq: null` matches it, `$exists` does not).
    let leaf_matches =
        |leaf: PathLeaf<'_>, expected: &Bson| value_matches_collated(leaf, expected, coll);
    match expected {
        Bson::Document(ops) if is_operator_doc(ops) && !is_dbref(ops) => {
            if !predicate_reads_leaf_set(expected) {
                // Nothing to negate: any leaf satisfying the whole document
                // is a match, `$regex`/`$options` pairing included.
                return leaves.iter().any(|leaf| leaf_matches(*leaf, expected));
            }
            ops.iter().all(|(op, val)| match op.as_str() {
                "$options" => true,
                "$exists" => leaves.iter().any(|leaf| leaf.is_some()) == exists_wants(val),
                "$ne" => !leaves
                    .iter()
                    .any(|leaf| op_matches_collated(*leaf, "$eq", val, coll)),
                "$nin" => !leaves
                    .iter()
                    .any(|leaf| op_matches_collated(*leaf, "$in", val, coll)),
                "$not" => !leaves.iter().any(|leaf| leaf_matches(*leaf, val)),
                // The regex reads its flags from the sibling `$options`.
                "$regex" => {
                    let options = ops.get_str("$options").ok();
                    leaves.iter().any(|leaf| match (leaf, val) {
                        (Some(actual), Bson::String(p)) => scalar_or_array_any(actual, |a| {
                            regex_query_matches(a, p, options.unwrap_or(""))
                        }),
                        (Some(actual), Bson::RegularExpression(r)) => {
                            scalar_or_array_any(actual, |a| {
                                regex_query_matches(
                                    a,
                                    &r.pattern,
                                    options.unwrap_or(r.options.as_str()),
                                )
                            })
                        }
                        _ => false,
                    })
                }
                _ => leaves
                    .iter()
                    .any(|leaf| op_matches_collated(*leaf, op, val, coll)),
            })
        }
        _ => leaves.iter().any(|leaf| leaf_matches(*leaf, expected)),
    }
}

/// Whether a predicate matches a document whose dotted path stopped inside
/// an array with nothing to descend into: the field is absent for `$exists`,
/// no value is there for the positive forms, and the negations hold - probed
/// 9.0.9, `{a: []}` and `{a: [null]}` answer `{"a.b": {$exists: false}}`,
/// `{"a.b": {$ne: null}}` and `{"a.b": {"$not": {"$exists": true}}}`, and
/// answer none of `{"a.b": null}`, `{"a.b": {$in: [null]}}`,
/// `{"a.b": {$lte: null}}`, `{"a.b": {$size: 0}}`, `{"a.b": {$type: ...}}`.
fn absent_leaf_matches(expected: &Bson, coll: Option<&MongodCollator>) -> bool {
    let _ = coll;
    match expected {
        Bson::Document(ops) if is_operator_doc(ops) && !is_dbref(ops) => {
            ops.iter().all(|(op, val)| match op.as_str() {
                "$options" => true,
                "$exists" => !exists_wants(val),
                "$ne" | "$nin" => true,
                "$not" => !absent_leaf_matches(val, coll),
                _ => false,
            })
        }
        _ => false,
    }
}

/// What an `$exists` operand asks for: MongoDB coerces the operand to
/// bool, so any truthy value means "must exist", not just literal 1.
/// `undefined` coerces to FALSE (probed 9.0.9: on a corpus holding
/// undefined, null and missing, `{$exists: undefined}` matched only the
/// missing document), which is why `$exists` is the one operator that still
/// accepts an undefined operand while every comparison refuses it.
///
/// The byte walk and the parsed matcher share this one answer, so the two
/// lanes cannot drift on the coercion.
fn exists_wants(expected: &Bson) -> bool {
    match expected {
        Bson::Boolean(b) => *b,
        Bson::Int32(n) => *n != 0,
        Bson::Int64(n) => *n != 0,
        Bson::Double(n) => *n != 0.0,
        Bson::Null | Bson::Undefined => false,
        _ => true,
    }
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
        // "must exist", not just literal 1. `undefined` coerces to FALSE
        // (probed 9.0.9: on a corpus holding undefined, null and missing,
        // `{$exists: undefined}` matched only the missing document), which is
        // why `$exists` is the one operator that still accepts an undefined
        // operand while every comparison refuses it.
        let want = exists_wants(expected);
        return actual_opt.is_some() == want;
    }
    let Some(actual) = actual_opt else {
        // MongoDB's missing-field rules are null-aware: {a: null},
        // {a: {$eq: null}} and {a: {$in: [null, ...]}} match missing fields,
        // and their negations ($ne null, $nin [null, ...]) exclude them.
        //
        // `$all` matches a missing field only when EVERY element is nullish
        // (probed 9.0.9: `{$all: [null]}` returns the missing document while
        // `{$all: [null, "v0"]}` returns nothing, and `{$all: []}` returns
        // nothing). A nullish element is `null` alone — an `undefined` operand
        // is refused by `validate_filter` before it reaches here.
        //
        // A COMPARISON against a missing field compares it as NULL. Probed
        // 9.0.9 on a corpus holding an int, an explicit null and a missing
        // field: `{$gte: null}` and `{$lte: null}` match the missing
        // document, `{$gt: null}` and `{$lt: null}` do not, `{$gte: MinKey}`
        // and `{$gt: MinKey}` match it (null is above MinKey), `{$lt:
        // MaxKey}` and `{$lte: MaxKey}` match it, and NO ordinary bound does
        // — `{$gte: 5}`, `{$lte: 5}`, `{$gte: "s"}` and `{$gte: <date>}` all
        // skip it, because MongoDB's comparison is TYPE-BRACKETED: a null
        // never compares against a number, a string or a date.
        //
        // `cmp_coll` already implements that bracketing for a PRESENT value
        // (`cmp_values` has no cross-type arm, so a null field does not match
        // a numeric bound either). Comparing the missing field AS a null
        // therefore needs no new rule — only the missing field to be handed
        // to the same comparator.
        return match op {
            "$eq" => expected == &Bson::Null,
            "$ne" => expected != &Bson::Null,
            "$in" => matches!(expected, Bson::Array(arr) if arr.iter().any(|e| e == &Bson::Null)),
            "$nin" => match expected {
                Bson::Array(arr) => !arr.iter().any(|e| e == &Bson::Null),
                _ => true,
            },
            "$all" => match expected {
                Bson::Array(arr) => !arr.is_empty() && arr.iter().all(|e| matches!(e, Bson::Null)),
                _ => false,
            },
            "$gt" => cmp_coll(coll, &Bson::Null, expected) == Some(Ordering::Greater),
            "$gte" => matches!(
                cmp_coll(coll, &Bson::Null, expected),
                Some(Ordering::Greater) | Some(Ordering::Equal)
            ),
            "$lt" => cmp_coll(coll, &Bson::Null, expected) == Some(Ordering::Less),
            "$lte" => matches!(
                cmp_coll(coll, &Bson::Null, expected),
                Some(Ordering::Less) | Some(Ordering::Equal)
            ),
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
                // No element cap: a query is bounded by the 16 MiB BSON
                // document it arrives in, and refusing a large list here
                // answered "no match" for a filter that does match.
                scalar_or_array_any(actual, |a| {
                    arr.iter()
                        .any(|e| in_element_matches(a, e, |x, y| eq_coll(coll, x, y)))
                })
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
                    // elements (probed 9.0.9).
                    return clauses.iter().all(|c| {
                        items
                            .iter()
                            .any(|item| elem_matches_collated(item, c, coll))
                    });
                }
                arr.iter().all(|e| {
                    scalar_or_array_any(actual, |a| {
                        in_element_matches(a, e, |x, y| eq_coll(coll, x, y))
                    })
                })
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
                // Same bound as `$in`: the document size, not an element
                // count (a capped list here made `$nin` match everything).
                !scalar_or_array_any(actual, |a| {
                    arr.iter()
                        .any(|e| in_element_matches(a, e, bson_equal_ordered))
                })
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
            scalar_or_array_any(actual, |a| regex_query_matches(a, pattern, options))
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
    if is_operator_doc(spec) && !is_dbref(spec) {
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

/// A DBRef value (`{$ref: ..., $id: ..., $db: ...}`) is a literal document,
/// not an operator expression: mongod compares it by equality.
pub(crate) fn is_dbref(d: &Document) -> bool {
    d.contains_key("$ref") && d.contains_key("$id")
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
                Some(actual) => {
                    scalar_or_array_any(actual, |a| regex_query_matches(a, pattern, opts))
                }
                None => false,
            }
        } else {
            op_matches_collated(actual_opt, op, val, coll)
        }
    })
}

/// mongod's PCRE has no inline `u`: UTF mode is set from `$options` at
/// compile time only, so `(?u`, set or unset, is an unrecognized group
/// opening and fails the query (probed 9.0.9: 51091, "unrecognized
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
    // pattern from the front, exactly how PCRE scopes them. `u` rides along:
    // the engine is Unicode-native, so PCRE's UTF mode is already its default.
    let mut inline = String::new();
    for c in options.chars() {
        match c {
            'i' | 'm' | 's' | 'x' | 'u' => inline.push(c),
            // Unknown options fail closed instead of being silently ignored
            // (mongod 9.0.9: 51108, note the leading space in its assertion).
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

/// One candidate value against a query regex.
///
/// A field holding a regex **value** matches when the stored pattern and
/// options equal the query's; a string matches when the pattern matches it.
/// Probed 9.0.9 on a document with `s: /^v1/`: `{s: {$regex: /^v1/}}` and
/// `{s: /^v1/}` both return it, while `{s: {$regex: /^v1$/}}`,
/// `{s: {$regex: /v1/}}` and `{s: {$regex: /^v1/, $options: "i"}}` do not —
/// the stored pattern and options must be identical.
///
/// [`regex_matches`] alone cannot express this: it returns `false` for
/// anything but a string, which is why the `$regex` OPERATOR form used to
/// miss a stored regex that the bare form found.
fn regex_query_matches(actual: &Bson, pattern: &str, options: &str) -> bool {
    match actual {
        Bson::String(_) => regex_matches(actual, pattern, options),
        Bson::RegularExpression(stored) => stored.pattern == pattern && stored.options == options,
        _ => false,
    }
}

/// One `$in`/`$nin`/`$all` element against one candidate value: a regex
/// element is a MATCH EXPRESSION, everything else is the caller's equality.
///
/// Probed 9.0.9: `{$in: [/^v1/]}` returns the strings the pattern matches
/// (plus a stored regex of the same pattern+options), so `$nin` of the same
/// list excludes them. `$eq` is deliberately NOT routed through here — it
/// keeps regex VALUE equality, `{$eq: /^v1/}` returning only a stored regex.
fn in_element_matches(actual: &Bson, element: &Bson, eq: impl Fn(&Bson, &Bson) -> bool) -> bool {
    match element {
        Bson::RegularExpression(re) => regex_query_matches(actual, &re.pattern, &re.options),
        other => eq(actual, other),
    }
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

/// The BSON type codes mongod's `$type` accepts (probed 9.0.9): 1..=19,
/// plus -1 (minKey) and 127 (maxKey). Every other number is an invalid
/// code, including -2, which mongod's own "number" alias uses internally
/// but never accepts as an argument.
fn is_valid_type_code(code: i32) -> bool {
    matches!(code, -1 | 1..=19 | 127)
}

/// mongod's `$type` argument check (probed 9.0.9). The argument is a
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

/// mongod's error code for a `$type` argument failure (probed 9.0.9): an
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
/// a field, an operator document with no field behind it, answers
/// "(None)" (probed 9.0.9).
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
            } else if name == "missing" {
                // mongod names the one alias it does not accept and points at
                // the operator that answers it instead (probed 9.0.9).
                Err("'missing' is not a legal type name. To query for \
                     non-existence of a field, use {$exists:false}."
                    .to_string())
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
        if is_operator_doc(ops) && !is_dbref(ops) {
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
            Bson::Document(ops) if is_operator_doc(ops) && !is_dbref(ops) => ops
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
/// matches against a `BSONObj`, no parsed copy of the document is built.
/// Only the fields a predicate touches are materialized (numeric scalars
/// are stack values), and every operator hands off to the same comparison
/// helpers the parsed matcher uses, so the semantics are shared, not
/// duplicated. A collation compares the STRINGS it touches on the bytes
/// (a collation changes how two strings compare and nothing else); the
/// filters that need the whole document at once, `$expr`, `$where`,
/// `$text`, `$jsonSchema`, `$sampleRate`, fall back to [`matches_collated`]
/// over the parsed record.
pub fn matches_raw(raw: &[u8], filter: &Document) -> bool {
    matches_raw_compiled(raw, filter, None, None)
}

/// [`matches_raw`] with a query collation. The collation compares the
/// strings the predicate touches, under ICU rules, on the record's
/// bytes; everything the byte walk cannot answer falls back to the
/// parsed matcher.
pub fn matches_raw_collated(raw: &[u8], filter: &Document, coll: Option<&MongodCollator>) -> bool {
    matches_raw_compiled(raw, filter, coll, None)
}

/// [`matches_raw_collated`] with the filter's compiled `$expr` predicates.
///
/// A compiled `$expr` is answered over the record's own bytes, so the
/// record is never decoded; an expression the compiled form declined falls
/// back to the parsed matcher, exactly as before.
pub fn matches_raw_compiled(
    raw: &[u8],
    filter: &Document,
    coll: Option<&MongodCollator>,
    compiled: Option<&crate::compiled_expr::CompiledExprs>,
) -> bool {
    if crate::deadline::exceeded() {
        return false;
    }
    // A filter that is EXACTLY one dollar-expr is answered by the
    // compiled evaluator alone: the walk below would reach the same
    // branch through the filter's one key, and the walk's own
    // bookkeeping is a measurable share of a scan over a large
    // collection.
    //
    // The answer is the one the walk gives: the compiled expression's
    // value decides the predicate by its truthiness, and an expression
    // the compiled form declined falls through to the walk.
    if filter.len() == 1 {
        if let Some(value) = filter.get("$expr") {
            if let Some(set) = compiled {
                if let Some(expr) = set.get(value) {
                    return match expr.eval_raw(raw) {
                        Ok(v) => expr_truthy(&v),
                        // A RUNTIME error is mongod's error, not a
                        // non-match: it is recorded and the query fails
                        // with it.
                        Err(e) => {
                            record_expr_error(e);
                            false
                        }
                    };
                }
            }
        }
    }
    matches_raw_inner_collated(raw, filter, 0, coll, compiled)
}

/// The byte matcher's escape hatch: the parsed matcher sees the same
/// document, so any predicate it cannot answer is its to answer.
fn matches_raw_fallback(raw: &[u8], filter: &Document, coll: Option<&MongodCollator>) -> bool {
    match crate::raw::materialize_document(raw) {
        Some(doc) => matches_inner_collated(&doc, filter, 0, coll),
        None => false,
    }
}

/// The byte walk, with the query's collation when it has one: the
/// collation reaches the string comparison and the parsed fallback, and
/// nothing else in the walk changes.
fn matches_raw_inner_collated(
    raw: &[u8],
    filter: &Document,
    depth: usize,
    coll: Option<&MongodCollator>,
    compiled: Option<&crate::compiled_expr::CompiledExprs>,
) -> bool {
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
                    Bson::Document(d) => {
                        matches_raw_inner_collated(raw, d, depth + 1, coll, compiled)
                    }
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
                if matches_raw_inner_collated(raw, inner, depth + 1, coll, compiled) {
                    return false;
                }
            }
            // Evaluators that read the whole document: the parsed matcher's
            // answer, on the same bytes.
            "$jsonSchema" | "$where" | "$text" | "$sampleRate" => {
                return matches_raw_fallback(raw, filter, coll);
            }
            // A compiled `$expr` is answered over the record's own bytes,
            // with no document decoded. An expression the compiled form
            // declined falls back to the parsed matcher, exactly as before.
            "$expr" => {
                if let Some(set) = compiled {
                    if let Some(expr) = set.get(expected) {
                        match expr.eval_raw(raw) {
                            Ok(value) => {
                                if !expr_truthy(&value) {
                                    return false;
                                }
                            }
                            Err(e) => {
                                // A RUNTIME error is mongod's error, not a
                                // non-match: it is recorded and the query
                                // fails with it.
                                record_expr_error(e);
                                return false;
                            }
                        }
                        // The `$expr` is answered; the filter's other
                        // predicates still apply.
                        continue;
                    }
                }
                return matches_raw_fallback(raw, filter, coll);
            }
            // Stripped before matching, like the parsed matcher's arm.
            "$comment" => {}
            _ => {
                if key.len() > 256 {
                    return false;
                }
                // MongoDB resolves each path through arrays: every value the
                // path reaches must be tried, and a path that reaches
                // nothing keeps missing-field semantics, the same resolver
                // shape as the parsed matcher's `get_path_values`.
                let matched = if key.contains('.') {
                    // A dotted path can resolve to several elements, and a
                    // leaf a document element does not hold answers the
                    // missing-field rules - unless the path stopped in an
                    // array, which is neither a value nor a missing field.
                    let resolved = crate::raw::resolve_path_raw(raw, key);
                    if resolved.leaves.is_empty() {
                        if resolved.ended_in_array {
                            absent_leaf_matches(expected, coll)
                        } else {
                            value_matches_collated(None, expected, coll)
                        }
                    } else if predicate_reads_leaf_set(expected) {
                        // The answer is about the whole leaf set, so the
                        // leaves are materialized and decided together.
                        let mut owned: Vec<Option<Bson>> =
                            Vec::with_capacity(resolved.leaves.len());
                        let mut undecided = false;
                        for leaf in resolved.leaves.iter().copied() {
                            match leaf {
                                None => owned.push(None),
                                Some(el) => match el.to_bson() {
                                    Some(v) => owned.push(Some(v)),
                                    None => {
                                        // An element that cannot materialize
                                        // cannot happen in validated bytes;
                                        // defer to the parsed matcher rather
                                        // than guess.
                                        undecided = true;
                                        break;
                                    }
                                },
                            }
                        }
                        if undecided {
                            return matches_raw_fallback(raw, filter, coll);
                        }
                        let leaves: Vec<PathLeaf<'_>> = owned.iter().map(|v| v.as_ref()).collect();
                        leaves_match_collated(&leaves, expected, coll)
                    } else {
                        let mut hit = false;
                        for leaf in resolved.leaves.iter().copied() {
                            let answer = match leaf {
                                None => Some(value_matches_collated(None, expected, coll)),
                                Some(el) => raw_element_matches(el, expected, coll),
                            };
                            match answer {
                                Some(true) => {
                                    hit = true;
                                    break;
                                }
                                Some(false) => {}
                                None => {
                                    // An element that cannot materialize
                                    // cannot happen in validated bytes;
                                    // defer to the parsed matcher rather
                                    // than guess.
                                    return matches_raw_fallback(raw, filter, coll);
                                }
                            }
                        }
                        hit
                    }
                } else {
                    // The common shape: a path with no dot resolves to at
                    // most ONE element, and no vector is built for it.
                    match crate::raw::find_element(raw, key) {
                        None => value_matches_collated(None, expected, coll),
                        Some(el) => match raw_element_matches(el, expected, coll) {
                            Some(matched) => matched,
                            None => return matches_raw_fallback(raw, filter, coll),
                        },
                    }
                };
                if !matched {
                    return false;
                }
            }
        }
    }
    true
}

// The first `$expr` RUNTIME error of the running query, recorded so the
// engine can fail the query the way mongod does instead of silently
// dropping the document that tripped the expression.
//
// mongod raises the error when the expression is evaluated on a document:
// `{$expr: {$divide: ["$x", 0]}}` fails with "can't $divide by zero"
// (code 2) and `{$expr: {$mod: ["$x", 0]}}` with "can't $mod by zero"
// (code 16610), while an EMPTY collection answers nothing at all. The
// matcher cannot return an error, so it records one here and the engine
// takes it after the scan — the same channel the `$where` runtime error
// uses.
thread_local! {
    static EXPR_ERROR: std::cell::RefCell<Option<(i32, String)>> = const {
        std::cell::RefCell::new(None)
    };
}

/// Take (and clear) the recorded `$expr` runtime error, if any.
pub fn take_expr_error() -> Option<(i32, String)> {
    EXPR_ERROR.with(|slot| slot.borrow_mut().take())
}

/// Record an `$expr` runtime error, keeping the first one.
fn record_expr_error(message: String) {
    let code = if message.contains("$mod by zero") {
        // mongod's code for a modulus by zero.
        16610
    } else {
        // mongod's code for every other expression runtime error.
        2
    };
    EXPR_ERROR.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            *guard = Some((code, message));
        }
    });
}
/// The predicate's answer for one element, read off the record's bytes.
///
/// A STRING value compared with a string operand is decided on the
/// element's bytes: no allocation and no parsed document. Anything else
/// materializes the value and asks the parsed matcher, so the two lanes
/// answer the same question.
///
/// `None` when the element cannot be answered at all: the caller defers
/// to the parsed matcher over the whole document.
fn raw_element_matches(
    el: crate::raw::Element<'_>,
    expected: &Bson,
    coll: Option<&MongodCollator>,
) -> Option<bool> {
    if let Some(r) = raw_exists_match(el, expected) {
        return Some(r);
    }
    if let Some(r) = raw_string_match(el, expected, coll) {
        return Some(r);
    }
    if let Some(r) = raw_numeric_match(el, expected) {
        return Some(r);
    }
    let v = el.to_bson()?;
    Some(value_matches_collated(Some(&v), expected, coll))
}

/// A `$exists` predicate, decided on the element's presence alone.
///
/// `$exists` asks whether the field is there, so the value is never read:
/// the element's type byte says the field is present, and the operand's
/// coercion ([`exists_wants`]) says whether presence is what the predicate
/// wants. Nothing is materialized and the parsed matcher is not consulted,
/// which is what makes an unindexed `count({field: {$exists: true}})`
/// cheaper per document than it was.
///
/// `None` when this path must not answer: an operator document with more
/// than `$exists` in it (the other operators still have to run), and an
/// UNDEFINED value, whose presence the parsed matcher's own path
/// resolution owns.
fn raw_exists_match(el: crate::raw::Element<'_>, expected: &Bson) -> Option<bool> {
    let Bson::Document(ops) = expected else {
        return None;
    };
    if ops.len() != 1 {
        return None;
    }
    let (op, operand) = ops.iter().next()?;
    if op != "$exists" {
        return None;
    }
    // BSON type 6 is UNDEFINED.
    if el.ty() == 0x06 {
        return None;
    }
    Some(exists_wants(operand))
}

/// A NUMERIC value compared with a numeric operand, decided on the
/// element's bytes.
///
/// The comparison is the reference comparator's answer: the rules live in
/// [`cmp_numeric_total`], and this path only skips the boxing of the two
/// values. The collation does not touch numbers, so a collated query takes
/// this path too.
///
/// `None` when the predicate is not one this path answers: a value that is
/// not a number, an operand that is not a number, a missing field, an
/// array, or an operator outside the comparison family. The caller then
/// takes the general path, which owns those rules.
fn raw_numeric_match(el: crate::raw::Element<'_>, expected: &Bson) -> Option<bool> {
    let Bson::Document(ops) = expected else {
        return None;
    };
    if ops.len() != 1 {
        return None;
    }
    let (op, operand) = ops.iter().next()?;
    let operand = crate::raw_num::raw_number_of_bson(operand)?;
    let actual = crate::raw_num::raw_number_of(el)?;
    let ord = crate::raw_num::cmp_raw_numbers(&actual, &operand);
    Some(match op.as_str() {
        "$eq" => ord == Ordering::Equal,
        "$ne" => ord != Ordering::Equal,
        "$gt" => ord == Ordering::Greater,
        "$gte" => ord != Ordering::Less,
        "$lt" => ord == Ordering::Less,
        "$lte" => ord != Ordering::Greater,
        _ => return None,
    })
}

/// A STRING value compared with a string operand, decided on the
/// element's bytes.
///
/// A collation changes how two strings compare and nothing else, so the
/// comparison is the collator's when there is one and the byte order
/// when there is not: `cmp_values` orders two strings byte-wise, and
/// `bson_equal_ordered` compares them byte-wise.
///
/// `None` when the predicate is not one this fast path answers: the
/// caller materializes the value and hands the whole predicate to the
/// parsed matcher.
fn raw_string_match(
    el: crate::raw::Element<'_>,
    expected: &Bson,
    coll: Option<&MongodCollator>,
) -> Option<bool> {
    let actual = el.as_str()?;
    let order = |want: &str| match coll {
        Some(c) => c.compare_strs(actual, want),
        None => actual.cmp(want),
    };
    // EQUALITY is asked on its own: the collator answers it without the ICU
    // comparison when it can prove the answer (two ASCII strings are equal
    // exactly when they are equal once the collation's ignored characters
    // are removed), and the ORDERING still asks ICU, because the collation
    // does not order ASCII by byte.
    let equal = |want: &str| match coll {
        Some(c) => c.equals_strs(actual, want),
        None => actual == want,
    };
    match expected {
        Bson::String(want) => Some(equal(want)),
        Bson::Document(ops) if is_operator_doc(ops) => {
            let mut all = true;
            for (op, val) in ops {
                let r = match op.as_str() {
                    "$eq" | "$ne" => {
                        let want = val.as_str()?;
                        let eq = equal(want);
                        if op == "$eq" {
                            eq
                        } else {
                            !eq
                        }
                    }
                    "$gt" | "$gte" | "$lt" | "$lte" => {
                        let want = val.as_str()?;
                        let ord = order(want);
                        match op.as_str() {
                            "$gt" => ord == CmpOrdering::Greater,
                            "$gte" => ord != CmpOrdering::Less,
                            "$lt" => ord == CmpOrdering::Less,
                            _ => ord != CmpOrdering::Greater,
                        }
                    }
                    "$in" => {
                        let arr = val.as_array()?;
                        let mut any = false;
                        for e in arr {
                            // A regex in the list is a match expression,
                            // not an equality: not a string comparison.
                            let want = e.as_str()?;
                            if equal(want) {
                                any = true;
                                break;
                            }
                        }
                        any
                    }
                    _ => return None,
                };
                all &= r;
            }
            Some(all)
        }
        _ => None,
    }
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
pub fn expr_truthy(v: &Bson) -> bool {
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
                // document must satisfy the schema. Only reads, but the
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
            // A top-level $comment is stripped before matching, it never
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
                    // A RUNTIME error is mongod's error, not a non-match:
                    // it is recorded and the query fails with it.
                    Err(e) => {
                        record_expr_error(e);
                        return false;
                    }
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
                // path reaches must be tried, a missing leaf under a document
                // element behaves like null, and a path that reaches nothing
                // keeps missing-field semantics ($ne/$nin/null) - except
                // when it stopped in an array, which is neither a value nor
                // a missing field (see `PathResolution`). Field-level
                // predicates, plain equality AND operator documents, must
                // carry the query collation: with None this is exactly the
                // collation-less value_matches.
                let resolved = resolve_path(doc, key);
                let matched = if resolved.leaves.is_empty() {
                    if resolved.ended_in_array {
                        absent_leaf_matches(expected, coll)
                    } else {
                        value_matches_collated(None, expected, coll)
                    }
                } else {
                    leaves_match_collated(&resolved.leaves, expected, coll)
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
/// but, unlike queries, there is no implicit traversal into the elements of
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

/// The document with its `_id` FIRST, the layout mongod stores a
/// record in (probed 9.0.9: a record written as `{z, _id, a}`
/// is stored as `{_id, z, a}`, and one written as `{z, a, _id}` is stored
/// as `{_id, z, a}`). The other fields keep their own order.
///
/// A document whose `_id` is already first is returned as it is: the
/// common case (mongod's own clients write the `_id` first) costs nothing.
pub fn id_first(doc: Document) -> Document {
    if !doc.contains_key("_id") {
        return doc;
    }
    let mut keys = doc.keys();
    if keys.next().map(String::as_str) == Some("_id") {
        return doc;
    }
    let mut id = None;
    let mut rest = Vec::new();
    for (k, v) in doc {
        if k == "_id" {
            id = Some(v);
        } else {
            rest.push((k, v));
        }
    }
    let mut out = Document::new();
    if let Some(v) = id {
        out.insert("_id", v);
    }
    for (k, v) in rest {
        out.insert(k, v);
    }
    out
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

/// The mongod decimal view of any numeric BSON value, the shared model all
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

/// Index key type tags, mongod's index key type bytes.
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
/// That is the order mongod puts the types in (probed 9.0.9), and it is
/// what lets an index walk return mongod's order by reading the keys in
/// byte order, no per-type ranking pass, and no key that can fall outside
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
/// suffix orders exact values that share a window, a decimal like 4.7 and
/// the double 4.7 (whose exact binary expansion is 4.70000000000000017...)
/// share a prefix and the digit suffix orders them correctly, mongod's
/// 0.1-vs-decimal-0.1 semantics included. Negative windows reverse the
/// suffix (bit-complemented) because magnitude order inverts there.
fn numeric_key<S: KeySink>(v: &Bson, out: &mut S) {
    // An integer reaches the same bytes through 64-bit arithmetic, and the
    // general path is the answer it is pinned against.
    match v {
        Bson::Int32(i) => return int_key(*i as i64, out),
        Bson::Int64(i) => return int_key(*i, out),
        _ => {}
    }
    numeric_key_general(v, out)
}

/// The key of an integer, computed with 64-bit arithmetic.
///
/// The general path reaches the same bytes through the decimal view: the
/// coefficient's trailing zeros are stripped, the exponent follows, the
/// coefficient's digits fill the 34-digit buffer, and the leading double
/// is the value itself. This path does the same with 64-bit divisions,
/// ONE pass for the digits, and the value's own double — the double of an
/// integer is the correctly rounded value of that integer, which is what
/// the general path's exact conversion answers.
fn int_key<S: KeySink>(value: i64, out: &mut S) {
    let neg = value < 0;
    let mut coeff = value.unsigned_abs();
    let mut exp = 0i32;
    while coeff != 0 && coeff.is_multiple_of(10) {
        coeff /= 10;
        exp += 1;
    }
    out.reserve(45);
    out.push(&[TAG_NUMBER]);
    out.push(&ordered_f64_bits(value as f64).to_be_bytes());
    let mut digits = [b'0'; 34];
    let mut i = 34usize;
    let mut rest = coeff;
    while rest > 0 && i > 0 {
        i -= 1;
        digits[i] = b'0' + (rest % 10) as u8;
        rest /= 10;
    }
    // The zero's coefficient has one digit, the general path's digit count
    // counts it the same way.
    let digit_count = if coeff == 0 { 1 } else { 34 - i };
    let biased = (digit_count as i32 - 1 + exp + 8192).clamp(0, u16::MAX as i32) as u16;
    let mut suffix = [0u8; 36];
    suffix[..2].copy_from_slice(&biased.to_be_bytes());
    suffix[2..].copy_from_slice(&digits);
    if neg {
        // Negative magnitudes: descending (adj, digits) = ascending value.
        for b in suffix.iter_mut() {
            *b = !*b;
        }
    }
    out.push(&suffix);
}

/// The f64 prefix a decimal128's key carries.
///
/// A decimal128 reaches the f64 world through its nearest double. When the
/// value is finite and non-zero but SMALLER than the smallest double can
/// hold, that approximation is zero, and the key would land on zero's
/// prefix: the negative value would sort ABOVE zero and the positive one
/// BELOW it, each lost from the side of the range it belongs to (probed
/// against mongod 9.0.9, recorded in
/// `scripts/perf-campaign/probe_decimal_index_lane.py`).
///
/// The prefix therefore keeps the value's sign through the smallest
/// subnormal, the double closest to zero: a tiny negative sorts just
/// below zero, a tiny positive just above it, and the exact decimal
/// suffix resolves the order inside the bucket. Every value whose
/// approximation is representable keeps the prefix it always had, so the
/// on-disk index format is unchanged for all normal data.
fn decimal_prefix(view: &crate::dec128::Dec128) -> f64 {
    if view.nan {
        return f64::NAN;
    }
    let approx = crate::dec128::dec_to_f64(view);
    if !view.inf && view.coeff != 0 && approx == 0.0 {
        // Underflowed to zero: keep the sign, use the closest-to-zero
        // double there is.
        let smallest = f64::from_bits(1);
        return if view.neg { -smallest } else { smallest };
    }
    approx
}

/// The general numeric key: every numeric type through its decimal view.
fn numeric_key_general<S: KeySink>(v: &Bson, out: &mut S) {
    let view = numeric_view(v);
    out.reserve(45);
    out.push(&[TAG_NUMBER]);
    let prefix = match v {
        // A decimal128's own prefix, the underflow rule included.
        Bson::Decimal128(_) => decimal_prefix(&view),
        _ if view.nan => f64::NAN,
        _ => crate::dec128::dec_to_f64(&view),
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
///, no serialization, no allocation. The per-element sizes are the BSON
/// spec's, which `bson::to_vec` follows bit for bit (proven element-by-
/// element by `tests/bson_size_parity.rs` over every type and nesting).
/// mongod reads the size off the parsed record the same way: one pass, no
/// encode. `None` when the total exceeds what a BSON document can carry
/// (i32::MAX), the same condition `bson::to_vec` fails on.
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
                // the size stays exact by serializing just this value, a
                // once-per-document cost on a type kryptondb never writes itself.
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

/// The canonical encoded key of a value, mongod's index key shape, in
/// kryptondb's own bytes.
pub fn encoded_key(v: &Bson) -> Vec<u8> {
    let mut k = Vec::new();
    write_key(v, &mut k);
    k
}

/// A NUMERIC key read back as the integer it was written from.
///
/// The numeric key is type-erased by design, so the decoder cannot know
/// whether the stored value was an `Int32` or an `Int64` — the caller passes
/// that in, from the index's own type mask — and it cannot know whether the
/// key was written by the integer path or the general one. So the decode is
/// SELF-CHECKING: a candidate value is accepted only when re-encoding it
/// reproduces the key byte for byte, which makes a wrong answer impossible.
pub fn decode_numeric_key_int(key: &[u8]) -> Option<i64> {
    if key.first() != Some(&TAG_NUMBER) || key.len() < 1 + 8 + 36 {
        return None;
    }
    for negate in [false, true] {
        let mut suffix = [0u8; 36];
        suffix.copy_from_slice(&key[9..45]);
        if negate {
            for b in suffix.iter_mut() {
                *b = !*b;
            }
        }
        let biased = u16::from_be_bytes([suffix[0], suffix[1]]) as i32;
        let digits = &suffix[2..];
        let first = digits.iter().position(|&b| b != b'0');
        let (digit_count, significant) = match first {
            Some(i) => (34 - i, &digits[i..]),
            None => (1, &[][..]),
        };
        let mut coeff: u64 = 0;
        let mut ok = true;
        for &b in significant {
            match coeff
                .checked_mul(10)
                .and_then(|v| v.checked_add((b - b'0') as u64))
            {
                Some(v) => coeff = v,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let exp = biased - 8192 - (digit_count as i32 - 1);
        if !(0..=19).contains(&exp) {
            continue;
        }
        let mut magnitude = coeff;
        let mut overflow = false;
        for _ in 0..exp {
            match magnitude.checked_mul(10) {
                Some(v) => magnitude = v,
                None => {
                    overflow = true;
                    break;
                }
            }
        }
        if overflow || magnitude > i64::MAX as u64 {
            continue;
        }
        let value = if negate {
            -(magnitude as i64)
        } else {
            magnitude as i64
        };
        // The self-check: the key this value encodes must be the key read.
        if encoded_key(&Bson::Int64(value)) == key {
            return Some(value);
        }
    }
    None
}

/// One encoded key component read back as the value it was written from,
/// for the covered / index-only find.
///
/// `None` for a component whose encoding cannot be read back as the value
/// it holds: a NUMBER (the numeric key is type-erased by design --
/// `Int32(5)`, `Int64(5)`, `Double(5.0)` and `Decimal128("5")` share one
/// key, so the stored type cannot be recovered) and `TAG_CODE` (the code,
/// symbol and dbpointer family share a tag).
pub fn decode_key_component(key: &[u8]) -> Option<Bson> {
    let (tag, rest) = key.split_first()?;
    match *tag {
        TAG_MIN_KEY => Some(Bson::MinKey),
        TAG_UNDEFINED => Some(Bson::Undefined),
        TAG_NULL => Some(Bson::Null),
        TAG_MAX_KEY => Some(Bson::MaxKey),
        TAG_STRING => std::str::from_utf8(rest)
            .ok()
            .map(|s| Bson::String(s.to_string())),
        TAG_OBJECT_ID => {
            let bytes: [u8; 12] = rest.try_into().ok()?;
            Some(Bson::ObjectId(bson::oid::ObjectId::from_bytes(bytes)))
        }
        TAG_BOOLEAN => Some(Bson::Boolean(*rest.first()? != 0)),
        TAG_DATE => {
            let bytes: [u8; 8] = rest.try_into().ok()?;
            let millis = (u64::from_be_bytes(bytes) as i64) ^ i64::MIN;
            Some(Bson::DateTime(bson::DateTime::from_millis(millis)))
        }
        TAG_TIMESTAMP => {
            if rest.len() < 8 {
                return None;
            }
            let time = u32::from_be_bytes(rest[0..4].try_into().ok()?);
            let increment = u32::from_be_bytes(rest[4..8].try_into().ok()?);
            Some(Bson::Timestamp(bson::Timestamp { time, increment }))
        }
        TAG_BINARY => {
            // The key carries the LENGTH first (binary data orders by
            // length, then subtype, then bytes), so the length is skipped
            // before the subtype byte.
            if rest.len() < 9 {
                return None;
            }
            let len = u64::from_be_bytes(rest[0..8].try_into().ok()?) as usize;
            let subtype = *rest.get(8)?;
            let bytes = rest.get(9..9 + len)?;
            Some(Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::from(subtype),
                bytes: bytes.to_vec(),
            }))
        }
        TAG_REGEX => {
            let nul = rest.iter().position(|&b| b == 0)?;
            let pattern = std::str::from_utf8(&rest[..nul]).ok()?.to_string();
            let options = std::str::from_utf8(&rest[nul + 1..]).ok()?.to_string();
            Some(Bson::RegularExpression(bson::Regex { pattern, options }))
        }
        TAG_DOCUMENT => bson::from_slice::<Document>(rest).ok().map(Bson::Document),
        TAG_ARRAY => {
            // An array's key is its elements under their index keys, in
            // order, so the document's values ARE the array.
            let d = bson::from_slice::<Document>(rest).ok()?;
            Some(Bson::Array(d.into_iter().map(|(_, v)| v).collect()))
        }
        _ => None,
    }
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
        // The undefined key sits below the null key (mongod's index key
        // encoding puts undefined below nullish), each in a direct tag of its own.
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
            // Length first, then subtype, then bytes: the order
            // [`cmp_values`] compares binary data in.
            out.reserve(10 + b.bytes.len());
            out.push(&[TAG_BINARY]);
            out.push(&(b.bytes.len() as u64).to_be_bytes());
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
            // The document's own BSON bytes: the key must decode back into
            // the value it was written from, so it stays a single BSON blob.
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

/// The f64 window a numeric value encodes under, `numeric_key`'s leading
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
        // decimal detour, `dec_to_f64` of their exact decimal view rounds
        // identically, so the window matches `numeric_key`'s prefix bit
        // for bit.
        Bson::Int32(x) => ordered_f64_bits(*x as f64),
        Bson::Int64(x) => ordered_f64_bits(*x as f64),
        Bson::Double(x) => ordered_f64_bits(*x),
        _ => {
            // A decimal128: the same prefix its key carries, the
            // underflow rule included.
            let view = numeric_view(v);
            ordered_f64_bits(decimal_prefix(&view))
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
/// (probed 9.0.9): a document element whose FIRST field is one of these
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
/// Does the filter carry a near operator, mongod's way (probed 9.0.9)?
///
/// The near operators live in a FIELD's operator document: at the top level
/// of the filter, or inside `$and`/`$or`/`$nor`/`$elemMatch`. A nested plain
/// document (`{a: {b: {$near: …}}}`) is an equality match on the
/// sub-document, not a geospatial query, and mongod answers it.
pub fn filter_has_near_operator(filter: &Document) -> bool {
    for (key, value) in filter {
        match key.as_str() {
            "$and" | "$or" | "$nor" => {
                if let Some(items) = value.as_array() {
                    if items
                        .iter()
                        .any(|item| item.as_document().is_some_and(filter_has_near_operator))
                    {
                        return true;
                    }
                }
            }
            "$elemMatch" => {
                if let Some(inner) = value.as_document() {
                    if filter_has_near_operator(inner) {
                        return true;
                    }
                }
            }
            _ => {
                if let Some(ops) = value.as_document() {
                    if ops.contains_key("$near")
                        || ops.contains_key("$nearSphere")
                        || ops.contains_key("$geoNear")
                    {
                        return true;
                    }
                    // A field's own `$elemMatch` carries a filter of its own.
                    if let Some(inner) = ops.get("$elemMatch").and_then(|v| v.as_document()) {
                        if filter_has_near_operator(inner) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// mongod refuses a match expression that names an operator it does not
/// know (probed 9.0.9): "unknown top level operator: $bogus.
/// If you have a field name that starts with a '$' symbol, consider
/// using $getField or $setField." The `$pull` condition is such an
/// expression, and mongod parses it before it pulls anything.
pub fn validate_match_expression(expr: &Document) -> Result<(), String> {
    for key in expr.keys() {
        if !key.starts_with('$') {
            continue;
        }
        if !QUERY_OPERATORS.contains(&key.as_str()) {
            return Err(format!(
                "unknown top level operator: {key}. If you have a field name that starts with a '$' symbol, consider using $getField or $setField."
            ));
        }
    }
    Ok(())
}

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

/// [`apply_let_variables`] for a caller that must distinguish a sub-path that
/// resolved to nothing from `null`.
///
/// mongod resolves `$$v.sub` to **missing** when `sub` is absent — or when `v`
/// itself is absent. Probed 9.0.9: `{$type:"$$v.b"}` is `"missing"`,
/// `{$eq:["$$v.b",null]}` is false, `{$eq:["$$v.b","$nope"]}` is true, and
/// `{$project:{v:"$$v.b"}}` omits the field. See
/// `scripts/perf-campaign/probe_let_and_distinct.js`.
///
/// The substitution emits the `$$REMOVE` **reference**, which every consumer
/// already reads as mongod's missing: the comparison family sees
/// `CmpOperand::Missing`, `$type` reports `"missing"`, a projection omits the
/// field, and `$in`'s haystack / `$ifNull` fold it to `null`.
///
/// `missing` names variables bound to missing outright; a reference to one is
/// replaced whole, sub-path included, because `$$v.sub` on a missing `v` is
/// missing too.
///
/// This is deliberately NOT what [`apply_let_variables`] does. That one feeds
/// plain (non-`$expr`) query predicates through `bind_let`, where a
/// `$$REMOVE` string would be compared as a literal value — and mongod does not
/// substitute a `$$var` in a plain predicate at all (it matches nothing, probed
/// 9.0.9), so neither answer is right there and the safer `null` stays.
pub fn apply_let_variables_missing(expr: &Bson, vars: &Document, missing: &[&str]) -> Bson {
    match expr {
        Bson::String(s) => {
            let Some(rest) = s.strip_prefix("$$") else {
                return expr.clone();
            };
            let (name, path) = match rest.split_once('.') {
                Some((n, p)) => (n, Some(p)),
                None => (rest, None),
            };
            if missing.contains(&name) {
                return Bson::String("$$REMOVE".to_string());
            }
            let Some(bound) = vars.get(name) else {
                return expr.clone();
            };
            match path {
                None => bound.clone(),
                Some(path) => match resolve_var_path(bound, path) {
                    Some(v) => v,
                    None => Bson::String("$$REMOVE".to_string()),
                },
            }
        }
        Bson::Document(d) => {
            let mut out = Document::new();
            for (k, v) in d {
                out.insert(k.clone(), apply_let_variables_missing(v, vars, missing));
            }
            Bson::Document(out)
        }
        Bson::Array(items) => Bson::Array(
            items
                .iter()
                .map(|v| apply_let_variables_missing(v, vars, missing))
                .collect(),
        ),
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
                    // operator", $nor is the way to negate a whole
                    // expression (probed 9.0.9).
                    return Err(
                        "unknown top level operator: $not. If you are trying to negate an entire \
                         expression, use $nor."
                            .to_string(),
                    );
                }
                // mongod strips a top-level $comment of ANY value type
                // before matching (probed 9.0.9: `{$comment: 42}` answers,
                // and the strip happens inside $and/$nor clauses too).
                "$comment" => {}
                "$expr" => validate_expression_tree(expected)?,
                "$where" => {
                    let Bson::String(code) = expected else {
                        return Err("$where got bad type".to_string());
                    };
                    // mongod rejects an empty script before it runs
                    // (probed 9.0.9: BadValue, "code for $where cannot be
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
        // A regex in the plain-value position is a regex match in MongoDB,
        // compile it eagerly like every other query regex (mongod: 51091).
        if let Bson::RegularExpression(r) = expected {
            compile_query_regex(&r.pattern, &r.options)?;
        }
        // A BSON `undefined` in the plain-value position is refused by mongod
        // before it compares anything (probed 9.0.9: code 2 BadValue,
        // "cannot compare to undefined"), the same as an `$eq` operand.
        if matches!(expected, Bson::Undefined) {
            return Err("cannot compare to undefined".to_string());
        }
        let Bson::Document(spec) = expected else {
            continue;
        };
        if !spec.keys().any(|k| k.starts_with('$')) {
            continue;
        }
        // A DBRef is a literal value; its `$ref`/`$id` keys are not operators.
        if is_dbref(spec) {
            continue;
        }
        validate_field_ops(spec, depth, key)?;
    }
    Ok(())
}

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

/// The first index at which each array path satisfies the filter, the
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
/// `path` names the field the operator document applies to, the path
/// mongod writes into its own error messages (probed 9.0.9: an operator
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
            // A geo SHAPE's document is closed: mongod's "can't parse extra
            // field" comes before the unknown-operator refusal, in EVERY
            // path (probed 9.0.9: find, count, distinct, $and, $not,
            // $elemMatch and aggregate all answer "can't parse extra
            // field: $bogus: 1" for a $geoWithin with an unknown sibling).
            if spec.contains_key("$geoWithin") || spec.contains_key("$geoIntersects") {
                return Err(format!(
                    "can't parse extra field: {op}: {}",
                    render_json_value(arg)
                ));
            }
            // A `$near`/`$nearSphere` clause is closed too: an unknown key
            // beside it is mongod's "invalid argument in geo near query"
            // (code 34413, Location34413), not the generic
            // unknown-operator refusal (probed 9.0.9).
            if spec.contains_key("$near") || spec.contains_key("$nearSphere") {
                return Err(format!("invalid argument in geo near query: {op}"));
            }
            return Err(format!("unknown operator: {op}"));
        }
        // The distance bounds are ARGUMENTS of `$near`/`$nearSphere`, not
        // operators of their own: mongod refuses a standalone one with
        // "unknown operator: $minDistance" (probed 9.0.9). A document that
        // also holds `$geoWithin`/`$geoIntersects` is not judged here:
        // mongod's own refusal for that shape is the "can't parse extra
        // field" of the geo planner, and it comes first.
        if matches!(op.as_str(), "$minDistance" | "$maxDistance")
            && !spec.contains_key("$near")
            && !spec.contains_key("$nearSphere")
            && !spec.contains_key("$geoWithin")
            && !spec.contains_key("$geoIntersects")
        {
            return Err(format!("unknown operator: {op}"));
        }
        // A BSON `undefined` OPERAND is refused by mongod before it compares
        // anything (probed 9.0.9, code 2 BadValue): "cannot compare to
        // undefined" for the comparison family and for an `$all` element, and
        // "cannot insert undefined into InListData" for an `$in`/`$nin`
        // element. KryptonDB used to answer every one of these, treating
        // undefined as null.
        //
        // `$exists` is the exception — it coerces its operand to a bool, so
        // `$exists: undefined` answers like `$exists: false` (probed: on a
        // corpus holding undefined, null and missing, it matched only the
        // missing document). `$not`, `$elemMatch`, `$type`, `$size` and
        // `$mod` reject the shape with their own messages, which the arms
        // below already produce, so they are left alone.
        let undefined_operand = match op.as_str() {
            "$eq" | "$ne" | "$gt" | "$gte" | "$lt" | "$lte" => {
                matches!(arg, Bson::Undefined)
            }
            "$in" | "$nin" | "$all" => arg
                .as_array()
                .is_some_and(|a| a.iter().any(|v| matches!(v, Bson::Undefined))),
            _ => false,
        };
        if undefined_operand {
            return Err(if matches!(op.as_str(), "$in" | "$nin") {
                // mongod's exact casing (probed 9.0.9): capital C here, lower
                // case for the comparison family.
                "Cannot insert undefined into InListData".to_string()
            } else {
                "cannot compare to undefined".to_string()
            });
        }
        match op.as_str() {
            "$ne" => {
                // mongod refuses a regex operand outright (probed 9.0.9: code
                // 2 BadValue, "Can't have regex as arg to $ne."), at any
                // depth — plain, inside `$not`, and inside `$elemMatch`.
                // Every other operator takes one: `$eq` as a value equality,
                // `$in`/`$nin`/`$all`/bare as a match expression.
                if matches!(arg, Bson::RegularExpression(_)) {
                    return Err("Can't have regex as arg to $ne.".to_string());
                }
            }
            "$in" | "$nin" => {
                let arr = arg
                    .as_array()
                    .ok_or_else(|| format!("{op} requires an array"))?;
                // No element cap: the only bound on a query is the 16 MiB
                // BSON document the command arrives in, so a batch lookup by
                // a few thousand ids is an ordinary request here.
                if arr.iter().any(|v| {
                    v.as_document()
                        .map(|d| d.keys().next().is_some_and(|k| k.starts_with('$')))
                        .unwrap_or(false)
                }) {
                    // mongod names $in for both operators (probed 9.0.9).
                    return Err("cannot nest $ under $in".to_string());
                }
            }
            "$all" => {
                let arr = arg
                    .as_array()
                    .ok_or_else(|| "$all needs an array".to_string())?;
                // mongod's FIRST element decides the mode (probed 9.0.9):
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
                    // matched by exact equality, unless its first field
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
                // match nothing (mongod 9.0.9: 51108, leading space in the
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
                    // "(None)" (probed 9.0.9).
                    validate_field_ops(d, depth + 1, NO_FIELD_PATH)?;
                } else {
                    validate_filter_inner(d, depth + 1)?;
                }
            }
            "$not" => {
                // mongod reads $not's argument as an operator document
                // (probed 9.0.9): a field name in it is an unknown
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

/// Why an update document was rejected.
///
/// The immutable `_id` is NOT refused here: whether a write may touch
/// the primary key depends on the value that is stored, so the check
/// runs per document, in the engine (see `engine::idguard`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateValidationError {
    Invalid(String),
    /// A refusal that carries mongod's own code: the update's parser
    /// refuses an unknown modifier with code 9 (`FailedToParse`).
    Code {
        code: i32,
        message: String,
    },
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

/// mongod's name for the type of a value, as it appears in an update
/// refusal: the BSON type names (probed on 9.0.9).
fn bson_type_name(v: &Bson) -> &'static str {
    match v {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::Undefined => "undefined",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::Int32(_) => "int",
        Bson::Timestamp(_) => "timestamp",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        Bson::Symbol(_) => "symbol",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::DbPointer(_) => "dbPointer",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
    }
}

/// mongod's rendering of a value inside an update refusal: a number
/// plainly, a string in quotes (probed 9.0.9: "f: 5",
/// "f: \"x\"").
fn render_update_value(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("\"{s}\""),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(d) => format!("{d}"),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".to_string(),
        other => format!("{other:?}"),
    }
}

pub fn validate_update(update: &Document) -> Result<(), UpdateValidationError> {
    // An EMPTY document is a replacement that keeps only the `_id` (probed
    // 9.0.9: `{update: "t", updates: [{q: {_id: 1}, u: {}}]}` answers
    // `n: 1, nModified: 1` with no writeErrors and stores `{_id: 1}`).
    // Refusing it was an over-strict refusal, not a protection.
    let mut total = 0usize;
    for (op, arg) in update.iter() {
        if !op.starts_with('$') {
            // Replacement document; mixed forms are rejected below.
            continue;
        }
        if !UPDATE_OPERATORS.contains(&op.as_str()) {
            // mongod refuses an unknown modifier while it PARSES the
            // update, with code 9 and its own words (probed 9.0.9 and
            // 9.0.9): "Unknown modifier: $bogus. Expected a valid
            // update modifier or pipeline-style update specified as
            // an array". The refusal carries no plan executor: the
            // parse happens before the executor runs.
            return Err(UpdateValidationError::Code {
                code: 9,
                message: format!(
                    "Unknown modifier: {op}. Expected a valid update modifier or pipeline-style update specified as an array"
                ),
            });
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
            // The immutable `_id` is checked per document, in the engine:
            // whether a write may touch the primary key depends on the
            // value that is stored (a write of the value the `_id`
            // already holds is accepted, every other write is refused).
            // Rejecting the path here would refuse those writes too.
            match op.as_str() {
                "$inc" | "$mul" => {
                    // A non-numeric argument is mongod's per-document
                    // writeError (code 14, "Cannot increment with
                    // non-numeric argument: {v: \"x\"}"), not a whole
                    // command failure, the engine reports it when the
                    // modifier runs.
                }
                "$rename" => {
                    if !matches!(val, Bson::String(_)) {
                        // mongod refuses a $rename whose target is not
                        // a string while it parses the update (probed
                        // 9.0.9): "The 'to' field for
                        // $rename must be a string: f: 5".
                        return Err(UpdateValidationError::Code {
                            code: 2,
                            message: format!(
                                "The 'to' field for $rename must be a string: {path}: {}",
                                render_update_value(val)
                            ),
                        });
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
                    // The refusal of a $bit names the type of the
                    // FIELD it is about, so it is raised per document,
                    // by the engine, and not here (probed 9.0.9 and
                    // 9.0.9: "The $bit modifier is not compatible with
                    // a int. ...").
                    let _ = (op, val);
                }
                "$pop" => {
                    if !matches!(
                        val,
                        Bson::Int32(-1) | Bson::Int32(1) | Bson::Int64(-1) | Bson::Int64(1)
                    ) {
                        // mongod refuses a $pop whose direction is not
                        // 1 or -1 with code 9 (probed 9.0.9):
                        // "$pop expects 1 or -1, found: 2", and a
                        // direction that is not a number with
                        // "Expected a number in: f: \"x\"".
                        let is_number = matches!(
                            val,
                            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
                        );
                        let message = if is_number {
                            format!("$pop expects 1 or -1, found: {}", render_update_value(val))
                        } else {
                            format!("Expected a number in: {path}: {}", render_update_value(val))
                        };
                        return Err(UpdateValidationError::Code { code: 9, message });
                    }
                }
                "$pullAll" => {
                    if !matches!(val, Bson::Array(_)) {
                        // mongod names the type it was given (probed
                        // 9.0.9): "$pullAll requires an array
                        // argument but was given a int".
                        return Err(UpdateValidationError::Code {
                            code: 2,
                            message: format!(
                                "$pullAll requires an array argument but was given a {}",
                                bson_type_name(val)
                            ),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    if update.keys().any(|k| k.starts_with('$')) && update.keys().any(|k| !k.starts_with('$')) {
        return Err("cannot mix update operators with replacement fields".into());
    }
    // Two operators that write the same path, or one that writes a path
    // inside another, cannot both apply: the update's own paths decide, so
    // the statement is refused before any document is touched (code 40).
    // Paths compare segment-wise, "a" and "ab" are different fields while
    // "a" and "a.b" overlap.
    let mut written: Vec<(&str, &str)> = Vec::new();
    for (op, arg) in update.iter() {
        if !op.starts_with('$') {
            continue;
        }
        let Some(fields) = arg.as_document() else {
            continue;
        };
        let mut targets: Vec<&str> = fields.keys().map(|k| k.as_str()).collect();
        if op == "$rename" {
            // A rename writes BOTH ends: the field it takes and the field it
            // creates.
            targets.extend(fields.values().filter_map(|v| match v {
                Bson::String(to) => Some(to.as_str()),
                _ => None,
            }));
        }
        for path in targets {
            if let Some((other_path, other_op)) =
                written.iter().find(|(p, _)| update_paths_conflict(p, path))
            {
                return Err(UpdateValidationError::Code {
                    code: 40,
                    message: format!(
                        "update paths conflict: {} writes '{path}', which overlaps '{other_path}' written by {}",
                        op, other_op
                    ),
                });
            }
            written.push((path, op));
        }
    }
    Ok(())
}

/// Whether two update paths write overlapping fields: the same path, or one
/// nested inside the other.
fn update_paths_conflict(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    long.len() > short.len()
        && long.starts_with(short)
        && long.as_bytes().get(short.len()) == Some(&b'.')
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

/// The computed fields of a find projection: entries whose value is a single
/// aggregation operator (`{s: {$add: ["$a", "$b"]}}`). mongod evaluates them
/// per document, so the caller computes the values before projecting.
pub fn projection_expressions(projection: &Document) -> Vec<(String, Bson)> {
    projection
        .iter()
        .filter(|(k, _)| k.as_str() != "_id")
        .filter_map(|(k, v)| match v {
            Bson::Document(d) if d.len() == 1 => {
                let op = d.keys().next()?;
                if op.starts_with('$') && !matches!(op.as_str(), "$slice" | "$elemMatch" | "$meta")
                {
                    Some((k.clone(), v.clone()))
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect()
}

pub fn validate_projection(projection: &Document) -> Result<(), String> {
    let mut include = 0usize;
    let mut exclude = 0usize;
    let mut inclusion_mode = false;
    let mut exclusion_mode = false;
    for (field, v) in projection {
        if field.contains('\0') {
            return Err(format!("unsupported projection field {field}"));
        }
        if field.starts_with('$') {
            return Err(format!("unsupported projection field {field}"));
        }
        // Positional projection: {"array.$": 1}, inclusion, value must be 1.
        if field.ends_with(".$") {
            if !matches!(v, Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true)) {
                return Err(format!("positional projection on {field} must be 1"));
            }
            if exclusion_mode {
                return Err(format!(
                    "Cannot do inclusion on field {field} in exclusion projection"
                ));
            }
            inclusion_mode = true;
            include += 1;
            continue;
        }
        match v {
            Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true) => {
                // A projection's mode comes from its FIRST ordinary field; a
                // field that contradicts it is refused, and mongod names THAT
                // field and the direction it broke (`_id` is exempt in both
                // directions and never sets the mode).
                if exclusion_mode {
                    return Err(format!(
                        "Cannot do inclusion on field {field} in exclusion projection"
                    ));
                }
                inclusion_mode = true;
                include += 1;
            }
            Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false) => {
                if field != "_id" {
                    if inclusion_mode {
                        return Err(format!(
                            "Cannot do exclusion on field {field} in inclusion projection"
                        ));
                    }
                    exclusion_mode = true;
                    exclude += 1;
                }
            }
            // An aggregation EXPRESSION is an inclusion: the field is
            // computed per document (mongod accepts the form in a find).
            Bson::Document(d)
                if d.len() == 1
                    && d.keys().next().is_some_and(|op| {
                        op.starts_with('$')
                            && !matches!(op.as_str(), "$slice" | "$elemMatch" | "$meta")
                    }) =>
            {
                if exclusion_mode {
                    return Err(format!(
                        "Cannot do inclusion on field {field} in exclusion projection"
                    ));
                }
                inclusion_mode = true;
                include += 1;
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

/// A legacy coordinate array as mongod renders it in a refusal: a document
/// keyed by the element's index.
pub fn render_index_document(items: &[Bson]) -> String {
    let doc: Document = items
        .iter()
        .enumerate()
        .map(|(index, value)| (index.to_string(), value.clone()))
        .collect();
    render_json_value(&Bson::Document(doc))
}

/// A value as mongod renders it in an error message: the JSON style
/// (`1.0`, `1e+20`, an integer as it came in).
pub fn render_json_value(value: &Bson) -> String {
    match value {
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(d) => {
            if d.is_finite() && d.fract() == 0.0 && d.abs() < 1e16 {
                // A whole double keeps its fraction: mongod prints `1.0`.
                format!("{:.1}", d)
            } else {
                // Rust's Debug prints the shortest form (`1e20`); the
                // exponent carries a sign and two digits, like JSON's.
                let text = format!("{:?}", d);
                match text.split_once('e') {
                    Some((mantissa, exponent)) => {
                        let (sign, digits) = match exponent.strip_prefix('-') {
                            Some(digits) => ("-", digits),
                            None => ("+", exponent),
                        };
                        let digits = if digits.len() < 2 {
                            format!("0{}", digits)
                        } else {
                            digits.to_string()
                        };
                        format!("{}e{}{}", mantissa, sign, digits)
                    }
                    None => text,
                }
            }
        }
        Bson::String(s) => format!("\"{}\"", s),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".to_string(),
        Bson::Document(d) => {
            let parts: Vec<String> = d
                .iter()
                .map(|(k, v)| format!("{}: {}", k, render_json_value(v)))
                .collect();
            if parts.is_empty() {
                "{}".to_string()
            } else {
                format!("{{ {} }}", parts.join(", "))
            }
        }
        Bson::Array(a) => {
            let parts: Vec<String> = a.iter().map(render_json_value).collect();
            format!("[ {} ]", parts.join(", "))
        }
        other => format!("{:?}", other),
    }
}

/// A value as mongod renders it in an error message: the JSON style of
/// [`render_json_value`] (`1.0`, `1e+20`), with the types mongod prints
/// in its own shape (`ObjectId('...')`, `new Date(...)`, `/pattern/flags`).
pub fn render_mongod_value(value: &Bson) -> String {
    match value {
        Bson::ObjectId(id) => format!("ObjectId('{}')", id.to_hex()),
        Bson::DateTime(ms) => format!("new Date({})", ms),
        Bson::RegularExpression(re) => format!("/{}/{}", re.pattern, re.options),
        Bson::Document(d) => {
            let parts: Vec<String> = d
                .iter()
                .map(|(k, v)| format!("{}: {}", k, render_mongod_value(v)))
                .collect();
            if parts.is_empty() {
                "{}".to_string()
            } else {
                format!("{{ {} }}", parts.join(", "))
            }
        }
        Bson::Array(a) => {
            let parts: Vec<String> = a.iter().map(render_mongod_value).collect();
            format!("[ {} ]", parts.join(", "))
        }
        other => render_json_value(other),
    }
}

/// A document as mongod renders it in an error message.
pub fn render_mongod_document(doc: &Document) -> String {
    render_mongod_value(&Bson::Document(doc.clone()))
}

#[cfg(test)]
mod key_tests {
    use super::*;

    fn general(v: &Bson) -> Vec<u8> {
        let mut out = Vec::new();
        numeric_key_general(v, &mut out);
        out
    }

    fn fast(v: &Bson) -> Vec<u8> {
        let mut out = Vec::new();
        numeric_key(v, &mut out);
        out
    }

    /// The integer key must be the general path's key, byte for byte: the
    /// cross-type equality of the numeric types (Int64(5), Double(5.0) and
    /// Decimal128("5.00") are ONE key) and the byte order of the index
    /// both stand or fall with it.
    #[test]
    fn the_integer_key_is_the_general_path_key() {
        let mut values: Vec<i64> = vec![
            0,
            1,
            -1,
            2,
            9,
            10,
            -10,
            99,
            100,
            -100,
            12345,
            -12345,
            1_000_000_000,
            1_000_000_000_000_000_000,
            i64::MAX,
            i64::MIN,
            i64::MAX - 1,
            i64::MIN + 1,
            1 << 53,
            (1 << 53) + 1,
            -((1 << 53) + 1),
            3_333_333_333_333_333_333,
        ];
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..20_000 {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            values.push(x as i64);
            values.push(((x >> 3) % 1_000_000_007) as i64);
        }
        for v in values {
            assert_eq!(fast(&Bson::Int64(v)), general(&Bson::Int64(v)), "int64 {v}");
            let small = v as i32;
            assert_eq!(
                fast(&Bson::Int32(small)),
                general(&Bson::Int32(small)),
                "int32 {small}"
            );
        }
    }
}
