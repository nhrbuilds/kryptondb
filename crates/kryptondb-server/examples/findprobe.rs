//! Where does a projected find's time go? The engine's byte walk, or the
//! reply it is written into?
//!
//! The same corpus the covered-find benchmark uses (500,000 documents, a
//! 40-byte `pad`, indexes on `i` and `s`), the same two shapes, timed in
//! process: the engine's `find_arcs` (the walk and the fetch) and
//! `compose_cursor_batch` (the reply bytes) are timed separately, so the
//! split is measured rather than guessed.
//!
//! Run: cargo run --release -p kryptondb-server --example findprobe
use bson::{doc, Document};
use kryptondb_core::Engine;
use std::time::Instant;

const N: usize = 500_000;
const CARD: usize = 100_000;
const LIMIT: i64 = 100_000;

fn corpus() -> Vec<Document> {
    (0..N)
        .map(|i| {
            doc! {
                "_id": i as i64,
                "i": i as i64,
                "s": format!("v{}", i % CARD),
                "pad": "x".repeat(40),
            }
        })
        .collect()
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    let engine = Engine::new();
    let docs = corpus();
    let stored: Vec<kryptondb_core::raw::StoredDoc> = docs
        .into_iter()
        .filter_map(kryptondb_core::raw::StoredDoc::from_document)
        .collect();
    for chunk in stored.chunks(50_000) {
        engine
            .insert_documents_reporting("db", "c", chunk.to_vec(), true)
            .expect("insert");
    }
    engine
        .create_index("db", "c", &doc! { "i": 1 })
        .expect("index");
    engine
        .create_index("db", "c", &doc! { "s": 1 })
        .expect("index");
    println!("corpus: {N} documents");

    let projection = doc! { "i": 1, "_id": 0 };
    let parsed = kryptondb_core::collection::parse_projection(&projection);
    let filter = doc! { "i": { "$gte": 0 } };

    for round in 0..3 {
        let t = Instant::now();
        let arcs = engine.find_arcs_in("db", "c", Some(&filter), Some(LIMIT), None, None, None);
        let walk = ms(t);
        let arcs = arcs.expect("arcs").expect("arcs");
        let n = arcs.len();
        let t = Instant::now();
        let reply = kryptondb_server::commands::common::compose_cursor_batch(
            &arcs,
            0,
            "db.c",
            "firstBatch",
            Some(&parsed),
        );
        let compose = ms(t);
        println!(
            "round {round}: {n} documents | walk {walk:.1} ms | compose {compose:.1} ms | reply {} bytes",
            reply.len()
        );
    }
}
