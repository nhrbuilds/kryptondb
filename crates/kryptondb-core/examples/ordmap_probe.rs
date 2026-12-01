//! OrdMap insert cost attribution (untracked).
//!
//! cargo run --release -p kryptondb-core --example ordmap_probe
use im::OrdMap;
use std::time::Instant;

fn main() {
    let size = 500_000u64;
    let n = 20_000u64;

    // u64 keys, u64 values.
    let mut m: OrdMap<u64, u64> = OrdMap::new();
    for i in 0..size {
        m.insert(i, i);
    }
    let t = Instant::now();
    for i in size..(size + n) {
        m.insert(i, i);
    }
    println!(
        "OrdMap<u64,u64> insert: {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    // Vec<u8> keys of 1 byte.
    let mut m: OrdMap<Vec<u8>, u64> = OrdMap::new();
    for i in 0..size {
        m.insert(vec![(i & 0xff) as u8], i);
    }
    let t = Instant::now();
    for i in size..(size + n) {
        m.insert(vec![(i & 0xff) as u8], i);
    }
    println!(
        "OrdMap<Vec<u8>(1),u64> insert: {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    // Vec<u8> keys of 45 bytes (the numeric canonical key), distinct.
    let mut m: OrdMap<Vec<u8>, u64> = OrdMap::new();
    for i in 0..size {
        let mut k = vec![4u8];
        k.extend_from_slice(&i.to_be_bytes());
        k.extend_from_slice(&[0u8; 36]);
        m.insert(k, i);
    }
    let t = Instant::now();
    for i in size..(size + n) {
        let mut k = vec![4u8];
        k.extend_from_slice(&i.to_be_bytes());
        k.extend_from_slice(&[0u8; 36]);
        m.insert(k, i);
    }
    println!(
        "OrdMap<Vec<u8>(45),u64> insert: {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    // The same key Vec, allocated ONCE and reused (no malloc per insert).
    let mut m: OrdMap<Vec<u8>, u64> = OrdMap::new();
    for i in 0..size {
        let mut k = vec![4u8];
        k.extend_from_slice(&i.to_be_bytes());
        k.extend_from_slice(&[0u8; 36]);
        m.insert(k, i);
    }
    let t = Instant::now();
    for i in size..(size + n) {
        let mut k = vec![4u8];
        k.extend_from_slice(&i.to_be_bytes());
        k.extend_from_slice(&[0u8; 36]);
        m.insert(k, i);
    }
    println!(
        "OrdMap<Vec<u8>(45),u64> insert (repeated): {:.3} us",
        t.elapsed().as_nanos() as f64 / n as f64 / 1000.0
    );

    // Bulk build: from_iter over a sorted sequence vs n inserts.
    let t = Instant::now();
    let built: OrdMap<Vec<u8>, u64> = (0..size)
        .map(|i| {
            let mut k = vec![4u8];
            k.extend_from_slice(&i.to_be_bytes());
            k.extend_from_slice(&[0u8; 36]);
            (k, i)
        })
        .collect();
    println!(
        "OrdMap::from_iter ({} entries): {:.3} us/entry",
        size,
        t.elapsed().as_nanos() as f64 / size as f64 / 1000.0
    );
    println!("built len {}", built.len());

    // The same via repeated inserts into an empty map.
    let t = Instant::now();
    let mut built2: OrdMap<Vec<u8>, u64> = OrdMap::new();
    for i in 0..size {
        let mut k = vec![4u8];
        k.extend_from_slice(&i.to_be_bytes());
        k.extend_from_slice(&[0u8; 36]);
        built2.insert(k, i);
    }
    println!(
        "OrdMap n inserts ({} entries): {:.3} us/entry",
        size,
        t.elapsed().as_nanos() as f64 / size as f64 / 1000.0
    );

    // im::Vector push (the append-only structure) for comparison.
    let t = Instant::now();
    let mut v: im::Vector<u64> = im::Vector::new();
    for i in 0..size {
        v.push_back(i);
    }
    println!(
        "im::Vector push ({} entries): {:.3} us/entry",
        size,
        t.elapsed().as_nanos() as f64 / size as f64 / 1000.0
    );
}
