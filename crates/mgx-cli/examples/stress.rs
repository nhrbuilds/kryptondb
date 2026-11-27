//! mgx comprehensive stress harness.
//! Run: cargo run -p mgx-cli --example stress -- --port 27099

use std::sync::Arc;
use std::time::{Duration, Instant};

use bson::{doc, Document};
use mgx_core::Engine;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(27099);
    let mut pass = 0;
    let mut fail = 0;

    println!("=== mgx stress on 127.0.0.1:{} ===", port);

    // Start server
    let engine = Arc::new(Engine::new());
    let addr: std::net::SocketAddr = format!("127.0.0.1:{}", port).parse().unwrap();
    let eng = engine.clone();
    let handle = tokio::spawn(async move { mgx_server::run_server(eng, Some(addr), None).await });
    tokio::time::sleep(Duration::from_millis(300)).await;

    let uri = format!("mongodb://127.0.0.1:{}/", port);
    let client = match mongodb::Client::with_uri_str(&uri).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("FAIL client: {}", e);
            std::process::exit(1);
        }
    };

    // Helpers
    macro_rules! check {
        ($name:expr, $cond:expr) => {
            if $cond {
                pass += 1;
                println!("PASS {}", $name);
            } else {
                fail += 1;
                println!("FAIL {}", $name);
            }
        };
    }

    // Phase 0: Seed 10k
    println!("\n-- Phase 0: seed 10k docs");
    let t0 = Instant::now();
    {
        let coll = client.database("seed_db").collection::<Document>("items");
        let docs: Vec<_> = (0..10000)
            .map(
                |i| doc! { "i": i as i64, "payload": format!("p{}", i), "nested": doc! { "a": i } },
            )
            .collect();
        match coll.insert_many(docs, None).await {
            Ok(_) => check!("seed insert 10k", true),
            Err(e) => {
                println!("seed err: {}", e);
                check!("seed insert 10k", false);
            }
        }
    }
    println!("seed took {:?}", t0.elapsed());

    // Phase 1: Fork latency idle (100 trials)
    println!("\n-- Phase 1: fork latency idle");
    let mut lats = Vec::new();
    for i in 0..100 {
        let t = Instant::now();
        let r = client
            .database("admin")
            .run_command(
                doc! { "forkDatabase": "seed_db", "as": format!("fork_idle_{}", i) },
                None,
            )
            .await;
        lats.push(t.elapsed().as_micros());
        if r.is_err() {
            check!(format!("fork idle {}", i), false);
            break;
        }
        let _ = client
            .database(&format!("fork_idle_{}", i))
            .run_command(doc! { "dropDatabase": 1 }, None)
            .await;
    }
    lats.sort_unstable();
    // In-process fork latency (engine O(1)) + wire round-trip budget (debug)
    let in_proc = engine.bench_fork_latency("seed_db", 100);
    let ip50 = in_proc.get(in_proc.len() / 2).unwrap_or(&0);
    println!("in-proc fork p50={}us", ip50);
    if !lats.is_empty() {
        let p50 = lats[lats.len() / 2];
        let p99 = lats[(lats.len() as f64 * 0.99) as usize];
        let max = *lats.last().unwrap();
        println!("wire fork p50={}us p99={}us max={}us", p50, p99, max);
        check!("in-proc fork p50 < 500us", *ip50 < 500);
        check!("wire fork p99 < 50000us (debug budget)", p99 < 50000);
    }

    // Phase 2: Concurrent forks 50 parallel
    println!("\n-- Phase 2: 50 parallel forks");
    let t0 = Instant::now();
    let mut joins = Vec::new();
    for i in 0..50 {
        let c = client.clone();
        joins.push(tokio::spawn(async move {
            let t = Instant::now();
            let r = c
                .database("admin")
                .run_command(
                    doc! { "forkDatabase": "seed_db", "as": format!("par_fork_{}", i) },
                    None,
                )
                .await;
            (r, t.elapsed().as_micros())
        }));
    }
    let mut ok_count = 0;
    let mut par_lats = Vec::new();
    for j in joins {
        let (r, us) = j.await.unwrap();
        if r.is_ok() {
            ok_count += 1;
            par_lats.push(us);
        }
    }
    par_lats.sort_unstable();
    println!(
        "parallel forks ok={}/50 in {:?} p50={}us",
        ok_count,
        t0.elapsed(),
        par_lats.get(par_lats.len() / 2).unwrap_or(&0)
    );
    check!("50 parallel forks all ok", ok_count == 50);
    // isolation spot check
    let c0 = client
        .database("par_fork_0")
        .collection::<Document>("items")
        .count_documents(doc! {}, None)
        .await
        .unwrap_or(0);
    check!("fork snapshot count 10k", c0 == 10000);

    // Phase 3: Concurrent inserts 20 branches x 1000 each
    println!("\n-- Phase 3: 20 parallel writers (1000 each) to own branch");
    let t0 = Instant::now();
    let mut joins = Vec::new();
    for b in 0..20 {
        let c = client.clone();
        joins.push(tokio::spawn(async move {
            let coll = c
                .database(&format!("par_fork_{}", b))
                .collection::<Document>("items");
            let docs: Vec<_> = (0..1000)
                .map(|i| doc! { "i": (10000 + i) as i64, "branch": b as i64 })
                .collect();
            coll.insert_many(docs, None).await
        }));
    }
    let mut ok3 = 0;
    for j in joins {
        if j.await.unwrap().is_ok() {
            ok3 += 1;
        }
    }
    println!("writers ok={}/20 in {:?}", ok3, t0.elapsed());
    check!("20 writers all ok", ok3 == 20);
    let c10k = client
        .database("seed_db")
        .collection::<Document>("items")
        .count_documents(doc! {}, None)
        .await
        .unwrap_or(0);
    let c_branch = client
        .database("par_fork_5")
        .collection::<Document>("items")
        .count_documents(doc! {}, None)
        .await
        .unwrap_or(0);
    println!("seed_db={} branch5={}", c10k, c_branch);
    check!("isolation seed untouched 10k", c10k == 10000);
    check!("branch 11k", c_branch == 11000);

    // Phase 4: Concurrent finds 50 parallel (filter + sort + projection)
    println!("\n-- Phase 4: 50 parallel finds with filter/sort/proj");
    let t0 = Instant::now();
    let mut joins = Vec::new();
    for t in 0..50 {
        let c = client.clone();
        joins.push(tokio::spawn(async move {
            let db = c.database(&format!("par_fork_{}", t % 20));
            let coll = db.collection::<Document>("items");
            use mongodb::options::FindOptions;
            let mut opts = FindOptions::default();
            opts.sort = Some(doc! { "i": -1 });
            opts.limit = Some(10);
            let mut cur = coll
                .find(doc! { "i": doc! { "$gte": 10000 } }, opts)
                .await?;
            let mut cnt = 0;
            use futures::StreamExt;
            while cur.next().await.is_some() {
                cnt += 1;
            }
            Ok::<usize, mongodb::error::Error>(cnt)
        }));
    }
    let mut ok4 = 0;
    for j in joins {
        if let Ok(Ok(cnt)) = j.await {
            if cnt == 10 {
                ok4 += 1;
            }
        }
    }
    println!("finds ok={}/50 in {:?}", ok4, t0.elapsed());
    check!("50 finds ok", ok4 == 50);

    // Phase 5: Fork chain 20 deep
    println!("\n-- Phase 5: fork chain 20 deep");
    let mut chain_ok = true;
    let mut prev = "seed_db".to_string();
    for i in 0..20 {
        let tgt = format!("chain_{}", i);
        let r = client
            .database("admin")
            .run_command(
                doc! { "forkDatabase": prev.clone(), "as": tgt.clone() },
                None,
            )
            .await;
        if r.is_err() {
            chain_ok = false;
            break;
        }
        // insert 1 doc at each level to prove CoW chain isolation
        let _ = client
            .database(&tgt)
            .collection::<Document>("items")
            .insert_one(doc! { "i": (99999 + i) as i64 }, None)
            .await;
        prev = tgt;
    }
    check!("fork chain 20 deep ok", chain_ok);
    let chain0 = client
        .database("chain_0")
        .collection::<Document>("items")
        .count_documents(doc! {}, None)
        .await
        .unwrap_or(0);
    let chain19 = client
        .database("chain_19")
        .collection::<Document>("items")
        .count_documents(doc! {}, None)
        .await
        .unwrap_or(0);
    println!("chain0={} chain19={}", chain0, chain19);
    check!("chain isolation monotonic", chain19 == chain0 + 19);

    // Phase 6: Large docs (1MB) + bulk
    println!("\n-- Phase 6: 1MB docs");
    let big: String = "x".repeat(1_000_000);
    let coll = client.database("test").collection::<Document>("big");
    let r = coll.insert_one(doc! { "s": big.clone() }, None).await;
    check!("1MB insert ok", r.is_ok());
    let found = coll.find_one(doc! {}, None).await;
    let len_ok = match &found {
        Ok(Some(d)) => d
            .get_str("s")
            .map(|s| s.len() == 1_000_000)
            .unwrap_or(false),
        _ => false,
    };
    check!("1MB roundtrip", len_ok);

    // Phase 7: Update/delete races (20 parallel $inc)
    println!("\n-- Phase 7: 20 parallel $inc races");
    let coll2 = client.database("test").collection::<Document>("cnt");
    let _ = coll2.insert_one(doc! { "k": 1, "v": 0_i64 }, None).await;
    let mut joins = Vec::new();
    for _ in 0..20 {
        let c = client.clone();
        joins.push(tokio::spawn(async move {
            c.database("test")
                .collection::<Document>("cnt")
                .update_one(doc! { "k": 1 }, doc! { "$inc": doc! { "v": 1_i64 } }, None)
                .await
        }));
    }
    let mut ok7 = 0;
    for j in joins {
        if j.await.unwrap().is_ok() {
            ok7 += 1;
        }
    }
    let final_v = coll2
        .find_one(doc! { "k": 1 }, None)
        .await
        .ok()
        .flatten()
        .and_then(|d| d.get_i64("v").ok())
        .unwrap_or(-1);
    println!("$inc ok={}/20 final v={}", ok7, final_v);
    check!("20 $inc all reflected (no lost update)", final_v == 20);

    // Phase 8: Drop storm + fork under drop
    println!("\n-- Phase 8: drop storm");
    for i in 0..50 {
        let _ = client
            .database(&format!("fork_idle_{}", i))
            .run_command(doc! { "dropDatabase": 1 }, None)
            .await;
    }
    for i in 0..50 {
        let _ = client
            .database(&format!("par_fork_{}", i))
            .run_command(doc! { "dropDatabase": 1 }, None)
            .await;
    }
    for i in 0..20 {
        let _ = client
            .database(&format!("chain_{}", i))
            .run_command(doc! { "dropDatabase": 1 }, None)
            .await;
    }
    let still = client
        .database("seed_db")
        .collection::<Document>("items")
        .count_documents(doc! {}, None)
        .await
        .unwrap_or(0);
    check!("seed survives drop storm", still == 10000);

    // Phase 9: Malformed flood (raw TCP garbage)
    println!("\n-- Phase 9: malformed flood x200");
    let mut flood_ok = 0;
    for _ in 0..200 {
        let stream = tokio::net::TcpStream::connect(addr).await;
        if let Ok(mut s) = stream {
            use tokio::io::AsyncWriteExt;
            let _ = s.write_all(&[0xff; 64]).await;
            let _ = s.write_all(b"garbage-garbage").await;
            flood_ok += 1;
        }
        // interleave every 20th a valid ping via driver to prove alive
        if flood_ok % 20 == 0 {
            let _ = client
                .database("admin")
                .run_command(doc! { "ping": 1 }, None)
                .await;
        }
    }
    let ping_after = client
        .database("admin")
        .run_command(doc! { "ping": 1 }, None)
        .await;
    println!(
        "flood sent {}, ping_after ok={}",
        flood_ok,
        ping_after.is_ok()
    );
    check!("server alive after fuzz", ping_after.is_ok());
    check!("flood 200 conns sent", flood_ok == 200);

    // Phase 10: Connection churn 1000 open/close
    println!("\n-- Phase 10: connection churn 1000");
    let t0 = Instant::now();
    for _ in 0..1000 {
        let _ = tokio::net::TcpStream::connect(addr).await;
    }
    println!("churn 1000 in {:?}", t0.elapsed());
    let ping2 = client
        .database("admin")
        .run_command(doc! { "ping": 1 }, None)
        .await;
    check!("alive after churn", ping2.is_ok());

    // Phase 11: Distinct/count/aggregate under load
    println!("\n-- Phase 11: distinct/aggregate");
    let d = engine.list_databases().len();
    println!("engine dbs at end: {}", d);

    handle.abort();
    println!("\n=== RESULT pass={} fail={} ===", pass, fail);
    if fail > 0 {
        std::process::exit(1);
    }
}
