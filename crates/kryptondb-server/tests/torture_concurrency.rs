//! Torture: fork-vs-write races, R/W storms, fork chains, drop storms, connect churn.
use bson::doc;
use kryptondb_core::Engine;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::thread;
use std::time::Duration;

#[test]
fn fork_while_writing_storm() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "src",
        "c",
        (0..500).map(|i| doc! {"_id": i, "v": 0}).collect(),
    )
    .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let errors = Arc::new(AtomicUsize::new(0));
    // 4 writers incrementing source
    let mut handles = vec![];
    for t in 0..4 {
        let e = e.clone();
        let stop = stop.clone();
        handles.push(thread::spawn(move || {
            let mut i = 0;
            while !stop.load(Ordering::Relaxed) {
                i += 1;
                let _ = e.update_documents(
                    "src",
                    "c",
                    &doc! {"_id": (i % 500)},
                    &doc! {"$inc": doc!{"v": 1}},
                    true,
                    false,
                );
                if i % 100 == 0 {
                    let _ = e.insert_documents(
                        "src",
                        "c",
                        vec![doc! {"_id": format!("w{}-{}", t, i), "v": 1}],
                    );
                }
            }
        }));
    }
    // 4 forking threads
    for t in 0..4 {
        let e = e.clone();
        let stop = stop.clone();
        let errors = errors.clone();
        handles.push(thread::spawn(move || {
            let mut i = 0;
            while !stop.load(Ordering::Relaxed) {
                i += 1;
                let dst = format!("fork_{}_{}", t, i);
                match e.fork_database("src", &dst) {
                    Ok(()) => {
                        // branch isolation: write to branch must not appear in src
                        let n = e
                            .insert_documents(
                                &dst,
                                "c",
                                vec![doc! {"_id": format!("only-{}-{}", t, i)}],
                            )
                            .unwrap_or(0);
                        if n != 1 {
                            errors.fetch_add(1, Ordering::Relaxed);
                        }
                        let _ = e.drop_database(&dst);
                    }
                    Err(_e) => {
                        errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }));
    }
    // 4 readers
    for _ in 0..4 {
        let e = e.clone();
        let stop = stop.clone();
        handles.push(thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let _ = e.find_documents("src", "c", None, Some(10), None);
                let _ = e.count_documents("src", "c");
                let _ = e.list_forks();
            }
        }));
    }
    thread::sleep(Duration::from_secs(8));
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(errors.load(Ordering::Relaxed), 0, "fork storm errors");
    println!(
        "fork-vs-write storm OK, src count={:?}",
        e.count_documents("src", "c")
    );
}

#[test]
fn concurrent_fork_same_target_one_wins() {
    let e = Arc::new(Engine::new());
    e.insert_documents("src", "c", vec![doc! {"_id":1}])
        .unwrap();
    let mut hs = vec![];
    for _ in 0..20 {
        let e = e.clone();
        hs.push(thread::spawn(move || {
            e.fork_database("src", "winner").is_ok()
        }));
    }
    let mut ok = 0;
    for h in hs {
        if h.join().unwrap() {
            ok += 1;
        }
    }
    assert_eq!(
        ok, 1,
        "exactly one fork to same target must succeed, got {}",
        ok
    );
}

#[test]
fn concurrent_update_lost_update_check() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! {"_id":1,"v":0}])
        .unwrap();
    let mut hs = vec![];
    for _ in 0..10 {
        let e = e.clone();
        hs.push(thread::spawn(move || {
            for _ in 0..200 {
                let _ = e.update_documents(
                    "t",
                    "c",
                    &doc! {"_id":1},
                    &doc! {"$inc": doc!{"v":1}},
                    false,
                    false,
                );
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    let docs = e.find_documents("t", "c", None, None, None).unwrap();
    eprintln!("docs len={} first={:?}", docs.len(), docs.first());
    let v = docs[0].get("v").unwrap().as_i32().unwrap() as i64;
    assert_eq!(v, 2000, "10 threads x 200 $inc must total 2000, got {}", v);
}

#[test]
fn drop_while_reading() {
    let e = Arc::new(Engine::new());
    for _ in 0..100 {
        e.insert_documents(
            "victim",
            "c",
            vec![doc! {"_id":1,"v":1}, doc! {"_id":2,"v":2}],
        )
        .unwrap();
        let _ = e.drop_database("victim");
    }
    // hammer one db with drops interleaved with reads, must never panic
    let stop = Arc::new(AtomicBool::new(false));
    let mut hs = vec![];
    for _ in 0..4 {
        let e = e.clone();
        let stop = stop.clone();
        hs.push(thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let _ = e.find_documents("victim", "c", None, None, None);
                let _ = e.count_documents("victim", "c");
            }
        }));
    }
    let e2 = e.clone();
    let stop2 = stop.clone();
    hs.push(thread::spawn(move || {
        while !stop2.load(Ordering::Relaxed) {
            let _ = e2.drop_database("victim");
            let _ = e2.insert_documents("victim", "c", vec![doc! {"_id":1}]);
        }
    }));
    thread::sleep(Duration::from_secs(5));
    stop.store(true, Ordering::Relaxed);
    for h in hs {
        h.join().unwrap();
    }
}

#[test]
fn deep_fork_chain() {
    let e = Engine::new();
    e.insert_documents("d0", "c", vec![doc! {"_id":1,"v":0}])
        .unwrap();
    let mut prev = "d0".to_string();
    for depth in 1..=50 {
        let cur = format!("d{}", depth);
        e.fork_database(&prev, &cur).unwrap();
        // diverge leaf
        e.insert_documents(&cur, "c", vec![doc! {"_id": depth + 1000}])
            .unwrap();
        // ancestor must not see leaf's doc
        let n_prev = e.count_documents(&prev, "c").unwrap();
        assert_eq!(
            n_prev, depth as usize,
            "fork chain depth {}: ancestor leaked",
            depth
        );
        prev = cur;
    }
    let n_last = e.count_documents(&prev, "c").unwrap();
    assert_eq!(n_last, 51, "deepest branch has 51 docs");
    println!("deep fork chain 50 OK");
}
