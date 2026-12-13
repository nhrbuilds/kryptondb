//! Churn benchmark: repeat create -> use -> drop lifecycles and report how much
//! memory the process retains per lifecycle.
//!
//! A disposable database is only disposable if discarding it costs nothing, and
//! that includes memory: a runtime that leaks a little on every branch would
//! look fine for an hour and fall over on the thousandth agent. This measures
//! the retained bytes per lifecycle so "we do not leak" is a number rather than
//! a claim.
//!
//! Run: cargo run --release -p kryptondb-core --example churn [-- --lifecycles 10000 --docs 1000]

use bson::doc;
use kryptondb_core::Engine;
use std::time::Instant;

fn rss_bytes() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    let kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|n| n.parse::<u64>().ok())
                        .unwrap_or(0);
                    return kb * 1024;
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
    let flag = |name: &str, default: usize| -> usize {
        args.windows(2)
            .find(|w| w[0] == name)
            .and_then(|w| w[1].parse().ok())
            .unwrap_or(default)
    };
    let lifecycles = flag("--lifecycles", 10_000);
    let docs = flag("--docs", 1_000);

    let engine = Engine::new();
    let seed: Vec<_> = (0..docs)
        .map(|i| doc! {"_id": i as i64, "v": "x".repeat(40)})
        .collect();
    engine.insert_documents("seed", "c", seed).unwrap();
    println!(
        "template: {docs} docs, est bytes={}, rss={}MB",
        engine.estimate_runtime_bytes(),
        rss_bytes() / (1024 * 1024)
    );

    // One lifecycle: fork the template, write into the branch, discard it. The
    // write is what makes the branch diverge, which is the case that matters:
    // an untouched branch shares everything and costs nothing to drop.
    //
    // Returns how long the drop itself took. That is the number that reveals
    // reaper saturation: when the retire queue fills, a drop falls back to an
    // inline free and this climbs with the template's size.
    let lifecycle = |index: usize| -> u128 {
        let name = format!("churn_{index}");
        engine.fork_database("seed", &name).expect("fork");
        engine
            .insert_documents(
                &name,
                "c",
                (0..10)
                    .map(|j| doc! {"_id": format!("d{j}"), "branch": name.clone()})
                    .collect(),
            )
            .expect("branch write");
        let started = Instant::now();
        engine.drop_database(&name).unwrap();
        started.elapsed().as_nanos()
    };

    // Warm up so the allocator and the reaper thread are both past their
    // first-use costs before the measured window opens.
    for index in 0..200 {
        let _ = lifecycle(index);
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let baseline_rss = rss_bytes();
    let baseline_est = engine.estimate_runtime_bytes();
    println!(
        "after warmup: rss={}MB est bytes={}",
        baseline_rss / (1024 * 1024),
        baseline_est
    );

    let checkpoints = [lifecycles / 3, (lifecycles * 2) / 3, lifecycles];
    let started = Instant::now();
    let mut previous = 0usize;
    let mut drop_nanos_total: u128 = 0;
    for checkpoint in checkpoints {
        for index in previous..checkpoint {
            drop_nanos_total += lifecycle(index);
        }
        previous = checkpoint;
        // The reaper frees retired states on its own thread, so a sample taken
        // the instant a drop returns would read the not-yet-freed memory.
        std::thread::sleep(std::time::Duration::from_millis(1000));
        let rss = rss_bytes();
        let est = engine.estimate_runtime_bytes();
        let retained = rss.saturating_sub(baseline_rss);
        println!(
            "after {checkpoint} lifecycles: rss={}MB est bytes={} retained_vs_baseline={}KB mean_drop={}us",
            rss / (1024 * 1024),
            est,
            retained / 1024,
            drop_nanos_total / checkpoint as u128 / 1_000
        );
    }
    let elapsed = started.elapsed();
    println!(
        "{} lifecycles in {:.2}s ({:.1}/s), live databases={}",
        lifecycles,
        elapsed.as_secs_f64(),
        lifecycles as f64 / elapsed.as_secs_f64(),
        engine.list_databases().len()
    );
    println!("DONE");
}
