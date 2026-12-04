//! Bulk-insert profiler: seed 500k docs through the public wire path, then
//! keep inserting fresh batches. Run under `perf record` to attribute the
//! per-doc cost (the wire path is the whole story: parse -> checks -> store
//! -> watch events).
//!
//! It also prints the SERVER-SIDE per-document cost of a bulk insert, the
//! number the mongod parity comparison is about:
//!
//!   * `plain`: a collection with no secondary index,
//!   * `unique`: a collection with a UNIQUE index on a field.
//!
//! Each scenario inserts 20k documents in 2k batches through
//! `insert_documents_reporting`, the engine entry the wire's `insert`
//! command calls, so the number is the server's own per-document work.
//! The scenarios run several times (each round into a FRESH collection, so
//! every round pays the same index-growth profile) and the median of the
//! rounds is printed: one round on a busy host is not a measurement.
//!
//! With `--wire mongodb://127.0.0.1:27299` the same two scenarios run over
//! the wire against a running server, which adds the client's own time on
//! top of the server's.
use bson::{doc, Document};
use kryptondb_core::Engine;
use std::sync::Arc;
use std::time::Instant;

const N: usize = 500_000;
const BATCH: usize = 2_000;
/// The documents one server-side scenario round inserts.
const SCENARIO_DOCS: usize = 20_000;
/// The rounds per scenario; the median of the rounds is the number.
const ROUNDS: usize = 5;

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

/// The documents of a scenario: the same shape, a fresh `_id` range so no
/// scenario ever collides with another one's documents.
fn scenario_docs(base: i64, count: usize) -> Vec<Document> {
    (0..count)
        .map(|j| {
            let id = base + j as i64;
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

/// One server-side round: `SCENARIO_DOCS` documents in `BATCH`-sized
/// batches through the reporting insert path. Returns the microseconds per
/// document the server spent on them.
fn server_side_round(engine: &Engine, db: &str, coll: &str, base: i64) -> f64 {
    let mut done = 0usize;
    let start = Instant::now();
    while done < SCENARIO_DOCS {
        let n = BATCH.min(SCENARIO_DOCS - done);
        let docs: Vec<kryptondb_core::raw::StoredDoc> = scenario_docs(base + done as i64, n)
            .into_iter()
            .filter_map(kryptondb_core::raw::StoredDoc::from_document)
            .collect();
        engine
            .insert_documents_reporting(db, coll, docs, true)
            .expect("scenario insert");
        done += n;
    }
    start.elapsed().as_nanos() as f64 / SCENARIO_DOCS as f64 / 1e3
}

/// The rounds of one scenario, each into a fresh collection, and the
/// median of the rounds.
fn server_side_scenario(
    engine: &Engine,
    db: &str,
    label: &str,
    unique: bool,
    base: i64,
) -> (f64, Vec<f64>) {
    let mut rounds = Vec::with_capacity(ROUNDS);
    for round in 0..ROUNDS {
        let coll = format!("{label}{round}");
        if unique {
            engine
                .create_index_with_raw_spec(
                    db,
                    &coll,
                    &doc! { "i": 1 },
                    None,
                    None,
                    None,
                    true,
                    false,
                    None,
                    None,
                    None,
                )
                .expect("create unique index");
        }
        let per = server_side_round(engine, db, &coll, base + round as i64 * 1_000_000_000);
        rounds.push(per);
    }
    let mut sorted = rounds.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (sorted[sorted.len() / 2], rounds)
}

/// The same two scenarios over the wire against a running server: the
/// number is the client's wall clock, so it carries the server's own cost
/// plus the round trip.
async fn wire_round(uri: &str, db: &str, coll: &str, unique: bool, base: i64) -> f64 {
    use mongodb::options::IndexOptions;
    use mongodb::{Client, IndexModel};

    let client = Client::with_uri_str(uri).await.expect("connect");
    let database = client.database(db);
    let _ = database.collection::<Document>(coll).drop().await;
    let collection = database.collection::<Document>(coll);
    if unique {
        let model = IndexModel::builder()
            .keys(doc! { "i": 1 })
            .options(IndexOptions::builder().unique(true).build())
            .build();
        collection.create_index(model).await.expect("create index");
    }
    let mut done = 0usize;
    let start = Instant::now();
    while done < SCENARIO_DOCS {
        let n = BATCH.min(SCENARIO_DOCS - done);
        let docs: Vec<Document> = scenario_docs(base + done as i64, n);
        collection.insert_many(docs).await.expect("wire insert");
        done += n;
    }
    start.elapsed().as_nanos() as f64 / SCENARIO_DOCS as f64 / 1e3
}

async fn wire_scenario(
    uri: &str,
    db: &str,
    label: &str,
    unique: bool,
    base: i64,
) -> (f64, Vec<f64>) {
    let mut rounds = Vec::with_capacity(ROUNDS);
    for round in 0..ROUNDS {
        let coll = format!("{label}{round}");
        let per = wire_round(uri, db, &coll, unique, base + round as i64 * 1_000_000_000).await;
        rounds.push(per);
    }
    let mut sorted = rounds.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (sorted[sorted.len() / 2], rounds)
}

fn main() {
    let wire = std::env::args()
        .position(|a| a == "--wire")
        .and_then(|i| std::env::args().nth(i + 1));

    let engine = Arc::new(Engine::new());
    let db = "bp";
    // The two server-side scenarios first: they are the number the report
    // is about, and they must not be perturbed by the seed below.
    let (plain, plain_rounds) = server_side_scenario(&engine, db, "plain", false, 1_000_000_000);
    let (unique, unique_rounds) = server_side_scenario(&engine, db, "uniq", true, 2_000_000_000);
    println!("server-side plain  (no index): {plain:.3} us/doc  rounds {plain_rounds:?}");
    println!("server-side unique (index on i): {unique:.3} us/doc  rounds {unique_rounds:?}");

    if let Some(uri) = wire {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let (plain, rounds) = wire_scenario(&uri, "bpw", "plain", false, 1_000_000_000).await;
            println!("wire plain  (no index): {plain:.3} us/doc  rounds {rounds:?}");
            let (unique, rounds) = wire_scenario(&uri, "bpw", "uniq", true, 2_000_000_000).await;
            println!("wire unique (index on i): {unique:.3} us/doc  rounds {rounds:?}");
        });
    }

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
