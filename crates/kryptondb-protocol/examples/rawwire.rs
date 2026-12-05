//! The raw-wire client: the instrument that measures a command at the wire.
//!
//! Speaks OP_MSG over a plain TCP socket, using this crate's own encoder, so
//! the frames are exactly what the server expects and the client's own cost
//! is a socket read and a memcpy. That is what makes a WIRE measurement
//! possible: a Python harness spends ~250 us per command in pymongo, and a
//! server-side difference of a few microseconds cannot be seen through it.
//!
//! Modes:
//!   ping <host> <port> <iterations>
//!         one connection, sequential pings; prints the round-trip
//!         distribution in microseconds.
//!   mixed|find|write|exact <host> <port> <workers> <iterations> <seed>
//!         N workers, one connection each. "mixed" does an indexed find, an
//!         insert, an update and a delete; "find" reads a RANGE with a batch
//!         of one; "exact" reads one key; "write" does the three writes
//!         only. The split exists because a regression hidden in a mixed
//!         number can be a regression in one operation.
//!
//! Every worker warms up first (those calls are NOT measured) and the timed
//! phase starts with every worker released by a barrier, so no worker is
//! measured while another is still warming up.
//!
//! The same client speaks to mongod: it is plain OP_MSG on the wire.
//!
//! MEASUREMENT RULES. This instrument is fast and therefore easy to run on
//! a machine that is already busy, which is how a wrong result is easy to
//! produce. Three rules, each of which has already caught one:
//!
//!   1. RESTART the servers before a round. A server that has run for hours
//!      carries a warmed heap and its own accumulated state; a fresh one does
//!      not, and the two do not measure the same thing. A round that compared
//!      a freshly restarted server against a long-running one read the
//!      opposite of the truth.
//!   2. ALTERNATE the run order between rounds, so neither side can benefit
//!      from always running second.
//!   3. Keep the machine quiet: pin this client with `taskset -c 0-3` and
//!      `nice -n 10`, and wait for the load to settle between rounds. The
//!      Python harnesses enforce this through
//!      `scripts/perf-campaign/host_budget.py`; this one cannot (it is Rust),
//!      so it is the caller's job.
//!
//! Take the MEDIAN of at least six rounds and record the per-round ranges.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Barrier};
use std::time::Instant;

use bson::doc;

/// The warmup calls each worker makes before the timed phase.
const WARMUP: usize = 20;

struct Conn {
    stream: TcpStream,
    request_id: i32,
}

impl Conn {
    fn connect(host: &str, port: u16) -> Self {
        let stream = TcpStream::connect((host, port)).expect("connect");
        stream.set_nodelay(true).expect("set_nodelay");
        let mut conn = Conn {
            stream,
            request_id: 1,
        };
        conn.call(doc! { "hello": 1, "$db": "admin" });
        conn
    }

    fn call(&mut self, body: bson::Document) -> Vec<u8> {
        self.request_id += 1;
        let bytes = kryptondb_protocol::op_msg::build_msg_bytes(&body, self.request_id);
        self.stream.write_all(&bytes).expect("write");
        self.stream.flush().expect("flush");
        let mut header = [0u8; 16];
        self.stream.read_exact(&mut header).expect("read header");
        let length = i32::from_le_bytes(header[0..4].try_into().unwrap());
        let mut body_bytes = vec![0u8; (length - 16) as usize];
        self.stream.read_exact(&mut body_bytes).expect("read body");
        body_bytes
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
    values[values.len() / 2]
}

fn ping(host: &str, port: u16, iterations: usize) {
    let mut conn = Conn::connect(host, port);
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let started = Instant::now();
        let reply = conn.call(doc! { "ping": 1, "$db": "admin" });
        samples.push(started.elapsed().as_secs_f64() * 1e6);
        if !reply.windows(2).any(|w| w == b"ok") {
            eprintln!("WARNING: reply does not look like an ok: {reply:?}");
        }
    }
    let mut sorted = samples.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p10 = sorted[sorted.len() / 10];
    let p90 = sorted[sorted.len() * 9 / 10];
    println!(
        "{host}:{port} raw ping n={iterations} median={:.1} us p10={p10:.1} p90={p90:.1} min={:.1}",
        median(&mut samples),
        samples.iter().cloned().fold(f64::INFINITY, f64::min),
    );
}

