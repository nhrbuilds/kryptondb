//! Per-operation stage memory limits, mongod's contract with one designed
//! difference: kryptondb never spills to disk (a disposable in-memory store), so
//! where mongod 8.3 spills and succeeds, kryptondb fails loudly with mongod's own
//! error shapes. Documented in the README truth table.
//!
//! Two limits (probed 8.3.9 / mongod source):
//!  - the single-array cap on `$push`/`$addToSet` (146 ExceededMemoryLimit):
//!    mongod fails this one even with `allowDiskUse: true` (sbe/vm.cpp's
//!    builtinPushBack);
//!  - the per-operation budget (ServerOptions, default 100 MiB) on the
//!    materializing stages: `$group` (292, document_source_group_base.cpp),
//!    `$sort`/`$bucketAuto` (292, db/sorter/sorter.cpp), `$setWindowFields`
//!    (5414201, document_source_set_window_fields.cpp).

use std::sync::atomic::{AtomicU64, Ordering};

use bson::Bson;

/// mongod's single-array cap (`internalQueryMaxPushMemoryBytes`, probed in
/// the message: "Memory limit: 104857600 bytes").
pub const SINGLE_ARRAY_CAP: i64 = 104_857_600;

/// The configured per-operation budget. ServerOptions seeds it at boot.
static STAGE_LIMIT: AtomicU64 = AtomicU64::new(104_857_600);

pub fn set_limit(bytes: u64) {
    STAGE_LIMIT.store(bytes, Ordering::Relaxed);
}

pub fn limit() -> u64 {
    STAGE_LIMIT.load(Ordering::Relaxed)
}

/// mongod's SBE `getApproximateSize` (sbe/values/row.cpp): the memory a
/// Value costs. Scalars and short strings are shallow (9 bytes: the 8-byte
/// value cell plus the 1-byte type tag); long strings carry their payload;
/// containers recurse. Exact for the scalar/string cases the probes pin,
/// container costs are SBE-shaped approximations, which the cap only needs
/// to be order-correct about (a cap check is never silent).
pub fn sbe_value_size(v: &Bson) -> i64 {
    // Base cost: sizeof(tag) + sizeof(Value) = 1 + 8.
    const BASE: i64 = 9;
    match v {
        // Shallow types: the cell only. A StringSmall (≤ 7 bytes,
        // kSmallStringMaxLength) is shallow too.
        Bson::String(s) if s.len() <= 7 => BASE,
        Bson::String(s) => BASE + 4 + s.len() as i64 + 1,
        Bson::Null
        | Bson::Boolean(_)
        | Bson::Int32(_)
        | Bson::Int64(_)
        | Bson::Double(_)
        | Bson::DateTime(_)
        | Bson::Timestamp(_)
        | Bson::MinKey
        | Bson::MaxKey
        | Bson::Undefined => BASE,
        Bson::Decimal128(_) => BASE + 16,
        Bson::ObjectId(_) => BASE + 12,
        Bson::RegularExpression(r) => {
            BASE + 4 + r.pattern.len() as i64 + 1 + 4 + r.options.len() as i64 + 1
        }
        Bson::JavaScriptCode(c) => BASE + 4 + c.len() as i64 + 1,
        Bson::JavaScriptCodeWithScope(c) => BASE + 4 + c.code.len() as i64 + 1,
        Bson::Binary(b) => BASE + 5 + b.bytes.len() as i64,
        Bson::Symbol(s) => BASE + 4 + s.len() as i64 + 1,
        // Containers: the object's own cell, a 16-byte (tag, value) slot per
        // child, and each child's cost.
        Bson::Document(d) => {
            BASE + 16 * d.len() as i64 + d.iter().map(|(_, v)| sbe_value_size(v)).sum::<i64>()
        }
        Bson::Array(a) => BASE + 16 * a.len() as i64 + a.iter().map(sbe_value_size).sum::<i64>(),
        _ => BASE,
    }
}

/// The [`sbe_value_size`] of a whole document, without a Bson wrapper clone.
pub fn sbe_doc_size(d: &bson::Document) -> i64 {
    const BASE: i64 = 9;
    BASE + 16 * d.len() as i64 + d.iter().map(|(_, v)| sbe_value_size(v)).sum::<i64>()
}

/// mongod's exact single-array message (probed 8.3.9): the running total is
/// the SUM OF ELEMENT SIZES with no array overhead, and the cap check is
/// `newSize >= cap`.
pub fn single_array_error(count: usize, current: i64, elem: i64) -> String {
    format!(
        "Used too much memory for a single array. Memory limit: {SINGLE_ARRAY_CAP} bytes. \
         The array contains {count} elements and is of size {current} bytes. \
         The element being added has size {elem} bytes."
    )
}

/// The single-array cap check for a `$push`/`$addToSet` accumulator: returns
/// mongod's 146 error when adding `elem` to an array of `count` elements
/// totaling `current` bytes would reach the cap.
pub fn check_single_array(count: usize, current: i64, elem: i64) -> Option<(i32, String)> {
    (current + elem >= SINGLE_ARRAY_CAP)
        .then(|| (146_i32, single_array_error(count, current, elem)))
}

/// mongod's per-stage budget messages.
pub fn group_budget_error() -> (i32, String) {
    (
        292_i32,
        "Exceeded memory limit for $group, but didn't allow external sort. \
         Pass allowDiskUse:true to opt in."
            .to_string(),
    )
}

pub fn sort_budget_error(limit: u64) -> (i32, String) {
    (
        292_i32,
        format!(
            "Sort exceeded memory limit of {limit} bytes, but did not opt in to external sorting."
        ),
    )
}

pub fn window_budget_error(used: i64) -> (i32, String) {
    (
        5414201_i32,
        format!(
            "Exceeded memory limit in DocumentSourceSetWindowFields, used {used} bytes but max allowed is {limit_val}",
            limit_val = limit()
        ),
    )
}
