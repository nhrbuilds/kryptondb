//! The `_id` index's range: the bounds mongod reports, and the key range
//! the index walks.
//!
//! mongod rides the `_id_` index for a range predicate (probed 9.0.9):
//! `{_id: {$gt: 5}}` is planned as an IXSCAN over `(5, inf]`, and the walk
//! returns the documents in the `_id` order, the order the encoded keys
//! sort in, which is mongod's canonical type order (numbers before strings
//! before object ids).
//!
//! A comparison is bracketed by type: `$gt: 5` never matches a string
//! `_id`, so the range covers ONE type's keys, and mongod's bounds say so.
//! Two bounds of different types can hold no value at all, and mongod
//! reports no bounds for them.
//!
//! The bounds mongod renders are the type's own sentinels around the
//! value: `inf` and `-inf` for numbers, `{}` and `""` for strings, the
//! extreme dates and object ids for theirs, and `true` and `false` for
//! booleans (probed 9.0.9).

use std::cmp::Ordering;
use std::sync::Arc;

use bson::{Bson, Document};

use crate::collation::MongodCollator;
use crate::document::{encoded_key, TAG_BOOLEAN, TAG_DATE, TAG_NUMBER, TAG_OBJECT_ID, TAG_STRING};

/// The kinds of value a bound may name. A comparison never leaves its kind,
/// so the kind is what the bounds and the walk are built from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Number,
    String,
    Date,
    ObjectId,
    Boolean,
}

impl Kind {
    /// The key tag the kind's values are encoded under.
    pub fn tag(self) -> u8 {
        match self {
            Kind::Number => TAG_NUMBER,
            Kind::String => TAG_STRING,
            Kind::Date => TAG_DATE,
            Kind::ObjectId => TAG_OBJECT_ID,
            Kind::Boolean => TAG_BOOLEAN,
        }
    }

    /// The kind's smallest value, as the key bytes the index sorts by.
    /// `None` means the kind has no smallest value: a number is below
    /// every other number, and a string has no end.
    fn min_bytes(self) -> Option<Vec<u8>> {
        match self {
            Kind::Number => None,
            Kind::String => Some(vec![TAG_STRING]),
            // The smallest date: the epoch's own encoding floor.
            Kind::Date => Some(date_key(i64::MIN)),
            Kind::ObjectId => Some(vec![
                TAG_OBJECT_ID,
                0u8,
                0u8,
                0u8,
                0u8,
                0u8,
                0u8,
                0u8,
                0u8,
                0u8,
                0u8,
                0u8,
                0u8,
            ]),
            Kind::Boolean => Some(vec![TAG_BOOLEAN, 0]),
        }
    }

    /// The kind's largest value, as the key bytes the index sorts by.
    /// `None` means the kind has no largest value.
    fn max_bytes(self) -> Option<Vec<u8>> {
        match self {
            Kind::Number => None,
            Kind::String => None,
            Kind::Date => Some(date_key(i64::MAX)),
            Kind::ObjectId => Some(vec![
                TAG_OBJECT_ID,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
                0xFFu8,
            ]),
            Kind::Boolean => Some(vec![TAG_BOOLEAN, 1]),
        }
    }

    /// The texts mongod renders for the kind's two ends, when the bound
    /// does not name a value (probed 9.0.9).
    pub fn sentinel_text(self) -> (&'static str, &'static str) {
        match self {
            Kind::Number => ("-inf", "inf"),
            Kind::String => ("\"\"", "{}"),
            Kind::Date => (
                "new Date(-9223372036854775808)",
                "new Date(9223372036854775807)",
            ),
            Kind::ObjectId => (
                "ObjectId('000000000000000000000000')",
                "ObjectId('ffffffffffffffffffffffff')",
            ),
            Kind::Boolean => ("false", "true"),
        }
    }

    /// Whether the kind's unbounded end is included in the interval.
    ///
    /// Every kind's end is included except the strings': mongod renders the
    /// end of the strings as `{}`, which closes the interval (probed
    /// 9.0.9: `{_id: {$gte: "a"}}` is `["a", {})`).
    pub fn unbounded_end_inclusive(self) -> bool {
        !matches!(self, Kind::String)
    }
}

