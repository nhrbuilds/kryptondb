//! Single-document insert attribution (untracked): where does the
//! per-command time go?
//!
//! cargo run --release -p mgx-cli --example insert_one_probe -- <uri>
use bson::{doc, Document};
use mongodb::Client;
use std::time::Instant;

#[tokio::main]
async fn main() {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "mongodb://127.0.0.1:27019".into());
    let client = Client::with_uri_str(&url).await.expect("connect");
    let db = client.database("one");
    db.drop(None).await.ok();
    let coll = db.collection::<Document>("c");

    // Seed 200k documents so the collection is realistically sized.
    let batch: Vec<Document> = (0..2_000)
        .map(|j| {
            let id = j as i64;
            doc! {
                "_id": id, "i": id, "g": (id % 100) as i32,
                "s": format!("user{id}"),
                "tags": [format!("t{}", id % 7), "bench"],
                "nested": { "k": (id % 10) as i32, "v": "hello-world-0123456789" },
            }
        })
        .collect();
    for k in 0..100 {
        let docs: Vec<Document> = batch
            .iter()
            .map(|d| {
                let mut d = d.clone();
                let base = d.get("_id").and_then(|v| v.as_i64()).unwrap_or(0);
                d.insert("_id", k * 2_000 + base);
                d
            })
            .collect();
        coll.insert_many(docs, None).await.expect("seed");
    }

    // One document at a time.
    let mut lat = Vec::new();
    for i in 0..200i64 {
        let d = doc! { "_id": 1_000_000 + i, "i": i, "s": "x" };
        let t = Instant::now();
        coll.insert_one(d, None).await.expect("insert");
        lat.push(t.elapsed().as_nanos() as f64 / 1000.0);
    }
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{url}\n  insert_one p50 {:.1} us, p95 {:.1} us, min {:.1} us",
        lat[100], lat[190], lat[0]
    );

    // A ping: the round trip with no work at all.
    let mut lat = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        client
            .database("admin")
            .run_command(doc! { "ping": 1 }, None)
            .await
            .expect("ping");
        lat.push(t.elapsed().as_nanos() as f64 / 1000.0);
    }
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("  ping p50 {:.1} us, min {:.1} us", lat[100], lat[0]);
}
