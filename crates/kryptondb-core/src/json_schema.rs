//! `$jsonSchema`, mongod's schema-validation keyword evaluator.
//!
//! Implements the keywords mongod supports (bsonType/type, required,
//! properties/patternProperties/additionalProperties, items/
//! additionalItems, minimum/maximum/exclusiveMinimum/exclusiveMaximum,
//! multipleOf, minLength/maxLength/pattern, minItems/maxItems/uniqueItems,
//! enum, allOf/anyOf/oneOf/not, dependencies). `validate` returns a
//! human-readable failure path; the caller wraps it in mongod's
//! DocumentValidationFailure error.

use crate::document::{as_f64, bson_equal};
use bson::{doc, Bson, Document};

/// Validate `value` against a schema document. `Ok(())` = valid.
pub fn validate(schema: &Document, value: &Bson) -> Result<(), String> {
    validate_at(schema, value, "$")
}

fn validate_at(schema: &Document, value: &Bson, path: &str) -> Result<(), String> {
    // bsonType / type
    if let Some(bt) = schema.get("bsonType").or_else(|| schema.get("type")) {
        let names: Vec<String> = match bt {
            Bson::String(s) => vec![s.clone()],
            Bson::Array(a) => a
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect(),
            _ => {
                return Err(format!(
                    "$jsonSchema has an invalid bsonType or type value at {}",
                    path
                ))
            }
        };
        let ok = names.iter().any(|n| type_matches(n, value));
        if !ok {
            let found = type_name_of(value);
            return Err(format!(
                "{} has type {} but expected one of [{}]",
                path,
                found,
                names.join(", ")
            ));
        }
    }

    // enum
    if let Some(Bson::Array(allowed)) = schema.get("enum") {
        if !allowed.iter().any(|v| bson_equal(v, value)) {
            return Err(format!("{} is not one of the allowed enum values", path));
        }
    }

    // numeric bounds, mongod's $jsonSchema follows draft-04: minimum and
    // maximum bound inclusively unless the boolean modifier
    // exclusiveMinimum/exclusiveMaximum is true.
    if let Some(min) = numeric_keyword(schema.get("minimum"), value) {
        let v = value_num(value);
        let exclusive = matches!(schema.get("exclusiveMinimum"), Some(Bson::Boolean(true)));
        if (exclusive && v <= min) || (!exclusive && v < min) {
            return Err(format!("{} is less than the required minimum", path));
        }
    }
    if let Some(max) = numeric_keyword(schema.get("maximum"), value) {
        let v = value_num(value);
        let exclusive = matches!(schema.get("exclusiveMaximum"), Some(Bson::Boolean(true)));
        if (exclusive && v >= max) || (!exclusive && v > max) {
            return Err(format!("{} is greater than the required maximum", path));
        }
    }
    if let Some(mult) = numeric_keyword(schema.get("multipleOf"), value) {
        if mult > 0.0 {
            let v = value_num(value);
            if v.is_finite() && mult.is_finite() && (v / mult).fract().abs() > 1e-9 {
                return Err(format!("{} is not a multiple of the required factor", path));
            }
        }
    }

    // string bounds
    if let Bson::String(s) = value {
        if let Some(n) = int_keyword(schema.get("minLength")) {
            if (s.chars().count() as i64) < n {
                return Err(format!(
                    "{} is shorter than the required minimum length",
                    path
                ));
            }
        }
        if let Some(n) = int_keyword(schema.get("maxLength")) {
            if (s.chars().count() as i64) > n {
                return Err(format!(
                    "{} is longer than the required maximum length",
                    path
                ));
            }
        }
        // mongod accepts the pattern as a plain string (the extended-JSON
        // form drivers send) or a BSON RegularExpression.
        let pattern = match schema.get("pattern") {
            Some(Bson::String(p)) => Some((p.clone(), String::new())),
            Some(Bson::RegularExpression(r)) => Some((r.pattern.clone(), r.options.clone())),
            _ => None,
        };
        if let Some((p, opts)) = pattern {
            let built = crate::document::compile_query_regex(&p, &opts)
                .map_err(|e| format!("$jsonSchema has an invalid pattern: {}", e))?;
            if !built.is_match(s).unwrap_or(false) {
                return Err(format!("{} does not match the required pattern", path));
            }
        }
    }

    // array keywords
    if let Bson::Array(items) = value {
        if let Some(n) = int_keyword(schema.get("minItems")) {
            if (items.len() as i64) < n {
                return Err(format!(
                    "{} has fewer items than the required minimum",
                    path
                ));
            }
        }
        if let Some(n) = int_keyword(schema.get("maxItems")) {
            if (items.len() as i64) > n {
                return Err(format!("{} has more items than the required maximum", path));
            }
        }
        if matches!(schema.get("uniqueItems"), Some(Bson::Boolean(true))) {
            for (i, a) in items.iter().enumerate() {
                for b in items.iter().skip(i + 1) {
                    if bson_equal(a, b) {
                        return Err(format!("{} has duplicate items", path));
                    }
                }
            }
        }
        match schema.get("items") {
            Some(Bson::Document(item_schema)) => {
                for (i, item) in items.iter().enumerate() {
                    validate_at(item_schema, item, &format!("{}[{}]", path, i))?;
                }
            }
            Some(Bson::Array(pos_schemas)) => {
                for (i, item) in items.iter().enumerate() {
                    if let Some(s) = pos_schemas.get(i).and_then(|v| v.as_document()) {
                        validate_at(s, item, &format!("{}[{}]", path, i))?;
                    } else if let Some(extra) = schema.get("additionalItems") {
                        apply_additional(extra, item, &format!("{}[{}]", path, i))?;
                    }
                }
            }
            _ => {}
        }
    }

    // object keywords
    if let Bson::Document(doc) = value {
        if let Some(Bson::Array(required)) = schema.get("required") {
            for f in required {
                if let Some(name) = f.as_str() {
                    if !doc.contains_key(name) {
                        return Err(format!("{} is missing a required field '{}'", path, name));
                    }
                }
            }
        }
        if let Some(Bson::Document(props)) = schema.get("properties") {
            for (f, sub) in props {
                if let (Some(v), Some(subdoc)) = (doc.get(f), sub.as_document()) {
                    validate_at(subdoc, v, &format!("{}.{}", path, f))?;
                }
            }
        }
        if let Some(Bson::Document(pats)) = schema.get("patternProperties") {
            for (pat, sub) in pats {
                // mongod: patternProperties keys are regex source strings.
                let built = crate::document::compile_query_regex(pat, "")
                    .map_err(|e| format!("$jsonSchema has an invalid pattern: {}", e))?;
                for (f, v) in doc {
                    if built.is_match(f).unwrap_or(false) {
                        if let Bson::Document(subdoc) = sub {
                            validate_at(subdoc, v, &format!("{}.{}", path, f))?;
                        }
                    }
                }
            }
        }
        if let Some(extra) = schema.get("additionalProperties") {
            let claimed: Vec<&str> = match schema.get("properties") {
                Some(Bson::Document(p)) => p.keys().map(|s| s.as_str()).collect(),
                _ => Vec::new(),
            };
            let check = |f: &str, v: &Bson| -> Result<(), String> {
                if claimed.contains(&f) {
                    return Ok(());
                }
                // Pattern-matched fields are exempt from additionalProperties.
                if let Some(Bson::Document(pats)) = schema.get("patternProperties") {
                    for pat in pats.keys() {
                        if let Ok(built) = crate::document::compile_query_regex(pat, "") {
                            if built.is_match(f).unwrap_or(false) {
                                return Ok(());
                            }
                        }
                    }
                }
                apply_additional(extra, v, &format!("{}.{}", path, f))
            };
            for (f, v) in doc {
                check(f, v)?;
            }
        }
        // dependencies: {field: [required-when-present] | schema}
        if let Some(Bson::Document(deps)) = schema.get("dependencies") {
            for (f, dep) in deps {
                if !doc.contains_key(f) {
                    continue;
                }
                match dep {
                    Bson::Array(needs) => {
                        for n in needs {
                            let Some(name) = n.as_str() else { continue };
                            if !doc.contains_key(name) {
                                return Err(format!(
                                    "{} depends on '{}' which is missing",
                                    path, name
                                ));
                            }
                        }
                    }
                    Bson::Document(sub) => {
                        let v = Bson::Document(doc.clone());
                        validate_at(sub, &v, path)?;
                    }
                    _ => {
                        return Err(format!(
                            "$jsonSchema dependency for '{}' must be an array or schema",
                            f
                        ))
                    }
                }
            }
        }
    }

    // combinators
    for kw in ["allOf", "anyOf", "oneOf"] {
        if let Some(Bson::Array(list)) = schema.get(kw) {
            let subs: Vec<&Document> = list.iter().filter_map(|v| v.as_document()).collect();
            if subs.len() != list.len() {
                return Err(format!("$jsonSchema {} entries must be schemas", kw));
            }
            let passed = subs
                .iter()
                .filter(|s| validate_at(s, value, path).is_ok())
                .count();
            match kw {
                "allOf" if passed != subs.len() => {
                    return Err(format!("{} fails the allOf schema", path));
                }
                "anyOf" if passed == 0 => {
                    return Err(format!("{} fails the anyOf schema", path));
                }
                "oneOf" if passed != 1 => {
                    return Err(format!("{} fails the oneOf schema", path));
                }
                _ => {}
            }
        }
    }
    if let Some(Bson::Document(sub)) = schema.get("not") {
        if validate_at(sub, value, path).is_ok() {
            return Err(format!("{} matches a schema it must not match (not)", path));
        }
    }
    Ok(())
}

