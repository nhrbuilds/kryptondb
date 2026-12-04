//! A filter document that names the same field twice.
//!
//! mongod's matcher does not collapse a repeated field name: the parser
//! builds a predicate for every element, so the predicates are ANDed. The
//! rule was measured against mongod 8.3.9 on a corpus of three documents
//! (`s` = 5, 7, 9), indexed and unindexed:
//!
//! ```text
//! {s: {$eq: 5}, s: {$ne: 100}}   →  [5]      (both predicates applied)
//! {s: {$ne: 100}, s: {$eq: 5}}   →  [5]      (order does not matter)
//! {s: {$eq: 5}, s: {$eq: 7}}    →  []       (both predicates applied)
//! {s: {$eq: undefined}, s: {$eq: 5}}
//!                                →  refuses  (the undefined predicate is parsed)
//! ```
//!
//! The BSON `Document` KryptonDB parses a command into is a map, so a
//! repeated field name collapses and only the LAST occurrence survives. That
//! is not a narrower filter — it is a WIDER one: the second predicate
//! replaces the first instead of joining it, so a query can match documents
//! its first half excludes.
//!
//! The fix runs where the bytes are still intact: a command body is read as
//! raw BSON, the repeated names are found in the bytes, and the filter is
//! rewritten into the explicit form mongod's own semantics describe —
//! `{$and: [{s: {$eq: 5}}, {s: {$ne: 100}}]}`. The rewritten filter is
//! equal in meaning to the original, and it is what the rest of the server
//! sees.
//!
//! **What is rewritten.** The `filter` element (`find`, `update`, `delete`)
//! and the `query` element (`count`, `distinct`, `findAndModify`) of a
//! command body, at their own top level.
//!
//! **What is not.** A repeated field name NESTED inside a field's predicate
//! (`{s: {a: 1, a: 2}}`) is a different shape — mongod ANDs the nested
//! predicates too, but the AND of two predicates on one path is not
//! expressible in the query language (a field document may not hold
//! `$and`), so that shape stays a known gap. The same goes for a filter
//! that is not a top-level element of the command: an aggregation's
//! `$match` stage, and the `filter` inside an `explain` command's inner
//! command document.

use crate::raw::{self, Element, RawIter};
use std::collections::HashSet;

/// How many field names are compared without a heap allocation. A filter
/// with more fields than this spills into a set.
const INLINE_NAMES: usize = 32;

/// Does this document name the same field more than once?
///
/// The names are compared as bytes: a validated document's names are UTF-8,
/// and two names that differ are two names. The common case — a handful of
/// fields — allocates nothing.
pub fn has_duplicate_keys(doc: &[u8]) -> bool {
    let mut inline: [Option<&[u8]>; INLINE_NAMES] = [None; INLINE_NAMES];
    let mut count = 0usize;
    let mut spill: Option<HashSet<&[u8]>> = None;
    for el in RawIter::new(doc) {
        let name = el.name().as_bytes();
        if count < INLINE_NAMES {
            if inline[..count].contains(&Some(name)) {
                return true;
            }
            inline[count] = Some(name);
            count += 1;
            continue;
        }
        // Past the inline window the names move into a set, seeded with the
        // names already seen, so a repeat of an early name is still caught.
        let set = spill.get_or_insert_with(|| {
            let mut set: HashSet<&[u8]> = HashSet::with_capacity(count * 2);
            for seen in inline.iter().flatten() {
                set.insert(*seen);
            }
            set
        });
        if !set.insert(name) {
            return true;
        }
    }
    false
}

