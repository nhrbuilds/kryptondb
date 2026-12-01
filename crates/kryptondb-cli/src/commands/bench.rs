//! Run the built-in in-memory fork benchmark.

use bson::doc;
use kryptondb_core::Engine;

use crate::cli::BenchArgs;

pub(super) async fn run(args: BenchArgs) {
    let engine = Engine::new();
    let total = args.docs;
    let batch = 5_000usize;
    let mut inserted = 0usize;
    let t0 = std::time::Instant::now();
    while inserted < total {
        let n = batch.min(total - inserted);
        let mut docs = Vec::with_capacity(n);
        for i in 0..n {
            docs.push(doc! { "i": (inserted + i) as i64, "v": format!("doc-{}", inserted + i) });
        }
        engine
            .insert_documents("bench_db", "items", docs)
            .expect("insert");
        inserted += n;
    }
    let insert_ms = t0.elapsed().as_millis();
    println!("insert {} docs in {}ms", total, insert_ms);

    let times = engine.bench_fork_latency("bench_db", args.trials);
    if times.is_empty() {
        return;
    }
    let p50 = times[times.len() / 2];
    let p99 = times[(times.len() as f64 * 0.99) as usize].min(times[times.len() - 1]);
    println!("fork p50={}µs p99={}µs (trials={})", p50, p99, times.len());
    let count = engine.count_documents("bench_db", "items").unwrap_or(0);
    println!("bench_db.items count={} (expected {})", count, total);
}