fn apply_additional(extra: &Bson, value: &Bson, path: &str) -> Result<(), String> {
    match extra {
        Bson::Boolean(false) => Err(format!(
            "{} is an additional property, but additionalProperties is false",
            path
        )),
        Bson::Boolean(true) => Ok(()),
        Bson::Document(sub) => validate_at(sub, value, path),
        _ => Ok(()),
    }
}

// ─── mongod's errInfo report ───────────────────────────────────────────────
//
// A validation failure carries `errInfo`: the failing document's `_id`
// and a `details` tree naming every keyword that failed, in mongod's own
// vocabulary (probed on 8.3.9; the probe and its pinned cases are
// `<probe-workspace>/probes/validation_errinfo_*.py`). The verdict path above stays
// fail-fast and boolean, the report is built only ON failure, so the hot
// write path never pays for it, and the two walkers are pinned to agree
// by the tests at the bottom of this file.

/// The `errInfo.details` for a `$jsonSchema` validator: every keyword the
/// value fails, in mongod's order, under the `$jsonSchema` operator.
pub fn failure_report(schema: &Document, value: &Bson) -> Document {
    doc! {
        "operatorName": "$jsonSchema",
        "schemaRulesNotSatisfied": report_entries(schema, value),
    }
}

/// The `errInfo.details` for a plain match-expression validator. The
/// validator's top level is an implicit `$and` over its entries, and a
/// failure reports EVERY failing clause (`clausesNotSatisfied`), or the
/// single clause directly, without the wrapper, when only one failed.
pub fn match_failure_report(validator: &Document, doc: &Document) -> Document {
    let mut failing: Vec<(usize, Document)> = Vec::new();
    for (position, (key, expected)) in validator.iter().enumerate() {
        if let Some(entry) = clause_failure(key, expected, doc, position) {
            failing.push((position, entry));
        }
    }
    match failing.len() {
        0 => doc! { "operatorName": "$and", "clausesNotSatisfied": Bson::Array(Vec::new()) },
        1 => failing.remove(0).1,
        _ => doc! {
            "operatorName": "$and",
            "clausesNotSatisfied": Bson::Array(
                failing.into_iter()
                    .map(|(i, d)| {
                        Bson::Document(doc! {
                            "index": Bson::Int32(i as i32),
                            "details": d,
                        })
                    })
                    .collect(),
            ),
        },
    }
}

/// A helper for the report entries whose `specifiedAs` names a dynamic
/// keyword: `{operatorName, specifiedAs: {kw: v}, reason}`.
fn specified_entry(op: &str, kw: &str, specified: Bson, reason: &str) -> Document {
    let mut specified_as = Document::new();
    specified_as.insert(kw, specified);
    let mut entry = Document::new();
    entry.insert("operatorName", op);
    entry.insert("specifiedAs", specified_as);
    entry.insert("reason", reason);
    entry
}

/// A numeric-bound report entry. `operatorName` is the base keyword, and
/// `specifiedAs` carries the base bound plus the boolean modifier when the
/// bound is exclusive (probed: mongod still annotates a minimum failure with
/// `{minimum: 5, exclusiveMinimum: true}` when the value is below 5).
fn bound_entry(base: &str, exclusive: bool, specified: Bson, considered: &Bson) -> Document {
    let mut specified_as = Document::new();
    specified_as.insert(base, specified);
    if exclusive {
        let modifier = if base == "minimum" {
            "exclusiveMinimum"
        } else {
            "exclusiveMaximum"
        };
        specified_as.insert(modifier, Bson::Boolean(true));
    }
    let mut entry = Document::new();
    entry.insert("operatorName", base);
    entry.insert("specifiedAs", specified_as);
    entry.insert("reason", "comparison failed");
    entry.insert("consideredValue", considered.clone());
    entry
}

/// One top-level validator entry's report, when that entry is what
/// failed. `index` is the clause's position, an explicit `$and`/`$or`
/// reports its sub-clauses by their array position (probed).
fn clause_failure(key: &str, expected: &Bson, doc: &Document, _index: usize) -> Option<Document> {
    match key {
        "$and" | "$or" => {
            // A clause that itself matched is not reported, whatever its
            // own sub-clauses did, an $or with one passing arm passes.
            let mut whole = Document::new();
            whole.insert(key, expected.clone());
            if crate::document::matches(doc, &whole) {
                return None;
            }
            let Bson::Array(clauses) = expected else {
                return None;
            };
            let mut not_satisfied = Vec::new();
            for (i, clause) in clauses.iter().enumerate() {
                let Bson::Document(clause) = clause else {
                    continue;
                };
                // An explicit $and fails when any of its clauses fails; an
                // $or reaches the report only when EVERY clause failed,
                // one passing clause would have passed the validator.
                let reported: Option<Document> = match key {
                    "$and" => clause
                        .iter()
                        .find_map(|(f, p)| field_clause_failure(f, p, doc))
                        .map(|d| {
                            doc! {
                                "index": Bson::Int32(i as i32),
                                "details": d,
                            }
                        }),
                    _ => {
                        let mut details = Vec::new();
                        for (f, p) in clause.iter() {
                            if let Some(d) = field_clause_failure(f, p, doc) {
                                details.push(doc! {
                                    "index": Bson::Int32(i as i32),
                                    "details": d,
                                });
                            }
                        }
                        (!details.is_empty()).then(|| {
                            doc! { "details": Bson::Array(
                                details.into_iter().map(Bson::Document).collect(),
                            ) }
                        })
                    }
                };
                if let Some(details) = reported {
                    not_satisfied.push(doc! { "index": Bson::Int32(i as i32), "details": details });
                }
            }
            (!not_satisfied.is_empty()).then(|| {
                doc! {
                    "operatorName": key,
                    "clausesNotSatisfied": Bson::Array(
                        not_satisfied.into_iter().map(Bson::Document).collect(),
                    ),
                }
            })
        }
        _ => match expected {
            // An implicit `$and` clause: `field: predicate`.
            Bson::Document(predicate) => {
                field_clause_failure(key, &Bson::Document(predicate.clone()), doc)
            }
            // A bare top-level operator (`$where`, `$expr`, …): the whole
            // document is what it judged. mongod's shape for these is not
            // in the probe; the comparison shape is the honest default.
            _ => {
                let mut probe = Document::new();
                probe.insert(key, expected.clone());
                let truthy = crate::document::matches(doc, &probe);
                (!truthy).then(|| {
                    let mut specified_as = Document::new();
                    specified_as.insert(key, expected.clone());
                    let mut entry = Document::new();
                    entry.insert("operatorName", key);
                    entry.insert("specifiedAs", specified_as);
                    entry.insert("reason", "comparison failed");
                    entry
                })
            }
        },
    }
}

