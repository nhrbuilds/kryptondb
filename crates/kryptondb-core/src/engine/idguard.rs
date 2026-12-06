//! The immutable `_id`: mongod's rules for a write that touches the
//! primary key.
//!
//! mongod lets a write touch the `_id` only when it leaves the stored
//! value as it was, and it refuses every other write with a message that
//! names the path it refused (probed on 8.3.9 and 9.0.8, 147 cases, the
//! script `scripts/perf-campaign/probe_immutable_id.py`):
//!
//!  * an operator update compares the value it writes with the stored
//!    `_id` EXACTLY -- the types count, and the documents inside compare
//!    in their order -- and refuses with "Performing an update on the
//!    path '...' would modify the immutable field '_id'";
//!  * a replacement and a pipeline compare the two `_id` values the way
//!    mongod compares two keys -- the numbers compare across their types
//!    -- and refuse with "After applying the update, the (immutable)
//!    field '_id' was found to have been altered to _id: ...";
//!  * an `_id` that is an array is never stored: code 53,
//!    "The '_id' value cannot be of type array";
//!  * a path that cannot traverse the `_id` is refused before the write
//!    runs: code 28, "Cannot create field '...' in element {...}".
//!
//! The rules are per document, not per statement: the value that is
//! stored decides whether a write is allowed, so the check runs where
//! the document is known.

use std::collections::HashMap;

use bson::{Bson, Document};

use crate::collection::render_mongod_value;
use crate::document::{bson_equal_exact_ordered, bson_equal_ordered, bson_equal_unordered};

/// mongod's refusal of a write that touches the primary key: its error
/// code and its message. The message is BARE: the plan executor that
/// ran the write names itself in front of it (the wire layer adds that
/// prefix).
#[derive(Debug, Clone)]
pub struct IdRefusal {
    /// mongod's error code: 66 (`ImmutableField`), 53 (`InvalidIdField`),
    /// 28 (`PathNotViable`).
    pub code: i32,
    /// mongod's message.
    pub message: String,
}

impl From<IdRefusal> for super::EngineError {
    fn from(refusal: IdRefusal) -> Self {
        super::EngineError::IdRefused {
            code: refusal.code,
            message: refusal.message,
        }
    }
}

/// True for a field path rooted at `_id`, including the dotted
/// descendants such as `_id.sub`.
fn id_rooted(path: &str) -> bool {
    path == "_id" || path.starts_with("_id.")
}

/// mongod's refusal of a write that CHANGES the stored `_id`.
fn performing(path: &str) -> IdRefusal {
    IdRefusal {
        code: 66,
        message: format!(
            "Performing an update on the path '{path}' would modify the immutable field '_id'"
        ),
    }
}

/// mongod's refusal of a write that CREATES a field inside the `_id`:
/// the message names the container that gained the field and its new
/// value.
fn updating(parent_path: &str, parent_value: Option<&Bson>) -> IdRefusal {
    let name = parent_path.rsplit('.').next().unwrap_or(parent_path);
    let rendered = parent_value.map(render_mongod_value).unwrap_or_default();
    IdRefusal {
        code: 66,
        message: format!(
            "Updating the path '{parent_path}' to {name}: {rendered} would modify the immutable field '_id'"
        ),
    }
}

/// mongod's refusal of an `_id` that is an array: an array is never a
/// valid key.
pub fn array_id() -> IdRefusal {
    IdRefusal {
        code: 53,
        message: "The '_id' value cannot be of type array".into(),
    }
}

/// One write of an update that touches the `_id`: the operator, the path
/// it writes and its argument.
pub type IdWrite<'a> = (&'a str, String, &'a Bson);

