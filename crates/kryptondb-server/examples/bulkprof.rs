//! Bulk-insert profiler: seed 500k docs through the public wire path, then
//! keep inserting fresh batches. Run under `perf record` to attribute the
//! per-doc cost (the wire path is the whole story: parse -> checks -> store
//! -> watch events).
use bson::{doc, Document};
use kryptondb_core::Engine;
use std::sync::Arc;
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

fn main() {
    let engine = Arc::new(Engine::new());
    let db = "bp";
    let t0 = Instant::now();
    for chunk in 0..(N / BATCH) {
        engine
            .insert_documents(db, "c", bench_docs(chunk))
            .expect("seed");
    }
    let seed_s = t0.elapsed().as_secs_f64();
    println!(
        "seed {N} docs: {:.1}s ({:.1}k docs/s)",
        seed_s,
        N as f64 / seed_s / 1e3
    );
    // Timed follow-up batches: fresh ids above the seed range.
    let base = N / BATCH;
    for round in 0..5u32 {
        let t1 = Instant::now();
        for k in 0..25u32 {
            let kk = base + round as usize * 25 + k as usize;
            let _ = engine.insert_documents_reporting(
                db,
                "c",
                bench_docs(kk)
                    .into_iter()
                    .filter_map(kryptondb_core::raw::StoredDoc::from_document)
                    .collect(),
                true,
            );
        }
        let per = t1.elapsed().as_nanos() as f64 / (25 * BATCH) as f64 / 1e3;
        println!("steady-state: {:>8.3} us/doc", per);
    }
    // Micro costs, standalone (kryptondb_core::collection::doc_bytes is public).
    let docs = bench_docs(0);
    fn size(d: &Document) -> u64 {
        std::hint::black_box(kryptondb_core::collection::doc_bytes(d))
    }
    fn deep_clone(d: &Document) -> u64 {
        let c = std::hint::black_box(d.clone());
        kryptondb_core::collection::doc_bytes(&c)
    }
    for (label, iters, f) in [
        ("doc_bytes", 20_000usize, size as fn(&Document) -> u64),
        (
            "doc clone (+size)",
            20_000,
            deep_clone as fn(&Document) -> u64,
        ),
    ] {
        let t2 = Instant::now();
        for k in 0..iters {
            f(&docs[k % BATCH]);
        }
        println!(
            "{:<12} {:>8.3} us/doc",
            label,
            t2.elapsed().as_nanos() as f64 / iters as f64 / 1e3
        );
    }
}