/// One `field: predicate` clause's report. The reason is the operator's
/// own (probed per operator on 8.3.9); the considered value is the
/// field's value when there is one, a missing field is its own reason.
fn field_clause_failure(field: &str, predicate: &Bson, doc: &Document) -> Option<Document> {
    let value = doc.get(field);
    let (op, specified): (&str, Bson) = match predicate {
        Bson::Document(pred) if pred.keys().any(|k| k.starts_with('$')) => {
            (pred.keys().next().map(String::as_str).unwrap_or("$eq"), {
                let mut d = Document::new();
                d.insert(field, predicate.clone());
                Bson::Document(d)
            })
        }
        // Bare equality renders as mongod's implicit $eq (probed: a
        // validator clause `name: "x"` reports operatorName "$eq").
        _ => {
            let mut d = Document::new();
            d.insert(field, predicate.clone());
            ("$eq", Bson::Document(d))
        }
    };
    let mut clause = Document::new();
    clause.insert(field, predicate.clone());
    if crate::document::matches(doc, &clause) {
        return None;
    }
    let mut entry = Document::new();
    entry.insert("operatorName", op);
    entry.insert("specifiedAs", specified);
    match (op, value) {
        (_, None) => {
            entry.insert("reason", "field was missing");
        }
        ("$exists", _) => {
            // The clause failed, so the answer is the wrong side of the
            // asked-for existence, mongod's phrasing is its own.
            entry.insert("reason", "path does exist");
        }
        ("$ne", Some(v)) => {
            entry.insert("reason", "comparison succeeded");
            entry.insert("consideredValue", v.clone());
        }
        ("$in" | "$nin", Some(v)) => {
            entry.insert("reason", "no matching value found in array");
            entry.insert("consideredValue", v.clone());
        }
        ("$elemMatch", Some(v)) => {
            entry.insert("reason", "array did not satisfy the child predicate");
            entry.insert("consideredValue", v.clone());
        }
        ("$not", _) => {
            entry.insert("reason", "child expression matched");
        }
        (_, Some(v)) => {
            entry.insert("reason", "comparison failed");
            entry.insert("consideredValue", v.clone());
        }
    }
    Some(entry)
}