/// The writes of an update that touch the `_id`, in the order mongod
/// applies them: the operators in the order the update lists them, the
/// paths of an operator in the order it lists them.
///
/// A `$rename` appears once, with its SOURCE as the path and its TARGET
/// as the argument: either end may be the `_id`.
///
/// The list is collected ONCE per statement: it does not depend on the
/// document, and the update path runs it for every document it touches.
pub fn writes(update: &Document) -> Vec<IdWrite<'_>> {
    let mut out: Vec<IdWrite<'_>> = Vec::new();
    for (op, spec) in update {
        if !op.starts_with('$') {
            continue;
        }
        let Some(inner) = spec.as_document() else {
            continue;
        };
        // `$setOnInsert` is inert on a matched document.
        if op == "$setOnInsert" {
            continue;
        }
        for (path, arg) in inner {
            if op == "$rename" {
                let target = arg.as_str().unwrap_or("");
                if id_rooted(path) || id_rooted(target) {
                    out.push((op.as_str(), path.clone(), arg));
                }
                continue;
            }
            if id_rooted(path) {
                out.push((op.as_str(), path.clone(), arg));
            }
        }
    }
    out
}

/// The element a path cannot traverse: the deepest element of the `_id`
/// that is not a document, with the field it carries. A path that runs
/// into a field that is not there is CREATED, not refused.
fn traverse_failure(id: &Bson, path: &str) -> Option<(String, Bson)> {
    let leaf = path.strip_prefix("_id.")?;
    let mut cur = id;
    let mut name = "_id".to_string();
    for seg in leaf.split('.') {
        match cur {
            Bson::Document(d) => {
                let next = d.get(seg)?;
                name = seg.to_string();
                cur = next;
            }
            _ => return Some((name, cur.clone())),
        }
    }
    None
}

/// mongod's refusal of a path that cannot create a field inside the
/// `_id` (code 28, `PathNotViable`).
fn create_refused(path: &str, element: (String, Bson)) -> IdRefusal {
    let (name, value) = element;
    let leaf = path.rsplit('.').next().unwrap_or(path);
    IdRefusal {
        code: 28,
        message: format!(
            "Cannot create field '{leaf}' in element {{{name}: {}}}",
            render_mongod_value(&value)
        ),
    }
}

/// mongod's refusal of a path that cannot be traversed at all (code 28,
/// `PathNotViable`).
fn traverse_refused(path: &str, element: (String, Bson)) -> IdRefusal {
    let (name, value) = element;
    let head = path.split('.').next().unwrap_or(path);
    IdRefusal {
        code: 28,
        message: format!(
            "cannot use the part ({head} of {path}) to traverse the element ({{{name}: {}}})",
            render_mongod_value(&value)
        ),
    }
}

