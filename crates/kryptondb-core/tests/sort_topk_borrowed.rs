//! The byte lane's sort keeps a top-k when the page is small, and a
//! single-string sort reads its keys out of the records: the key is the
//! type tag and the string's own bytes, BORROWED from the record.
//!
//! The borrowed key and the owned key must order the same way, so the
//! top-k page must be exactly the full sort's page - for ties, for
//! prefixes, for the empty string, for the values that are not strings
//! and for the fields that are missing.

use bson::{doc, Document};
use kryptondb_core::Engine;

fn corpus() -> Vec<Document> {
    let mut docs: Vec<Document> = Vec::new();
    // Ties, prefixes and the empty string.
    for s in ["", "a", "aa", "ab", "b", "b", "ba", "c", "\u{0}", "z", "zz"] {
        docs.push(doc! { "_id": docs.len() as i32, "s": s });
    }
    // Values that are not strings, and fields that are missing: both fall
    // off the borrowed path and answer with the owned key.
    docs.push(doc! { "_id": 100, "s": 7 });
    docs.push(doc! { "_id": 101, "s": null });
    docs.push(doc! { "_id": 102 });
    docs.push(doc! { "_id": 103, "s": true });
    docs.push(doc! { "_id": 104, "s": doc! { "x": 1 } });
    docs.push(doc! { "_id": 105, "s": ["arr"] });
    // A second field, for the two-field sorts (which have no borrowed key).
    for i in 0..20 {
        docs.push(doc! { "_id": 200 + i, "t": format!("t{}", i % 3), "s": format!("s{}", i) });
    }
    docs
}

fn page(engine: &Engine, sort: Document, limit: i64) -> Vec<Document> {
    engine
        .find_with_opts("t", "c", None, Some(limit), None, Some(&sort), None, None)
        .expect("the find answers")
}

/// The top-k page must be the full sort's page.
#[test]
fn the_topk_page_is_the_full_sort_page() {
    let engine = Engine::new();
    engine.insert_documents("t", "c", corpus()).unwrap();

    for sort in [
        doc! { "s": 1 },
        doc! { "s": -1 },
        doc! { "t": 1, "s": -1 },
        doc! { "t": -1, "s": 1 },
    ] {
        // The full list comes from the SAME lane: a limit past the
        // top-k cut takes the lane's own full sort.
        let full = page(&engine, sort.clone(), 100_000);
        for limit in [1_i64, 3, 10, 25] {
            let got = page(&engine, sort.clone(), limit);
            let want: Vec<Document> = full.iter().take(limit as usize).cloned().collect();
            assert_eq!(
                got, want,
                "the top-k page differs from the full sort for {:?} at limit {}",
                sort, limit
            );
        }
    }
}

/// The borrowed key must order like the owned key: the strings come out
/// of the sort in byte order, ascending and descending.
///
/// The corpus mixes types on purpose (the non-strings fall back to the
/// owned key), so the check looks at the string values in the order the
/// sort put them. Ties keep the earlier document, so the descending order
/// is NOT the mirror of the ascending one - the check is the order of the
/// keys themselves, not the order of the documents.
#[test]
fn the_borrowed_key_orders_like_the_owned_key() {
    let engine = Engine::new();
    engine.insert_documents("t", "c", corpus()).unwrap();

    let strings = |sort: Document| -> Vec<String> {
        page(&engine, sort, 100_000)
            .iter()
            .filter_map(|d| d.get("s").and_then(|v| v.as_str().map(|s| s.to_string())))
            .collect()
    };
    let ascending = strings(doc! { "s": 1 });
    let descending = strings(doc! { "s": -1 });
    assert_eq!(ascending.len(), descending.len());
    for w in ascending.windows(2) {
        assert!(
            w[0].as_bytes() <= w[1].as_bytes(),
            "the ascending order is not the byte order: {:?} then {:?}",
            w[0],
            w[1]
        );
    }
    for w in descending.windows(2) {
        assert!(
            w[0].as_bytes() >= w[1].as_bytes(),
            "the descending order is not the byte order reversed: {:?} then {:?}",
            w[0],
            w[1]
        );
    }
}