/// The failing keywords of one schema level, in mongod's report order
/// (probed: the numeric comparisons, then the string, array, enum and
/// type keywords, then the object keywords and the combinators).
fn report_entries(schema: &Document, value: &Bson) -> Vec<Document> {
    let mut out = Vec::new();

    // numeric comparisons, draft-04: the base bound is inclusive unless the
    // boolean modifier is true, and the report always names the base keyword
    // (probed 8.3.9; `exclusiveMinimum: false` is omitted from specifiedAs).
    if let Some(min) = numeric_keyword(schema.get("minimum"), value) {
        let v = value_num(value);
        let exclusive = matches!(schema.get("exclusiveMinimum"), Some(Bson::Boolean(true)));
        if (exclusive && v <= min) || (!exclusive && v < min) {
            out.push(bound_entry(
                "minimum",
                exclusive,
                schema.get("minimum").cloned().unwrap_or(Bson::Null),
                value,
            ));
        }
    }
    if let Some(max) = numeric_keyword(schema.get("maximum"), value) {
        let v = value_num(value);
        let exclusive = matches!(schema.get("exclusiveMaximum"), Some(Bson::Boolean(true)));
        if (exclusive && v >= max) || (!exclusive && v > max) {
            out.push(bound_entry(
                "maximum",
                exclusive,
                schema.get("maximum").cloned().unwrap_or(Bson::Null),
                value,
            ));
        }
    }
    if let Some(mult) = numeric_keyword(schema.get("multipleOf"), value) {
        let v = value_num(value);
        if mult > 0.0 && v.is_finite() && mult.is_finite() && (v / mult).fract().abs() > 1e-9 {
            out.push(doc! {
                "operatorName": "multipleOf",
                "specifiedAs": { "multipleOf": schema.get("multipleOf").cloned().unwrap_or(Bson::Null) },
                "reason": "considered value is not a multiple of the specified value",
                "consideredValue": value.clone(),
            });
        }
    }

    // string keywords
    if let Bson::String(s) = value {
        if let Some((p, opts)) = schema.get("pattern").and_then(|p| match p {
            Bson::String(p) => Some((p.clone(), String::new())),
            Bson::RegularExpression(r) => Some((r.pattern.clone(), r.options.clone())),
            _ => None,
        }) {
            if let Ok(built) = crate::document::compile_query_regex(&p, &opts) {
                if !built.is_match(s).unwrap_or(false) {
                    let specified = schema.get("pattern").cloned().unwrap_or(Bson::Null);
                    let mut entry = specified_entry(
                        "pattern",
                        "pattern",
                        specified,
                        "regular expression did not match",
                    );
                    entry.insert("consideredValue", value.clone());
                    out.push(entry);
                }
            }
        }
        for kw in ["minLength", "maxLength"] {
            if let Some(n) = int_keyword(schema.get(kw)) {
                let len = s.chars().count() as i64;
                let fails = if kw == "minLength" { len < n } else { len > n };
                if fails {
                    let specified = schema.get(kw).cloned().unwrap_or(Bson::Null);
                    let mut entry = specified_entry(
                        kw,
                        kw,
                        specified,
                        "specified string length was not satisfied",
                    );
                    entry.insert("consideredValue", value.clone());
                    out.push(entry);
                }
            }
        }
    }

    // array keywords
    if let Bson::Array(items) = value {
        for kw in ["minItems", "maxItems"] {
            if let Some(n) = int_keyword(schema.get(kw)) {
                let fails = if kw == "minItems" {
                    (items.len() as i64) < n
                } else {
                    (items.len() as i64) > n
                };
                if fails {
                    let specified = schema.get(kw).cloned().unwrap_or(Bson::Null);
                    let mut entry =
                        specified_entry(kw, kw, specified, "array did not match specified length");
                    entry.insert("consideredValue", value.clone());
                    entry.insert("numberOfItems", Bson::Int32(items.len() as i32));
                    out.push(entry);
                }
            }
        }
        if matches!(schema.get("uniqueItems"), Some(Bson::Boolean(true))) {
            if let Some(dup) = items
                .iter()
                .enumerate()
                .find_map(|(i, a)| items.iter().skip(i + 1).find(|b| bson_equal(a, b)).cloned())
            {
                out.push(doc! {
                    "operatorName": "uniqueItems",
                    "specifiedAs": { "uniqueItems": true },
                    "reason": "found a duplicate item",
                    "consideredValue": value.clone(),
                    "duplicatedValue": dup,
                });
            }
        }
        match schema.get("items") {
            Some(Bson::Document(item_schema)) => {
                if let Some((i, item)) = items
                    .iter()
                    .enumerate()
                    .find(|(_, item)| validate_at(item_schema, item, "").is_err())
                {
                    out.push(doc! {
                        "operatorName": "items",
                        "reason": "At least one item did not match the sub-schema",
                        "itemIndex": Bson::Int32(i as i32),
                        "details": Bson::Array(
                            report_entries(item_schema, item)
                                .into_iter()
                                .map(Bson::Document)
                                .collect(),
                        ),
                    });
                }
            }
            Some(Bson::Array(pos_schemas)) => {
                let mut per_item = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    let Some(Bson::Document(sub)) = pos_schemas.get(i) else {
                        continue;
                    };
                    if validate_at(sub, item, "").is_err() {
                        per_item.push(doc! {
                            "itemIndex": Bson::Int32(i as i32),
                            "details": Bson::Array(
                                report_entries(sub, item)
                                    .into_iter()
                                    .map(Bson::Document)
                                    .collect(),
                            ),
                        });
                    }
                }
                if !per_item.is_empty() {
                    out.push(doc! {
                        "operatorName": "items",
                        "details": Bson::Array(per_item.into_iter().map(Bson::Document).collect()),
                    });
                }
            }
            _ => {}
        }
    }

    // enum
    if let Some(Bson::Array(allowed)) = schema.get("enum") {
        if !allowed.iter().any(|v| bson_equal(v, value)) {
            out.push(doc! {
                "operatorName": "enum",
                "specifiedAs": { "enum": schema.get("enum").cloned().unwrap_or(Bson::Null) },
                "reason": "value was not found in enum",
                "consideredValue": value.clone(),
            });
        }
    }

    // bsonType / type
    for kw in ["bsonType", "type"] {
        if let Some(bt) = schema.get(kw) {
            let names: Vec<String> = match bt {
                Bson::String(s) => vec![s.clone()],
                Bson::Array(a) => a
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect(),
                _ => Vec::new(),
            };
            if !names.is_empty() && !names.iter().any(|n| type_matches(n, value)) {
                let specified = bt.clone();
                let mut entry = specified_entry(kw, kw, specified, "type did not match");
                entry.insert("consideredValue", value.clone());
                entry.insert("consideredType", type_name_of(value));
                out.push(entry);
            }
        }
    }

    // object keywords
    if let Bson::Document(doc_value) = value {
        if let Some(Bson::Document(props)) = schema.get("properties") {
            let mut not_satisfied = Vec::new();
            for (field, sub) in props {
                let Some(sub_schema) = sub.as_document() else {
                    continue;
                };
                let Some(field_value) = doc_value.get(field) else {
                    continue;
                };
                let entries = report_entries(sub_schema, field_value);
                if !entries.is_empty() {
                    not_satisfied.push(doc! {
                        "propertyName": field,
                        "details": Bson::Array(
                            entries.into_iter().map(Bson::Document).collect(),
                        ),
                    });
                }
            }
            if !not_satisfied.is_empty() {
                out.push(doc! {
                    "operatorName": "properties",
                    "propertiesNotSatisfied": Bson::Array(
                        not_satisfied.into_iter().map(Bson::Document).collect(),
                    ),
                });
            }
        }
        if let Some(Bson::Document(patterns)) = schema.get("patternProperties") {
            let mut not_satisfied = Vec::new();
            for (pat, sub) in patterns {
                let Some(sub_schema) = sub.as_document() else {
                    continue;
                };
                let Ok(built) = crate::document::compile_query_regex(pat, "") else {
                    continue;
                };
                for (field, field_value) in doc_value {
                    if !built.is_match(field).unwrap_or(false) {
                        continue;
                    }
                    let entries = report_entries(sub_schema, field_value);
                    if !entries.is_empty() {
                        not_satisfied.push(doc! {
                            "propertyName": field,
                            "regexMatched": pat,
                            "details": Bson::Array(
                                entries.into_iter().map(Bson::Document).collect(),
                            ),
                        });
                    }
                }
            }
            if !not_satisfied.is_empty() {
                out.push(doc! {
                    "operatorName": "patternProperties",
                    "details": Bson::Array(
                        not_satisfied.into_iter().map(Bson::Document).collect(),
                    ),
                });
            }
        }
        // additionalProperties: mongod names every property the schema
        // did not claim, `_id` included (probed).
        if let Some(extra) = schema.get("additionalProperties") {
            let claimed: Vec<&str> = schema
                .get("properties")
                .and_then(|p| p.as_document())
                .map(|p| p.keys().map(String::as_str).collect())
                .unwrap_or_default();
            let exempt = |field: &str| -> bool {
                claimed.contains(&field)
                    || schema
                        .get("patternProperties")
                        .and_then(|p| p.as_document())
                        .map(|pats| {
                            pats.keys().any(|pat| {
                                crate::document::compile_query_regex(pat, "")
                                    .map(|b| b.is_match(field).unwrap_or(false))
                                    .unwrap_or(false)
                            })
                        })
                        .unwrap_or(false)
            };
            let extra_names: Vec<Bson> = doc_value
                .keys()
                .filter(|f| !exempt(f))
                .map(|f| Bson::String(f.clone()))
                .collect();
            let applies = match extra {
                Bson::Boolean(false) => !extra_names.is_empty(),
                Bson::Document(_) => extra_names.iter().any(|f| {
                    f.as_str()
                        .and_then(|name| doc_value.get(name))
                        .map(|v| !validate_at(extra.as_document().unwrap(), v, "").is_ok())
                        .unwrap_or(false)
                }),
                _ => false,
            };
            if applies {
                out.push(doc! {
                    "operatorName": "additionalProperties",
                    "specifiedAs": {
                        "additionalProperties": extra.clone()
                    },
                    "additionalProperties": Bson::Array(extra_names),
                });
            }
        }
        // dependencies: the list form reports the missing names; the
        // schema form reports the sub-schema's own failing keywords.
        if let Some(Bson::Document(deps)) = schema.get("dependencies") {
            let mut failing = Vec::new();
            for (field, dep) in deps {
                if !doc_value.contains_key(field) {
                    continue;
                }
                match dep {
                    Bson::Array(needs) => {
                        let missing: Vec<Bson> = needs
                            .iter()
                            .filter(|n| {
                                n.as_str()
                                    .map(|name| !doc_value.contains_key(name))
                                    .unwrap_or(false)
                            })
                            .cloned()
                            .collect();
                        if !missing.is_empty() {
                            failing.push(doc! {
                                "conditionalProperty": field,
                                "missingProperties": Bson::Array(missing),
                            });
                        }
                    }
                    Bson::Document(sub) => {
                        let whole = Bson::Document(doc_value.clone());
                        let entries = report_entries(sub, &whole);
                        if !entries.is_empty() {
                            failing.push(doc! {
                                "conditionalProperty": field,
                                "details": Bson::Array(
                                    entries.into_iter().map(Bson::Document).collect(),
                                ),
                            });
                        }
                    }
                    _ => {}
                }
            }
            if !failing.is_empty() {
                out.push(doc! {
                    "operatorName": "dependencies",
                    "failingDependencies": Bson::Array(
                        failing.into_iter().map(Bson::Document).collect(),
                    ),
                });
            }
        }
        // required: the missing names, in the schema's own order (probed).
        if let Some(Bson::Array(required)) = schema.get("required") {
            let missing: Vec<Bson> = required
                .iter()
                .filter(|f| {
                    f.as_str()
                        .map(|name| !doc_value.contains_key(name))
                        .unwrap_or(false)
                })
                .cloned()
                .collect();
            if !missing.is_empty() {
                out.push(doc! {
                    "operatorName": "required",
                    "specifiedAs": { "required": required.clone() },
                    "missingProperties": Bson::Array(missing),
                });
            }
        }
    }

    // combinators: allOf reports the failing sub-schemas' own entries
    // (probed); anyOf/oneOf report each failing sub-schema as a whole
    // (probed: the $jsonSchema wrapper with mongod's constant reason).
    for kw in ["allOf", "anyOf", "oneOf"] {
        if let Some(Bson::Array(list)) = schema.get(kw) {
            let mut not_satisfied = Vec::new();
            for (i, sub) in list.iter().enumerate() {
                let Some(sub_schema) = sub.as_document() else {
                    continue;
                };
                let fails = validate_at(sub_schema, value, "").is_err();
                if !fails {
                    continue;
                }
                let details = match kw {
                    "allOf" => Bson::Array(
                        report_entries(sub_schema, value)
                            .into_iter()
                            .map(Bson::Document)
                            .collect(),
                    ),
                    _ => Bson::Document(doc! {
                        "operatorName": "$jsonSchema",
                        "specifiedAs": { "$jsonSchema": sub.clone() },
                        "reason": "expression always evaluates to false",
                    }),
                };
                not_satisfied.push(doc! {
                    "index": Bson::Int32(i as i32),
                    "details": details,
                });
            }
            if !not_satisfied.is_empty() {
                out.push(doc! {
                    "operatorName": kw,
                    "schemasNotSatisfied": Bson::Array(
                        not_satisfied.into_iter().map(Bson::Document).collect(),
                    ),
                });
            }
        }
    }
    if let Some(Bson::Document(sub)) = schema.get("not") {
        if validate_at(sub, value, "").is_ok() {
            out.push(doc! {
                "operatorName": "not",
                "reason": "child expression matched",
            });
        }
    }

    out
}

