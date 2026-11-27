//! Wire bulk-insert attribution: insert_many batches of 2000 docs at 500k
//! against the running server (MGX_URL), steady state, for perf attribution.
//!
//! cargo run --release -p mgx-cli --example wire_bulk
use bson::{doc, Document};
use mongodb::Client;
use std::time::Instant;

const N: usize = 500_000;
const BATCH: usize = 2_000;

fn bench_docs(k: usize) -> Vec<Document> {
    (0..BATCH)
        .map(|j| {
            let id = (k * BATCH + j) as i64;
            doc! {
                "_id": id, "i": id, "g": (id % 100) as i32,
                "s": format!("user{id}"),
                "tags": [format!("t{}", id % 7), "bench"],
                "nested": { "k": (id % 10) as i32, "v": "hello-world-0123456789" },
                "ts": bson::DateTime::from_millis(1_700_000_000_000 + id),
            }
        })
        .collect()
}

#[tokio::main]
async fn main() {
    let url = std::env::var("MGX_URL").unwrap_or_else(|_| "mongodb://127.0.0.1:27019".into());
    let client = Client::with_uri_str(&url).await.expect("connect");
    let db = client.database("wb");
    db.drop(None).await.ok();
    let coll = db.collection::<Document>("c");

    let t0 = Instant::now();
    for chunk in 0..(N / BATCH) {
        coll.insert_many(bench_docs(chunk), None)
            .await
            .expect("insert");
    }
    let seed = t0.elapsed().as_secs_f64();
    println!(
        "seed {N} via wire: {:.1}s ({:.1}k docs/s)",
        seed,
        N as f64 / seed / 1e3
    );
    let base = N / BATCH;
    for round in 0..3u32 {
        let t1 = Instant::now();
        for k in 0..25u32 {
            let kk = base + round as usize * 25 + k as usize;
            coll.insert_many(bench_docs(kk), None)
                .await
                .expect("insert");
        }
        let per = t1.elapsed().as_nanos() as f64 / (25 * BATCH) as f64 / 1e3;
        println!("steady-state: {:>8.3} us/doc", per);
    }
}
