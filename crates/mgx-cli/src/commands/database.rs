//! Fork and drop database commands.

use bson::doc;
use mgx_core::engine::validate_db_name;

use super::client_from_uri;
use crate::cli::{DropArgs, ForkArgs};
use crate::uri::parse_ttl;

pub(super) async fn fork(args: ForkArgs) {
    if let Err(e) = validate_db_name(&args.source) {
        eprintln!("fork failed: invalid source database name: {e}");
        std::process::exit(2);
    }
    if let Err(e) = validate_db_name(&args.target) {
        eprintln!("fork failed: invalid target database name: {e}");
        std::process::exit(2);
    }
    let ttl_ms = if args.ttl.trim().is_empty() {
        None
    } else {
        match parse_ttl(&args.ttl) {
            Some(ttl) => Some(ttl),
            None => {
                eprintln!("fork failed: cannot parse positive --ttl {}", args.ttl);
                std::process::exit(2);
            }
        }
    };
    let client = client_from_uri(&args.uri, "fork").await;
    let mut cmd = doc! { "forkDatabase": &args.source, "as": &args.target };
    if let Some(d) = ttl_ms {
        cmd.insert("ttlMillis", d.as_millis() as i64);
    }
    let res = client.database("admin").run_command(cmd, None).await;
    match res {
        Ok(docv) => println!("{}", docv),
        Err(e) => {
            eprintln!("fork failed: {}", e);
            std::process::exit(1);
        }
    }
}

pub(super) async fn drop_database(args: DropArgs) {
    let client = client_from_uri(&args.uri, "drop").await;
    let res = client
        .database(&args.db_name)
        .run_command(doc! { "dropDatabase": 1 }, None)
        .await;
    match res {
        Ok(docv) => println!("{}", docv),
        Err(e) => {
            eprintln!("drop failed: {}", e);
            std::process::exit(1);
        }
    }
}