/// The key bytes of a date: the tag and the millis, in the order the index
/// sorts them.
fn date_key(millis: i64) -> Vec<u8> {
    let mut out = vec![TAG_DATE];
    out.extend_from_slice(&((millis ^ i64::MIN) as u64).to_be_bytes());
    out
}

/// The kind of a value, when it is one a bound may name.
pub fn kind_of(v: &Bson) -> Option<Kind> {
    match v {
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => {
            Some(Kind::Number)
        }
        Bson::String(_) => Some(Kind::String),
        Bson::DateTime(_) => Some(Kind::Date),
        Bson::ObjectId(_) => Some(Kind::ObjectId),
        Bson::Boolean(_) => Some(Kind::Boolean),
        _ => None,
    }
}

/// One bound of a range: the value, and whether the bound includes it.
#[derive(Clone, Debug)]
pub struct IdBound {
    pub value: Bson,
    pub inclusive: bool,
}

/// A range over the `_id` index: the lower and the upper bound, and the
/// collator the index compares with when it has one.
#[derive(Clone, Debug)]
pub struct IdRange {
    pub lower: Option<IdBound>,
    pub upper: Option<IdBound>,
    /// The `_id_` index's collation. `None` is the simple byte order. Every
    /// comparison this module makes goes through it: which of two bounds is
    /// tighter, whether the range is empty, and the key bytes the walk reads.
    coll: Option<Arc<MongodCollator>>,
}

impl IdRange {
    /// One value's key in this range's order.
    fn key_of(&self, v: &Bson) -> Vec<u8> {
        match &self.coll {
            Some(c) => crate::collection::encoded_key_collated(v, Some(c)),
            None => encoded_key(v),
        }
    }
}

/// The range a `_id` predicate names, or `None` when the predicate is not a
/// range (an equality, an `$in`, a `$ne`).
///
/// Where two bounds name the same side, the tighter one wins, the greater
/// lower bound, the lesser upper bound, and the exclusive one when the
/// values are equal (probed 9.0.9: `{_id: {$gt: 5, $gte: 3}}` is bounded
/// by `(5, inf]`).
pub fn parse(ops: &Document) -> Option<IdRange> {
    parse_collated(ops, None)
}

/// The range a `_id` predicate names under an index collation, or `None`.
pub fn parse_collated(ops: &Document, coll: Option<&Arc<MongodCollator>>) -> Option<IdRange> {
    let mut lower: Option<IdBound> = None;
    let mut upper: Option<IdBound> = None;
    for (op, value) in ops.iter() {
        let (inclusive, is_lower) = match op.as_str() {
            "$gt" => (false, true),
            "$gte" => (true, true),
            "$lt" => (false, false),
            "$lte" => (true, false),
            _ => return None,
        };
        let kind = kind_of(value)?;
        let bound = IdBound {
            value: value.clone(),
            inclusive,
        };
        let slot = if is_lower { &mut lower } else { &mut upper };
        let previous = slot.take();
        *slot = Some(match previous {
            None => bound,
            Some(old) => {
                // Two bounds of different kinds cannot be compared: the
                // predicate is not a range the index can answer.
                if kind_of(&old.value) != Some(kind) {
                    return None;
                }
                let order = compare_kind(&old.value, &bound.value, coll);
                let tighter = if is_lower {
                    order == Ordering::Less
                } else {
                    order == Ordering::Greater
                };
                let exclusive_wins = order == Ordering::Equal && !bound.inclusive && old.inclusive;
                if tighter || exclusive_wins {
                    bound
                } else {
                    old
                }
            }
        });
    }
    if lower.is_none() && upper.is_none() {
        return None;
    }
    Some(IdRange {
        lower,
        upper,
        coll: coll.cloned(),
    })
}

