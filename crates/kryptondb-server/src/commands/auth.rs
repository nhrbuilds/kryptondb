//! Read-only user and role enumeration.
//!
//! A standalone server without authentication still answers `usersInfo` and
//! `rolesInfo`: a client (an Ansible module, a driver's connect probe) asks
//! what users and roles exist and gets empty arrays back. KryptonDB has no
//! user or role records, so the same empty answer is the truthful one. The
//! mutating commands (`createUser`, `createRole`, `dropUser`, ...) remain
//! unimplemented on purpose: there is no security state for them to change.

use bson::{doc, Bson, Document};

/// `usersInfo`: no user records exist, whatever the requested filter is.
pub fn handle_users_info(_body: &Document) -> Document {
    doc! { "users": Bson::Array(Vec::new()), "ok": 1.0 }
}

/// `rolesInfo`: no role records exist. Built-in role metadata is part of the
/// authentication subsystem KryptonDB does not have, so it is not invented.
pub fn handle_roles_info(_body: &Document) -> Document {
    doc! { "roles": Bson::Array(Vec::new()), "ok": 1.0 }
}
