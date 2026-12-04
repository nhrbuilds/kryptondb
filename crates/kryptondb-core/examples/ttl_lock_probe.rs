//! §6.2 probe: does sliding-TTL bookkeeping serialize concurrent commands?
//!
//! `get_handle` calls `touch_ttl`, which takes a process-wide `ttl.write()`
//! whenever a branch's deadline can be extended. For a TTL'd branch that is true
//! on every command; for a database with no TTL the map lookup misses and the
//! function returns without writing. So the same concurrent workload run against
//! TTL'd branches and against plain branches isolates the cost of that lock.
//!
//! Two things this probe had to get right, both learned the hard way:
//!
//! * **Fresh branches every round.** Reusing one branch set means round N runs
//!   against collections that already hold rounds 1..N-1, so later rounds are
//!   slower for reasons that have nothing to do with the lock.
//! * **Report the spread, not a verdict.** The first version printed a confident
//!   "the lock is a bottleneck" from a median whose rounds ranged 2x, and a
//!   second run at higher concurrency printed the opposite. If the ratio's range
//!   straddles 1.0 the measurement has not resolved the question, and saying so
//!   is the correct output.
//!
//! Run: cargo run --release -p kryptondb-core --example ttl_lock_probe

use bson::doc;
use kryptondb_core::Engine;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let flag = |name: &str, default: usize| -> usize {
        args.windows(2)
            .find(|w| w[0] == name)
            .and_then(|w| w[1].parse().ok())
            .unwrap_or(default)
    };
    let branches = flag("--branches", 64);
    let threads = flag("--threads", 8);
    let ops = flag("--ops", 2000);
    let rounds = flag("--rounds", 7);

    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "seed",
            "c",
            (0..1000)
                .map(|i| doc! {"_id": i as i64, "v": "x".repeat(40)})
                .collect(),
        )
        .expect("seed");

    println!("branches={branches} threads={threads} ops/thread={ops} rounds={rounds}");
    println!("(fresh branch set per round, so every round measures the same shape)");

    // Returns ops/s. Each call forks its own branch set first, so no round
    // inherits another round's collection size.
    let run = |prefix: &str, round: usize| -> f64 {
        for index in 0..branches {
            let name = format!("{prefix}_{round}_{index}");
            if prefix == "ttl" {
                engine
                    .fork_database_with_ttl(
                        "seed",
                        &name,
                        Some(std::time::Duration::from_secs(3600)),
                    )
                    .expect("ttl fork");
            } else {
                engine.fork_database("seed", &name).expect("plain fork");
            }
        }

        let started = Instant::now();
        let handles: Vec<_> = (0..threads)
            .map(|worker| {
                let engine = Arc::clone(&engine);
                let prefix = prefix.to_string();
                std::thread::spawn(move || {
                    for n in 0..ops {
                        let db = format!("{prefix}_{round}_{}", (worker + n) % branches);
                        engine
                            .insert_documents(
                                &db,
                                "c",
                                vec![doc! {
                                    "_id": format!("w{worker}_{n}"),
                                    "v": "y".repeat(40)
                                }],
                            )
                            .expect("insert");
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("worker");
        }
        let elapsed = started.elapsed().as_secs_f64();
        (threads * ops) as f64 / elapsed
    };

    // Warm up so first-touch and allocator costs are outside the measured rounds.
    run("plain", 900);
    run("ttl", 901);

    let mut ratios = Vec::new();
    for round in 0..rounds {
        // Alternate which set goes first so neither is systematically measured
        // on a warmer or colder machine.
        let (plain, ttl) = if round % 2 == 0 {
            (run("plain", round * 2), run("ttl", round * 2 + 1))
        } else {
            let ttl = run("ttl", round * 2 + 1);
            (run("plain", round * 2), ttl)
        };
        let ratio = ttl / plain;
        ratios.push(ratio);
        println!(
            "round {:>2}: plain {:>9.0} ops/s   ttl {:>9.0} ops/s   ttl/plain {:.3}",
            round + 1,
            plain,
            ttl,
            ratio
        );
    }

    let mut sorted = ratios.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).expect("finite"));
    let median = sorted[sorted.len() / 2];
    let low = sorted[0];
    let high = sorted[sorted.len() - 1];

    println!();
    println!(
        "ttl/plain ratio: median {:.3}   min {:.3}   max {:.3}",
        median, low, high
    );
    println!();
    if low > 1.0 {
        println!("verdict: TTL'd branches are consistently FASTER - the lock is not a bottleneck,");
        println!(
            "         and something else in the TTL path is faster. Investigate before trusting."
        );
    } else if high < 1.0 {
        println!("verdict: TTL'd branches are consistently SLOWER across every round.");
        println!(
            "         The write lock is a real cost. Magnitude: {:.1}% of throughput.",
            (1.0 - median) * 100.0
        );
    } else {
        println!(
            "verdict: INCONCLUSIVE. The ratio's range ({:.3}..{:.3}) straddles 1.0,",
            low, high
        );
        println!("         so run-to-run variance is larger than any effect the TTL lock has.");
        println!("         This A/B cannot resolve the question. Resolving it needs direct");
        println!("         instrumentation - count write-lock acquisitions and measure wait");
        println!("         time - which is engine work, not a benchmark.");
    }
    println!("DONE");
}