/// Two values of one kind, in the order the index sorts them: the encoded
/// key bytes are the order (the encoding is order-preserving within a
/// kind).
fn compare_kind(a: &Bson, b: &Bson, coll: Option<&Arc<MongodCollator>>) -> Ordering {
    match coll {
        Some(c) => crate::collection::encoded_key_collated(a, Some(c))
            .cmp(&crate::collection::encoded_key_collated(b, Some(c))),
        None => encoded_key(a).cmp(&encoded_key(b)),
    }
}

/// Whether the range can hold no value at all.
///
/// Two bounds of different kinds hold nothing: a comparison is bracketed by
/// type, so no value is both greater than a number and less than a string
/// (probed 9.0.9: mongod reports no bounds for `{_id: {$gt: 5, $lt: "a"}}`).
/// A range whose bounds cross holds nothing either.
pub fn is_empty(range: &IdRange) -> bool {
    let kind = range
        .lower
        .as_ref()
        .or(range.upper.as_ref())
        .and_then(|b| kind_of(&b.value));
    let Some(kind) = kind else {
        return false;
    };
    let (lower, upper) = match (&range.lower, &range.upper) {
        (Some(l), Some(u)) => {
            if kind_of(&l.value) != kind_of(&u.value) {
                return true;
            }
            (Some(range.key_of(&l.value)), Some(range.key_of(&u.value)))
        }
        (Some(_), None) => (
            Some(range.key_of(&range.lower.as_ref().expect("lower").value)),
            kind.max_bytes(),
        ),
        (None, Some(_)) => (
            kind.min_bytes(),
            Some(range.key_of(&range.upper.as_ref().expect("upper").value)),
        ),
        (None, None) => (None, None),
    };
    let (Some(lower), Some(upper)) = (lower, upper) else {
        return false;
    };
    let lower_inclusive = range.lower.as_ref().map(|b| b.inclusive).unwrap_or(true);
    let upper_inclusive = range.upper.as_ref().map(|b| b.inclusive).unwrap_or(true);
    match lower.cmp(&upper) {
        Ordering::Greater => true,
        // The same value on both sides holds only when both include it.
        Ordering::Equal => !(lower_inclusive && upper_inclusive),
        Ordering::Less => false,
    }
}

/// The bounds mongod reports for the range, in the scan's order (probed
/// 9.0.9). An empty range has no bounds at all.
pub fn intervals(range: &IdRange) -> Vec<String> {
    if is_empty(range) {
        return Vec::new();
    }
    let Some(kind) = range
        .lower
        .as_ref()
        .or(range.upper.as_ref())
        .and_then(|b| kind_of(&b.value))
    else {
        return Vec::new();
    };
    let (min_text, max_text) = kind.sentinel_text();
    let (lower_text, lower_inclusive) = match &range.lower {
        Some(bound) => (render_value(&bound.value), bound.inclusive),
        None => (min_text.to_string(), true),
    };
    let (upper_text, upper_inclusive) = match &range.upper {
        Some(bound) => (render_value(&bound.value), bound.inclusive),
        None => (max_text.to_string(), kind.unbounded_end_inclusive()),
    };
    vec![format!(
        "{}{lower_text}, {upper_text}{}",
        if lower_inclusive { "[" } else { "(" },
        if upper_inclusive { "]" } else { ")" },
    )]
}

/// The key range the index walks: the lower and the upper key, each with
/// whether the bound includes it, and the tag the walk covers, a
/// comparison is bracketed by type, so the walk covers one type's keys.
#[derive(Clone, Debug, Default)]
pub struct KeyRange {
    /// The lowest key the walk reads, and whether the bound includes it.
    pub lower: Option<(Vec<u8>, bool)>,
    /// The highest key the walk reads, and whether the bound includes it.
    pub upper: Option<(Vec<u8>, bool)>,
    /// The key tag the walk covers: one kind's keys only.
    pub tag: Option<u8>,
}