fn numeric_keyword(v: Option<&Bson>, value: &Bson) -> Option<f64> {
    // mongod only applies numeric bounds to numeric values.
    if !matches!(
        value,
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
    ) {
        return None;
    }
    v.and_then(as_f64)
}

fn int_keyword(v: Option<&Bson>) -> Option<i64> {
    v.and_then(crate::document::as_i64_exact)
}

fn value_num(v: &Bson) -> f64 {
    as_f64(v).unwrap_or(0.0)
}

/// mongod's bsonType names, including the numeric aliases.
fn type_matches(name: &str, v: &Bson) -> bool {
    match name {
        "object" => matches!(v, Bson::Document(_)),
        "array" => matches!(v, Bson::Array(_)),
        "string" => matches!(v, Bson::String(_)),
        "bool" | "boolean" => matches!(v, Bson::Boolean(_)),
        "null" => matches!(v, Bson::Null),
        "number" => matches!(
            v,
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
        ),
        "int" => matches!(v, Bson::Int32(_)),
        "long" => matches!(v, Bson::Int64(_)),
        "double" => matches!(v, Bson::Double(_)),
        "decimal" => matches!(v, Bson::Decimal128(_)),
        "objectId" => matches!(v, Bson::ObjectId(_)),
        "date" => matches!(v, Bson::DateTime(_)),
        "binData" => matches!(v, Bson::Binary(_)),
        "regex" => matches!(v, Bson::RegularExpression(_)),
        "timestamp" => matches!(v, Bson::Timestamp(_)),
        "minKey" => matches!(v, Bson::MinKey),
        "maxKey" => matches!(v, Bson::MaxKey),
        _ => false,
    }
}

fn type_name_of(v: &Bson) -> &'static str {
    match v {
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::String(_) => "string",
        Bson::Boolean(_) => "bool",
        Bson::Null => "null",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Double(_) => "double",
        Bson::Decimal128(_) => "decimal",
        Bson::ObjectId(_) => "objectId",
        Bson::DateTime(_) => "date",
        Bson::Binary(_) => "binData",
        Bson::RegularExpression(_) => "regex",
        Bson::Timestamp(_) => "timestamp",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
        _ => "unknown",
    }
}

/// Every keyword mongod's `$jsonSchema` accepts. `title`/`description` are
/// accepted and ignored, like mongod; `type` is our lenient alias for
/// `bsonType` (JSON-Schema habit, accepting more than mongod rejects is
/// safe, the reverse is not).
const SCHEMA_KEYWORDS: &[&str] = &[
    "bsonType",
    "type",
    "required",
    "properties",
    "patternProperties",
    "additionalProperties",
    "items",
    "additionalItems",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "pattern",
    "minItems",
    "maxItems",
    "uniqueItems",
    "enum",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "dependencies",
    "title",
    "description",
];

/// The bsonType aliases mongod's `$jsonSchema` accepts.
const BSON_TYPE_ALIASES: &[&str] = &[
    "double",
    "string",
    "object",
    "array",
    "binData",
    "undefined",
    "objectId",
    "bool",
    "date",
    "null",
    "regex",
    "int",
    "long",
    "decimal",
    "number",
    "minKey",
    "maxKey",
    "javascript",
    "javascriptWithScope",
    "symbol",
    "timestamp",
];

/// Lint a `$jsonSchema` document eagerly, the way mongod parses the schema
/// before running the query: unknown keywords and malformed keyword values
/// fail loudly, a bad schema must never silently match nothing.
pub fn schema_error(schema: &Bson) -> Result<(), String> {
    let Bson::Document(doc) = schema else {
        return Err("$jsonSchema must be a document".into());
    };
    // mongod builds its keyword map before parsing, so an unknown keyword
    // beats a malformed known one.
    for (k, _) in doc {
        if !SCHEMA_KEYWORDS.contains(&k.as_str()) {
            return Err(format!("$jsonSchema has an unknown keyword: '{k}'"));
        }
    }
    // Draft-04 bound pairs, maximum first: mongod's translateScalarKeywords
    // order (probed: with both pairs malformed, the maximum one wins).
    lint_bound_pair(doc, "maximum", "exclusiveMaximum")?;
    lint_bound_pair(doc, "minimum", "exclusiveMinimum")?;
    for (k, v) in doc {
        lint_keyword(k, v)?;
    }
    Ok(())
}

/// `exclusiveMinimum`/`exclusiveMaximum` are draft-04 boolean modifiers: they
/// require the base bound, and any non-boolean value is a TypeMismatch. The
/// presence check runs first, exactly like mongod's parser (probed 8.3.9).
fn lint_bound_pair(doc: &Document, base: &str, exclusive: &str) -> Result<(), String> {
    if !doc.contains_key(exclusive) {
        return Ok(());
    }
    if !doc.contains_key(base) {
        return Err(format!(
            "$jsonSchema keyword '{base}' must be a present if {exclusive} is present"
        ));
    }
    if !matches!(doc.get(exclusive), Some(Bson::Boolean(_))) {
        return Err(format!(
            "$jsonSchema keyword '{exclusive}' must be a boolean"
        ));
    }
    Ok(())
}

