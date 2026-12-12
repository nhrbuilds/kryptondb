//! Decode cost per field (untracked).
//!
//! cargo run --release -p kryptondb-protocol --example decode_fields_probe
use bson::{doc, Bson, Document};
use std::time::Instant;

fn time_decode(label: &str, bytes: &[u8], rounds: usize) {
    let t = Instant::now();
    for _ in 0..rounds {
        let d = kryptondb_protocol::decode::decode_document(bytes).unwrap();
        std::hint::black_box(&d);
    }
    println!(
        "{label}: {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / rounds as f64 / 1000.0
    );
}

fn main() {
    let rounds = 20_000;

    // The server's shape: decode a 2000-document body and KEEP the result
    // (the engine stores it), so the allocator cannot reuse the memory.
    let body = doc! {
        "insert": "c",
        "documents": Bson::Array(
            (0..2000)
                .map(|j| {
                    let id = j as i64;
                    Bson::Document(doc! {
                        "_i": id, "i": id, "g": (id % 100) as i32,
                        "s": format!("user{id}"),
                        "tags": Bson::Array(vec![Bson::String(format!("t{}", id % 7)), Bson::String("bench".into())]),
                        "nested": { "k": (id % 10) as i32, "v": "hello-world-0123456789" },
                        "ts": bson::DateTime::from_millis(1_700_000_000_000 + id),
                    })
                })
                .collect::<Vec<_>>(),
        ),
    };
    let bytes = bson::to_vec(&body).unwrap();
    let t = Instant::now();
    let mut keep: Vec<Document> = Vec::new();
    for _ in 0..25 {
        let d = kryptondb_protocol::decode::decode_document(&bytes).unwrap();
        keep.push(d);
    }
    println!(
        "decode 2000-doc body, keeping it: {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / 25.0 / 2000.0 / 1000.0
    );
    drop(keep);
    let t = Instant::now();
    for _ in 0..25 {
        let d = kryptondb_protocol::decode::decode_document(&bytes).unwrap();
        std::hint::black_box(&d);
    }
    println!(
        "decode 2000-doc body, dropping it: {:.3} us/doc",
        t.elapsed().as_nanos() as f64 / 25.0 / 2000.0 / 1000.0
    );

    // How expensive is a Document clone? (the insert path used to clone every
    // document out of the wire's document sequence)
    let bench = doc! {
        "_i": 1i64, "i": 1i64, "g": 1i32, "s": "user1",
        "tags": Bson::Array(vec![Bson::String("t1".into()), Bson::String("bench".into())]),
        "nested": { "k": 1i32, "v": "hello-world-0123456789" },
        "ts": bson::DateTime::from_millis(1_700_000_000_000),
    };
    let t = Instant::now();
    for _ in 0..rounds {
        let c = bench.clone();
        std::hint::black_box(&c);
    }
    println!(
        "Document::clone (bench doc): {:.3} us",
        t.elapsed().as_nanos() as f64 / rounds as f64 / 1000.0
    );

    let one = doc! { "a": 1i32 };
    time_decode("1 field (i32)", &bson::to_vec(&one).unwrap(), rounds);

    let eight_scalars = doc! {
        "a": 1i32, "b": 2i32, "c": 3i32, "d": 4i32,
        "e": 5i32, "f": 6i32, "g": 7i32, "h": 8i32,
    };
    time_decode(
        "8 fields (i32)",
        &bson::to_vec(&eight_scalars).unwrap(),
        rounds,
    );

    let eight_strings = doc! {
        "aa": "x", "bb": "x", "cc": "x", "dd": "x",
        "ee": "x", "ff": "x", "gg": "x", "hh": "x",
    };
    time_decode(
        "8 fields (string)",
        &bson::to_vec(&eight_strings).unwrap(),
        rounds,
    );

    let bench = doc! {
        "_i": 1i64, "i": 1i64, "g": 1i32, "s": "user1",
        "tags": Bson::Array(vec![Bson::String("t1".into()), Bson::String("bench".into())]),
        "nested": { "k": 1i32, "v": "hello-world-0123456789" },
        "ts": bson::DateTime::from_millis(1_700_000_000_000),
    };
    time_decode("bench doc", &bson::to_vec(&bench).unwrap(), rounds);

    // The field-name + insert cost alone.
    let t = Instant::now();
    for _ in 0..rounds {
        let mut d = Document::new();
        d.insert("aa".to_string(), Bson::Int32(1));
        d.insert("bb".to_string(), Bson::Int32(1));
        d.insert("cc".to_string(), Bson::Int32(1));
        d.insert("dd".to_string(), Bson::Int32(1));
        d.insert("ee".to_string(), Bson::Int32(1));
        d.insert("ff".to_string(), Bson::Int32(1));
        d.insert("gg".to_string(), Bson::Int32(1));
        d.insert("hh".to_string(), Bson::Int32(1));
        std::hint::black_box(&d);
    }
    println!(
        "8x Document::insert(String): {:.3} us",
        t.elapsed().as_nanos() as f64 / rounds as f64 / 1000.0
    );

    // The same with a pre-sized document.
    let t = Instant::now();
    for _ in 0..rounds {
        let mut d = Document::new();
        d.insert("aa".to_string(), Bson::Int32(1));
        d.insert("bb".to_string(), Bson::Int32(1));
        d.insert("cc".to_string(), Bson::Int32(1));
        d.insert("dd".to_string(), Bson::Int32(1));
        d.insert("ee".to_string(), Bson::Int32(1));
        d.insert("ff".to_string(), Bson::Int32(1));
        d.insert("gg".to_string(), Bson::Int32(1));
        d.insert("hh".to_string(), Bson::Int32(1));
        std::hint::black_box(&d);
    }
    println!(
        "8x Document::insert (repeat): {:.3} us",
        t.elapsed().as_nanos() as f64 / rounds as f64 / 1000.0
    );
}
