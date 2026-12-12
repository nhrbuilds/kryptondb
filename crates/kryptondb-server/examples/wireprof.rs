//! Index-build attribution at the ENGINE entry: seeds 500k docs through the
//! reporting insert path, then times `create_index_with_raw_spec`, the exact
//! function the createIndexes command handler calls, so engine-side build
//! cost can be diffed against the wire timing (KRYPTONDB probe index_build_perf.js).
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
                "_id": id, "i": id, "x": id % 9973, "g": (id % 100) as i32,
                "s": format!("payload-{id}-abcdefghijklmnopqrstuvwxyz0123456789"),
            }
        })
        .collect()
}

fn main() {
    let engine = Arc::new(Engine::new());
    let db = "wp";
    for chunk in 0..(N / BATCH) {
        engine
            .insert_documents_reporting(
                db,
                "c",
                bench_docs(chunk)
                    .into_iter()
                    .filter_map(kryptondb_core::raw::StoredDoc::from_document)
                    .collect(),
                true,
            )
            .expect("seed");
    }
    let mut t = Instant::now();
    let created = engine
        .create_index_with_raw_spec(
            db,
            "c",
            &doc! { "i": 1 },
            None,
            None,
            None,
            false,
            false,
            None,
            None,
            None,
            None,
        )
        .expect("build");
    println!(
        "engine create_index_with_raw_spec {{i:1}}: {} ms (created {created})",
        t.elapsed().as_millis()
    );
    t = Instant::now();
    let created = engine
        .create_index_with_raw_spec(
            db,
            "c",
            &doc! { "g": 1 },
            None,
            None,
            None,
            false,
            false,
            None,
            None,
            None,
            None,
        )
        .expect("build");
    println!(
        "engine create_index_with_raw_spec {{g:1}}: {} ms (created {created})",
        t.elapsed().as_millis()
    );
}
