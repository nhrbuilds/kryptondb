//! The scan loop, attributed: where does a full scan's per-document cost go?
//!
//! The scan loop had never been profiled. This probe measures the same
//! corpus the `count`/`distinct` benchmark uses (500,000 documents, a 40-byte
//! `pad` string, 100,000 distinct `s` values) in process, and attributes the
//! per-document cost to its stages:
//!
//!   * the engine's count with no filter -- the iteration floor;
//!   * the engine's count with `{pad: {$exists: true}}` -- the unindexed scan;
//!   * the engine's count with `{i: {$ne: 0}}` -- the index lane, for scale;
//!   * over the raw bytes: the field lookup alone, and the byte matcher alone,
//!     which separates "find the field" from "decide the predicate".
//!
//! Run:
//! cargo run --release -p kryptondb-core --example scan_probe
use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use std::time::Instant;

const N: usize = 500_000;
const CARD: usize = 100_000;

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

fn ns_per_doc(label: &str, docs: usize, elapsed: std::time::Duration) {
    println!(
        "{:<44} {:>8.1} ms   {:>7.1} ns/doc",
        label,
        elapsed.as_secs_f64() * 1000.0,
        elapsed.as_nanos() as f64 / docs as f64
    );
}

fn main() {
    let engine = Engine::new();
    let docs = corpus();
    let raw: Vec<Vec<u8>> = docs
        .iter()
        .map(|d| bson::to_vec(d).expect("encode"))
        .collect();
    let stored: Vec<kryptondb_core::raw::StoredDoc> = docs
        .iter()
        .cloned()
        .filter_map(kryptondb_core::raw::StoredDoc::from_document)
        .collect();
    for chunk in stored.chunks(50_000) {
        engine
            .insert_documents_reporting("db", "c", chunk.to_vec(), true)
            .expect("insert");
    }
    println!("corpus: {N} documents");

    // -- the engine's own counts --
    let t = Instant::now();
    let n = engine
        .count_matching("db", "c", None, None, None, None)
        .expect("count");
    let elapsed = t.elapsed();
    println!("(count = {n})");
    ns_per_doc("engine count, no filter (iteration floor)", N, elapsed);

    let exists = doc! { "pad": { "$exists": true } };
    let t = Instant::now();
    let n = engine
        .count_matching("db", "c", Some(&exists), None, None, None)
        .expect("count");
    let elapsed = t.elapsed();
    println!("(count = {n})");
    ns_per_doc("engine count, {pad:{$exists:true}} (the scan)", N, elapsed);

    let ne = doc! { "i": { "$ne": 0 } };
    let t = Instant::now();
    let n = engine
        .count_matching("db", "c", Some(&ne), None, None, None)
        .expect("count");
    let elapsed = t.elapsed();
    println!("(count = {n})");
    ns_per_doc("engine count, {i:{$ne:0}} (the index lane)", N, elapsed);

    // -- the stages over the raw bytes --
    let t = Instant::now();
    let mut hits = 0usize;
    for bytes in &raw {
        if kryptondb_core::raw::find_element(bytes, "pad").is_some() {
            hits += 1;
        }
    }
    let elapsed = t.elapsed();
    println!("(hits = {hits})");
    ns_per_doc("raw: find_element(\"pad\") only", N, elapsed);

    let filter = doc! { "pad": { "$exists": true } };
    let t = Instant::now();
    let mut hits = 0usize;
    for bytes in &raw {
        if kryptondb_core::document::matches_raw(bytes, &filter) {
            hits += 1;
        }
    }
    let elapsed = t.elapsed();
    println!("(hits = {hits})");
    ns_per_doc("raw: the byte matcher, {pad:{$exists:true}}", N, elapsed);

    let filter = doc! { "s": "v0" };
    let t = Instant::now();
    let mut hits = 0usize;
    for bytes in &raw {
        if kryptondb_core::document::matches_raw(bytes, &filter) {
            hits += 1;
        }
    }
    let elapsed = t.elapsed();
    println!("(hits = {hits})");
    ns_per_doc("raw: the byte matcher, {s:\"v0\"}", N, elapsed);

    let _ = Bson::Boolean(true);
}
