//! Insert attribution (untracked): how much of the insert is the client and
//! how much is the server?  Reads `serverStatus`'s insert counters.
//!
//! cargo run --release -p mgx-cli --example insert_attrib -- <uri>
use bson::{doc, Document};
use mongodb::Client;
use std::time::Instant;

const BATCH: usize = 2_000;
const BATCHES: usize = 50;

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
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "mongodb://127.0.0.1:27019".into());
    let client = Client::with_uri_str(&url).await.expect("connect");
    let db = client.database("attr");
    db.drop(None).await.ok();
    let coll = db.collection::<Document>("c");

    let before = client
        .database("admin")
        .run_command(doc! { "serverStatus": 1 }, None)
        .await
        .ok();

    let t = Instant::now();
    for k in 0..BATCHES {
        coll.insert_many(bench_docs(k), None).await.expect("insert");
    }
    let wall = t.elapsed();
    let docs = BATCHES * BATCH;
    println!(
        "{url}\n  wall: {:.3}s -> {:.3} us/doc",
        wall.as_secs_f64(),
        wall.as_nanos() as f64 / docs as f64 / 1000.0
    );

    let after = client
        .database("admin")
        .run_command(doc! { "serverStatus": 1 }, None)
        .await
        .ok();

    if let (Some(b), Some(a)) = (before, after) {
        let bc = b.get_document("opcounters").cloned().unwrap_or_default();
        let ac = a.get_document("opcounters").cloned().unwrap_or_default();
        let pick = |d: &Document, name: &str| d.get_document(name).cloned().unwrap_or_default();
        let metrics = |d: &Document| {
            d.get_document("metrics")
                .and_then(|m| m.get_document("commands").cloned())
                .unwrap_or_default()
        };
        let bm = metrics(&b);
        let am = metrics(&a);
        let gi = |d: &Document| {
            d.get_document("insert")
                .map(|c| c.get("total").and_then(|v| v.as_i64()).unwrap_or(0))
                .unwrap_or(0)
        };
        let dtotal = gi(&am) - gi(&bm);
        println!(
            "  server insert total: {} us for {docs} docs -> {:.3} us/doc (server-side)",
            dtotal,
            dtotal as f64 / docs as f64
        );
        for name in ["insert", "insertCommand", "query", "command"] {
            let g = |d: &Document| {
                d.get_document(name)
                    .map(|c| {
                        (
                            c.get("ops").and_then(|v| v.as_i64()).unwrap_or(0),
                            c.get("total").and_then(|v| v.as_i64()).unwrap_or(0),
                        )
                    })
                    .unwrap_or((0, 0))
            };
            let (bo, bt) = g(&bm);
            let (ao, at) = g(&am);
            if ao - bo != 0 {
                println!(
                    "  metrics.commands.{name}: ops {}, total {} us -> {:.3} us/doc",
                    ao - bo,
                    at - bt,
                    (at - bt) as f64 / (ao - bo) as f64
                );
            }
        }
        for name in ["insertCommand", "insert", "command"] {
            let (bo, bt) = {
                let c = pick(&bc, name);
                (
                    c.get("ops").and_then(|v| v.as_i64()).unwrap_or(0),
                    c.get("time").and_then(|v| v.as_i64()).unwrap_or(0),
                )
            };
            let (ao, at) = {
                let c = pick(&ac, name);
                (
                    c.get("ops").and_then(|v| v.as_i64()).unwrap_or(0),
                    c.get("time").and_then(|v| v.as_i64()).unwrap_or(0),
                )
            };
            let (dops, dtime) = (ao - bo, at - bt);
            if dops != 0 {
                println!(
                    "  opcounters.{name}: ops {dops}, time {dtime} -> {:.3} us/doc",
                    dtime as f64 / dops as f64
                );
            }
        }
    } else {
        println!("  (no serverStatus)");
    }
}
