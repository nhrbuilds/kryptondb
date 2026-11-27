//! GridFS through the OFFICIAL Rust driver (2.8.2) over TCP. Every expected
//! shape here was produced by running the same operations against a live
//! mongod 8.3.9 (probe 17): the driver owns the whole protocol — it creates
//! `fs.files`/`fs.chunks` itself, lazily, at first upload, with non-unique
//! indexes — so the server must just be mongod-shaped for plain collections.

use bson::{doc, Bson};
use futures::io::Cursor;
use futures::{AsyncReadExt, AsyncWriteExt, TryStreamExt};
use mongodb::gridfs::GridFsBucket;
use mongodb::options::ClientOptions;
use std::sync::Arc;
use std::time::Duration;

async fn spawn_server() -> (Arc<mgx_core::Engine>, String) {
    let engine = Arc::new(mgx_core::Engine::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let eng2 = engine.clone();
    tokio::spawn(async move {
        mgx_server::run_server(eng2, Some(addr), None).await;
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    (engine, format!("mongodb://127.0.0.1:{}/", addr.port()))
}

async fn connect(uri: &str) -> mongodb::Database {
    let opts = ClientOptions::parse(uri).await.expect("parse");
    let client = mongodb::Client::with_options(opts).expect("client");
    let db = client.database("gfs");
    for c in ["fs.files", "fs.chunks", "custom.files", "custom.chunks"] {
        let _ = db.collection::<bson::Document>(c).drop(None).await;
    }
    db
}

async fn slurp<R: futures::AsyncRead + Unpin>(mut ds: R) -> Vec<u8> {
    let mut out = Vec::new();
    ds.read_to_end(&mut out).await.expect("read stream");
    out
}

async fn index_names(db: &mongodb::Database, coll: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let cursor = db
        .collection::<bson::Document>(coll)
        .list_indexes(None)
        .await
        .unwrap_or_else(|e| panic!("list_indexes {coll}: {e}"));
    let models: Vec<mongodb::IndexModel> = cursor
        .try_collect()
        .await
        .unwrap_or_else(|e| panic!("collect {e}"));
    for m in models {
        names.push(m.options.and_then(|o| o.name).unwrap_or_default());
    }
    names.sort();
    names
}

// Before any upload NOTHING exists: listIndexes is NamespaceNotFound (26), and
// creating fs.files does not conjure fs.chunks or any index (probed). listIndexes
// on a view is 166 (probed).
#[tokio::test]
async fn fresh_bucket_list_indexes_is_namespace_not_found() {
    let (_eng, uri) = spawn_server().await;
    let db = connect(&uri).await;
    let err = db
        .collection::<bson::Document>("fs.files")
        .list_indexes(None)
        .await
        .expect_err("missing ns must error");
    assert!(format!("{:?}", err.kind).contains("code: 26"), "{err}");
    // Creating fs.files alone leaves fs.chunks nonexistent, like mongod.
    db.collection::<bson::Document>("fs.files")
        .insert_one(doc! { "_id": 1 }, None)
        .await
        .expect("insert materializes fs.files");
    let names = db
        .collection::<bson::Document>("fs.chunks")
        .count_documents(doc! {}, None)
        .await
        .expect("count on missing ns is 0, not an error");
    assert_eq!(names, 0);
    assert_eq!(index_names(&db, "fs.files").await, vec!["_id_"]);
    // A view rejects listIndexes with 166.
    db.create_collection("vfle", None).await.expect("create");
    db.run_command(
        doc! { "create": "vfile", "viewOn": "vfle", "pipeline": [] },
        None,
    )
    .await
    .expect("create view");
    let err = db
        .collection::<bson::Document>("vfile")
        .list_indexes(None)
        .await
        .expect_err("view must error");
    assert!(format!("{:?}", err.kind).contains("code: 166"), "{err}");
}

// First upload: driver creates both collections and BOTH indexes (non-unique,
// probed names), writes the files doc with metadata: Null always present, and
// ceil(600000/261120)=3 chunks. Download is byte-exact.
#[tokio::test]
async fn upload_creates_probed_indexes_and_doc_shapes() {
    let (_eng, uri) = spawn_server().await;
    let db = connect(&uri).await;
    let bucket = db.gridfs_bucket(None);

    let mut data = vec![0u8; 600_000];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    let id: bson::oid::ObjectId = bucket
        .upload_from_futures_0_3_reader("hello.txt", Cursor::new(data.clone()), None)
        .await
        .expect("upload");
    assert_eq!(
        index_names(&db, "fs.files").await,
        vec!["_id_", "filename_1_uploadDate_1"]
    );
    assert_eq!(
        index_names(&db, "fs.chunks").await,
        vec!["_id_", "files_id_1_n_1"]
    );

    let fdoc = db
        .collection::<bson::Document>("fs.files")
        .find_one(doc! { "_id": id }, None)
        .await
        .expect("find file")
        .expect("file doc");
    assert_eq!(fdoc.get_i64("length").unwrap(), 600_000);
    assert_eq!(fdoc.get_i32("chunkSize").unwrap(), 261_120);
    assert!(fdoc.get("uploadDate").unwrap().as_datetime().is_some());
    assert_eq!(fdoc.get_str("filename").unwrap(), "hello.txt");
    assert_eq!(fdoc.get("metadata"), Some(&Bson::Null));

    let mut cdocs: Vec<bson::Document> = db
        .collection::<bson::Document>("fs.chunks")
        .find(doc! { "files_id": id }, None)
        .await
        .expect("find chunks")
        .try_collect()
        .await
        .unwrap();
    cdocs.sort_by_key(|d| d.get_i32("n").unwrap_or_default());
    assert_eq!(cdocs.len(), 3, "ceil(600000/261120)");
    for (n, c) in cdocs.iter().enumerate() {
        assert_eq!(c.get_i32("n").unwrap(), n as i32);
        assert_eq!(c.get("files_id").unwrap().as_object_id().unwrap(), id);
        assert!(matches!(c.get("data"), Some(Bson::Binary(_))));
    }
    let bin_len = |d: &bson::Document| match d.get("data") {
        Some(Bson::Binary(b)) => b.bytes.len(),
        other => panic!("{other:?}"),
    };
    assert_eq!(bin_len(&cdocs[0]), 261_120);
    assert_eq!(bin_len(&cdocs[1]), 261_120);
    assert_eq!(bin_len(&cdocs[2]), 600_000 - 2 * 261_120);

    let dl = slurp(
        bucket
            .open_download_stream(Bson::ObjectId(id))
            .await
            .expect("open dl"),
    )
    .await;
    assert_eq!(dl, data, "download is byte-exact");
}

// Revisions are the driver's sort {uploadDate: ±1} + skip over fs.files; the
// by-name download returns the latest (probed order for rev 0/-1/-2/1/-3).
#[tokio::test]
async fn revisions_ride_sort_and_skip() {
    let (_eng, uri) = spawn_server().await;
    let db = connect(&uri).await;
    let bucket = db.gridfs_bucket(None);
    bucket
        .upload_from_futures_0_3_reader("r.txt", Cursor::new(b"first".to_vec()), None)
        .await
        .expect("u1");
    tokio::time::sleep(Duration::from_millis(20)).await; // distinct uploadDate
    bucket
        .upload_from_futures_0_3_reader("r.txt", Cursor::new(b"second".to_vec()), None)
        .await
        .expect("u2");
    tokio::time::sleep(Duration::from_millis(20)).await;
    bucket
        .upload_from_futures_0_3_reader("r.txt", Cursor::new(b"third".to_vec()), None)
        .await
        .expect("u3");
    // Latest (rev -1 default).
    let latest = slurp(
        bucket
            .open_download_stream_by_name("r.txt", None)
            .await
            .expect("by name"),
    )
    .await;
    assert_eq!(latest, b"third");
    // The finds the driver issues for each revision: sort + skip.
    async fn at(db: &mongodb::Database, sort: i32, skip: u64) -> i64 {
        db.collection::<bson::Document>("fs.files")
            .find_one(
                doc! { "filename": "r.txt" },
                mongodb::options::FindOneOptions::builder()
                    .sort(doc! { "uploadDate": sort })
                    .skip(skip)
                    .build(),
            )
            .await
            .expect("rev find")
            .expect("exists")
            .get_i64("length")
            .unwrap()
    }
    // lengths: first=5 second=6 third=5
    assert_eq!(at(&db, 1, 0).await, 5, "rev 0 = oldest");
    assert_eq!(at(&db, -1, 0).await, 5, "rev -1 = newest (third)");
    assert_eq!(at(&db, -1, 1).await, 6, "rev -2 = second newest");
    assert_eq!(at(&db, 1, 1).await, 6, "rev 1 = second oldest");
    assert_eq!(at(&db, -1, 2).await, 5, "rev -3 clamps to oldest");
    // A revision past the end: name exists but the find misses → RevisionNotFound
    // in the driver; the SERVER side is the same sort+skip find returning nothing.
    let none = db
        .collection::<bson::Document>("fs.files")
        .find_one(
            doc! { "filename": "r.txt" },
            mongodb::options::FindOneOptions::builder()
                .sort(doc! { "uploadDate": -1 })
                .skip(3)
                .build(),
        )
        .await
        .expect("rev find");
    assert!(none.is_none());
}

// Missing name/id downloads are the driver's client-side FileNotFound — the
// server answered the underlying finds with nothing.
#[tokio::test]
async fn missing_file_downloads_error() {
    let (_eng, uri) = spawn_server().await;
    let db = connect(&uri).await;
    let bucket = db.gridfs_bucket(None);
    let err = match bucket.open_download_stream_by_name("nope.txt", None).await {
        Err(e) => e,
        Ok(_) => panic!("missing name must error"),
    };
    assert!(format!("{:?}", err.kind).contains("FileNotFound"), "{err}");
    let err = match bucket.open_download_stream(doc! { "x": 1 }.into()).await {
        Err(e) => e,
        Ok(_) => panic!("missing id must error"),
    };
    assert!(format!("{:?}", err.kind).contains("FileNotFound"), "{err}");
}

// Upload streams: close() commits; abort() leaves NO files doc and removes the
// orphan chunks; an empty file has length 0 and ZERO chunks (all probed).
#[tokio::test]
async fn upload_stream_abort_and_empty_file() {
    let (_eng, uri) = spawn_server().await;
    let db = connect(&uri).await;
    let bucket = db.gridfs_bucket(None);

    let mut us = bucket.open_upload_stream("streamed.bin", None);
    us.write_all(b"stream-payload-abc").await.expect("write");
    futures::AsyncWriteExt::close(&mut us).await.expect("close");
    let dl = slurp(
        bucket
            .open_download_stream(us.id().clone())
            .await
            .expect("dl"),
    )
    .await;
    assert_eq!(dl, b"stream-payload-abc");

    let aborted_id;
    {
        let mut us2 = bucket.open_upload_stream("aborted.bin", None);
        us2.write_all(b"partial").await.expect("write 2");
        aborted_id = us2.id().clone();
        us2.abort().await.expect("abort");
    }
    let n = db
        .collection::<bson::Document>("fs.files")
        .count_documents(doc! { "filename": "aborted.bin" }, None)
        .await
        .unwrap();
    assert_eq!(n, 0, "abort leaves no files doc");
    let n = db
        .collection::<bson::Document>("fs.chunks")
        .count_documents(doc! { "files_id": aborted_id }, None)
        .await
        .unwrap();
    assert_eq!(n, 0, "abort removes its chunks");

    let eid: bson::oid::ObjectId = bucket
        .upload_from_futures_0_3_reader("empty.bin", Cursor::new(Vec::new()), None)
        .await
        .expect("empty upload");
    let fdoc = db
        .collection::<bson::Document>("fs.files")
        .find_one(doc! { "_id": eid }, None)
        .await
        .expect("f")
        .expect("empty file doc exists");
    assert_eq!(fdoc.get_i64("length").unwrap(), 0);
    assert_eq!(fdoc.get_i32("chunkSize").unwrap(), 261_120);
    let n = db
        .collection::<bson::Document>("fs.chunks")
        .count_documents(doc! { "files_id": eid }, None)
        .await
        .unwrap();
    assert_eq!(n, 0, "empty file has zero chunks");
}

// Custom bucket: name + chunkSizeBytes 1024 → 3500 bytes = 4 chunks, files doc
// echoes chunkSize 1024 (Int32), same probed index names.
#[tokio::test]
async fn custom_bucket_chunk_size() {
    let (_eng, uri) = spawn_server().await;
    let db = connect(&uri).await;
    let bopts = mongodb::options::GridFsBucketOptions::builder()
        .bucket_name("custom".to_string())
        .chunk_size_bytes(1024)
        .build();
    let cb = db.gridfs_bucket(Some(bopts));
    let cid: bson::oid::ObjectId = cb
        .upload_from_futures_0_3_reader("pic.bin", Cursor::new(vec![7u8; 3500]), None)
        .await
        .expect("custom upload");
    let fdoc = db
        .collection::<bson::Document>("custom.files")
        .find_one(doc! { "_id": cid }, None)
        .await
        .expect("find")
        .expect("custom file doc");
    assert_eq!(fdoc.get_i32("chunkSize").unwrap(), 1024);
    assert_eq!(fdoc.get_i64("length").unwrap(), 3500);
    let n = db
        .collection::<bson::Document>("custom.chunks")
        .count_documents(doc! { "files_id": cid }, None)
        .await
        .unwrap();
    assert_eq!(n, 4, "ceil(3500/1024)");
    assert_eq!(
        index_names(&db, "custom.files").await,
        vec!["_id_", "filename_1_uploadDate_1"]
    );
    assert_eq!(
        index_names(&db, "custom.chunks").await,
        vec!["_id_", "files_id_1_n_1"]
    );
    // The chunks index is NOT unique: a hand-inserted duplicate {files_id, n}
    // is accepted (probed).
    db.collection::<bson::Document>("custom.chunks")
        .insert_one(
            doc! { "files_id": cid, "n": 0i32, "data": bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![1] } },
            None,
        )
        .await
        .expect("dup chunk accepted — index is not unique");
}

// rename = $set filename; delete removes the files doc AND all chunks; double
// delete is a client-side FileNotFound; listing and bucket.drop follow (probed).
#[tokio::test]
async fn rename_delete_list_drop() {
    let (_eng, uri) = spawn_server().await;
    let db = connect(&uri).await;
    let bucket = db.gridfs_bucket(None);
    let id: bson::oid::ObjectId = bucket
        .upload_from_futures_0_3_reader("hello.txt", Cursor::new(vec![9u8; 700_000]), None)
        .await
        .expect("upload");
    let idb = Bson::ObjectId(id);

    bucket
        .rename(idb.clone(), "renamed.txt")
        .await
        .expect("rename");
    let fdoc = db
        .collection::<bson::Document>("fs.files")
        .find_one(doc! { "_id": id }, None)
        .await
        .expect("find")
        .expect("exists");
    assert_eq!(fdoc.get_str("filename").unwrap(), "renamed.txt");

    let before = db
        .collection::<bson::Document>("fs.chunks")
        .count_documents(doc! { "files_id": id }, None)
        .await
        .unwrap();
    assert_eq!(before, 3, "ceil(700000/261120)");
    bucket.delete(idb.clone()).await.expect("delete");
    let after_files = db
        .collection::<bson::Document>("fs.files")
        .count_documents(doc! { "_id": id }, None)
        .await
        .unwrap();
    let after_chunks = db
        .collection::<bson::Document>("fs.chunks")
        .count_documents(doc! { "files_id": id }, None)
        .await
        .unwrap();
    assert_eq!(after_files, 0);
    assert_eq!(after_chunks, 0);
    let err = bucket.delete(idb).await.expect_err("double delete");
    assert!(format!("{:?}", err.kind).contains("FileNotFound"), "{err}");

    // Listing through bucket.find.
    bucket
        .upload_from_futures_0_3_reader("a.bin", Cursor::new(b"aa".to_vec()), None)
        .await
        .expect("u1");
    bucket
        .upload_from_futures_0_3_reader("b.bin", Cursor::new(b"bb".to_vec()), None)
        .await
        .expect("u2");
    let all: Vec<mongodb::gridfs::FilesCollectionDocument> = bucket
        .find(doc! {}, None)
        .await
        .expect("find")
        .try_collect()
        .await
        .unwrap();
    let mut names: Vec<String> = all.into_iter().map(|d| d.filename.unwrap()).collect();
    names.sort();
    assert_eq!(names, vec!["a.bin", "b.bin"]);

    // bucket.drop removes both collections (count afterwards is 0, no error).
    let bopts = mongodb::options::GridFsBucketOptions::builder()
        .bucket_name("custom".to_string())
        .build();
    let cb: GridFsBucket = db.gridfs_bucket(Some(bopts));
    cb.drop().await.expect("bucket drop");
    let n = db
        .collection::<bson::Document>("custom.files")
        .count_documents(doc! {}, None)
        .await
        .expect("count after drop");
    assert_eq!(n, 0);
    let n = db
        .collection::<bson::Document>("custom.chunks")
        .count_documents(doc! {}, None)
        .await
        .expect("count after drop");
    assert_eq!(n, 0);
}
