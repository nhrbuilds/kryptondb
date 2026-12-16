//! Step 3 hygiene: a deleted document leaves NO trace in a text index, and a
//! capped collection evicts in O(1)-shaped work rather than rebuilding its id
//! list on every insert.
//!
//! Both used to be silent: `$text` kept matching deleted documents (a search
//! answered documents that no longer existed, with their old scores), and a
//! capped collection allocated a vector of EVERY record id on every insert
//! that could evict.

use bson::doc;
use kryptondb_core::Engine;

fn text_engine() -> Engine {
    let engine = Engine::new();
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": 1, "body": "alpha beta gamma" },
                doc! { "_id": 2, "body": "delta epsilon" },
                doc! { "_id": 3, "body": "alpha zeta" },
            ],
        )
        .unwrap();
    engine
        .create_index("t", "c", &doc! { "body": "text" })
        .unwrap();
    engine
}

/// Count the documents a `$text` search answers.
fn search_ids(engine: &Engine, term: &str) -> Vec<i32> {
    let filter = doc! { "$text": { "$search": term } };
    let mut ids: Vec<i32> = engine
        .find_with_opts("t", "c", Some(&filter), None, None, None, None, None)
        .unwrap()
        .iter()
        .filter_map(|d| d.get_i32("_id").ok())
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn a_deleted_document_leaves_no_text_posting() {
    let engine = text_engine();
    assert_eq!(search_ids(&engine, "alpha"), vec![1, 3]);
    assert_eq!(search_ids(&engine, "epsilon"), vec![2]);

    engine
        .delete_documents("t", "c", &doc! { "_id": 1 }, None)
        .unwrap();
    assert!(
        !search_ids(&engine, "alpha").is_empty(),
        "the surviving document still matches"
    );
    assert_eq!(
        search_ids(&engine, "alpha"),
        vec![3],
        "the deleted document must not answer a text search"
    );
    assert_eq!(
        search_ids(&engine, "beta"),
        Vec::<i32>::new(),
        "a term only the deleted document held must match nothing"
    );

    // Delete the rest: every term is gone.
    engine.delete_documents("t", "c", &doc! {}, None).unwrap();
    for term in ["alpha", "zeta", "delta", "epsilon"] {
        assert_eq!(search_ids(&engine, term), Vec::<i32>::new(), "{term}");
    }
}

#[test]
fn a_capped_collection_evicts_the_oldest_document() {
    let engine = Engine::new();
    engine
        .create_collection_opts(
            "t",
            "c",
            Some((1024, Some(3))),
            None,
            None,
            None,
            None,
            false,
        )
        .unwrap();
    for i in 0..6 {
        engine
            .insert_documents("t", "c", vec![doc! { "_id": i, "v": i }])
            .unwrap();
    }
    let ids: Vec<i32> = engine
        .find_with_opts("t", "c", None, None, None, None, None, None)
        .unwrap()
        .iter()
        .filter_map(|d| d.get_i32("_id").ok())
        .collect();
    assert_eq!(
        ids,
        vec![3, 4, 5],
        "a capped collection keeps its newest docs"
    );
}
