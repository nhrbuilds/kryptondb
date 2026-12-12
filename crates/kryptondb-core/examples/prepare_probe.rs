//! Prepare-phase attribution (untracked): what does the per-document insert
//! preparation cost?
//!
//! cargo run --release -p kryptondb-core --example prepare_probe
use bson::{doc, Bson, Document};
use std::time::Instant;

fn main() {
    let docs: Vec<Document> = (0..1000)
        .map(|j| {
            let id = j as i64;
            doc! {
                "_id": id, "i": id, "g": (id % 100) as i32,
                "s": format!("user{id}"),
                "tags": [format!("t{}", id % 7), "bench"],
                "nested": { "k": (id % 10) as i32, "v": "hello-world-0123456789" },
                "ts": bson::DateTime::from_millis(1_700_000_000_000 + id),
            }
        })
        .collect();
    let n = 200_000;

    let t = Instant::now();
    let mut acc = 0u64;
    for _ in 0..n {
        acc += kryptondb_core::collection::doc_bytes(&docs[0]);
    }
    println!(
        "doc_bytes: {:.3} us/doc (acc {acc})",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    let t = Instant::now();
    let mut acc = 0usize;
    for _ in 0..n {
        acc += kryptondb_core::document::bson_depth_doc(&docs[0]);
    }
    println!(
        "bson_depth_doc: {:.3} us/doc (acc {acc})",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    let t = Instant::now();
    let mut acc = 0usize;
    for i in 0..n {
        acc += kryptondb_core::document::id_key(&Bson::Int64(i as i64)).len();
    }
    println!(
        "id_key(int64): {:.3} us/doc (acc {acc})",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    let t = Instant::now();
    let mut acc = 0usize;
    for i in 0..n {
        acc += kryptondb_core::document::id_key(&Bson::Int32(i)).len();
    }
    println!(
        "id_key(int32): {:.3} us/doc (acc {acc})",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    // The _id index insert at 500k entries: the COW node copy.
    let mut id_map: im::OrdMap<Vec<u8>, u64> = im::OrdMap::new();
    for i in 0..500_000u64 {
        id_map.insert(kryptondb_core::document::id_key(&Bson::Int64(i as i64)), i);
    }
    let t = Instant::now();
    for i in 500_000..520_000u64 {
        id_map.insert(kryptondb_core::document::id_key(&Bson::Int64(i as i64)), i);
    }
    println!(
        "id_index insert (500k, real keys): {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / 20_000.0 / 1000.0
    );

    // The same insert with a SHORT key: how much of it is the key size?
    let mut id_map: im::OrdMap<Vec<u8>, u64> = im::OrdMap::new();
    for i in 0..500_000u64 {
        id_map.insert(i.to_le_bytes().to_vec(), i);
    }
    let t = Instant::now();
    for i in 500_000..520_000u64 {
        id_map.insert(i.to_le_bytes().to_vec(), i);
    }
    println!(
        "id_index insert (500k, 8-byte keys): {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / 20_000.0 / 1000.0
    );
}