fn lint_keyword(k: &str, v: &Bson) -> Result<(), String> {
    let check_alias = |s: &str| -> Result<(), String> {
        if BSON_TYPE_ALIASES.contains(&s) {
            Ok(())
        } else {
            Err(format!("$jsonSchema: unknown type alias '{s}'"))
        }
    };
    match k {
        "bsonType" | "type" => match v {
            Bson::String(s) => check_alias(s),
            Bson::Array(a) => {
                for x in a {
                    match x {
                        Bson::String(s) => check_alias(s)?,
                        _ => return Err("$jsonSchema: type list entries must be strings".into()),
                    }
                }
                Ok(())
            }
            _ => Err("$jsonSchema: bsonType must be a string or array of strings".into()),
        },
        "required" => {
            let Bson::Array(a) = v else {
                return Err("$jsonSchema: required must be an array of strings".into());
            };
            if a.iter().any(|x| !matches!(x, Bson::String(_))) {
                return Err("$jsonSchema: required entries must be strings".into());
            }
            Ok(())
        }
        "properties" | "patternProperties" => {
            let Bson::Document(d) = v else {
                return Err(format!("$jsonSchema: {k} must map field names to schemas"));
            };
            for (_name, sub) in d {
                schema_error(sub)?;
            }
            Ok(())
        }
        "dependencies" => {
            let Bson::Document(d) = v else {
                return Err("$jsonSchema: dependencies must be a document".into());
            };
            for (_name, dep) in d {
                match dep {
                    Bson::Array(a) => {
                        if a.iter().any(|x| !matches!(x, Bson::String(_))) {
                            return Err("$jsonSchema: dependency lists must be strings".into());
                        }
                    }
                    other => schema_error(other)?,
                }
            }
            Ok(())
        }
        "additionalProperties" | "additionalItems" => match v {
            Bson::Boolean(_) => Ok(()),
            other => schema_error(other),
        },
        "items" => match v {
            Bson::Array(a) => {
                for sub in a {
                    schema_error(sub)?;
                }
                Ok(())
            }
            other => schema_error(other),
        },
        "minimum" | "maximum" | "multipleOf" => {
            if as_f64(v).is_none() {
                return Err(format!("$jsonSchema: {k} must be a number"));
            }
            if k == "multipleOf" && as_f64(v) == Some(0.0) {
                return Err("$jsonSchema: multipleOf must not be zero".into());
            }
            Ok(())
        }
        "minLength" | "maxLength" | "minItems" | "maxItems" => {
            let Some(n) = int_keyword(Some(v)) else {
                return Err(format!("$jsonSchema: {k} must be a non-negative integer"));
            };
            if n < 0 {
                return Err(format!("$jsonSchema: {k} must be a non-negative integer"));
            }
            Ok(())
        }
        "pattern" => {
            let (p, opts) = match v {
                Bson::String(s) => (s.clone(), String::new()),
                Bson::RegularExpression(r) => (r.pattern.clone(), r.options.clone()),
                _ => return Err("$jsonSchema: pattern must be a regex or string".into()),
            };
            crate::document::compile_query_regex(&p, &opts)
                .map_err(|e| format!("$jsonSchema has an invalid pattern: {e}"))?;
            Ok(())
        }
        "uniqueItems" => {
            if !matches!(v, Bson::Boolean(_)) {
                return Err("$jsonSchema: uniqueItems must be a boolean".into());
            }
            Ok(())
        }
        "enum" => {
            if !matches!(v, Bson::Array(_)) {
                return Err("$jsonSchema: enum must be an array".into());
            }
            Ok(())
        }
        "allOf" | "anyOf" | "oneOf" => {
            let Bson::Array(a) = v else {
                return Err(format!("$jsonSchema: {k} must be an array of schemas"));
            };
            for sub in a {
                schema_error(sub)?;
            }
            Ok(())
        }
        "not" => schema_error(v),
        "title" | "description" => Ok(()),
        // Exhaustive over SCHEMA_KEYWORDS: the unknown-keyword case is
        // handled before dispatch.
        _ => Ok(()),
    }
}

