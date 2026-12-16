//! Create a disposable branch and print its MongoDB connection URI.

use bson::doc;
use kryptondb_core::engine::validate_db_name;

use super::client_from_uri;
use crate::cli::BranchArgs;
use crate::uri::{parse_ttl, uri_with_database};
use crate::wire_client::WireClient;

/// `kryptondb branch <template> <name>` forks the template, sets a TTL, and prints
/// the branch URL as the last line, so
/// `DATABASE_URL="$(kryptondb branch myapp agent-1 | tail -1)"` captures it.
pub(super) async fn create(args: BranchArgs) {
    if let Err(e) = validate_db_name(&args.template) {
        eprintln!("branch failed: invalid template database name: {e}");
        std::process::exit(2);
    }
    if let Err(e) = validate_db_name(&args.name) {
        eprintln!("branch failed: invalid branch database name: {e}");
        std::process::exit(2);
    }
    let ttl = match parse_ttl(&args.ttl) {
        Some(ttl) => ttl,
        None => {
            eprintln!(
                "branch failed: --ttl must be a positive duration (got '{}')",
                args.ttl
            );
            std::process::exit(2);
        }
    };
    let uri = match uri_with_database(&args.uri, &args.name) {
        Ok(uri) => uri,
        Err(e) => {
            eprintln!("branch failed: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = WireClient::validate_uri(&uri) {
        eprintln!("branch failed: generated invalid MongoDB URI: {e}");
        std::process::exit(2);
    }
    let client = client_from_uri(&args.uri, "branch").await;
    let mut cmd = doc! { "forkDatabase": &args.template, "as": &args.name };
    cmd.insert("ttlMillis", ttl.as_millis() as i64);
    let res = client.database("admin").run_command(cmd).await;
    match res {
        Ok(_) => {
            if args.json {
                let result = serde_json::json!({
                    "template": args.template,
                    "database": args.name,
                    "uri": uri,
                    "ttl": args.ttl,
                });
                println!("{}", serde_json::to_string(&result).unwrap_or_default());
            } else {
                // Last line is the URL, so callers can capture it with `tail -1`.
                println!("{}", uri);
            }
        }
        Err(e) => {
            eprintln!("branch failed: {}", e);
            std::process::exit(1);
        }
    }
}
