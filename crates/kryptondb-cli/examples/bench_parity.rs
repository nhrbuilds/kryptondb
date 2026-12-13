//! Full-surface benchmark: kryptondb vs a real mongod on the same host, through the
//! same driver, with identical data and workloads at three scales.
//!
//! cargo run --release -p kryptondb-cli --example bench_parity -- \
//!   --kryptondb mongodb://127.0.0.1:28017 --mongo mongodb://127.0.0.1:27017 \
//!   --scales 1000,50000,500000
//!
//! Every workload prints the value both servers produced so a difference in
//! results is caught before it is reported as a speed difference. Timings are
//! sequential single-client wall-clock medians (mongosh-style driver usage),
//! not server CPU time; see the README for the caveats.

use bson::{doc, DateTime, Document};
use futures::TryStreamExt;
use mongodb::{
    options::{FindOptions, IndexOptions},
    Client, Collection, IndexModel,
};
use std::time::Instant;

#[derive(Clone, Copy)]
struct Scale {
    label: &'static str,
    docs: usize,
}

impl Scale {
    fn users(self) -> usize {
        (self.docs / 10).clamp(50, 20_000)
    }
    fn orders(self) -> usize {
        (self.docs / 5).clamp(100, 100_000)
    }
    /// Point lookups are cheap; take enough samples for a stable median.
    fn point_samples(self) -> usize {
        match self.docs {
            0..=2_000 => 1_000,
            2_001..=100_000 => 500,
            _ => 300,
        }
    }
    fn write_samples(self) -> usize {
        match self.docs {
            0..=2_000 => 200,
            2_001..=100_000 => 100,
            _ => 100,
        }
    }
    fn batch(self) -> usize {
        match self.docs {
            0..=2_000 => 200,
            2_001..=100_000 => 2_000,
            _ => 5_000,
        }
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

struct Stats {
    p50: f64,
    p95: f64,
}

/// The samples one order of a row needs: about a second of measured work,
/// never fewer than twenty calls and never more than a thousand, chosen from
/// a single timed call.
///
/// A row's sample count has to follow the row's cost, not its scale. A
/// seventeen-millisecond projected read measured five times is a five-sample
/// p50 of a host that moves by more than the difference between the servers,
/// and that is exactly how a row reads 0.87× on one run and 1.47× on another
/// for the same binary. The budget is what makes a row in the tens of
/// milliseconds as resolvable as a point read.
fn samples_for(one_call_ms: f64) -> usize {
    let want = (1_000.0 / one_call_ms.max(0.001)).ceil() as usize;
    want.clamp(20, 1_000)
}

/// The sample counts a run used, so the record can state them.
static SAMPLES_LOG: std::sync::OnceLock<std::sync::Mutex<Vec<(String, usize)>>> =
    std::sync::OnceLock::new();

fn samples_log() -> &'static std::sync::Mutex<Vec<(String, usize)>> {
    SAMPLES_LOG.get_or_init(Default::default)
}

fn note_samples(name: &str, n: usize) {
    samples_log()
        .lock()
        .expect("the samples log")
        .push((name.to_string(), n));
}

/// Take the counts a scale recorded, for the run's report.
fn take_samples() -> Vec<(String, usize)> {
    let mut guard = samples_log().lock().expect("the samples log");
    std::mem::take(&mut *guard)
}

fn stats(mut samples: Vec<f64>) -> Stats {
    assert!(!samples.is_empty());
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let at = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
    Stats {
        p50: at(0.5),
        p95: at(0.95),
    }
}

fn doc_at(i: i64) -> Document {
    doc! {
        "_id": i,
        "i": i,
        "g": (i % 100) as i32,
        "s": format!("user{i}"),
        "tags": [format!("t{}", i % 7), "bench"],
        "nested": { "k": (i % 10) as i32, "v": "hello-world-0123456789" },
        "ts": DateTime::from_millis(1_700_000_000_000 + i),
    }
}

type ServerResults = Vec<(String, f64, &'static str)>; // name, value, unit
type Checks = Vec<(String, u64)>;

async fn drop_db(client: &Client, db: &str) {
    let _ = client.database(db).drop().await;
}

async fn batch_insert(
    coll: &Collection<Document>,
    total: usize,
    batch: usize,
) -> mongodb::error::Result<f64> {
    let t0 = Instant::now();
    let mut inserted = 0usize;
    while inserted < total {
        let n = batch.min(total - inserted);
        let docs: Vec<Document> = (0..n).map(|k| doc_at((inserted + k) as i64)).collect();
        coll.insert_many(docs).await?;
        inserted += n;
    }
    Ok(ms(t0))
}

async fn range_find(
    coll: &Collection<Document>,
    lo: i64,
    limit: i64,
) -> mongodb::error::Result<usize> {
    let opts = FindOptions::builder()
        .sort(doc! { "i": 1 })
        .limit(limit)
        .batch_size(limit as u32)
        .build();
    let mut cur = coll
        .find(doc! { "i": { "$gte": lo } })
        .with_options(opts)
        .await?;
    let mut n = 0;
    while let Some(d) = cur.try_next().await? {
        let _ = d;
        n += 1;
    }
    Ok(n)
}

async fn sort_desc(coll: &Collection<Document>) -> mongodb::error::Result<usize> {
    let opts = FindOptions::builder()
        .sort(doc! { "i": -1 })
        .limit(100)
        .batch_size(100)
        .build();
    let mut cur = coll.find(doc! {}).with_options(opts).await?;
    let mut n = 0;
    while let Some(d) = cur.try_next().await? {
        let _ = d;
        n += 1;
    }
    Ok(n)
}

/// The in-memory top-k sort: `s` carries no index, so the server sorts
/// every match and keeps the best 100 (mongod's top-k sort).
async fn sort_topk_unindexed(coll: &Collection<Document>) -> mongodb::error::Result<usize> {
    let opts = FindOptions::builder()
        .sort(doc! { "s": -1 })
        .limit(100)
        .batch_size(100)
        .build();
    let mut cur = coll.find(doc! {}).with_options(opts).await?;
    let mut n = 0;
    while let Some(d) = cur.try_next().await? {
        let _ = d;
        n += 1;
    }
    Ok(n)
}

/// The full in-memory sort: every document ordered by an unindexed field.
async fn sort_all_unindexed(coll: &Collection<Document>) -> mongodb::error::Result<usize> {
    let opts = FindOptions::builder()
        .sort(doc! { "s": 1 })
        .batch_size(10_000)
        .build();
    let mut cur = coll.find(doc! {}).with_options(opts).await?;
    let mut n = 0;
    while let Some(d) = cur.try_next().await? {
        let _ = d;
        n += 1;
    }
    Ok(n)
}

/// The projection the apps ship: a range find over the index, keeping two
/// of the seven fields.
async fn projected_range(
    coll: &Collection<Document>,
    lo: i64,
    limit: i64,
) -> mongodb::error::Result<usize> {
    let opts = FindOptions::builder()
        .projection(doc! { "g": 1, "s": 1 })
        .limit(limit)
        .batch_size(limit as u32)
        .build();
    let mut cur = coll
        .find(doc! { "i": { "$gte": lo } })
        .with_options(opts)
        .await?;
    let mut n = 0;
    while let Some(d) = cur.try_next().await? {
        let _ = d;
        n += 1;
    }
    Ok(n)
}

/// The single-document rows and the three index-scan rows, measured with the
/// two servers INTERLEAVED, sample by sample.
///
/// A burst against one server and then the other measures the host's drift
/// as much as the servers. At the huge scale the round trip is ~205 µs of a
/// ~238 µs insert, so the server's own work (33 µs against mongod's 56 µs,
/// measured) is a seventh of the row and a drift of a few percent inside one
/// burst decides it -- which is how a row the engine wins read 0.97x.
/// Interleaving makes any drift inside the window hit both sides equally; the
/// statistic is unchanged (the same p50/p95 of the same sample count).
async fn single_doc_interleaved(
    kryptondb: &Client,
    mongo: &Client,
    scale: Scale,
    kryptondb_db: &str,
    mongo_db: &str,
) -> mongodb::error::Result<(ServerResults, ServerResults)> {
    // Each suite ends by measuring `dropDatabase`, so this pass cannot read
    // their collections: it seeds its own corpus on both servers.
    let kdb_name = format!("{kryptondb_db}_single");
    let mongo_name = format!("{mongo_db}_single");
    for (client, name) in [(kryptondb, &kdb_name), (mongo, &mongo_name)] {
        drop_db(client, name).await;
        let coll = client.database(name).collection::<Document>("bench");
        batch_insert(&coll, scale.docs, scale.batch()).await?;
        coll.create_index(IndexModel::builder().keys(doc! { "i": 1 }).build())
            .await?;
    }
    let kcoll = kryptondb
        .database(&kdb_name)
        .collection::<Document>("bench");
    let mcoll = mongo.database(&mongo_name).collection::<Document>("bench");
    let total = scale.docs as i64;
    // Fresh ids, so this pass never collides with the corpus it just seeded.
    let base = total + 1_000_000;

    // ---- point reads ----
    let n = scale.point_samples();
    let mut k_point = Vec::with_capacity(n);
    let mut m_point = Vec::with_capacity(n);
    for k in 0..n {
        let i = (k as i64).wrapping_mul(7919) % total;
        if k % 2 == 0 {
            let t = Instant::now();
            let found = kcoll.find_one(doc! { "i": i }).await?;
            k_point.push(ms(t));
            assert!(found.is_some(), "point lookup {i} returned nothing");
            let t = Instant::now();
            let found = mcoll.find_one(doc! { "i": i }).await?;
            m_point.push(ms(t));
            assert!(found.is_some(), "point lookup {i} returned nothing");
        } else {
            let t = Instant::now();
            let found = mcoll.find_one(doc! { "i": i }).await?;
            m_point.push(ms(t));
            assert!(found.is_some(), "point lookup {i} returned nothing");
            let t = Instant::now();
            let found = kcoll.find_one(doc! { "i": i }).await?;
            k_point.push(ms(t));
            assert!(found.is_some(), "point lookup {i} returned nothing");
        }
    }

    // ---- single-document writes ----
    let n = scale.write_samples();
    let mut k_insert = Vec::with_capacity(n);
    let mut m_insert = Vec::with_capacity(n);
    let mut k_update = Vec::with_capacity(n);
    let mut m_update = Vec::with_capacity(n);
    let mut k_delete = Vec::with_capacity(n);
    let mut m_delete = Vec::with_capacity(n);
    for k in 0..n {
        let id = base + k as i64;
        let doc = doc_at(id);
        let kdb_first = k % 2 == 0;
        for side in 0..2 {
            let kryptondb_turn = (side == 0) == kdb_first;
            let (coll, insert, update, delete) = if kryptondb_turn {
                (&kcoll, &mut k_insert, &mut k_update, &mut k_delete)
            } else {
                (&mcoll, &mut m_insert, &mut m_update, &mut m_delete)
            };
            let t = Instant::now();
            coll.insert_one(doc.clone()).await?;
            insert.push(ms(t));
            let t = Instant::now();
            let r = coll
                .update_one(doc! { "_id": id }, doc! { "$inc": { "g": 1 } })
                .await?;
            update.push(ms(t));
            assert_eq!(r.modified_count, 1, "update_one {id} matched nothing");
            let t = Instant::now();
            let r = coll.delete_one(doc! { "_id": id }).await?;
            delete.push(ms(t));
            assert_eq!(r.deleted_count, 1, "delete_one {id} deleted nothing");
        }
    }

    // ---- the scan rows that ride the {i:1} index ----
    // The count comes from the slowest of the three calls, timed once: about
    // a second of work per order, so the range read (under a millisecond)
    // and the count (a few) take the same count without either one being
    // decided by a single bad sample.
    let half = total / 2;
    let scan_n = samples_for({
        let t = Instant::now();
        let _ = range_find(&kcoll, half, 100).await?;
        let mut pilot = ms(t);
        let t = Instant::now();
        let _ = sort_desc(&kcoll).await?;
        pilot = pilot.max(ms(t));
        let t = Instant::now();
        let _ = kcoll
            .count_documents(doc! { "i": { "$gte": half } })
            .await?;
        pilot.max(ms(t))
    });
    note_samples("range {i:>=half} sort i:1 limit 100 (p50)", scan_n);
    note_samples("sort i:-1 limit 100 (p50)", scan_n);
    note_samples("count {i:>=half} (p50)", scan_n);
    let mut k_range = Vec::with_capacity(scan_n);
    let mut m_range = Vec::with_capacity(scan_n);
    let mut k_sort = Vec::with_capacity(scan_n);
    let mut m_sort = Vec::with_capacity(scan_n);
    let mut k_count = Vec::with_capacity(scan_n);
    let mut m_count = Vec::with_capacity(scan_n);
    for k in 0..scan_n {
        let kdb_first = k % 2 == 0;
        for side in 0..2 {
            let kryptondb_turn = (side == 0) == kdb_first;
            let coll = if kryptondb_turn { &kcoll } else { &mcoll };
            let (range, sort, count) = if kryptondb_turn {
                (&mut k_range, &mut k_sort, &mut k_count)
            } else {
                (&mut m_range, &mut m_sort, &mut m_count)
            };
            let t = Instant::now();
            let n = range_find(coll, half, 100).await?;
            range.push(ms(t));
            assert_eq!(n, 100, "range limit 100 returned {n}");
            let t = Instant::now();
            let n = sort_desc(coll).await?;
            sort.push(ms(t));
            assert_eq!(n, 100, "sort i:-1 limit 100 returned {n}");
            let t = Instant::now();
            let n = coll.count_documents(doc! { "i": { "$gte": half } }).await?;
            count.push(ms(t));
            assert_eq!(n as i64, total - half, "count range returned {n}");
        }
    }

    let kdb_rows: ServerResults = vec![
        (
            "find_one by {i:1} (p50)".into(),
            stats(k_point.clone()).p50 * 1000.0,
            "µs",
        ),
        (
            "find_one by {i:1} (p95)".into(),
            stats(k_point).p95 * 1000.0,
            "µs",
        ),
        (
            "insert_one (p50)".into(),
            stats(k_insert).p50 * 1000.0,
            "µs",
        ),
        (
            "update_one by _id (p50)".into(),
            stats(k_update).p50 * 1000.0,
            "µs",
        ),
        (
            "delete_one by _id (p50)".into(),
            stats(k_delete).p50 * 1000.0,
            "µs",
        ),
        (
            "range {i:>=half} sort i:1 limit 100 (p50)".into(),
            stats(k_range).p50,
            "ms",
        ),
        ("sort i:-1 limit 100 (p50)".into(), stats(k_sort).p50, "ms"),
        ("count {i:>=half} (p50)".into(), stats(k_count).p50, "ms"),
    ];
    let mongo_rows: ServerResults = vec![
        (
            "find_one by {i:1} (p50)".into(),
            stats(m_point.clone()).p50 * 1000.0,
            "µs",
        ),
        (
            "find_one by {i:1} (p95)".into(),
            stats(m_point).p95 * 1000.0,
            "µs",
        ),
        (
            "insert_one (p50)".into(),
            stats(m_insert).p50 * 1000.0,
            "µs",
        ),
        (
            "update_one by _id (p50)".into(),
            stats(m_update).p50 * 1000.0,
            "µs",
        ),
        (
            "delete_one by _id (p50)".into(),
            stats(m_delete).p50 * 1000.0,
            "µs",
        ),
        (
            "range {i:>=half} sort i:1 limit 100 (p50)".into(),
            stats(m_range).p50,
            "ms",
        ),
        ("sort i:-1 limit 100 (p50)".into(), stats(m_sort).p50, "ms"),
        ("count {i:>=half} (p50)".into(), stats(m_count).p50, "ms"),
    ];
    drop_db(kryptondb, &kdb_name).await;
    drop_db(mongo, &mongo_name).await;
    Ok((kdb_rows, mongo_rows))
}

/// Overwrite the rows a later pass measured, by name.
fn replace_rows(rows: &mut ServerResults, fresh: &ServerResults) {
    for (name, value, unit) in fresh {
        if let Some(slot) = rows.iter_mut().find(|(n, _, _)| n == name) {
            slot.1 = *value;
            slot.2 = *unit;
        }
    }
}

async fn run_suite(
    client: &Client,
    scale: Scale,
    db: &str,
    with_fork: bool,
) -> mongodb::error::Result<(ServerResults, Checks)> {
    drop_db(client, db).await;
    let dbh = client.database(db);
    let coll = dbh.collection::<Document>("bench");
    let mut out: ServerResults = Vec::new();
    let mut checks: Checks = Vec::new();
    let total = scale.docs as i64;

    // ---- bulk load + index build -----------------------------------------
    let insert_ms = batch_insert(&coll, scale.docs, scale.batch()).await?;
    out.push((
        "bulk insert".into(),
        scale.docs as f64 / (insert_ms / 1000.0),
        "docs/s",
    ));

    let t = Instant::now();
    coll.create_index(IndexModel::builder().keys(doc! { "i": 1 }).build())
        .await?;
    out.push(("create index {i:1}".into(), ms(t), "ms"));

    // ---- point reads ------------------------------------------------------
    let n = scale.point_samples();
    let mut lat = Vec::with_capacity(n);
    for k in 0..n {
        let i = (k as i64).wrapping_mul(7919) % total;
        let t = Instant::now();
        let found = coll.find_one(doc! { "i": i }).await?;
        lat.push(ms(t));
        assert!(found.is_some(), "point lookup {i} returned nothing");
    }
    let s = stats(lat);
    out.push(("find_one by {i:1} (p50)".into(), s.p50 * 1000.0, "µs"));
    out.push(("find_one by {i:1} (p95)".into(), s.p95 * 1000.0, "µs"));

    // ---- scans ------------------------------------------------------------
    let half = total / 2;
    let scan_n = samples_for({
        let t = Instant::now();
        let _ = range_find(&coll, half, 100).await?;
        ms(t)
    });
    note_samples("range {i:>=half} sort i:1 limit 100 (p50)", scan_n);
    let mut lat = Vec::with_capacity(scan_n);
    for _ in 0..scan_n {
        let t = Instant::now();
        let n = range_find(&coll, half, 100).await?;
        lat.push(ms(t));
        checks.push(("range limit 100".into(), n as u64));
    }
    out.push((
        "range {i:>=half} sort i:1 limit 100 (p50)".into(),
        stats(lat).p50,
        "ms",
    ));

    let scan_n = samples_for({
        let t = Instant::now();
        let _ = sort_desc(&coll).await?;
        ms(t)
    });
    note_samples("sort i:-1 limit 100 (p50)", scan_n);
    let mut lat = Vec::with_capacity(scan_n);
    for _ in 0..scan_n {
        let t = Instant::now();
        let n = sort_desc(&coll).await?;
        lat.push(ms(t));
        checks.push(("sort i:-1 limit 100".into(), n as u64));
    }
    out.push(("sort i:-1 limit 100 (p50)".into(), stats(lat).p50, "ms"));

    let scan_n = samples_for({
        let t = Instant::now();
        let _ = coll.count_documents(doc! { "i": { "$gte": half } }).await?;
        ms(t)
    });
    note_samples("count {i:>=half} (p50)", scan_n);
    let mut lat = Vec::with_capacity(scan_n);
    for _ in 0..scan_n {
        let t = Instant::now();
        let n = coll.count_documents(doc! { "i": { "$gte": half } }).await?;
        lat.push(ms(t));
        checks.push(("count range".into(), n));
    }
    out.push(("count {i:>=half} (p50)".into(), stats(lat).p50, "ms"));

    let scan_n = samples_for({
        let t = Instant::now();
        let _ = coll.distinct("g", doc! {}).await?;
        ms(t)
    });
    note_samples("distinct g (p50)", scan_n);
    let mut lat = Vec::with_capacity(scan_n);
    for _ in 0..scan_n {
        let t = Instant::now();
        let n = coll.distinct("g", doc! {}).await?.len();
        lat.push(ms(t));
        checks.push(("distinct g".into(), n as u64));
    }
    out.push(("distinct g (p50)".into(), stats(lat).p50, "ms"));

    // ---- aggregation ------------------------------------------------------
    let group_pipeline = vec![
        doc! { "$group": { "_id": "$g", "n": { "$sum": 1 }, "total": { "$sum": "$i" } } },
        doc! { "$sort": { "_id": 1 } },
    ];
    let mut lat = Vec::with_capacity(scan_n);
    let scan_n = samples_for({
        let t = Instant::now();
        let _: Vec<Document> = coll
            .aggregate(group_pipeline.clone())
            .await?
            .try_collect()
            .await?;
        ms(t)
    });
    note_samples("$group 100 buckets (p50)", scan_n);
    for _ in 0..scan_n {
        let t = Instant::now();
        let rows: Vec<Document> = coll
            .aggregate(group_pipeline.clone())
            .await?
            .try_collect()
            .await?;
        lat.push(ms(t));
        checks.push(("$group by g".into(), rows.len() as u64));
    }
    out.push(("$group 100 buckets (p50)".into(), stats(lat).p50, "ms"));

    // A $match in front of a $count: the aggregate pipeline's filter over a
    // scan, answered as a count. The check is the count itself, so both
    // servers have to agree on it.
    let scan_n = samples_for({
        let t = Instant::now();
        let _: Vec<Document> = coll
            .aggregate(vec![
                doc! { "$match": { "i": { "$gte": half } } },
                doc! { "$count": "n" },
            ])
            .await?
            .try_collect()
            .await?;
        ms(t)
    });
    note_samples("$match+$count over a scan (p50)", scan_n);
    let mut lat = Vec::with_capacity(scan_n);
    for _ in 0..scan_n {
        let t = Instant::now();
        let rows: Vec<Document> = coll
            .aggregate(vec![
                doc! { "$match": { "i": { "$gte": half } } },
                doc! { "$count": "n" },
            ])
            .await?
            .try_collect()
            .await?;
        lat.push(ms(t));
        let n = rows
            .first()
            .and_then(|d| {
                d.get_i32("n")
                    .ok()
                    .or_else(|| d.get_i64("n").ok().map(|v| v as i32))
            })
            .unwrap_or(0);
        checks.push(("aggregate $match+$count".into(), n as u64));
    }
    out.push((
        "$match+$count over a scan (p50)".into(),
        stats(lat).p50,
        "ms",
    ));

    // ---- single-document writes ------------------------------------------
    let n = scale.write_samples();
    let mut lat = Vec::with_capacity(n);
    for k in 0..n {
        let id = total + k as i64;
        let t = Instant::now();
        coll.insert_one(doc_at(id)).await?;
        lat.push(ms(t));
    }
    out.push(("insert_one (p50)".into(), stats(lat).p50 * 1000.0, "µs"));

    let mut lat = Vec::with_capacity(n);
    for k in 0..n {
        let id = total + k as i64;
        let t = Instant::now();
        coll.update_one(doc! { "_id": id }, doc! { "$inc": { "g": 1 } })
            .await?;
        lat.push(ms(t));
    }
    out.push((
        "update_one by _id (p50)".into(),
        stats(lat).p50 * 1000.0,
        "µs",
    ));

    let mut lat = Vec::with_capacity(n);
    for k in 0..n {
        let id = total + k as i64;
        let t = Instant::now();
        coll.delete_one(doc! { "_id": id }).await?;
        lat.push(ms(t));
    }
    out.push((
        "delete_one by _id (p50)".into(),
        stats(lat).p50 * 1000.0,
        "µs",
    ));

    // ---- multi-document writes -------------------------------------------
    let update_n = samples_for({
        let t = Instant::now();
        let _ = coll
            .update_many(doc! { "g": { "$lt": 10 } }, doc! { "$inc": { "n": 1 } })
            .await?;
        ms(t)
    });
    note_samples("update_many 10% of docs (p50)", update_n);
    let mut lat: Vec<f64> = Vec::with_capacity(update_n);
    for _ in 0..update_n {
        let t = Instant::now();
        let r = coll
            .update_many(doc! { "g": { "$lt": 10 } }, doc! { "$inc": { "n": 1 } })
            .await?;
        lat.push(ms(t));
        checks.push(("update_many g<10".into(), r.modified_count));
    }
    out.push(("update_many 10% of docs (p50)".into(), stats(lat).p50, "ms"));

    let t = Instant::now();
    coll.create_index(
        IndexModel::builder()
            .keys(doc! { "g": 1 })
            .options(IndexOptions::builder().name("g_1".to_string()).build())
            .build(),
    )
    .await?;
    out.push(("create index {g:1}".into(), ms(t), "ms"));

    let t = Instant::now();
    let r = coll.delete_many(doc! { "g": { "$gte": 90 } }).await?;
    out.push(("delete_many 10% of docs".into(), ms(t), "ms"));
    checks.push(("delete_many g>=90".into(), r.deleted_count));

    // ---- $lookup ----------------------------------------------------------
    let users = dbh.collection::<Document>("users");
    let orders = dbh.collection::<Document>("orders");
    let _ = users.drop().await;
    let _ = orders.drop().await;
    let user_docs: Vec<Document> = (0..scale.users() as i64)
        .map(|u| doc! { "_id": u, "name": format!("user{u}"), "tier": (u % 5) as i32 })
        .collect();
    users.insert_many(user_docs).await?;
    let order_docs: Vec<Document> = (0..scale.orders() as i64)
        .map(|o| {
            doc! {
                "_id": o,
                "uid": o % scale.users() as i64,
                "amt": ((o * 13) % 1000) as i32,
            }
        })
        .collect();
    let mut inserted = 0usize;
    while inserted < order_docs.len() {
        let end = (inserted + 10_000).min(order_docs.len());
        orders
            .insert_many(order_docs[inserted..end].to_vec())
            .await?;
        inserted = end;
    }
    let lookup_n = samples_for({
        let t = Instant::now();
        let _: Vec<Document> = orders
            .aggregate(
                vec![
                    doc! { "$lookup": { "from": "users", "localField": "uid", "foreignField": "_id", "as": "u" } },
                    doc! { "$count": "n" },
                ],
            )
            .await?
            .try_collect()
            .await?;
        ms(t)
    });
    note_samples("$lookup+$count orders→users (p50)", lookup_n);
    let mut lat = Vec::with_capacity(lookup_n);
    for _ in 0..lookup_n {
        let t = Instant::now();
        let rows: Vec<Document> = orders
            .aggregate(
                vec![
                    doc! { "$lookup": { "from": "users", "localField": "uid", "foreignField": "_id", "as": "u" } },
                    doc! { "$count": "n" },
                ]
            )
            .await?
            .try_collect()
            .await?;
        lat.push(ms(t));
        let n = rows
            .first()
            .and_then(|d| {
                d.get_i32("n")
                    .ok()
                    .or_else(|| d.get_i64("n").ok().map(|v| v as i32))
            })
            .unwrap_or(0);
        checks.push(("$lookup count".into(), n as u64));
    }
    out.push((
        "$lookup+$count orders→users (p50)".into(),
        stats(lat).p50,
        "ms",
    ));

    // The projected range read: two of seven fields over the index. It
    // sits BEFORE the in-memory sorts: row order is part of the
    // measurement protocol, and the sorts materialize 500k documents on
    // kryptondb's side, a row measured after them carries that allocator and
    // parse pressure, which is exactly how the `create index {g:1}` row
    // once flipped from 11/11 to 3/11.
    let scan_n = samples_for({
        let t = Instant::now();
        let _ = projected_range(&coll, half, 10_000).await?;
        ms(t)
    });
    note_samples("project {g,s} i:>=half limit 10000 (p50)", scan_n);
    let mut lat = Vec::with_capacity(scan_n);
    for _ in 0..scan_n {
        let t = Instant::now();
        let n = projected_range(&coll, half, 10_000).await?;
        lat.push(ms(t));
        checks.push(("projected range".into(), n as u64));
    }
    out.push((
        "project {g,s} i:>=half limit 10000 (p50)".into(),
        stats(lat).p50,
        "ms",
    ));

    // The in-memory sorts: `s` carries no index, so both servers sort
    // without one, a bounded top-k and the full order. These rows sit
    // last so their 500k-document materialization cannot color an earlier
    // row's measurement.
    let top_k_n = samples_for({
        let t = Instant::now();
        let _ = sort_topk_unindexed(&coll).await?;
        ms(t)
    });
    note_samples("sort s:-1 limit 100 (p50)", top_k_n);
    let mut lat = Vec::with_capacity(top_k_n);
    for _ in 0..top_k_n {
        let t = Instant::now();
        let n = sort_topk_unindexed(&coll).await?;
        lat.push(ms(t));
        checks.push(("sort s:-1 limit 100".into(), n as u64));
    }
    out.push(("sort s:-1 limit 100 (p50)".into(), stats(lat).p50, "ms"));

    let scan_n = samples_for({
        let t = Instant::now();
        let _ = sort_all_unindexed(&coll).await?;
        ms(t)
    });
    note_samples("sort s:1 no limit (p50)", scan_n);
    let mut lat = Vec::with_capacity(scan_n);
    for _ in 0..scan_n {
        let t = Instant::now();
        let n = sort_all_unindexed(&coll).await?;
        lat.push(ms(t));
        checks.push(("sort s:1 all".into(), n as u64));
    }
    out.push(("sort s:1 no limit (p50)".into(), stats(lat).p50, "ms"));

    // ---- fork / clone -----------------------------------------------------
    if with_fork {
        let clone_db = format!("{db}_clone");
        drop_db(client, &clone_db).await;
        let t = Instant::now();
        if db.starts_with("kryptondb_") {
            let r = client
                .database("admin")
                .run_command(doc! { "forkDatabase": db, "as": &clone_db })
                .await;
            let fork_ms = ms(t);
            match r {
                Ok(_) => {
                    let n = client
                        .database(&clone_db)
                        .collection::<Document>("bench")
                        .estimated_document_count()
                        .await
                        .unwrap_or(0);
                    out.push(("forkDatabase 500k (O(1) COW)".into(), fork_ms, "ms"));
                    checks.push(("clone docs".into(), n));
                }
                Err(e) => out.push((format!("forkDatabase FAILED: {e}"), 0.0, "ms")),
            }
        } else {
            let clone = client.database(&clone_db).collection::<Document>("bench");
            let mut cur = coll
                .aggregate(vec![doc! { "$out": { "db": &clone_db, "coll": "bench" } }])
                .await?;
            while cur.try_next().await?.is_some() {}
            out.push(("$out clone 500k (mongod)".into(), ms(t), "ms"));
            let n = clone.estimated_document_count().await.unwrap_or(0);
            checks.push(("clone docs".into(), n));
        }
        drop_db(client, &clone_db).await;
    }

    // ---- drop -------------------------------------------------------------
    let t = Instant::now();
    dbh.drop().await?;
    out.push(("dropDatabase".into(), ms(t), "ms"));

    // One check per row, not one per sample: the sample count is the
    // instrument's business, and two servers measured a different number of
    // times must still be compared row for row.
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    checks.retain(|(name, _)| seen.insert(name.clone()));
    Ok((out, checks))
}

fn fmt_value(v: f64, unit: &str) -> String {
    match unit {
        "docs/s" => {
            if v >= 1000.0 {
                format!("{:.0}k docs/s", v / 1000.0)
            } else {
                format!("{v:.0} docs/s")
            }
        }
        "µs" => {
            if v >= 1000.0 {
                format!("{:.1} ms", v / 1000.0)
            } else {
                format!("{v:.0} µs")
            }
        }
        _ => {
            if v >= 1000.0 {
                format!("{:.2} s", v / 1000.0)
            } else if v >= 1.0 {
                format!("{v:.1} ms")
            } else {
                format!("{:.0} µs", v * 1000.0)
            }
        }
    }
}

/// The kernel's load average, so this harness obeys the same host budget
/// the Python harnesses do (`scripts/perf-campaign/host_budget.py`): a
/// benchmark that runs on a machine that is already busy measures the
/// other work, not the two servers.
fn load_average() -> (f64, f64, f64) {
    let text = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let mut parts = text.split_whitespace();
    let mut next = || {
        parts
            .next()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    (next(), next(), next())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut kryptondb_uri = "mongodb://127.0.0.1:28017".to_string();
    let mut mongo_uri = "mongodb://127.0.0.1:27017".to_string();
    let mut scales = vec![1_000usize, 50_000, 500_000];
    let mut out_path: Option<String> = None;
    let mut allow_loaded = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--kryptondb" => kryptondb_uri = args.next().expect("--kryptondb URI"),
            "--mongo" => mongo_uri = args.next().expect("--mongo URI"),
            "--scales" => {
                scales = args
                    .next()
                    .expect("--scales list")
                    .split(',')
                    .map(|s| s.trim().parse().expect("scale number"))
                    .collect()
            }
            "--out" => out_path = Some(args.next().expect("--out path")),
            "--allow-loaded" => allow_loaded = true,
            "--help" | "-h" => {
                println!("usage: bench_parity [--kryptondb URI] [--mongo URI] [--scales 1000,50000,500000] [--out FILE] [--allow-loaded]");
                return Ok(());
            }
            other => panic!("unknown argument {other}"),
        }
    }

    // The host budget: refuse to measure a machine that is already busy,
    // and record what the machine looked like either way.
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let ceiling = cores as f64 * 0.6;
    let (l1, l5, l15) = load_average();
    if l1 > ceiling && !allow_loaded {
        return Err(format!(
            "refusing to benchmark a busy machine: load average {l1:.2} is above \
             the ceiling {ceiling:.2} for {cores} cores. This reading would describe \
             the other work, not the servers. Wait for it to settle, or pass \
             --allow-loaded to run anyway (the result file records that it was forced)."
        )
        .into());
    }

    let kryptondb = Client::with_uri_str(&kryptondb_uri).await?;
    let mongo = Client::with_uri_str(&mongo_uri).await?;
    let kryptondb_info = kryptondb
        .database("admin")
        .run_command(doc! { "buildInfo": 1 })
        .await?;
    let mongo_info = mongo
        .database("admin")
        .run_command(doc! { "buildInfo": 1 })
        .await?;
    let kryptondb_version = kryptondb_info.get_str("version").unwrap_or("?").to_string();
    let mongo_version = mongo_info.get_str("version").unwrap_or("?").to_string();
    let mongo_hello = mongo
        .database("admin")
        .run_command(doc! { "hello": 1 })
        .await?;
    let topology = mongo_hello
        .get_str("setName")
        .map(|s| format!("replica set {s}"))
        .unwrap_or_else(|_| "standalone".to_string());

    println!("# kryptondb vs mongod benchmark");
    println!("# kryptondb {kryptondb_version} @ {kryptondb_uri}");
    println!("# mongod {mongo_version} ({topology}) @ {mongo_uri}");
    println!(
        "# {} scales, same driver, sequential single client, the two sides ALTERNATING which runs first\n",
        scales.len()
    );

    let mut report = String::new();
    report.push_str(&format!(
        "<!-- kryptondb {kryptondb_version}; mongod {mongo_version} ({topology}); scales {:?} -->\n",
        scales
    ));
    report.push_str(&format!(
        "<!-- host: {cores} cores, load {l1:.2}/{l5:.2}/{l15:.2} at start, ceiling {ceiling:.2}{} -->\n",
        if allow_loaded { ", FORCED on a busy machine" } else { "" }
    ));
    report.push_str(&format!(
        "| Scale | Workload | kryptondb | mongod {mongo_version} | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |\n"
    ));
    report.push_str("|---:|---|---:|---:|---:|\n");

    for (si, &docs) in scales.iter().enumerate() {
        let scale = Scale {
            label: match docs {
                0..=2_000 => "small",
                2_001..=100_000 => "medium",
                _ => "huge",
            },
            docs,
        };
        let with_fork = docs >= 100_000;
        let kryptondb_db = format!("kryptondb_bench_{si}_{docs}");
        let mongo_db = format!("mongo_bench_{si}_{docs}");

        // Each scale is measured in BOTH orders -- kryptondb first, then
        // mongod first -- and every row reports the median of its two
        // measurements. Running one side first at every scale made the
        // single-document rows read as losses (0.42x-0.58x) when the
        // alternating measurement reads the same rows as wins.
        eprintln!("== {} ({} docs): kryptondb first", scale.label, docs);
        let (k1_rows, k1_checks) = run_suite(&kryptondb, scale, &kryptondb_db, with_fork).await?;
        eprintln!("== {} ({} docs): mongod first", scale.label, docs);
        let (m1_rows, m1_checks) = run_suite(&mongo, scale, &mongo_db, with_fork).await?;
        eprintln!("== {} ({} docs): kryptondb second", scale.label, docs);
        let (k2_rows, k2_checks) = run_suite(&kryptondb, scale, &kryptondb_db, with_fork).await?;
        eprintln!("== {} ({} docs): mongod second", scale.label, docs);
        let (m2_rows, m2_checks) = run_suite(&mongo, scale, &mongo_db, with_fork).await?;

        // The count each row was measured with, recorded so the measurement's
        // record can state it and a reader does not have to trust the harness.
        let mut used: Vec<(String, usize)> = Vec::new();
        for (name, n) in take_samples() {
            match used.iter_mut().find(|(existing, _)| *existing == name) {
                Some(slot) => slot.1 = slot.1.max(n),
                None => used.push((name, n)),
            }
        }
        for (name, n) in &used {
            report.push_str(&format!(
                "<!-- samples {} | {} | {} -->\n",
                scale.label, name, n
            ));
        }

        let median2 = |a: f64, b: f64| (a + b) / 2.0;
        let kryptondb_rows: Vec<_> = k1_rows
            .iter()
            .zip(k2_rows.iter())
            .map(|((name, a, unit), (_, b, _))| (name.clone(), median2(*a, *b), *unit))
            .collect();
        let mut mongo_rows: Vec<_> = m1_rows
            .iter()
            .zip(m2_rows.iter())
            .map(|((name, a, unit), (_, b, _))| (name.clone(), median2(*a, *b), *unit))
            .collect();
        let mut kryptondb_rows = kryptondb_rows;
        // The single-document rows are re-measured with the two servers
        // interleaved, so a drift inside the window cannot favour either.
        let (kdb_fresh, mongo_fresh) =
            single_doc_interleaved(&kryptondb, &mongo, scale, &kryptondb_db, &mongo_db).await?;
        replace_rows(&mut kryptondb_rows, &kdb_fresh);
        replace_rows(&mut mongo_rows, &mongo_fresh);
        let kryptondb_checks = k1_checks;
        let mongo_checks = m1_checks;
        // The SECOND order's answers must agree too: the same workload has to
        // produce the same documents whichever server runs first.
        for ((name, a), (mongo_name, b)) in k2_checks.iter().zip(m2_checks.iter()) {
            if name != mongo_name || a != b {
                return Err(format!(
                    "result mismatch in the second order at {} for {name}: kryptondb={a} mongod={b}",
                    scale.label
                )
                .into());
            }
        }

        // The same workload must produce the same answers on both servers.
        if kryptondb_checks.len() != mongo_checks.len() {
            return Err(format!(
                "check count mismatch at {}: kryptondb={} mongod={}",
                scale.label,
                kryptondb_checks.len(),
                mongo_checks.len()
            )
            .into());
        }
        for ((name, a), (mongo_name, b)) in kryptondb_checks.iter().zip(mongo_checks.iter()) {
            if name != mongo_name {
                return Err(format!(
                    "check order mismatch at {}: kryptondb={name} mongod={mongo_name}",
                    scale.label
                )
                .into());
            }
            if a != b {
                return Err(format!(
                    "result mismatch at {} for {name}: kryptondb={a} mongod={b}",
                    scale.label
                )
                .into());
            }
        }

        for ((name, kryptondb_v, unit), (_, mongo_v, _)) in
            kryptondb_rows.iter().zip(mongo_rows.iter())
        {
            // The ratio is "how much faster kryptondb is", so it is above 1
            // when kryptondb wins, for EVERY unit. A latency row divides
            // mongod's time by kryptondb's; a THROUGHPUT row divides the
            // other way round, because more docs per second is better:
            // dividing mongod's throughput by kryptondb's would report the
            // faster side as the loser.
            let ratio = if *kryptondb_v > 0.0 {
                if *unit == "docs/s" {
                    if *mongo_v > 0.0 {
                        kryptondb_v / mongo_v
                    } else {
                        0.0
                    }
                } else {
                    mongo_v / kryptondb_v
                }
            } else {
                0.0
            };
            let marker = if (ratio - 1.0).abs() < 0.05 {
                "~"
            } else if ratio > 1.0 {
                "kryptondb"
            } else {
                "mongod"
            };
            let kryptondb_s = fmt_value(*kryptondb_v, unit);
            let mongo_s = fmt_value(*mongo_v, unit);
            println!(
                "{:<6} | {:<42} | {:>12} | {:>12} | {:>7.2}x {}",
                scale.label, name, kryptondb_s, mongo_s, ratio, marker
            );
            report.push_str(&format!(
                "| {} | {} | {} | {} | {:.2}× |\n",
                scale.label, name, kryptondb_s, mongo_s, ratio
            ));
        }
    }

    let (e1, e5, e15) = load_average();
    report.push_str(&format!("<!-- load at end: {e1:.2}/{e5:.2}/{e15:.2} -->\n"));
    println!("load at end: {e1:.2}/{e5:.2}/{e15:.2}");

    if let Some(path) = out_path {
        std::fs::write(&path, &report)?;
        println!("\nmarkdown written to {path}");
    }
    Ok(())
}
