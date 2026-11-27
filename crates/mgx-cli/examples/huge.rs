//! Huge production comparison: mgx vs real mongod 8.3
//! Run: cargo run -p mgx-cli --example huge -- --flash mongodb://127.0.0.1:28017 --real mongodb://127.0.0.1:27017 --docs 500000

use bson::{doc, Document};
use std::time::{Duration, Instant};

async fn bench_insert(
    client: &mongodb::Client,
    db_name: &str,
    coll_name: &str,
    total: usize,
) -> (Duration, Vec<u128>) {
    let coll = client.database(db_name).collection::<Document>(coll_name);
    let _ = coll.drop(None).await;
    let batch = 20000usize;
    let mut batch_lats = Vec::new();
    let t0 = Instant::now();
    let mut inserted = 0usize;
    while inserted < total {
        let n = batch.min(total - inserted);
        let docs: Vec<_> = (0..n).map(|i| {
            let idx = (inserted + i) as i64;
            doc! { "i": idx, "payload": format!("p{}", idx), "nested": doc! { "k": idx % 100, "v": "hello-world-0123456789" } }
        }).collect();
        let bt = Instant::now();
        let _ = coll.insert_many(docs, None).await.expect("insert");
        batch_lats.push(bt.elapsed().as_micros());
        inserted += n;
        if inserted.is_multiple_of(100_000) {
            println!(
                "  inserted {}/{} elapsed {:?}",
                inserted,
                total,
                t0.elapsed()
            );
        }
    }
    batch_lats.sort_unstable();
    (t0.elapsed(), batch_lats)
}

async fn bench_find(client: &mongodb::Client, db_name: &str, coll_name: &str) -> (Duration, usize) {
    let coll = client.database(db_name).collection::<Document>(coll_name);
    use mongodb::options::FindOptions;
    let mut opts = FindOptions::default();
    opts.sort = Some(doc! { "i": -1 });
    opts.limit = Some(100);
    // Force batchSize for flash cursor pagination honesty
    opts.batch_size = Some(100);
    let t0 = Instant::now();
    let mut cur = coll
        .find(doc! { "i": doc! { "$gte": 400000 } }, opts)
        .await
        .expect("find");
    use futures::StreamExt;
    let mut cnt = 0;
    while let Some(r) = cur.next().await {
        if r.is_ok() {
            cnt += 1;
        }
    }
    (t0.elapsed(), cnt)
}

async fn bench_count(client: &mongodb::Client, db_name: &str, coll_name: &str) -> (Duration, i64) {
    let coll = client.database(db_name).collection::<Document>(coll_name);
    let t0 = Instant::now();
    let n = coll
        .count_documents(doc! { "i": doc! { "$gte": 400000 } }, None)
        .await
        .unwrap_or(0);
    (t0.elapsed(), n as i64)
}

