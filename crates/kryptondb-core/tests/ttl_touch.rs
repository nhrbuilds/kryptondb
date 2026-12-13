//! A TTL deadline is extended by activity, only ever moves forward, and
//! never costs a process-wide write lock.
//!
//! The deadline used to be an `Instant` in a process-wide map, and extending
//! it took that map's WRITE lock, so every command against a TTL database
//! serialised with every other command in the process. It is now one atomic
//! per database, extended with `fetch_max`.
//!
//! These tests pin the BEHAVIOUR the atomic must preserve — the deadline is
//! extended by activity, it never moves backwards even when many threads
//! extend it at once, an unexpired database is not reaped, an expired one is,
//! and a pinned one never is. The absence of a write lock is a property of
//! the code, not something a test can assert; what a test CAN assert is that
//! concurrent extension neither loses the extension nor deadlocks.

use bson::doc;
use kryptondb_core::Engine;

fn engine_with_db(name: &str) -> Engine {
    let e = Engine::with_all_limits(0, 0, 0);
    e.insert_documents(name, "c", vec![doc! { "_id": 1, "i": 1 }])
        .unwrap();
    e
}

#[test]
fn a_database_with_no_ttl_has_no_deadline_and_is_never_reaped() {
    let e = engine_with_db("app");
    assert!(e.ttl_deadline("app").is_none(), "no TTL, no deadline");
    assert!(e.reap_expired_ttl().is_empty());
    assert!(e.get_handle("app").is_some(), "the database survives");
}

#[test]
fn setting_a_ttl_gives_a_deadline_about_that_far_out() {
    let e = engine_with_db("app");
    let before = std::time::Instant::now();
    e.set_ttl("app".to_string(), std::time::Duration::from_secs(60))
        .unwrap();
    let deadline = e.ttl_deadline("app").expect("a TTL means a deadline");
    let after = std::time::Instant::now();

    assert!(
        deadline >= before + std::time::Duration::from_secs(60)
            && deadline <= after + std::time::Duration::from_secs(60),
        "the deadline must be now + the TTL, not a fixed instant: {deadline:?}"
    );
}

#[test]
fn activity_extends_the_deadline_and_an_unexpired_database_is_not_reaped() {
    let e = engine_with_db("app");
    e.set_ttl("app".to_string(), std::time::Duration::from_millis(600))
        .unwrap();
    let first = e.ttl_deadline("app").expect("a deadline");

    std::thread::sleep(std::time::Duration::from_millis(200));
    // A command against the database: this is what extends the TTL.
    assert!(e.get_handle("app").is_some());
    let second = e.ttl_deadline("app").expect("a deadline");

    assert!(
        second > first,
        "activity must push the deadline out: {first:?} -> {second:?}"
    );
    assert!(
        e.reap_expired_ttl().is_empty(),
        "an unexpired database must survive the janitor"
    );
    assert!(e.get_handle("app").is_some());
}

#[test]
fn an_expired_database_is_reaped() {
    let e = engine_with_db("app");
    e.set_ttl("app".to_string(), std::time::Duration::from_millis(20))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(80));

    let dropped = e.reap_expired_ttl();
    assert_eq!(
        dropped,
        vec!["app".to_string()],
        "the expired database goes"
    );
    assert!(e.get_handle("app").is_none(), "and it is really gone");
    assert!(
        e.ttl_deadline("app").is_none(),
        "its deadline entry goes with it"
    );
}

#[test]
fn a_pinned_database_is_never_reaped_however_old_its_deadline() {
    let e = engine_with_db("app");
    e.set_ttl("app".to_string(), std::time::Duration::from_millis(20))
        .unwrap();
    assert!(
        e.pin_database("app").unwrap(),
        "the database exists, so it pins"
    );
    std::thread::sleep(std::time::Duration::from_millis(80));

    assert!(
        e.reap_expired_ttl().is_empty(),
        "a pin outranks the deadline"
    );
    assert!(e.get_handle("app").is_some());
}

#[test]
fn concurrent_extension_never_moves_the_deadline_backwards() {
    let e = std::sync::Arc::new(engine_with_db("app"));
    e.set_ttl("app".to_string(), std::time::Duration::from_secs(3600))
        .unwrap();

    // Every thread extends the deadline in a loop and watches it. A lost
    // update (load-then-store) would let one thread's older value overwrite
    // a newer one; fetch_max cannot.
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let e = std::sync::Arc::clone(&e);
            std::thread::spawn(move || {
                let mut last = e.ttl_deadline("app").expect("a deadline");
                for _ in 0..2_000 {
                    assert!(e.get_handle("app").is_some());
                    let now = e.ttl_deadline("app").expect("a deadline");
                    assert!(
                        now >= last,
                        "the deadline moved backwards: {last:?} -> {now:?}"
                    );
                    last = now;
                }
                last
            })
        })
        .collect();

    let finals: Vec<_> = threads
        .into_iter()
        .map(|t| t.join().expect("no thread panicked or deadlocked"))
        .collect();
    let best = finals
        .iter()
        .copied()
        .max()
        .expect("every thread reported a deadline");
    assert!(
        e.ttl_deadline("app").expect("a deadline") >= best,
        "the final deadline must be at least the newest any thread saw"
    );
}
