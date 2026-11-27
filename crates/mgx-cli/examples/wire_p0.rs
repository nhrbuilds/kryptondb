//! P0 wire attribution: same driver, same machine — retryable-write ops
//! (`insert_one`/`update_one`/`delete_one`, which carry lsid+txnNumber) vs
//! plain `run_command` equivalents (no lsid) against mgx. If the retryable
//! path is the wire gap, run_command lands near the router-in-process numbers.
//!
//! cargo run --release -p mgx-cli --example wire_p0

use bson::{doc, Document};
use mongodb::Client;
use std::time::Instant;

async fn latencies<F, Fut>(n: usize, mut f: F) -> Vec<f64>
where
    F: FnMut(i32) -> Fut,
    Fut: std::future::Future<Output = mongodb::error::Result<Document>>,
{
    let mut xs = Vec::with_capacity(n);
    for k in 0..n {
        let t0 = Instant::now();
        let _ = f(k as i32).await.expect("op");
        xs.push(t0.elapsed().as_nanos() as f64 / 1e3);
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    xs
}

fn show(label: &str, xs: Vec<f64>) {
    let p50 = xs[xs.len() / 2];
    let p95 = xs[(xs.len() * 95 / 100).min(xs.len() - 1)];
    println!("{:<38} p50 {:>8.1} us   p95 {:>8.1} us", label, p50, p95);
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let client = Client::with_uri_str("mongodb://127.0.0.1:27019")
        .await
        .expect("client");
    let db = client.database("p0w");
    let coll = db.collection::<Document>("c");
    db.run_command(doc! { "drop": "c" }, None).await.ok();
    let t0 = Instant::now();
    for chunk in 0..500u32 {
        let batch: Vec<Document> = (0..1000)
            .map(|j| {
                let id = chunk * 1000 + j;
                doc! { "_id": id as i32, "i": id as i32, "x": (id % 9973) as i32,
                "g": (id % 100) as i32,
                "s": format!("payload-{id}-abcdefghijklmnopqrstuvwxyz0123456789") }
            })
            .collect();
        coll.insert_many(batch, None).await.expect("seed");
    }
    println!("seed 500k: {} ms", t0.elapsed().as_millis());
    db.run_command(
        doc! { "createIndexes": "c", "indexes": [doc! { "key": { "i": 1 }, "name": "i_1" }] },
        None,
    )
    .await
    .expect("index");

    let n = 400usize;
    // Retryable writes carry lsid + txnNumber; run_command does not.
    show(
        "insert_one (retryable)",
        latencies(n, |k| {
            let coll = coll.clone();
            let i: i32 = 1_000_000 + k;
            async move {
                coll.insert_one(
                    doc! { "_id": i, "i": i, "x": 1_i32, "g": 5_i32,
                    "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" },
                    None,
                )
                .await?;
                Ok(doc! { "ok": 1_i32 })
            }
        })
        .await,
    );
    show(
        "run_command insert (no lsid)",
        latencies(n, |k| {
            let db = db.clone();
            let i: i32 = 2_000_000 + k;
            async move {
                db.run_command(
                    doc! { "insert": "c", "documents": [doc! {
                    "_id": i, "i": i, "x": 1_i32, "g": 5_i32,
                    "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" }], "$db": "p0w" },
                    None,
                )
                .await
            }
        })
        .await,
    );
    show(
        "update_one _id (retryable)",
        latencies(n, |k| {
            let coll = coll.clone();
            let i = k % 500_000;
            async move {
                coll.update_one(doc! { "_id": i }, doc! { "$set": { "t": 1_i32 } }, None)
                    .await?;
                Ok(doc! { "ok": 1_i32 })
            }
        })
        .await,
    );
    show(
        "run_command update (no lsid)",
        latencies(n, |k| {
            let db = db.clone();
            let i = k % 500_000;
            async move {
                db.run_command(
                    doc! { "update": "c", "updates": [doc! { "q": { "_id": i }, "u": { "$set": { "t": 1_i32 } } }], "$db": "p0w" },
                    None,
                )
                .await
            }
        })
        .await,
    );
    show(
        "delete_one _id (retryable)",
        latencies(n, |k| {
            let coll = coll.clone();
            let i: i32 = 1_000_000 + k;
            async move {
                coll.delete_one(doc! { "_id": i }, None).await?;
                Ok(doc! { "ok": 1_i32 })
            }
        })
        .await,
    );
    show(
        "run_command delete (no lsid)",
        latencies(n, |k| {
            let db = db.clone();
            let i: i32 = 1_000_000 + k;
            async move {
                db.run_command(
                    doc! { "delete": "c", "deletes": [doc! { "q": { "_id": i }, "limit": 0_i32 }], "$db": "p0w" },
                    None,
                )
                .await
            }
        })
        .await,
    );
    show(
        "find_one _id",
        latencies(n, |k| {
            let coll = coll.clone();
            let i = k % 500_000;
            async move {
                let r = coll.find_one(doc! { "_id": i }, None).await?;
                match r {
                    Some(_) => Ok(doc! { "ok": 1_i32 }),
                    None => Err(mongodb::error::Error::custom("missing doc")),
                }
            }
        })
        .await,
    );
    show(
        "run_command find (no lsid)",
        latencies(n, |k| {
            let db = db.clone();
            let i = k % 500_000;
            async move {
                db.run_command(
                    doc! { "find": "c", "filter": { "_id": i }, "batchSize": 1_i32, "$db": "p0w" },
                    None,
                )
                .await
            }
        })
        .await,
    );
}