/// One iteration of the workload: the read (unless this is a write-only run)
/// and the three writes (unless this is a read-only run).
fn one_round(conn: &mut Conn, worker: usize, seq: usize, seed_count: i64, kind: &str) {
    let target = ((worker * 977 + seq) % seed_count as usize) as i64;
    if kind != "write" {
        // "exact" reads one key; "find" reads a RANGE with a batch of one.
        // The difference is the whole point: a range with a batch of one
        // must stop at the batch limit, or the server walks and materializes
        // every match under the range.
        let filter = if kind == "exact" {
            doc! { "i": target }
        } else {
            doc! { "i": { "$gte": target } }
        };
        conn.call(doc! {
            "find": "items",
            "filter": filter,
            "batchSize": 1i32,
            "$db": "rawperf",
        });
    }
    if kind == "find" {
        return;
    }
    let key = format!("w{worker}-s{seq}");
    conn.call(doc! {
        "insert": "items",
        "documents": [{ "_id": &key, "i": target, "value": 0i32 }],
        "$db": "rawperf",
    });
    conn.call(doc! {
        "update": "items",
        "updates": [{ "q": { "_id": &key }, "u": { "$inc": { "value": 1 } } }],
        "$db": "rawperf",
    });
    conn.call(doc! {
        "delete": "items",
        "deletes": [{ "q": { "_id": &key }, "limit": 1i32 }],
        "$db": "rawperf",
    });
}

fn seed(host: &str, port: u16, count: i64) {
    let mut conn = Conn::connect(host, port);
    conn.call(doc! { "drop": "items", "$db": "rawperf" });
    let mut documents = Vec::new();
    for i in 0..count {
        documents.push(doc! { "_id": i, "i": i, "value": i * 3 });
    }
    conn.call(doc! { "insert": "items", "documents": documents, "$db": "rawperf" });
    conn.call(doc! {
        "createIndexes": "items",
        "indexes": [{ "key": { "i": 1 }, "name": "i_1" }],
        "$db": "rawperf",
    });
}

fn mixed_kind(
    host: &str,
    port: u16,
    workers: usize,
    iterations: usize,
    seed_count: i64,
    kind: &str,
) {
    seed(host, port, seed_count);
    let host = host.to_string();
    let kind = kind.to_string();
    let ready = Arc::new(Barrier::new(workers + 1));
    let go = Arc::new(Barrier::new(workers + 1));
    let handles: Vec<_> = (0..workers)
        .map(|worker| {
            let host = host.clone();
            let kind = kind.clone();
            let ready = ready.clone();
            let go = go.clone();
            std::thread::spawn(move || {
                let mut conn = Conn::connect(&host, port);
                let mut done = 0usize;
                for seq in 0..WARMUP {
                    one_round(&mut conn, worker, seq, seed_count, &kind);
                }
                ready.wait();
                go.wait();
                for seq in 0..iterations {
                    one_round(&mut conn, worker, seq, seed_count, &kind);
                    done += if kind == "find" || kind == "exact" {
                        1
                    } else {
                        4
                    };
                }
                done
            })
        })
        .collect();
    ready.wait();
    let started = Instant::now();
    go.wait();
    let total: usize = handles.into_iter().map(|h| h.join().expect("worker")).sum();
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "{host}:{port} {kind} workers={workers} iterations={iterations} \
elapsed={elapsed:.3}s commands={total} commands_per_s={:.0}",
        total as f64 / elapsed,
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("ping") => ping(
            &args[2],
            args[3].parse().expect("port"),
            args[4].parse().expect("iterations"),
        ),
        Some("mixed") => mixed_kind(
            &args[2],
            args[3].parse().expect("port"),
            args[4].parse().expect("workers"),
            args[5].parse().expect("iterations"),
            args[6].parse().expect("seed"),
            "mixed",
        ),
        Some("find") => mixed_kind(
            &args[2],
            args[3].parse().expect("port"),
            args[4].parse().expect("workers"),
            args[5].parse().expect("iterations"),
            args[6].parse().expect("seed"),
            "find",
        ),
        Some("exact") => mixed_kind(
            &args[2],
            args[3].parse().expect("port"),
            args[4].parse().expect("workers"),
            args[5].parse().expect("iterations"),
            args[6].parse().expect("seed"),
            "exact",
        ),
        Some("write") => mixed_kind(
            &args[2],
            args[3].parse().expect("port"),
            args[4].parse().expect("workers"),
            args[5].parse().expect("iterations"),
            args[6].parse().expect("seed"),
            "write",
        ),
        _ => eprintln!("usage: rawwire ping|mixed|find|write <host> <port> ..."),
    }
}
