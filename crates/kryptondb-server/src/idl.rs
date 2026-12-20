//! The IDL field gate: the fields mongod refuses, per command.
//!
//! mongod closes the field set of most commands: a field its IDL request type
//! does not know is refused with code 40415 (IDLUnknownField) and the message
//!
//! ```text
//! BSON field '<IDLTypeName>.<field>' is an unknown field.
//! ```
//!
//! The refusal happens BEFORE anything else the command could complain
//! about -- before the namespace is resolved, before maxTimeMS is checked,
//! before apiStrict and before the read concern is validated (probed on
//! mongod 9.0.9, 2026-12-07). The table of refused fields is in
//! crate::idl_fields, and it is generated from the measured strictness
//! matrix, not written by hand.
//!
//! The table is a DENY list: it names the fields mongod was MEASURED to
//! refuse. A field nobody measured is not refused, because the measurement
//! does not say what mongod does with it, and refusing a field a real client
//! sends would break that client.

use bson::{doc, Document};

use crate::idl_fields::{IDL_CLOSED_FIELDS, IDL_COMMANDS};

/// The canonical command name for the spellings the router accepts, so that
/// an alias is closed against the same field set mongod closes it against.
fn canonical(command: &str) -> &str {
    match command {
        "buildinfo" => "buildInfo",
        "findandmodify" => "findAndModify",
        other => other,
    }
}

/// mongod's refusal for a field its IDL does not know.
pub fn unknown_field_error(type_name: &str, field: &str) -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": format!("BSON field '{type_name}.{field}' is an unknown field."),
        "code": 40415_i32,
        "codeName": "IDLUnknownField",
    }
}

/// The refusal for the first field of `body` that mongod refuses for
/// `command`, or `None` when the command's field set is not closed (or the
/// body carries nothing mongod refuses).
///
/// The fields are looked for in the order they appear in the request, which
/// is the order mongod names them in (probed: two unknown fields in one
/// request are reported by the first one in the document).
pub fn refused_field(command: &str, body: &Document) -> Option<Document> {
    let command = canonical(command);
    // A command whose WHOLE field set was measured is closed the other way
    // round: the fields it knows are listed, so a field that is not one of
    // them is unknown. `collMod` is the one measured case -- it accepted an
    // invented field while mongod refused it (probed 9.0.9), because a deny
    // list can only refuse the names somebody tried.
    if let Some(closed) = IDL_CLOSED_FIELDS.iter().find(|c| c.command == command) {
        let field = body
            .keys()
            .find(|key| !closed.known.contains(&key.as_str()))?;
        return Some(unknown_field_error(closed.type_name, field));
    }
    let spec = IDL_COMMANDS.iter().find(|c| c.command == command)?;
    let field = body
        .keys()
        .find(|key| spec.refused.contains(&key.as_str()))?
        .clone();
    Some(unknown_field_error(spec.type_name, &field))
}
