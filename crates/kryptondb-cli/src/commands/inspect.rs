//! List databases and print database connection URIs.

use bson::{doc, Bson};

use super::client_from_uri;
use crate::cli::{LsArgs, UrlArgs};
use crate::uri::uri_with_database;

/// List databases with their TTL and size. `--json` for agents and CI.
pub(super) async fn list_databases(args: LsArgs) {
    let client = client_from_uri(&args.uri, "ls").await;
    let res = client
        .database("admin")
        .run_command(doc! { "listDatabases": 1 })
        .await;
    if args.status {
        let st = client
            .database("admin")
            .run_command(doc! { "runtimeStatus": 1 })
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
            // `listDatabases` reports `sizeOnDisk: 0` (the server is
            // logical, nothing is on disk), so the sizes come from
            // `listForks`, which names every database's real byte size.
            let forks = client
                .database("admin")
                .run_command(doc! { "listForks": 1 })
                .await
                .unwrap_or(doc! { "forks": Bson::Array(vec![]) });
            if args.json {
                // The server reply with the real sizes merged in: each
                // database's `sizeOnDisk` is its actual byte size, and the
                // fork entry's fields ride along for agents that want them.
                let bson_val = bson::to_bson(&docv).unwrap_or(Bson::Null);
                let mut json = serde_json::to_value(&bson_val).unwrap_or(serde_json::Value::Null);
                let mut total = 0i64;
                let databases = json
                    .get_mut("databases")
                    .and_then(|d| d.as_array_mut())
                    .map(|databases| {
                        for database in databases {
                            let name = database
                                .get("name")
                                .and_then(|v| v.as_str())
                                .map(str::to_string);
                            let Some(name) = name else { continue };
                            let Some(fork) = fork_for(&forks, &name).and_then(|f| f.as_document())
                            else {
                                continue;
                            };
                            let bytes = fork
                                .get("estimatedBytes")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0);
                            total += bytes;
                            let map = database.as_object_mut().unwrap_or_else(|| {
                                panic!("a listDatabases entry is not an object")
                            });
                            map.insert("sizeOnDisk".into(), serde_json::json!(bytes));
                            map.insert("estimatedBytes".into(), serde_json::json!(bytes));
                            if let Some(own) = fork.get("ownBytes") {
                                map.insert("ownBytes".into(), serde_json::json!(own));
                            }
                            if let Some(colls) = fork.get("collections") {
                                map.insert("collections".into(), serde_json::json!(colls));
                            }
                            if let Some(docs) = fork.get("documents") {
                                map.insert("documents".into(), serde_json::json!(docs));
                            }
                            if let Some(ttl) = fork.get("ttlSecsRemaining") {
                                map.insert("ttlSecsRemaining".into(), serde_json::json!(ttl));
                            }
                        }
                    });
                let _ = databases;
                if let Some(map) = json.as_object_mut() {
                    map.insert("totalSize".into(), serde_json::json!(total));
                }
                println!("{}", serde_json::to_string(&json).unwrap_or_default());
            } else {
                // Human table: name, collections estimate from listForks, TTL if present.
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

/// The fork entry for a database, from a `listForks` reply.
fn fork_for<'a>(forks: &'a bson::Document, name: &str) -> Option<&'a Bson> {
    forks
        .get("forks")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.as_document().and_then(|d| d.get_str("name").ok()) == Some(name))
        })
}

/// Print the connection URL for a database as a single line.
pub(super) async fn print_url(args: UrlArgs) {
    match uri_with_database(&args.uri, &args.db_name) {
        Ok(uri) => println!("{uri}"),
        Err(e) => {
            eprintln!("url failed: {e}");
            std::process::exit(2);
        }
    }
}
