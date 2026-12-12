//! P1 probe: COUNT_SCAN targets at 500k docs, count over an index range,
//! range+sort+limit find, plain sort+limit find, distinct.
//!
//! cargo run --release -p kryptondb-server --example p1probe

use bson::{doc, Document};
use kryptondb_core::Engine;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let engine = Arc::new(Engine::new());
    let db = "p1";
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
    println!("seeded; probe");

    let t0 = Instant::now();
    let n = engine
        .count_matching_in(
            db,
            "c",
            Some(&doc! { "i": { "$gte": 250_000_i32 } }),
            None,
            None,
            None,
        )
        .expect("count");
    println!(
        "count i>=250k        {:>10.1} ms  ({} docs)",
        t0.elapsed().as_secs_f64() * 1e3,
        n.unwrap_or(0)
    );

    let t0 = Instant::now();
    for _ in 0..50 {
        let _ = engine
            .find_with_opts(
                db,
                "c",
                Some(&doc! { "i": { "$gte": 250_000_i32 } }),
                Some(10),
                None,
                Some(&doc! { "i": 1_i32 }),
                None,
                None,
            )
            .expect("find");
    }
    println!(
        "range+sort+limit x50 {:>10.1} ms  ({:.0} us/query)",
        t0.elapsed().as_secs_f64() * 1e3,
        t0.elapsed().as_secs_f64() * 1e6 / 50.0
    );

    let t0 = Instant::now();
    for _ in 0..50 {
        let _ = engine
            .find_with_opts(
                db,
                "c",
                None,
                Some(10),
                None,
                Some(&doc! { "i": 1_i32 }),
                None,
                None,
            )
            .expect("find");
    }
    println!(
        "sort limit x50       {:>10.1} ms  ({:.0} us/query)",
        t0.elapsed().as_secs_f64() * 1e3,
        t0.elapsed().as_secs_f64() * 1e6 / 50.0
    );

    let t0 = Instant::now();
    let vals = engine.distinct(db, "c", "g", None, None).expect("distinct");
    println!(
        "distinct g           {:>10.1} ms  ({} values)",
        t0.elapsed().as_secs_f64() * 1e3,
        vals.len()
    );
}