async fn bench_update(
    client: &mongodb::Client,
    db_name: &str,
    coll_name: &str,
) -> (Duration, usize) {
    let coll = client.database(db_name).collection::<Document>(coll_name);
    let t0 = Instant::now();
    let r = coll
        .update_many(
            doc! { "i": doc! { "$gte": 400000 } },
            doc! { "$inc": doc! { "i": 1_i64 } },
            None,
        )
        .await;
    let m = r.map(|x| x.matched_count as usize).unwrap_or(0);
    (t0.elapsed(), m)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut flash_uri = "mongodb://127.0.0.1:28017".to_string();
    let mut real_uri = "mongodb://127.0.0.1:27017".to_string();
    let mut total = 500_000usize;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--flash" => {
                flash_uri = args[i + 1].clone();
                i += 2;
            }
            "--real" => {
                real_uri = args[i + 1].clone();
                i += 2;
            }
            "--docs" => {
                total = args[i + 1].parse().unwrap_or(500_000);
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }
    println!("=== HUGE BENCH total={} docs ===", total);
    println!("flash: {}  real: {}", flash_uri, real_uri);
    let flash = mongodb::Client::with_uri_str(&flash_uri)
        .await
        .expect("flash client");
    let real = mongodb::Client::with_uri_str(&real_uri)
        .await
        .expect("real client");

    // Cleanup stray bench DBs from previous runs
    let _ = flash
        .database("bench_flash")
        .run_command(doc! { "dropDatabase": 1 }, None)
        .await;
    let _ = real
        .database("bench_real")
        .run_command(doc! { "dropDatabase": 1 }, None)
        .await;

    // 1) Bulk insert
    println!("\n[1] Bulk insert {} docs (batch 20000)", total);
    let (d_flash, l_flash) = bench_insert(&flash, "bench_flash", "hot", total).await;
    println!(
        "flash: {:?} throughput {:.0} docs/s p50={}us p99={}us",
        d_flash,
        total as f64 / d_flash.as_secs_f64(),
        l_flash[l_flash.len() / 2],
        l_flash[(l_flash.len() as f64 * 0.99) as usize]
    );
    let (d_real, l_real) = bench_insert(&real, "bench_real", "hot", total).await;
    println!(
        "real : {:?} throughput {:.0} docs/s p50={}us p99={}us",
        d_real,
        total as f64 / d_real.as_secs_f64(),
        l_real[l_real.len() / 2],
        l_real[(l_real.len() as f64 * 0.99) as usize]
    );

    // 2) Create index on both engines
    println!("\n[2] Index i:1");
    let _ = real
        .database("bench_real")
        .collection::<Document>("hot")
        .create_index(
            mongodb::IndexModel::builder().keys(doc! { "i": 1 }).build(),
            None,
        )
        .await;
    let _ = flash
        .database("bench_flash")
        .collection::<Document>("hot")
        .create_index(
            mongodb::IndexModel::builder().keys(doc! { "i": 1 }).build(),
            None,
        )
        .await;
    println!("index create done");

    // 3) Find top 100 with filter $gte 400k sorted desc
    println!("\n[3] find $gte 400k sort i:-1 limit 100");
    let (d1, c1) = bench_find(&flash, "bench_flash", "hot").await;
    println!("flash: {:?} got {}", d1, c1);
    let (d2, c2) = bench_find(&real, "bench_real", "hot").await;
    println!("real : {:?} got {}", d2, c2);
    println!(
        "note: mgx narrows via the index but still materializes+sorts all matches; mongod uses an index-ordered scan"
    );

    // 4) Count $gte 400k
    println!("\n[4] countDocuments $gte 400k");
    let (d1, n1) = bench_count(&flash, "bench_flash", "hot").await;
    println!("flash: {:?} n={}", d1, n1);
    let (d2, n2) = bench_count(&real, "bench_real", "hot").await;
    println!("real : {:?} n={}", d2, n2);

    // 5) UpdateMany $inc $gte 400k (100k docs)
    println!("\n[5] updateMany $inc $gte 400k");
    let (d1, m1) = bench_update(&flash, "bench_flash", "hot").await;
    println!("flash: {:?} matched {}", d1, m1);
    let (d2, m2) = bench_update(&real, "bench_real", "hot").await;
    println!("real : {:?} matched {}", d2, m2);

    // 6) Fork/clone: flash O(1) vs real copy emulation (aggregate $out to new coll is O(N) for real)
    println!("\n[6] branch/clone {} doc DB", total);
    let t0 = Instant::now();
    let r = flash
        .database("admin")
        .run_command(
            doc! { "forkDatabase": "bench_flash", "as": "branch_flash" },
            None,
        )
        .await;
    println!(
        "flash forkDatabase: {:?} -> {:?}",
        t0.elapsed(),
        r.map(|d| (
            d.get_bool("forked").unwrap_or(false),
            d.get_i64("time_micros").unwrap_or(0)
        ))
    );
    // remove branch
    let _ = flash
        .database("branch_flash")
        .run_command(doc! { "dropDatabase": 1 }, None)
        .await;
    // real: emulate clone via aggregate $out (only way without dump/restore) — measure
    let t0 = Instant::now();
    let clone_coll = real
        .database("bench_real")
        .collection::<Document>("hot_clone");
    let _ = clone_coll.drop(None).await;
    let agg = real
        .database("bench_real")
        .collection::<Document>("hot")
        .aggregate(vec![doc! { "$out": "hot_clone" }], None)
        .await;
    match agg {
        Ok(_) => println!("real $out clone: {:?}", t0.elapsed()),
        Err(e) => println!("real $out clone failed: {} in {:?}", e, t0.elapsed()),
    }
    let cnt_clone = real
        .database("bench_real")
        .collection::<Document>("hot_clone")
        .count_documents(doc! {}, None)
        .await
        .unwrap_or(0);
    println!("real clone count={}", cnt_clone);
    let _ = clone_coll.drop(None).await;

    // 7) Concurrent mixed load: 50 parallel clients 30s
    println!(
        "\n[7] 50 parallel mixed (find/count) 30s — flash only (real RS under load not hammered)"
    );
    let dur = Duration::from_secs(30);
    let t_start = Instant::now();
    let ops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut joins = Vec::new();
    for _ in 0..50 {
        let c = flash.clone();
        let ops_c = ops.clone();
        joins.push(tokio::spawn(async move {
            while t_start.elapsed() < dur {
                let coll = c.database("bench_flash").collection::<Document>("hot");
                let mut o = mongodb::options::FindOptions::default();
                o.limit = Some(10);
                let mut cur = coll
                    .find(doc! { "i": doc! { "$gte": 490000 } }, o)
                    .await
                    .unwrap();
                use futures::StreamExt;
                let mut n = 0;
                while cur.next().await.is_some() {
                    n += 1;
                }
                ops_c.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
            }
        }));
    }
    for j in joins {
        let _ = j.await;
    }
    let total_ops = ops.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "flash mixed ops total docs={} in {:?} ({:.0} docs/s)",
        total_ops,
        t_start.elapsed(),
        total_ops as f64 / t_start.elapsed().as_secs_f64()
    );

    println!("\n=== END ===");
}
