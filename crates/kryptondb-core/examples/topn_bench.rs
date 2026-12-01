use bson::doc;
use kryptondb_core::Engine;
use std::time::Instant;

fn main() {
    let e = Engine::new();
    let docs: Vec<bson::Document> = (0..100_000)
        .map(|i| doc! { "kind": "k", "seq": i })
        .collect();
    e.insert_documents("b", "events", docs).unwrap();
    e.create_index("b", "events", &doc! { "kind": 1, "seq": 1 })
        .unwrap();
    let f = doc! { "kind": "k" };
    let sort = doc! { "kind": 1, "seq": 1 };

    // Warm.
    let _ = e.find_with_opts(
        "b",
        "events",
        Some(&f),
        Some(10),
        None,
        Some(&sort),
        None,
        None,
    );

    let t0 = Instant::now();
    for _ in 0..50 {
        let r = e
            .find_with_opts(
                "b",
                "events",
                Some(&f),
                Some(10),
                None,
                Some(&sort),
                None,
                None,
            )
            .unwrap();
        assert_eq!(r.len(), 10);
    }
    let topn = t0.elapsed() / 50;

    // Without a matching sort (forces materialize+sort of all 100k matches).
    let sort_other = doc! { "seq": 1 };
    let t0 = Instant::now();
    for _ in 0..5 {
        let r = e
            .find_with_opts(
                "b",
                "events",
                Some(&f),
                Some(10),
                None,
                Some(&sort_other),
                None,
                None,
            )
            .unwrap();
        assert_eq!(r.len(), 10);
    }
    let fullsort = t0.elapsed() / 5;
    println!("top-N via index: {:?}/query", topn);
    println!("materialize+sort: {:?}/query", fullsort);
}
