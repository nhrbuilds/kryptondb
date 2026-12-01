//! Wire decode attribution (untracked): how long does it take to turn one
//! insert body (2000 documents) into `Vec<Document>`?
//!
//! cargo run --release -p kryptondb-protocol --example decode_probe
use bson::{doc, Bson, Document};
use std::time::Instant;

fn bench_docs(k: usize, n: usize) -> Vec<Document> {
    (0..n)
        .map(|j| {
            let id = (k * n + j) as i64;
            doc! {
                "_i": id, "i": id, "g": (id % 100) as i32,
                "s": format!("user{id}"),
                "tags": [format!("t{}", id % 7), "bench"],
                "nested": { "k": (id % 10) as i32, "v": "hello-world-0123456789" },
                "ts": bson::DateTime::from_millis(1_700_000_000_000 + id),
            }
        })
        .collect()
}

fn main() {
    let docs = bench_docs(0, 2_000);
    let body = doc! {
        "insert": "c",
        "documents": Bson::Array(docs.iter().cloned().map(Bson::Document).collect::<Vec<_>>()),
    };
    let bytes = bson::to_vec(&body).unwrap();
    println!("body: {} bytes", bytes.len());

    let rounds = 50;

    let t = Instant::now();
    for _ in 0..rounds {
        let d = bson::from_slice::<Document>(&bytes).unwrap();
        std::hint::black_box(&d);
    }
    let serde_us = t.elapsed().as_nanos() as f64 / rounds as f64 / 2000.0 / 1000.0;
    println!("serde decode: {:.3} us/doc", serde_us);

    let t = Instant::now();
    for _ in 0..rounds {
        let d = kryptondb_protocol::decode::decode_document(&bytes).unwrap();
        std::hint::black_box(&d);
    }
    let direct_us = t.elapsed().as_nanos() as f64 / rounds as f64 / 2000.0 / 1000.0;
    println!("direct decode: {:.3} us/doc", direct_us);

    // The extract step the insert handler does: move the documents out.
    let t = Instant::now();
    for _ in 0..rounds {
        let mut d = kryptondb_protocol::decode::decode_document(&bytes).unwrap();
        let mut out: Vec<Document> = Vec::with_capacity(2000);
        if let Some(Bson::Array(arr)) = d.remove("documents") {
            for v in arr {
                if let Bson::Document(doc) = v {
                    out.push(doc);
                }
            }
        }
        std::hint::black_box(&out);
    }
    println!(
        "extract from decoded body: {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / rounds as f64 / 2000.0 / 1000.0
    );

    // The client's own encode (the same work both servers' clients do).
    let t = Instant::now();
    for _ in 0..rounds {
        for d in &docs {
            let b = bson::to_vec(d).unwrap();
            std::hint::black_box(&b);
        }
    }
    println!(
        "client encode (bson::to_vec): {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / rounds as f64 / 2000.0 / 1000.0
    );
}