/// Rewrite a document that names the same field twice into the explicit
/// `$and` form.
///
/// Only the REPEATED names move: an element whose name appears once stays
/// at the top level, so a unique field keeps its place (an index can still
/// answer it) and a top-level operator (`$comment`, `$text`, `$expr`) stays
/// a top-level operator, where mongod accepts it. EVERY repeated name
/// folds into ONE `$and` element — a second `$and` element would collapse
/// in the map the command is parsed into, dropping the first name's
/// clauses — and the `$and` holds one clause per occurrence, grouped by
/// name, in the order the names first appeared.
///
/// ```text
/// {a: 1, s: {$eq: 5}, s: {$ne: 100}, $comment: "x"}
///   →  {a: 1, $and: [{s: {$eq: 5}}, {s: {$ne: 100}}], $comment: "x"}
///
/// {s: 1, s: 2, a: 1, a: 2}
///   →  {$and: [{s: 1}, {s: 2}, {a: 1}, {a: 2}]}
/// ```
///
/// `None` when the document names every field once — the common case, and
/// the one that must not cost anything.
pub fn rewrite_as_and(doc: &[u8]) -> Option<Vec<u8>> {
    let elements: Vec<Element<'_>> = RawIter::new(doc).collect();
    if !has_duplicate_keys(doc) {
        return None;
    }

    // The names that appear more than once, in the order they first appear.
    let mut repeated: Vec<&[u8]> = Vec::new();
    for el in &elements {
        let name = el.name().as_bytes();
        let seen = elements
            .iter()
            .filter(|other| other.name().as_bytes() == name)
            .count();
        if seen > 1 && !repeated.contains(&name) {
            repeated.push(name);
        }
    }

    // The clauses of every repeated name, in one array: one clause per
    // occurrence, grouped by name.
    let mut clauses: Vec<Vec<u8>> = Vec::new();
    for name in &repeated {
        for other in elements.iter().filter(|o| o.name().as_bytes() == *name) {
            let mut clause = Vec::with_capacity(other.raw_value().len() + other.name().len() + 16);
            let total = (4 + 1 + other.name().len() + 1 + other.raw_value().len() + 1) as i32;
            clause.extend_from_slice(&total.to_le_bytes());
            clause.push(other.ty());
            clause.extend_from_slice(other.name().as_bytes());
            clause.push(0);
            clause.extend_from_slice(other.raw_value());
            clause.push(0);
            clauses.push(clause);
        }
    }

    // The clauses as an array: an array is a document whose keys are the
    // element indexes.
    let mut array_body: Vec<u8> = Vec::new();
    for (i, clause) in clauses.iter().enumerate() {
        let key = i.to_string();
        array_body.push(0x03); // document
        array_body.extend_from_slice(key.as_bytes());
        array_body.push(0);
        array_body.extend_from_slice(clause);
    }
    let array_len = (4 + array_body.len() + 1) as i32;
    let mut array = Vec::with_capacity(array_body.len() + 4);
    array.extend_from_slice(&array_len.to_le_bytes());
    array.extend_from_slice(&array_body);
    array.push(0);

    // The rewritten document: every element that named a field once, as it
    // is, plus the one `$and` the repeated names fold into, in the place the
    // first repeated element sat.
    let mut body: Vec<u8> = Vec::new();
    let mut and_written = false;
    for el in &elements {
        let name = el.name().as_bytes();
        if !repeated.contains(&name) {
            // A name that appears once: the element stays as it is.
            body.push(el.ty());
            body.extend_from_slice(el.name().as_bytes());
            body.push(0);
            body.extend_from_slice(el.raw_value());
            continue;
        }
        if and_written {
            // The second and later occurrences fold into the first one's
            // `$and`.
            continue;
        }
        and_written = true;
        body.push(0x04); // array
        body.extend_from_slice(b"$and");
        body.push(0);
        body.extend_from_slice(&array);
    }

    let total = (4 + body.len() + 1) as i32;
    let mut out = Vec::with_capacity(body.len() + 5);
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&body);
    out.push(0);
    Some(out)
}

/// Rewrite a command body's filter when the filter names a field twice.
///
/// The command body's bytes are copied and only the filter's element
/// changes, the way mongod's mutable BSON rewrites the one element that
/// changed. `None` when there is no filter, when the filter is not a
/// document, or when the filter names every field once.
pub fn normalize_filter_keys(cmd: &[u8], name: &str) -> Option<Vec<u8>> {
    let filter = raw::find_element(cmd, name)?;
    if filter.ty() != 0x03 {
        return None;
    }
    let filter_bytes = filter.as_doc_bytes()?;
    let rewritten = rewrite_as_and(filter_bytes)?;
    let mut element = Vec::with_capacity(rewritten.len() + name.len() + 4);
    element.push(0x03); // document
    element.extend_from_slice(name.as_bytes());
    element.push(0);
    element.extend_from_slice(&rewritten);
    raw::patch_top_level(cmd, name, &element)
}

