//! P0 attribution probe: at 500k docs, time each losing workload three ways,
//! engine API only, router dispatch only (no network), and compare with the
//! wire numbers from bench_parity. Splits engine cost from server-layer cost.
//!
//! cargo run --release -p kryptondb-server --example perf_p0

use std::sync::Arc;
use std::time::Instant;

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn main() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine.clone());
    let db = "p0";

    // Build 500k docs through the engine (one bulk per 1000).
    let t0 = Instant::now();
    for chunk in 0..500 {
        let batch: Vec<Document> = (0..1000)
            .map(|j| {
                let id = chunk * 1000 + j;
                doc! { "_id": id, "i": id, "x": (id % 9973),
                "g": (id % 100),
                "s": format!("payload-{id}-abcdefghijklmnopqrstuvwxyz0123456789") }
            })
            .collect();
        engine
            .insert_documents(db, "c", batch)
            .expect("seed insert");
    }
    println!("seed 500k: {} ms", t0.elapsed().as_millis());

    engine
        .create_index(db, "c", &doc! { "i": 1 })
        .expect("index i");

    // --- point write: engine only ---
    let n = 2000;
    let t0 = Instant::now();
    for i in 0..n {
        let d = doc! { "_id": 600_000_i32 + i, "i": 600_000_i32 + i, "x": i, "g": 5_i32,
        "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" };
        engine.insert_documents(db, "c", vec![d]).expect("insert");
    }
    let per = t0.elapsed().as_nanos() as f64 / n as f64 / 1e3;
    println!("insert_one   engine-only: {:>8.1} us/op", per);

    let t0 = Instant::now();
    for i in 0..n {
        engine
            .update_documents(
                db,
                "c",
                &doc! { "_id": i },
                &doc! { "$set": { "t": i } },
                false,
                false,
            )
            .expect("update");
    }
    let per = t0.elapsed().as_nanos() as f64 / n as f64 / 1e3;
    println!("update_one   engine-only: {:>8.1} us/op", per);

    let t0 = Instant::now();
    for i in 0..n {
        engine
            .delete_documents(db, "c", &doc! { "_id": 600_000_i32 + i }, Some(1))
            .expect("delete");
    }
    let per = t0.elapsed().as_nanos() as f64 / n as f64 / 1e3;
    println!("delete_one   engine-only: {:>8.1} us/op", per);

    // --- point write: router dispatch only (parse/dispatch/reply, no network) ---
    let n = 2000;
    let mk_insert = |i: i32| {
        op(doc! { "insert": "c", "documents": [doc! {
        "_id": 700_000_i32 + i, "i": 700_000_i32 + i, "x": i, "g": 5_i32,
        "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" }], "$db": db })
    };
    let t0 = Instant::now();
    for i in 0..n {
        let _ = router.handle(mk_insert(i));
    }
    let per = t0.elapsed().as_nanos() as f64 / n as f64 / 1e3;
    println!("insert_one   router-only: {:>8.1} us/op", per);

    let t0 = Instant::now();
    for i in 0..n {
        let _ = router.handle(op(doc! {
            "update": "c",
            "updates": [doc! { "q": { "_id": i }, "u": { "$set": { "t": i } } }],
            "$db": db,
        }));
    }
    let per = t0.elapsed().as_nanos() as f64 / n as f64 / 1e3;
    println!("update_one   router-only: {:>8.1} us/op", per);

    let t0 = Instant::now();
    for i in 0..n {
        let _ = router.handle(op(doc! {
            "delete": "c",
            "deletes": [doc! { "q": { "_id": 700_000_i32 + i }, "limit": 0_i32 }],
            "$db": db,
        }));
    }
    let per = t0.elapsed().as_nanos() as f64 / n as f64 / 1e3;
    println!("delete_one   router-only: {:>8.1} us/op", per);

    // --- point read: engine vs router ---
    let t0 = Instant::now();
    for i in 0..n {
        let _ = engine
            .find_documents(db, "c", Some(&doc! { "_id": i }), Some(1), None)
            .expect("find");
    }
    let per = t0.elapsed().as_nanos() as f64 / n as f64 / 1e3;
    println!("find_id      engine-only: {:>8.1} us/op", per);
    let t0 = Instant::now();
    for i in 0..n {
        let _ = router.handle(op(
            doc! { "find": "c", "filter": { "_id": i }, "batchSize": 1_i32, "$db": db },
        ));
    }
    let per = t0.elapsed().as_nanos() as f64 / n as f64 / 1e3;
    println!("find_id      router-only: {:>8.1} us/op", per);

    // --- count range ---
    let t0 = Instant::now();
    let _ = engine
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
        "count range  engine-only: {:>8.1} us",
        t0.elapsed().as_nanos() as f64 / 1e3
    );

    // --- distinct ---
    let t0 = Instant::now();
    let vals = engine.distinct(db, "c", "g", None, None).expect("distinct");
    println!(
        "distinct g   engine-only: {:>8.1} us  ({} values)",
        t0.elapsed().as_nanos() as f64 / 1e3,
        vals.len()
    );

    // --- drop teardown ---
    let t0 = Instant::now();
    let _ = engine.drop_database(db);
    println!(
        "dropDatabase engine-only: {:>8.1} us",
        t0.elapsed().as_nanos() as f64 / 1e3
    );

    // --- P0 bisect: where does the ~600us per single-insert call go? ---
    let t0 = Instant::now();
    for i in 0..2000 {
        let d = doc! { "_id": 800_000_i32 + i, "x": i, "g": 5_i32 };
        engine
            .insert_documents("floor", "c", vec![d])
            .expect("floor insert");
    }
    let per = t0.elapsed().as_nanos() as f64 / 2000.0 / 1e3;
    println!("insert_one   empty-coll floor: {:>8.1} us/op", per);

    // The drop above removed the 500k collection. Rebuild it before the index
    // bisect: without this the two measurements below run against a near-empty
    // collection while the reaper is still freeing the old one, so they measure
    // reaper contention rather than index cost, and their labels are false.
    {
        let mut all: Vec<Document> = Vec::with_capacity(500_000);
        for i in 0..500_000i32 {
            all.push(doc! { "_id": i, "i": i, "x": i % 9973, "g": i % 100,
            "s": format!("payload-{i}-abcdefghijklmnopqrstuvwxyz0123456789") });
        }
        for chunk in all.chunks(1000) {
            engine
                .insert_documents(db, "c", chunk.to_vec())
                .expect("reseed c");
        }
        engine
            .create_index(db, "c", &doc! { "i": 1 })
            .expect("reseed index");
    }

    // with the secondary index present
    let t0 = Instant::now();
    for i in 0..2000 {
        let d = doc! { "_id": 810_000_i32 + i, "i": 810_000_i32 + i, "x": i, "g": 5_i32,
        "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" };
        engine
            .insert_documents(db, "c", vec![d])
            .expect("indexed insert");
    }
    let per = t0.elapsed().as_nanos() as f64 / 2000.0 / 1e3;
    println!("insert_one   500k coll, with i:1 idx: {:>8.1} us/op", per);

    // drop the index, retry on the same collection
    engine
        .drop_index(db, "c", &Bson::from("i_1"))
        .expect("drop index");
    let t0 = Instant::now();
    for i in 0..2000 {
        let d = doc! { "_id": 820_000_i32 + i, "i": 820_000_i32 + i, "x": i, "g": 5_i32,
        "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" };
        engine
            .insert_documents(db, "c", vec![d])
            .expect("noindex2 insert");
    }
    let per = t0.elapsed().as_nanos() as f64 / 2000.0 / 1e3;
    println!("insert_one   500k coll, no idx:     {:>8.1} us/op", per);

    // direct memory-estimate costs at this state
    let t0 = Instant::now();
    let rt = engine.estimate_runtime_bytes();
    println!(
        "estimate_runtime_bytes: {} bytes in {:>8.1} us",
        rt,
        t0.elapsed().as_nanos() as f64 / 1e3
    );

    // --- fresh 500k corpus, then the same single-insert loop ---
    {
        let mut all: Vec<Document> = Vec::with_capacity(500_000);
        for i in 0..500_000i32 {
            all.push(doc! { "_id": i, "i": i, "x": i % 9973, "g": i % 100,
            "s": format!("payload-{i}-abcdefghijklmnopqrstuvwxyz0123456789") });
        }
        for chunk in all.chunks(1000) {
            engine
                .insert_documents(db, "c2", chunk.to_vec())
                .expect("seed c2");
        }
        engine
            .create_index(db, "c2", &doc! { "i": 1 })
            .expect("idx c2");

        let t0 = Instant::now();
        for i in 0..2000i32 {
            let d = doc! { "_id": 900_000 + i, "i": 900_000 + i, "x": i % 9973, "g": 5,
            "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" };
            engine
                .insert_documents(db, "c2", vec![d])
                .expect("fresh insert");
        }
        let per = t0.elapsed().as_nanos() as f64 / 2000.0 / 1e3;
        println!("insert_one   fresh 500k corpus:  {:>8.1} us/op", per);

        std::thread::sleep(std::time::Duration::from_millis(300));
        let t0 = Instant::now();
        for i in 0..2000i32 {
            let d = doc! { "_id": 910_000 + i, "i": 910_000 + i, "x": i % 9973, "g": 5,
            "s": "payload-abcdefghijklmnopqrstuvwxyz0123456789" };
            engine
                .insert_documents(db, "c2", vec![d])
                .expect("fresh insert2");
        }
        let per = t0.elapsed().as_nanos() as f64 / 2000.0 / 1e3;
        println!("insert_one   after 300ms pause:  {:>8.1} us/op", per);
    }
}
