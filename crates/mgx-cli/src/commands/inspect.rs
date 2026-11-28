//! List databases and print database connection URIs.

use bson::{doc, Bson};

use super::client_from_uri;
use crate::cli::{LsArgs, UrlArgs};
use crate::uri::uri_with_database;

/// PGX parity: `pgx ls`, list databases with TTL and size. `--json` for agents.
pub(super) async fn list_databases(args: LsArgs) {
    let client = client_from_uri(&args.uri, "ls").await;
    let res = client
        .database("admin")
        .run_command(doc! { "listDatabases": 1 }, None)
        .await;
    if args.status {
        let st = client
            .database("admin")
            .run_command(doc! { "runtimeStatus": 1 }, None)
            .await;
        match st {
            Ok(docv) => {
                let bson_val = bson::to_bson(&docv).unwrap_or(bson::Bson::Null);
                if args.json {
                    println!("{}", serde_json::to_string(&bson_val).unwrap_or_default());
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&bson_val).unwrap_or_default()
                    );
                }
            }
            Err(e) => {
                eprintln!("ls --status failed: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }
    match res {
        Ok(docv) => {
            if args.json {
                // Dump raw server reply as JSON (best-effort machine-readable).
                let bson_val = bson::to_bson(&docv).unwrap_or(bson::Bson::Null);
                let json = serde_json::to_string(&bson_val).unwrap_or_default();
                println!("{}", json);
            } else {
                // Human table: name, collections estimate from listForks, TTL if present.
                let forks = client
                    .database("admin")
                    .run_command(doc! { "listForks": 1 }, None)
                    .await
                    .unwrap_or(doc! { "forks": Bson::Array(vec![]) });
                println!(
                    "{:<24} {:>10} {:>10} {:>12} {:>8}",
                    "DATABASE", "COLLECTIONS", "DOCUMENTS", "BYTES", "TTL_S"
                );
                if let Some(Bson::Array(arr)) = forks.get("forks") {
                    for item in arr {
                        if let Bson::Document(d) = item {
                            let name = d.get_str("name").unwrap_or("?");
                            let colls = d.get("collections").and_then(|v| v.as_i32()).unwrap_or(0);
                            let docs = d.get("documents").and_then(|v| v.as_i64()).unwrap_or(0);
                            let bytes = d
                                .get("estimatedBytes")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0);
                            let ttl = d
                                .get("ttlSecsRemaining")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(-1);
                            println!(
                                "{:<24} {:>10} {:>10} {:>12} {:>8}",
                                name, colls, docs, bytes, ttl
                            );
                        }
                    }
                }
            }
        }
        Err(e) => {
            eprintln!("ls failed: {}", e);
            std::process::exit(1);
        }
    }
}

/// PGX parity: `pgx url <db>`, print connection URL as single line.
pub(super) async fn print_url(args: UrlArgs) {
    match uri_with_database(&args.uri, &args.db_name) {
        Ok(uri) => println!("{uri}"),
        Err(e) => {
            eprintln!("url failed: {e}");
            std::process::exit(2);
        }
    }
}