/// The path check, before the update is applied: a write that cannot
/// traverse the `_id` is refused before it changes anything (probed
/// 8.3.9 and 9.0.8: `$set: {"_id.b": 1}` over a scalar `_id` answers
/// 28, "Cannot create field 'b' in element {_id: 1}").
pub fn check_id_paths(doc: &Document, writes: &[IdWrite<'_>]) -> Result<(), IdRefusal> {
    if writes.is_empty() {
        return Ok(());
    }
    let Some(stored_id) = doc.get("_id") else {
        return Ok(());
    };
    for (op, path, arg) in writes.iter() {
        if *op == "$rename" {
            let target = arg.as_str().unwrap_or("");
            // The SOURCE is inside the `_id`: the path cannot be walked.
            if id_rooted(&path) {
                if let Some(element) = traverse_failure(stored_id, &path) {
                    return Err(traverse_refused(&path, element));
                }
            }
            // The TARGET is inside the `_id`: a field is created there.
            if id_rooted(target) {
                if let Some(element) = traverse_failure(stored_id, target) {
                    return Err(create_refused(target, element));
                }
            }
            continue;
        }
        if !id_rooted(&path) {
            continue;
        }
        let Some(element) = traverse_failure(stored_id, &path) else {
            continue;
        };
        // `$unset` removes a field; it never creates one.
        if *op == "$unset" {
            continue;
        }
        return Err(create_refused(&path, element));
    }
    Ok(())
}

/// The value comparison of the operator path: the types count and the
/// documents compare in their order (probed 8.3.9 and 9.0.8: a `$set`
/// of the value the field already holds answers nModified 0, and a
/// `$set` of an int 1 over a stored long 1 is refused).
fn same_value(a: &Bson, b: &Bson) -> bool {
    bson_equal_exact_ordered(a, b)
}

/// The update applied to a COPY of the document, so one write can be
/// looked at on its own: the path that changed the `_id` is the one
/// mongod names.
fn probe_apply(doc: &Document, op: &str, path: &str, arg: &Bson) -> Option<Document> {
    let mut probe = doc.clone();
    let mut spec = Document::new();
    spec.insert(path.to_string(), arg.clone());
    let mut mini = Document::new();
    mini.insert(op.to_string(), spec);
    let matched: HashMap<String, usize> = HashMap::new();
    let filters = Document::new();
    match super::apply_update_doc(&mut probe, None, &mini, &matched, &filters) {
        Ok(()) => Some(probe),
        // The write itself is refused (a type error); that refusal is
        // the one mongod reports.
        Err(_) => None,
    }
}

/// The write that changed the `_id`, and the document it produced.
fn offending_write(
    doc: &Document,
    before: &Bson,
    op: &str,
    path: &str,
    arg: &Bson,
) -> Option<(String, Option<Document>)> {
    if op == "$rename" {
        let target = arg.as_str().unwrap_or("");
        // A rename onto the `_id` is refused as soon as its source is
        // there, even when the value it carries is the value that is
        // already stored (probed 8.3.9 and 9.0.8).
        let (offender, exists) = if id_rooted(target) {
            (
                target.to_string(),
                crate::document::get_nested(doc, path).is_some(),
            )
        } else if id_rooted(path) {
            (
                path.to_string(),
                crate::document::get_nested(doc, path).is_some(),
            )
        } else {
            return None;
        };
        if !exists {
            return None;
        }
        let probe = probe_apply(doc, op, path, arg);
        return Some((offender, probe));
    }
    let probe = probe_apply(doc, op, path, arg)?;
    let changed = match probe.get("_id") {
        None => true,
        Some(after) => !same_value(before, after),
    };
    if !changed {
        return None;
    }
    Some((path.to_string(), Some(probe)))
}

/// The path of the container a path writes into: `_id.b` writes into
/// `_id`, `_id.a.c` into `_id.a`.
fn parent_path(path: &str) -> String {
    match path.rfind('.') {
        Some(cut) => path[..cut].to_string(),
        None => path.to_string(),
    }
}

/// The immutability check of the operator path, after the update ran.
///
/// The write that changed the `_id` is the one mongod names: the path
/// of the field it wrote, or the container that gained a field (probed
/// 8.3.9 and 9.0.8: `$set: {"_id.b": 1}` over `{_id: {a: 1}}` answers
/// "Updating the path '_id' to _id: { a: 1, b: 1 } would modify the
/// immutable field '_id'").
pub fn check_id_unchanged(
    doc: &Document,
    updated: &Document,
    writes: &[IdWrite<'_>],
) -> Result<(), IdRefusal> {
    if writes.is_empty() {
        return Ok(());
    }
    let Some(before) = doc.get("_id") else {
        return Ok(());
    };
    // The rename rules come first: a rename ONTO the `_id` is refused as
    // soon as its source is there, even when the value it carries is the
    // value that is already stored (probed 8.3.9 and 9.0.8).
    for (op, path, arg) in writes.iter() {
        if *op != "$rename" {
            continue;
        }
        let target = arg.as_str().unwrap_or("");
        if !id_rooted(target) {
            continue;
        }
        if crate::document::get_nested(doc, &path).is_none() {
            // The source is not there: the rename changes nothing.
            continue;
        }
        let probe = probe_apply(doc, op, &path, arg);
        let offender = target.to_string();
        if crate::document::get_nested(doc, &offender).is_some() {
            return Err(performing(&offender));
        }
        let parent = parent_path(&offender);
        let value = probe.and_then(|p| crate::document::get_nested(&p, &parent).cloned());
        return Err(updating(&parent, value.as_ref()));
    }
    let Some(after) = updated.get("_id") else {
        // The write REMOVED the `_id`.
        return Err(performing("_id"));
    };
    if same_value(before, after) {
        return Ok(());
    }
    for (op, path, arg) in writes.iter() {
        let Some((offender, probe)) = offending_write(doc, before, op, path, arg) else {
            continue;
        };
        // The field the write named was already there: the path is the
        // one mongod names.
        if crate::document::get_nested(doc, &offender).is_some() {
            return Err(performing(&offender));
        }
        // The write CREATED the field: mongod names the container that
        // gained it and its new value.
        let parent = parent_path(&offender);
        let value = probe.and_then(|p| crate::document::get_nested(&p, &parent).cloned());
        return Err(updating(&parent, value.as_ref()));
    }
    Err(performing("_id"))
}

/// The `_id` a REPLACEMENT document stores, or mongod's refusal.
///
/// A replacement is compared with the stored `_id` the way mongod
/// compares two keys: the numbers compare across their types (a long 1
/// is the same key as an int 1) and the documents compare in their
/// order (probed 8.3.9 and 9.0.8: a replacement whose `_id` is
/// `{b: 2, a: 1}` over a stored `{a: 1, b: 2}` is refused). The value
/// the replacement carries is the one that is stored.
pub fn check_replacement(
    stored_id: Option<&Bson>,
    replacement: &Document,
) -> Result<Option<Bson>, IdRefusal> {
    let Some(new_id) = replacement.get("_id") else {
        // No `_id` in the replacement: the stored one is kept.
        return Ok(stored_id.cloned());
    };
    if matches!(new_id, Bson::Array(_)) {
        return Err(array_id());
    }
    let Some(stored) = stored_id else {
        return Ok(Some(new_id.clone()));
    };
    if !bson_equal_ordered(new_id, stored) {
        return Err(after_applied(new_id));
    }
    Ok(Some(new_id.clone()))
}

/// mongod's refusal of a `_id` that was altered, in the shape the
/// replacement and pipeline paths use.
fn after_applied(new_id: &Bson) -> IdRefusal {
    IdRefusal {
        code: 66,
        message: format!(
            "After applying the update, the (immutable) field '_id' was found to have been altered to _id: {}",
            render_mongod_value(new_id)
        ),
    }
}

/// The immutability check of the PIPELINE path.
///
/// A pipeline is compared with the stored `_id` the way mongod compares
/// the output of an update with the document it started from: the
/// numbers compare across their types and the documents compare
/// WITHOUT their order (probed 8.3.9 and 9.0.8: a pipeline that only
/// reorders the fields of the `_id` changes nothing).
pub fn check_pipeline(before: Option<&Bson>, after: Option<&Bson>) -> Result<(), IdRefusal> {
    let Some(before) = before else {
        return Ok(());
    };
    let Some(after) = after else {
        // The pipeline dropped the `_id`: mongod puts the original back.
        return Ok(());
    };
    if matches!(after, Bson::Array(_)) {
        return Err(array_id());
    }
    if !bson_equal_unordered(before, after) {
        return Err(after_applied(after));
    }
    Ok(())
}

/// The immutability check of the UPSERT path, for an operator update.
///
/// The value the update writes is compared with the filter's `_id`
/// EXACTLY (probed 8.3.9 and 9.0.8: a filter `{_id: 1}` with a
/// `$set: {_id: 1.0}` is refused, and a filter `{_id: 1}` with a
/// `$set: {_id: 1}` is not).
pub fn check_upsert_exact(filter_id: Option<&Bson>, final_id: &Bson) -> Result<(), IdRefusal> {
    if matches!(final_id, Bson::Array(_)) {
        return Err(array_id());
    }
    let Some(filter_id) = filter_id else {
        return Ok(());
    };
    if bson_equal_exact_ordered(filter_id, final_id) {
        return Ok(());
    }
    Err(performing("_id"))
}

/// The immutability check of the UPSERT path, for a replacement or a
/// pipeline: the two `_id` values are compared the way mongod compares
/// two keys.
pub fn check_upsert_value(
    filter_id: Option<&Bson>,
    final_id: &Bson,
    unordered: bool,
) -> Result<(), IdRefusal> {
    if matches!(final_id, Bson::Array(_)) {
        return Err(array_id());
    }
    let Some(filter_id) = filter_id else {
        return Ok(());
    };
    let equal = if unordered {
        bson_equal_unordered(filter_id, final_id)
    } else {
        bson_equal_ordered(filter_id, final_id)
    };
    if equal {
        return Ok(());
    }
    Err(after_applied(final_id))
}