/// The key range the index walks for this range.
pub fn key_bounds(range: &IdRange) -> KeyRange {
    let lower = range
        .lower
        .as_ref()
        .map(|bound| (range.key_of(&bound.value), bound.inclusive));
    let upper = range
        .upper
        .as_ref()
        .map(|bound| (range.key_of(&bound.value), bound.inclusive));
    let tag = range
        .lower
        .as_ref()
        .or(range.upper.as_ref())
        .and_then(|bound| kind_of(&bound.value))
        .map(|kind| kind.tag());
    KeyRange { lower, upper, tag }
}

/// A value as mongod renders it inside an index bound.
fn render_value(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("{s:?}"),
        Bson::Int32(n) => n.to_string(),
        Bson::Int64(n) => n.to_string(),
        Bson::Double(n) => n.to_string(),
        Bson::Decimal128(n) => n.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::DateTime(dt) => format!("new Date({})", dt.timestamp_millis()),
        Bson::ObjectId(oid) => format!("ObjectId('{}')", oid.to_hex()),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    fn range(filter: &Document) -> IdRange {
        parse(filter.get_document("_id").expect("the _id predicate")).expect("a range")
    }

    /// mongod's bounds for the ranges it can answer (probed 9.0.9).
    #[test]
    fn bounds_are_rendered_the_way_mongod_renders_them() {
        let cases: Vec<(Document, Vec<&str>)> = vec![
            (doc! { "_id": { "$gt": 5 } }, vec!["(5, inf]"]),
            (doc! { "_id": { "$gte": 5 } }, vec!["[5, inf]"]),
            (doc! { "_id": { "$lt": 5 } }, vec!["[-inf, 5)"]),
            (doc! { "_id": { "$lte": 5 } }, vec!["[-inf, 5]"]),
            (doc! { "_id": { "$gt": 3, "$lt": 8 } }, vec!["(3, 8)"]),
            (doc! { "_id": { "$gt": 3, "$lte": 8 } }, vec!["(3, 8]"]),
            (doc! { "_id": { "$gte": "a" } }, vec!["[\"a\", {})"]),
            (doc! { "_id": { "$gt": "a" } }, vec!["(\"a\", {})"]),
            (doc! { "_id": { "$lt": "a" } }, vec!["[\"\", \"a\")"]),
            (doc! { "_id": { "$lte": "a" } }, vec!["[\"\", \"a\"]"]),
            (
                doc! { "_id": { "$gt": "a", "$lt": "b" } },
                vec!["(\"a\", \"b\")"],
            ),
            (doc! { "_id": { "$gt": 2.5 } }, vec!["(2.5, inf]"]),
        ];
        for (filter, expected) in cases {
            let rendered = intervals(&range(&filter));
            assert_eq!(
                rendered,
                expected.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                "for {filter:?}"
            );
        }
    }

    /// A range that can hold no value has no bounds (probed 9.0.9).
    #[test]
    fn a_range_that_holds_nothing_has_no_bounds() {
        // Two kinds cannot meet: a comparison is bracketed by type.
        assert!(intervals(&range(&doc! { "_id": { "$gt": 5, "$lt": "a" } })).is_empty());
        // The bounds cross.
        assert!(intervals(&range(&doc! { "_id": { "$gt": 9, "$lt": 5 } })).is_empty());
        // The tighter bound wins, and the exclusive one wins a tie.
        assert_eq!(
            intervals(&range(&doc! { "_id": { "$gt": 5, "$gte": 3 } })),
            vec!["(5, inf]".to_string()]
        );
        assert_eq!(
            intervals(&range(&doc! { "_id": { "$gt": 3, "$gte": 3 } })),
            vec!["(3, inf]".to_string()]
        );
    }

    /// The walk covers one kind's keys: a comparison is bracketed by type.
    #[test]
    fn the_walk_is_bracketed_by_type() {
        let keys = key_bounds(&range(&doc! { "_id": { "$gt": 5 } }));
        assert_eq!(keys.tag, Some(TAG_NUMBER));
        let keys = key_bounds(&range(&doc! { "_id": { "$gt": "a" } }));
        assert_eq!(keys.tag, Some(TAG_STRING));
    }
}
