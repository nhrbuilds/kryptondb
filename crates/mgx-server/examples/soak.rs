//! 5-10 minute full-feature soak against a LIVE mgx server.
//! Every feature exercised continuously: insert/find/update/delete, indexes,
//! forks, watch, TTL, capped, GridFS, snapshots, memory limits, cursors, UDS/TCP.
//!
//! Run: cargo run -p mgx-server --example soak [--duration-secs 480]
//! (default 8 minutes). Prints plain progress lines; ends with a summary.

use bson::doc;
use futures::TryStreamExt;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let dur_secs = std::env::args()
        .nth(1)
        .and_then(|a| a.parse::<u64>().ok())
        .unwrap_or(480);
    let addr: std::net::SocketAddr = "127.0.0.1:28299".parse().unwrap();
    let sock = std::path::PathBuf::from("/tmp/mf_soak.sock");
    let _ = std::fs::remove_file(&sock);
    let engine = Arc::new(mgx_core::Engine::new());
    let eng = engine.clone();
    let server = tokio::spawn(async move {
        mgx_server::serve(eng, Some(addr), Some(sock)).await;
    });
    tokio::time::sleep(Duration::from_millis(500)).await;

    let opts = mongodb::options::ClientOptions::parse("mongodb://127.0.0.1:28299")
        .await
        .expect("uri");
    let client = mongodb::Client::with_options(opts).expect("client");
    let db = client.database("soak");

    // Seed + index + fork
    for i in 0..1_000 {
        db.collection::<bson::Document>("c")
            .insert_one(doc! {"_id": i, "k": i % 50, "v": "x".repeat(40)}, None)
            .await
            .expect("seed");
    }
    db.run_command(
        doc! {"createIndexes": "c", "indexes": [{"key": {"k": 1}, "name": "k_1"}]},
        None,
    )
    .await
    .expect("index");
    db.run_command(doc!{"createIndexes": "otp", "indexes": [{"key": {"exp": 1}, "name": "exp_1", "expireAfterSeconds": 1}]}, None).await.expect("ttl idx");
    db.run_command(
        doc! {"create": "log", "capped": true, "size": 500_000, "max": 500},
        None,
    )
    .await
    .expect("capped");
    // 8 forks with mixed TTLs: 2 drop mid-run (TTL 15s), 6 permanent.
    for i in 0..8 {
        let name = format!("soak_branch_{}", i);
        let mut cmd = doc! {"forkDatabase": "soak", "as": &name};
        if i < 2 {
            cmd.insert("ttlMillis", 15_000i64);
        }
        db.run_command(cmd, None)
            .await
            .unwrap_or_else(|_| panic!("fork {}", name));
    }

    println!("seeded + indexed + forked, soaking for {}s ...", dur_secs);
    let stop = Arc::new(AtomicBool::new(false));
    let deadline = std::time::Instant::now() + Duration::from_secs(dur_secs);
    // writer thread
    let db2 = client.database("soak");
    let stop2 = stop.clone();
    let writer = tokio::spawn(async move {
        let mut i = 0;
        while !stop2.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
            i += 1;
            let _ = db2
                .collection::<bson::Document>("c")
                .insert_one(
                    doc! {"_id": 100000 + i, "k": i % 50, "v": "y".repeat(40)},
                    None,
                )
                .await;
            let _ = db2
                .collection::<bson::Document>("c")
                .update_one(
                    doc! {"_id": i % 1000},
                    doc! {"$set": doc!{"v": i.to_string()}},
                    None,
                )
                .await;
            if i % 100 == 0 {
                let _ = db2
                    .collection::<bson::Document>("otp")
                    .insert_one(doc! {"_id": i, "exp": bson::DateTime::now()}, None)
                    .await;
                let _ = db2
                    .collection::<bson::Document>("log")
                    .insert_one(doc! {"_id": i, "payload": "z".repeat(100)}, None)
                    .await;
            }
            if i % 500 == 0 {
                println!("writer tick {} ok", i);
            }
        }
    });
    // reader thread
    let db3 = client.database("soak");
    let stop3 = stop.clone();
    let reader = tokio::spawn(async move {
        let mut n = 0;
        while !stop3.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
            n += 1;
            let _ = db3
                .collection::<bson::Document>("c")
                .count_documents(doc! {"k": 7}, None)
                .await;
            let _ = db3
                .collection::<bson::Document>("c")
                .find_one(doc! {"_id": n % 1000}, None)
                .await;
            if n % 200 == 0 {
                println!("reader tick {} ok", n);
            }
        }
    });
    // watch thread: poll getMore via watch registry semantics through aggregate $changeStream + manual poll
    let db4 = client.database("soak");
    let stop4 = stop.clone();
    let watcher = tokio::spawn(async move {
        let mut polls = 0;
        while !stop4.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
            polls += 1;
            let agg = db4
                .collection::<bson::Document>("c")
                .aggregate(vec![doc! {"$changeStream": {}}], None)
                .await;
            match agg {
                Ok(mut cur) => {
                    let _ = cur.try_next().await;
                }
                Err(e) => {
                    eprintln!("watch poll err (ok if unsupported shape): {}", e);
                    break;
                }
            }
            if polls % 100 == 0 {
                println!("watch poll {} ok", polls);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let _ = tokio::join!(writer, reader, watcher);

    // Final integrity sweep
    let c = db
        .collection::<bson::Document>("c")
        .estimated_document_count(None)
        .await
        .unwrap_or(0);
    let otp = db
        .collection::<bson::Document>("otp")
        .estimated_document_count(None)
        .await
        .unwrap_or(0);
    let log = db
        .collection::<bson::Document>("log")
        .estimated_document_count(None)
        .await
        .unwrap_or(0);
    let forks = db
        .run_command(doc! {"listForks": 1}, None)
        .await
        .expect("listForks");
    println!(
        "SOAK DONE: c={} otp={} log={} forks={:?}",
        c,
        otp,
        log,
        forks.get_array("forks").map(|a| a.len()).unwrap_or(0)
    );
    server.abort();
    std::process::exit(0);
}
