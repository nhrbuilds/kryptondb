//! P0 sampling target: seed 500k docs (indexed), then single-doc inserts in a
//! tight loop for 60s so a sampling debugger can attribute the per-op cost.
use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let engine = Arc::new(Engine::new());
    let db = "p0l";
    for chunk in 0..500u32 {
        let batch: Vec<Document> = (0..1000)
            .map(|j| {
                let id = chunk * 1000 + j;
                doc! { "_id": id as i32, "i": id as i32, "x": (id % 9973) as i32,
                "g": (id % 100) as i32,
                "s": format!("payload-{id}-abcdefghijklmnopqrstuvwxyz0123456789") }
            })
            .collect();
        engine.insert_documents(db, "c", batch).expect("seed");
    }
    engine.create_index(db, "c", &doc! { "i": 1 }).expect("idx");
    println!("seeded; sweep");
    let mk = |i: i32| {
        doc! { "_id": i, "i": i, "x": i % 9973, "g": 5_i32,
        "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" }
    };
    fn time(label: &str, iters: usize, mut f: impl FnMut(usize)) {
        let t0 = Instant::now();
        for k in 0..iters {
            f(k);
        }
        let per = t0.elapsed().as_nanos() as f64 / iters as f64 / 1e3;
        println!("{:<44} {:>8.1} us/call", label, per);
    }
    // Batch rows report per-doc: the call inserts 1000 docs.
    fn time_batch(label: &str, iters: usize, mut f: impl FnMut(usize)) {
        let t0 = Instant::now();
        for k in 0..iters {
            f(k);
        }
        let per = t0.elapsed().as_nanos() as f64 / (iters * 1000) as f64 / 1e3;
        println!("{:<44} {:>8.3} us/doc", label, per);
    }
    let base = 1_100_000i32;
    time("empty batch x2000", 2000, |_k| {
        let _ = engine.insert_documents(db, "c", vec![]);
    });
    time("1-doc batch x2000 (with i:1 idx)", 2000, |k| {
        let _ = engine.insert_documents(db, "c", vec![mk(base + k as i32)]);
    });
    time_batch("1000-doc batches x20 (with idx)", 20, |k| {
        let batch: Vec<Document> = (0..1000)
            .map(|j| mk(1_200_000 + (k * 1000 + j) as i32))
            .collect();
        let _ = engine.insert_documents(db, "c", batch);
    });
    let _ = engine.drop_index(db, "c", &Bson::from("i_1"));
    time("1-doc batch x2000 (no index)", 2000, |k| {
        let _ = engine.insert_documents(db, "c", vec![mk(1_300_000 + k as i32)]);
    });
    time_batch("1000-doc batches x20 (no index)", 20, |k| {
        let batch: Vec<Document> = (0..1000)
            .map(|j| mk(1_400_000 + (k * 1000 + j) as i32))
            .collect();
        let _ = engine.insert_documents(db, "c", batch);
    });
    println!("sweep done");
}