/// Rewrite every filter the command body carries, in the order the names
/// are given.
///
/// The command body is walked ONCE: the carriers are collected in that walk
/// and each one's filter is checked for a repeated field name afterwards.
/// The walk is over a handful of elements, and it is the only work this
/// adds to the parse of an ordinary command.
///
/// `None` when no filter needed rewriting — the case every ordinary query
/// takes.
pub fn normalize_command_filters(cmd: &[u8], names: &[&str]) -> Option<Vec<u8>> {
    // The carriers sit in fixed slots — there are two of them — so an
    // ordinary command allocates nothing on this path.
    const SLOTS: usize = 4;
    let mut carriers: [Option<Element<'_>>; SLOTS] = [None; SLOTS];
    for el in RawIter::new(cmd) {
        let name = el.name().as_bytes();
        for (slot, candidate) in names.iter().enumerate().take(SLOTS) {
            if name == candidate.as_bytes() {
                carriers[slot] = Some(el);
            }
        }
    }
    let mut out: Option<Vec<u8>> = None;
    for carrier in carriers.iter().flatten() {
        let el = *carrier;
        if el.ty() != 0x03 {
            continue;
        }
        let Some(filter_bytes) = el.as_doc_bytes() else {
            continue;
        };
        let Some(rewritten) = rewrite_as_and(filter_bytes) else {
            continue;
        };
        let name = el.name();
        let mut element = Vec::with_capacity(rewritten.len() + name.len() + 4);
        element.push(0x03); // document
        element.extend_from_slice(name.as_bytes());
        element.push(0);
        element.extend_from_slice(&rewritten);
        let bytes = match &out {
            Some(bytes) => bytes.as_slice(),
            None => cmd,
        };
        out = raw::patch_top_level(bytes, name, &element);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document's bytes: a length prefix, the elements, a terminator.
    fn doc(elements: &[(&str, u8, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, ty, value) in elements {
            body.push(*ty);
            body.extend_from_slice(name.as_bytes());
            body.push(0);
            body.extend_from_slice(value);
        }
        let total = (4 + body.len() + 1) as i32;
        let mut out = Vec::with_capacity(body.len() + 5);
        out.extend_from_slice(&total.to_le_bytes());
        out.extend_from_slice(&body);
        out.push(0);
        out
    }

    fn int32(v: i32) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    #[test]
    fn a_document_that_names_a_field_once_is_left_alone() {
        let d = doc(&[("s", 0x10, &int32(5))]);
        assert!(!has_duplicate_keys(&d));
        assert!(rewrite_as_and(&d).is_none());
    }

    #[test]
    fn a_document_that_names_a_field_twice_is_rewritten() {
        let d = doc(&[("s", 0x10, &int32(5)), ("s", 0x10, &int32(7))]);
        assert!(has_duplicate_keys(&d));
        let rewritten = rewrite_as_and(&d).expect("rewritten");
        // The rewrite is {$and: [{s: 5}, {s: 7}]}, one clause per element.
        let text = String::from_utf8_lossy(&rewritten);
        assert!(text.contains("$and"), "{text}");
        let parsed = crate::raw::materialize_document(&rewritten).expect("parses");
        let clauses = parsed.get_array("$and").expect("$and is an array");
        assert_eq!(clauses.len(), 2);
        assert_eq!(clauses[0].as_document().unwrap().get("s"), Some(&5.into()));
        assert_eq!(clauses[1].as_document().unwrap().get("s"), Some(&7.into()));
    }

    #[test]
    fn only_the_repeated_names_move_into_the_and() {
        // A unique field and a top-level operator stay at the top level.
        let d = doc(&[
            ("a", 0x10, &int32(1)),
            ("s", 0x10, &int32(5)),
            ("s", 0x10, &int32(7)),
            ("$comment", 0x02, &[2, 0, 0, 0, b'x', 0]),
        ]);
        let rewritten = rewrite_as_and(&d).expect("rewritten");
        let parsed = crate::raw::materialize_document(&rewritten).expect("parses");
        assert_eq!(parsed.get("a"), Some(&1.into()));
        assert_eq!(parsed.get("$comment").and_then(|v| v.as_str()), Some("x"));
        let clauses = parsed.get_array("$and").expect("$and is an array");
        assert_eq!(clauses.len(), 2);
        assert_eq!(clauses[0].as_document().unwrap().get("s"), Some(&5.into()));
        assert_eq!(clauses[1].as_document().unwrap().get("s"), Some(&7.into()));
    }

    #[test]
    fn two_repeated_names_fold_into_one_and() {
        // The differential sweep's filters carry at most two conjuncts, so
        // only this test can hold the shape where TWO names repeat: a
        // second `$and` element would collapse in the map the command is
        // parsed into, dropping the first name's clauses.
        let d = doc(&[
            ("s", 0x10, &int32(1)),
            ("s", 0x10, &int32(2)),
            ("a", 0x10, &int32(3)),
            ("a", 0x10, &int32(4)),
        ]);
        let rewritten = rewrite_as_and(&d).expect("rewritten");
        let parsed = crate::raw::materialize_document(&rewritten).expect("parses");
        let clauses = parsed.get_array("$and").expect("$and is an array");
        assert_eq!(clauses.len(), 4, "every predicate is kept: {parsed:?}");
        let names: Vec<String> = clauses
            .iter()
            .map(|c| {
                let d = c.as_document().expect("clause");
                d.keys().next().expect("a name").clone()
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "s".to_string(),
                "s".to_string(),
                "a".to_string(),
                "a".to_string()
            ]
        );
        assert_eq!(parsed.get_array("$and").unwrap().len(), 4);
        // Exactly one `$and`: a second one would collapse.
        let text = String::from_utf8_lossy(&rewritten);
        assert_eq!(text.matches("$and").count(), 1, "{text}");
    }

    #[test]
    fn a_document_with_more_fields_than_the_inline_window_still_reports_a_repeat() {
        let elements: Vec<(String, u8, Vec<u8>)> = (0..INLINE_NAMES + 4)
            .map(|i| (format!("f{i}"), 0x10, int32(i as i32)))
            .collect();
        let borrowed: Vec<(&str, u8, &[u8])> = elements
            .iter()
            .map(|(n, t, v)| (n.as_str(), *t, v.as_slice()))
            .collect();
        let mut with_repeat = borrowed.clone();
        let repeat = int32(1);
        with_repeat.push(("f0", 0x10, &repeat));
        assert!(has_duplicate_keys(&doc(&with_repeat)));
        assert!(!has_duplicate_keys(&doc(&borrowed)));
    }

    #[test]
    fn a_command_body_keeps_the_rest_of_its_bytes() {
        let cmd = doc(&[
            ("find", 0x02, &[2, 0, 0, 0, b'c', 0]),
            (
                "filter",
                0x03,
                &doc(&[("s", 0x10, &int32(5)), ("s", 0x10, &int32(7))]),
            ),
        ]);
        let patched = normalize_filter_keys(&cmd, "filter").expect("patched");
        let parsed = crate::raw::materialize_document(&patched).expect("parses");
        assert!(parsed.get("find").is_some(), "the other elements survive");
        let filter = parsed.get_document("filter").expect("filter");
        assert!(filter.contains_key("$and"));
    }

    #[test]
    fn both_filter_carriers_are_rewritten() {
        let cmd = doc(&[
            ("count", 0x02, &[2, 0, 0, 0, b'c', 0]),
            (
                "query",
                0x03,
                &doc(&[("s", 0x10, &int32(5)), ("s", 0x10, &int32(7))]),
            ),
        ]);
        let patched = normalize_command_filters(&cmd, &["filter", "query"]).expect("patched");
        let parsed = crate::raw::materialize_document(&patched).expect("parses");
        let query = parsed.get_document("query").expect("query");
        assert!(query.contains_key("$and"));
        assert!(parsed.get("count").is_some());
    }
}
