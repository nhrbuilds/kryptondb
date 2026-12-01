//! Insert-path attribution probe (untracked): where does the per-document
//! cost of an engine insert go?
//!
//! cargo run --release -p kryptondb-core --example insert_probe
use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

fn bench_docs(k: usize, n: usize) -> Vec<Document> {
    (0..n)
        .map(|j| {
            let id = (k * n + j) as i64;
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

fn stored(docs: Vec<Document>) -> Vec<kryptondb_core::raw::StoredDoc> {
    docs.into_iter()
        .filter_map(kryptondb_core::raw::StoredDoc::from_document)
        .collect()
}

fn main() {
    let engine = Engine::new();

    // 1. Cold collection: first 2000 docs into an empty collection.
    let docs = bench_docs(0, 2_000);
    let t = Instant::now();
    engine
        .insert_documents_reporting("db", "cold", stored(docs), true)
        .expect("insert");
    println!(
        "cold insert: {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / 2000.0 / 1000.0
    );

    // 2. Steady state: 100k docs already in the collection, then 2000 more.
    let mut seeded = Vec::new();
    for k in 1..50 {
        seeded.extend(bench_docs(k, 2_000));
    }
    let t = Instant::now();
    engine
        .insert_documents_reporting("db", "warm", stored(seeded), true)
        .expect("insert");
    println!(
        "seed 98k: {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / 98_000.0 / 1000.0
    );

    for round in 0..3 {
        let docs = bench_docs(100 + round * 10, 2_000);
        let t = Instant::now();
        engine
            .insert_documents_reporting("db", "warm", stored(docs), true)
            .expect("insert");
        println!(
            "steady insert round {round}: {:.3} us/doc",
            t.elapsed().as_nanos() as f64 / 2000.0 / 1000.0
        );
    }

    // 3. The watch event cost on its own, in the shape the insert path
    //    pushes per document (the document is an Arc, not a copy).
    let reg = engine.watch_registry();
    let ns = Arc::<str>::from("db.warm");
    let uuid = Some(Arc::<str>::from("01234567-89ab-cdef-0123-456789abcdef"));
    let sample = Arc::new(
        kryptondb_core::raw::StoredDoc::from_document(bench_docs(0, 1).remove(0)).expect("encode"),
    );
    let n = 200_000;
    let t = Instant::now();
    for i in 0..n {
        let _ = reg.push(
            "insert",
            &ns,
            uuid.clone(),
            Some(Arc::clone(&sample)),
            kryptondb_core::watch::DocumentKey::Id(bson::Bson::Int64(i as i64)),
            None,
            None,
            None,
        );
    }
    println!(
        "watch push (arc doc): {:.3} us/event",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    // 3b. The pieces of that push, one at a time. The verb is a static
    //     string and the namespace is a shared Arc, so a push allocates
    //     nothing per document.
    let t = Instant::now();
    for _ in 0..n {
        let s: &'static str = "insert";
        std::hint::black_box(&s);
    }
    println!(
        "  op (static str): {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );
    let t = Instant::now();
    for _ in 0..n {
        let s: Arc<str> = Arc::clone(&ns);
        std::hint::black_box(&s);
    }
    println!(
        "  ns Arc clone: {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );
    let t = Instant::now();
    for _ in 0..n {
        let s: Option<Arc<str>> = uuid.clone();
        std::hint::black_box(&s);
    }
    println!(
        "  uuid Arc clone: {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );
    let t = Instant::now();
    for i in 0..n {
        let d = doc! { "_id": i as i64 };
        std::hint::black_box(&d);
    }
    println!(
        "  doc!{{_id}}: {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );
    let t = Instant::now();
    for _ in 0..n {
        let dt = bson::DateTime::now();
        std::hint::black_box(&dt);
    }
    println!(
        "  DateTime::now: {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    // 4. The pieces the insert path runs per document.
    let one = bench_docs(0, 1).remove(0);
    let n = 200_000;
    let t = Instant::now();
    let mut acc = 0u64;
    for _ in 0..n {
        acc += kryptondb_core::collection::doc_bytes(&one);
    }
    println!(
        "doc_bytes: {:.3} us/doc (acc {acc})",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    let t = Instant::now();
    let mut acc = 0usize;
    for i in 0..n {
        let key = kryptondb_core::document::id_key(&Bson::Int64(i as i64));
        acc += key.len();
    }
    println!(
        "id_key: {:.3} us/doc (acc {acc})",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    let t = Instant::now();
    let mut set: HashSet<Vec<u8>> = HashSet::new();
    for i in 0..n {
        let key = kryptondb_core::document::id_key(&Bson::Int64(i as i64));
        set.insert(key.clone());
    }
    println!(
        "id_key + HashSet clone-insert: {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    // 5. The two OrdMap inserts on their own, at the same size as the
    //    warmed collection. The value is a pre-built Arc: no document copy.
    let arc = Arc::new(one.clone());
    for (label, size) in [("98k", 98_000u64), ("500k", 500_000u64)] {
        let mut docs_map: im::OrdMap<u64, Arc<Document>> = im::OrdMap::new();
        let mut id_map: im::OrdMap<Vec<u8>, u64> = im::OrdMap::new();
        for i in 0..size {
            docs_map.insert(i, Arc::clone(&arc));
            id_map.insert(i.to_le_bytes().to_vec(), i);
        }
        let t = Instant::now();
        for i in size..(size + 20_000u64) {
            docs_map.insert(i, Arc::clone(&arc));
        }
        println!(
            "one OrdMap insert ({label}): {:.3} us/doc",
            t.elapsed().as_nanos() as f64 / 20_000.0 / 1000.0
        );
        let t = Instant::now();
        for i in size..(size + 20_000u64) {
            id_map.insert(i.to_le_bytes().to_vec(), i);
        }
        println!(
            "key OrdMap insert ({label}): {:.3} us/doc",
            t.elapsed().as_nanos() as f64 / 20_000.0 / 1000.0
        );
    }
}
