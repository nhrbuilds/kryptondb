//! Density benchmark: retain 1000 branches, measure fork latency at scale,
//! per-branch divergence cost, and process RSS.
//!
//! Run: cargo run --release -p kryptondb-core --example density [--branches 1000] [--docs 10000]

use bson::doc;
use kryptondb_core::Engine;
use std::time::Instant;

fn rss_mb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
            for line in s.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    return rest
                        .split_whitespace()
                        .next()
                        .and_then(|n| n.parse::<u64>().ok())
                        .unwrap_or(0)
                        / 1024;
                }
            }
        }
        0
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let branches: usize = args
        .windows(2)
        .find(|w| w[0] == "--branches")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(1000);
    let docs_per: usize = args
        .windows(2)
        .find(|w| w[0] == "--docs")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(10_000);
    let e = Engine::new();

    println!("seed: insert {} docs", docs_per);
    let t0 = Instant::now();
    for chunk in 0..(docs_per / 5_000 + 1) {
        let n = (docs_per - chunk * 5_000).min(5_000);
        if n == 0 {
            break;
        }
        let docs: Vec<_> = (0..n)
            .map(|i| doc! {"_id": (chunk * 5_000 + i) as i64, "v": "x".repeat(40)})
            .collect();
        e.insert_documents("seed", "c", docs).unwrap();
    }
    let seed_ms = t0.elapsed().as_millis();
    println!(
        "seed inserted in {}ms, est bytes={}",
        seed_ms,
        e.estimate_runtime_bytes()
    );

    // Phase 1: retained fan-out
    let mut times = Vec::with_capacity(branches);
    for i in 0..branches {
        let t = Instant::now();
        let name = format!("branch_{}", i);
        e.fork_database("seed", &name).expect("fork");
        times.push(t.elapsed().as_micros());
    }
    times.sort_unstable();
    let p50 = times[times.len() / 2];
    let p99 = times[(times.len() as f64 * 0.99) as usize];
    let max = *times.last().unwrap();
    let live = e.list_databases().len();
    println!("1,000-branch fan-out ({} live DBs {})", branches, live);
    println!(
        "  fork p50={}µs p99={}µs max={}µs total={}ms",
        p50,
        p99,
        max,
        times.iter().sum::<u128>() / 1000
    );
    println!(
        "  est runtime bytes={} rss={}MB",
        e.estimate_runtime_bytes(),
        rss_mb()
    );
    // The logical sum above counts every branch's inherited collections in
    // full, so it over-reports by roughly the branch count. The resident
    // estimate deduplicates by `Arc` identity and counts each shared record
    // once. O(total documents), so it is printed here and never used on a
    // write path.
    println!(
        "  resident bytes={} (logical sum over-reports {}x) rss={}MB",
        e.estimate_resident_bytes(),
        e.estimate_runtime_bytes() / e.estimate_resident_bytes().max(1),
        rss_mb()
    );

    // Phase 2: per-branch divergence (10 docs each)
    let t0 = Instant::now();
    for i in 0..branches {
        let name = format!("branch_{}", i);
        let docs: Vec<_> = (0..10)
            .map(|j| doc! {"_id": format!("d{}", j), "branch": name.clone()})
            .collect();
        e.insert_documents(&name, "c", docs).unwrap();
        let c = e.count_documents(&name, "c").unwrap();
        assert_eq!(c, docs_per + 10, "branch {} isolated count", i);
    }
    println!(
        "divergence: 10 docs/branch in {}ms, est bytes={} rss={}MB",
        t0.elapsed().as_millis(),
        e.estimate_runtime_bytes(),
        rss_mb()
    );
    println!(
        "  resident bytes={} own bytes={} rss={}MB",
        e.estimate_resident_bytes(),
        e.estimate_runtime_own_bytes(),
        rss_mb()
    );

    // Phase 3: drop storm
    let t0 = Instant::now();
    for i in 0..branches {
        e.drop_database(&format!("branch_{}", i)).unwrap();
    }
    println!(
        "drop {} branches in {}ms, est bytes={} rss={}MB, live={}",
        branches,
        t0.elapsed().as_millis(),
        e.estimate_runtime_bytes(),
        rss_mb(),
        e.list_databases().len()
    );

    println!("DONE");
}