/// The mongod code for a `$jsonSchema` lint error whose wire code is not
/// BadValue. Probed on 8.3.9; `collMod` wraps the parser message, so the
/// prefix is stripped before matching.
pub fn schema_error_code(message: &str) -> Option<(i32, &'static str)> {
    let message = message
        .strip_prefix("Parsing of collection validator failed :: caused by :: ")
        .unwrap_or(message);
    if message == "$jsonSchema keyword 'exclusiveMinimum' must be a boolean"
        || message == "$jsonSchema keyword 'exclusiveMaximum' must be a boolean"
    {
        Some((14, "TypeMismatch"))
    } else if message
        == "$jsonSchema keyword 'minimum' must be a present if exclusiveMinimum is present"
        || message
            == "$jsonSchema keyword 'maximum' must be a present if exclusiveMaximum is present"
    {
        Some((9, "FailedToParse"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn object_shape() {
        let schema = doc! {
            "bsonType": "object",
            "required": ["name", "age"],
            "properties": {
                "name": { "bsonType": "string", "minLength": 2 },
                "age": { "bsonType": ["int", "long"], "minimum": 0, "maximum": 150 },
                "email": { "bsonType": "string", "pattern": "^.+@.+$" },
            },
            "additionalProperties": false,
        };
        assert!(validate(
            &schema,
            &Bson::Document(doc! { "name": "ab", "age": 30i32 })
        )
        .is_ok());
        assert!(validate(&schema, &Bson::Document(doc! { "name": "a", "age": 30i32 })).is_err());
        assert!(
            validate(&schema, &Bson::Document(doc! { "name": "ab" })).is_err(),
            "missing age"
        );
        assert!(validate(
            &schema,
            &Bson::Document(doc! { "name": "ab", "age": -1i32 })
        )
        .is_err());
        assert!(validate(
            &schema,
            &Bson::Document(doc! { "name": "ab", "age": 200i32 })
        )
        .is_err());
        assert!(
            validate(
                &schema,
                &Bson::Document(doc! { "name": "ab", "age": 30i32, "extra": 1 })
            )
            .is_err(),
            "additionalProperties false"
        );
    }

    #[test]
    fn combinators_and_arrays() {
        let schema = doc! {
            "bsonType": "array",
            "minItems": 2,
            "uniqueItems": true,
            "items": {
                "bsonType": "object",
                "properties": { "id": { "bsonType": "int" } },
            },
        };
        assert!(validate(
            &schema,
            &Bson::Array(vec![
                Bson::Document(doc! { "id": 1i32 }),
                Bson::Document(doc! { "id": 2i32 }),
            ])
        )
        .is_ok());
        assert!(validate(&schema, &Bson::Array(vec![Bson::Int32(1i32)])).is_err());
        assert!(
            validate(
                &schema,
                &Bson::Array(vec![
                    Bson::Document(doc! { "id": 1i32 }),
                    Bson::Document(doc! { "id": 1i32 }),
                ])
            )
            .is_err(),
            "duplicates"
        );
    }

    #[test]
    fn one_of_and_dependencies() {
        let schema = doc! {
            "oneOf": [
                { "bsonType": "string" },
                { "bsonType": "int" },
            ],
        };
        assert!(validate(&schema, &Bson::Int32(5)).is_ok());
        assert!(validate(&schema, &Bson::Double(1.5)).is_err());

        let dep = doc! {
            "bsonType": "object",
            "dependencies": { "credit_card": ["billing_address"] },
        };
        assert!(validate(
            &dep,
            &Bson::Document(doc! { "credit_card": 1i32, "billing_address": "x" })
        )
        .is_ok());
        assert!(validate(&dep, &Bson::Document(doc! { "credit_card": 1i32 })).is_err());
    }
}

#[cfg(test)]
mod report_tests {
    //! The report walkers must agree with the verdict walkers: the
    //! report is built only when validation FAILED, so a report that
    //! fires on a valid document (or stays empty on a failing one) is
    //! a wrong reply, not a cosmetic difference.

    use super::*;
    use crate::document::matches;

    #[test]
    fn the_jsonschema_report_agrees_with_the_verdict() {
        let schemas: Vec<Document> = vec![
            doc! { "bsonType": "object", "required": ["name"], "properties": { "age": { "bsonType": "int", "minimum": 0i32, "enum": [1i32, 2i32] } } },
            doc! { "properties": { "s": { "bsonType": "string", "minLength": 3i32, "maxLength": 1i32, "pattern": "^a" } } },
            doc! { "properties": { "a": { "bsonType": "array", "minItems": 3i32, "maxItems": 1i32, "uniqueItems": true, "items": { "bsonType": "string" } } } },
            doc! { "patternProperties": { "^S_": { "bsonType": "string" } } },
            doc! { "properties": { "a": {} }, "additionalProperties": false },
            doc! { "allOf": [ { "bsonType": "object" }, { "properties": { "a": { "bsonType": "string" } } } ] },
            doc! { "oneOf": [ { "bsonType": "string" }, { "bsonType": "int" } ] },
            doc! { "not": { "bsonType": "object" } },
            doc! { "properties": { "credit": { "bsonType": "bool" } }, "dependencies": { "credit": ["balance"] } },
        ];
        let docs: Vec<Document> = vec![
            doc! { "age": "not an int" },
            doc! { "age": -5i32 },
            doc! { "name": "ada", "age": 1i32 },
            doc! { "s": "bc" },
            doc! { "s": "abc" },
            doc! { "a": [1i32, 1i32] },
            doc! { "a": ["x", "y"] },
            doc! { "S_x": 5i32 },
            doc! { "a": 1i32, "stray": 2i32 },
            doc! { "a": 5i32 },
            doc! { "x": 1.5 },
            doc! { "x": 3i32 },
            doc! { "credit": true },
            doc! { "credit": true, "balance": 1i32 },
        ];
        for schema in &schemas {
            for d in &docs {
                let wrapped = Bson::Document(d.clone());
                let verdict = validate(schema, &wrapped);
                let report = failure_report(schema, &wrapped);
                let entries = report
                    .get_array("schemaRulesNotSatisfied")
                    .expect("the report shape");
                assert_eq!(
                    verdict.is_err(),
                    !entries.is_empty(),
                    "verdict/report disagreement for schema {schema:?} doc {d:?}"
                );
            }
        }
    }

    #[test]
    fn the_match_report_agrees_with_the_verdict() {
        let validators: Vec<Document> = vec![
            doc! { "age": { "$gte": 0i32 } },
            doc! { "age": { "$gte": 0i32 }, "name": { "$type": "string" } },
            doc! { "age": { "$exists": false } },
            doc! { "color": { "$ne": "red" } },
            doc! { "color": { "$in": ["red", "blue"] } },
            doc! { "items": { "$elemMatch": { "n": { "$gte": 0i32 } } } },
            doc! { "$or": [ { "age": { "$gte": 0i32 } }, { "name": "x" } ] },
        ];
        let docs: Vec<Document> = vec![
            doc! { "age": -5i32 },
            doc! { "age": 1i32, "name": "ada" },
            doc! {},
            doc! { "color": "red" },
            doc! { "color": "green" },
            doc! { "items": [ { "n": -1i32 } ] },
            doc! { "age": -5i32, "name": "x" },
            doc! { "age": -5i32, "name": "y" },
        ];
        for validator in &validators {
            for d in &docs {
                let verdict = matches(d, &validator.clone());
                let report = match_failure_report(validator, d);
                let has_clauses = report
                    .get_array("clausesNotSatisfied")
                    .map(|c| !c.is_empty())
                    .unwrap_or(false)
                    || report.contains_key("specifiedAs");
                assert_eq!(
                    !verdict, has_clauses,
                    "verdict/report disagreement for validator {validator:?} doc {d:?}"
                );
            }
        }
    }

    #[test]
    fn the_report_carries_mongod_s_vocabulary() {
        // Probed on 8.3.9 (<probe-workspace>/probes/validation_errinfo_matrix.py):
        // minimum before enum; enum's reason; consideredType only on the
        // type entry; required's missingProperties in schema order.
        let schema = doc! {
            "properties": { "age": { "bsonType": "int", "minimum": 0i32, "enum": [1i32, 2i32, 3i32] } },
            "required": ["zip", "age"],
        };
        let d = doc! { "age": -5i32 };
        let report = failure_report(&schema, &Bson::Document(d));
        let rules = report.get_array("schemaRulesNotSatisfied").unwrap();
        assert_eq!(rules.len(), 2, "{rules:?}");
        // properties first, then required (probed order).
        assert_eq!(
            rules[0]
                .as_document()
                .unwrap()
                .get_str("operatorName")
                .unwrap(),
            "properties"
        );
        assert_eq!(
            rules[1]
                .as_document()
                .unwrap()
                .get_str("operatorName")
                .unwrap(),
            "required"
        );
        let missing = rules[1]
            .as_document()
            .unwrap()
            .get_array("missingProperties")
            .unwrap();
        assert_eq!(missing, &[Bson::from("zip")]);
        let details = rules[0]
            .as_document()
            .unwrap()
            .get_array("propertiesNotSatisfied")
            .unwrap()[0]
            .as_document()
            .unwrap()
            .get_array("details")
            .unwrap();
        // minimum before enum (probed order), with mongod's reasons.
        assert_eq!(
            details[0]
                .as_document()
                .unwrap()
                .get_str("operatorName")
                .unwrap(),
            "minimum"
        );
        assert_eq!(
            details[0].as_document().unwrap().get_str("reason").unwrap(),
            "comparison failed"
        );
        assert_eq!(
            details[1]
                .as_document()
                .unwrap()
                .get_str("operatorName")
                .unwrap(),
            "enum"
        );
        assert_eq!(
            details[1].as_document().unwrap().get_str("reason").unwrap(),
            "value was not found in enum"
        );

        // The type entry carries consideredType (probed) with mongod's
        // type names.
        let schema = doc! { "properties": { "v": { "bsonType": "string" } } };
        let report = failure_report(&schema, &Bson::Document(doc! { "v": 3i32 }));
        let details = report.get_array("schemaRulesNotSatisfied").unwrap()[0]
            .as_document()
            .unwrap()
            .get_array("propertiesNotSatisfied")
            .unwrap()[0]
            .as_document()
            .unwrap()
            .get_array("details")
            .unwrap();
        let type_entry = details[0].as_document().unwrap();
        assert_eq!(type_entry.get_str("reason").unwrap(), "type did not match");
        assert_eq!(type_entry.get_str("consideredType").unwrap(), "int");
    }

    #[test]
    fn a_multi_clause_match_validator_reports_every_failing_clause() {
        // Probed: the validator's top level is an implicit $and; both
        // failing clauses are reported with their indexes.
        let validator = doc! { "age": { "$gte": 0i32 }, "name": { "$type": "string" } };
        let d = doc! { "age": -5i32 };
        let report = match_failure_report(&validator, &d);
        assert_eq!(report.get_str("operatorName").unwrap(), "$and");
        let clauses = report.get_array("clausesNotSatisfied").unwrap();
        assert_eq!(clauses.len(), 2, "{clauses:?}");
        assert_eq!(
            clauses[0].as_document().unwrap().get_i32("index").unwrap(),
            0
        );
        // A single failing clause is reported directly, without the wrapper.
        let report = match_failure_report(&validator, &doc! { "age": -5i32, "name": "ada" });
        assert_eq!(report.get_str("operatorName").unwrap(), "$gte");
        assert_eq!(report.get_str("reason").unwrap(), "comparison failed");
        // A missing field is its own reason, with no considered value.
        let report = match_failure_report(&validator, &doc! { "name": "ada" });
        assert_eq!(report.get_str("reason").unwrap(), "field was missing");
        assert_eq!(report.get("consideredValue"), None);
        // $ne's failure is mongod's "comparison succeeded" (probed).
        let report = match_failure_report(
            &doc! { "color": { "$ne": "red" } },
            &doc! { "color": "red" },
        );
        assert_eq!(report.get_str("reason").unwrap(), "comparison succeeded");
    }

    #[test]
    fn draft04_exclusive_bounds_evaluate() {
        let inclusive = doc! { "minimum": 5i32 };
        assert!(validate(&inclusive, &Bson::Int32(5)).is_ok());
        assert!(validate(&inclusive, &Bson::Int32(4)).is_err());

        let exclusive = doc! { "minimum": 5i32, "exclusiveMinimum": true };
        assert!(validate(&exclusive, &Bson::Int32(5)).is_err());
        assert!(validate(&exclusive, &Bson::Int32(6)).is_ok());

        let not_exclusive = doc! { "minimum": 5i32, "exclusiveMinimum": false };
        assert!(validate(&not_exclusive, &Bson::Int32(5)).is_ok());
        assert!(validate(&not_exclusive, &Bson::Int32(4)).is_err());

        let exclusive_max = doc! { "maximum": 10i32, "exclusiveMaximum": true };
        assert!(validate(&exclusive_max, &Bson::Int32(10)).is_err());
        assert!(validate(&exclusive_max, &Bson::Int32(9)).is_ok());

        let not_exclusive_max = doc! { "maximum": 10i32, "exclusiveMaximum": false };
        assert!(validate(&not_exclusive_max, &Bson::Int32(10)).is_ok());
        assert!(validate(&not_exclusive_max, &Bson::Int32(11)).is_err());
    }

    #[test]
    fn draft04_exclusive_bound_lints() {
        let err = |schema: Document| schema_error(&Bson::Document(schema)).unwrap_err();
        assert_eq!(
            err(doc! { "properties": { "v": { "minimum": 5i32, "exclusiveMinimum": 6i32 } } }),
            "$jsonSchema keyword 'exclusiveMinimum' must be a boolean"
        );
        assert_eq!(
            err(doc! { "properties": { "v": { "maximum": 10i32, "exclusiveMaximum": 9i32 } } }),
            "$jsonSchema keyword 'exclusiveMaximum' must be a boolean"
        );
        assert_eq!(
            err(doc! { "exclusiveMinimum": 6i32 }),
            "$jsonSchema keyword 'minimum' must be a present if exclusiveMinimum is present"
        );
        assert_eq!(
            err(doc! { "exclusiveMaximum": true }),
            "$jsonSchema keyword 'maximum' must be a present if exclusiveMaximum is present"
        );
        // A boolean modifier with its base bound is valid.
        assert!(schema_error(&Bson::Document(doc! {
            "minimum": 5i32, "exclusiveMinimum": true,
        }))
        .is_ok());
        // With both pairs malformed, mongod parses maximum first.
        assert_eq!(
            err(doc! { "exclusiveMinimum": 6i32, "exclusiveMaximum": 9i32 }),
            "$jsonSchema keyword 'maximum' must be a present if exclusiveMaximum is present"
        );
    }

    #[test]
    fn draft04_exclusive_bound_report() {
        let details = |schema: &Document, value: i32| -> Document {
            let report = failure_report(schema, &Bson::Document(doc! { "v": value }));
            report.get_array("schemaRulesNotSatisfied").unwrap()[0]
                .as_document()
                .unwrap()
                .get_array("propertiesNotSatisfied")
                .unwrap()[0]
                .as_document()
                .unwrap()
                .get_array("details")
                .unwrap()[0]
                .as_document()
                .unwrap()
                .clone()
        };
        let schema = doc! {
            "properties": { "v": {
                "bsonType": "int", "minimum": 5i32, "exclusiveMinimum": true,
            } },
        };
        // A value below the bound, and the bound itself, both carry the
        // modifier in specifiedAs (probed).
        for value in [4i32, 5i32] {
            let entry = details(&schema, value);
            assert_eq!(entry.get_str("operatorName").unwrap(), "minimum");
            assert_eq!(
                entry.get_document("specifiedAs").unwrap(),
                &doc! { "minimum": 5i32, "exclusiveMinimum": true }
            );
            assert_eq!(entry.get_str("reason").unwrap(), "comparison failed");
            assert_eq!(entry.get_i32("consideredValue").unwrap(), value);
        }
        // false is inclusive, and the report omits the modifier.
        let schema = doc! {
            "properties": { "v": {
                "bsonType": "int", "minimum": 5i32, "exclusiveMinimum": false,
            } },
        };
        let entry = details(&schema, 4);
        assert_eq!(
            entry.get_document("specifiedAs").unwrap(),
            &doc! { "minimum": 5i32 }
        );

        let schema = doc! {
            "properties": { "v": {
                "bsonType": "int", "maximum": 10i32, "exclusiveMaximum": true,
            } },
        };
        let entry = details(&schema, 10);
        assert_eq!(entry.get_str("operatorName").unwrap(), "maximum");
        assert_eq!(
            entry.get_document("specifiedAs").unwrap(),
            &doc! { "maximum": 10i32, "exclusiveMaximum": true }
        );
    }

    #[test]
    fn exclusive_bound_lint_codes() {
        assert_eq!(
            schema_error_code("$jsonSchema keyword 'exclusiveMinimum' must be a boolean"),
            Some((14, "TypeMismatch"))
        );
        assert_eq!(
            schema_error_code("$jsonSchema keyword 'exclusiveMaximum' must be a boolean"),
            Some((14, "TypeMismatch"))
        );
        assert_eq!(
            schema_error_code(
                "$jsonSchema keyword 'minimum' must be a present if exclusiveMinimum is present"
            ),
            Some((9, "FailedToParse"))
        );
        // collMod wraps the parser message.
        assert_eq!(
            schema_error_code(
                "Parsing of collection validator failed :: caused by :: \
                 $jsonSchema keyword 'maximum' must be a present if exclusiveMaximum is present"
            ),
            Some((9, "FailedToParse"))
        );
        assert_eq!(
            schema_error_code("$jsonSchema: minimum must be a number"),
            None
        );
    }
}
