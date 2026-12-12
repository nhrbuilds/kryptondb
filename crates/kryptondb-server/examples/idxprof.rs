//! Index-build profiler v2: does SORTED insertion (mongod's Sorter order)
//! beat document-order insertion into the im::OrdMap-based IndexTree, and
//! what does a direct top-level key-gen fast path save?
use bson::{doc, Document};
use im::OrdMap;
use kryptondb_core::collection::{CollectionState, IndexSpec, IndexTree};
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
                "_id": id, "i": id, "g": (id % 100) as i32,
                "s": format!("user{id}"),
                "tags": [format!("t{}", id % 7), "bench"],
                "nested": { "k": (id % 10) as i32, "v": "hello-world-0123456789" },
                "ts": bson::DateTime::from_millis(1_700_000_000_000 + id),
            }
        })
        .collect()
}

fn main() {
    let engine = Arc::new(Engine::new());
    let db = "ip";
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
    let handle = engine.get_handle(db).expect("db");
    let state = handle.read().get_collection("c").expect("c");
    let state: &CollectionState = &state;
    let spec = IndexSpec::new(&doc! { "i": 1 }, None, None).expect("spec");

    fn time(label: &str, mut f: impl FnMut() -> usize) {
        let t0 = Instant::now();
        let acc = f();
        let per = t0.elapsed().as_nanos() as f64 / 1e3 / N as f64;
        println!("{:<56} {:>8.3} us/doc  (n {acc})", label, per);
    }

    // A. Key generation: spec path vs direct top-level get.
    time("keygen: index_paths", || {
        let mut acc = 0;
        for (_, d) in state.documents.iter() {
            acc += kryptondb_core::collection::index_paths(&spec, d.parse())
                .map(|p| p.len())
                .unwrap_or(0);
        }
        acc
    });
    time("keygen: direct doc.get top-level", || {
        let mut acc = 0;
        for (_, d) in state.documents.iter() {
            if let Some(v) = d.parse().get("i") {
                std::hint::black_box(kryptondb_core::document::encoded_key(v));
                acc += 1;
            }
        }
        acc
    });

    // B. Tree fill: document order vs sorted by key (mongod's Sorter order).
    time("fill: doc order", || {
        let mut tree = IndexTree::default();
        for (rid, d) in state.documents.iter() {
            if let Some(paths) = kryptondb_core::collection::index_paths(&spec, d.parse()) {
                for path in &paths {
                    tree.insert_path(path, *rid);
                }
            }
        }
        tree.total_ids()
    });
    // Bare im::OrdMap insert floor for the same keys (isolates insert_path).
    time("floor: bare OrdMap<Vec<u8>,u64> sorted inserts", || {
        let mut pairs: Vec<(Vec<u8>, u64)> = Vec::with_capacity(state.len());
        for (rid, d) in state.documents.iter() {
            if let Some(v) = d.parse().get("i") {
                pairs.push((kryptondb_core::document::encoded_key(v), *rid));
            }
        }
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut m: OrdMap<Vec<u8>, u64> = OrdMap::new();
        for (k, r) in pairs {
            m.insert(k, r);
        }
        m.len()
    });

    // Value-size effect: same keys, OrdMap<Vec<u8>, IndexTree> values.
    time("floor: OrdMap<Vec<u8>,IndexTree> sorted inserts", || {
        let mut pairs: Vec<(Vec<u8>, u64)> = Vec::with_capacity(state.len());
        for (rid, d) in state.documents.iter() {
            if let Some(v) = d.parse().get("i") {
                pairs.push((kryptondb_core::document::encoded_key(v), *rid));
            }
        }
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut m: OrdMap<Vec<u8>, IndexTree> = OrdMap::new();
        for (k, r) in pairs {
            let mut t = IndexTree::default();
            t.ids.insert(r);
            m.insert(k, t);
        }
        m.len()
    });

    // The flat shape: OrdMap<Vec<u8>, LeafIds>.
    time("floor: OrdMap<Vec<u8>,LeafIds> sorted inserts", || {
        let mut pairs: Vec<(Vec<u8>, u64)> = Vec::with_capacity(state.len());
        for (rid, d) in state.documents.iter() {
            if let Some(v) = d.parse().get("i") {
                pairs.push((kryptondb_core::document::encoded_key(v), *rid));
            }
        }
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut m: OrdMap<Vec<u8>, kryptondb_core::collection::LeafIds> = OrdMap::new();
        for (k, r) in pairs {
            let mut leaf = kryptondb_core::collection::LeafIds::default();
            leaf.insert(r);
            m.insert(k, leaf);
        }
        m.len()
    });

    time("fill: sorted by encoded key, then insert", || {
        // mongod's build: generate (key, rid) pairs, sort by key, bulk-load.
        let mut pairs: Vec<(Vec<u8>, u64)> = Vec::with_capacity(state.len());
        for (rid, d) in state.documents.iter() {
            if let Some(paths) = kryptondb_core::collection::index_paths(&spec, d.parse()) {
                for path in &paths {
                    pairs.push((path[0].clone(), *rid));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut tree = IndexTree::default();
        for (k, rid) in pairs {
            tree.insert_path(std::slice::from_ref(&k), rid);
        }
        tree.total_ids()
    });

    // The real build path, end to end: Sorter pairs + bulk-run loading.
    time("build: create_index_with_options {i:1}", || {
        let mut st = state.clone();
        st.create_index_with_options(&spec);
        st.index_specs.get("i_1").map(|s| s.name.len()).unwrap_or(0)
    });
    let spec_g = IndexSpec::new(&doc! { "g": 1 }, None, None).expect("spec");
    time("build: create_index_with_options {g:1}", || {
        let mut st = state.clone();
        st.create_index_with_options(&spec_g);
        st.index_specs.get("g_1").map(|s| s.name.len()).unwrap_or(0)
    });
}
