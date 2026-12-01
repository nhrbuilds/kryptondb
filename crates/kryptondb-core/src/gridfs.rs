//! GridFS helpers (two plain collections: `<bucket>.files`, `<bucket>.chunks`).
//!
//! No engine changes are needed: both sides are ordinary collections. This
//! module only owns chunk splitting/joining so the wire path stays simple.

use bson::{doc, Binary, Bson, Document};

pub const CHUNK_SIZE: usize = 256 * 1024;

pub fn split_file(
    id: bson::oid::ObjectId,
    filename: &str,
    content_type: Option<&str>,
    data: &[u8],
) -> (Document, Vec<Document>) {
    let chunk_count = data.len().div_ceil(CHUNK_SIZE);
    let md5 = {
        use md5::{Digest, Md5};
        let digest = Md5::digest(data);
        let mut hex = String::with_capacity(32);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(hex, "{:02x}", b);
        }
        hex
    };
    let file_doc = doc! {
        "_id": Bson::ObjectId(id),
        "length": data.len() as i64,
        "chunkSize": CHUNK_SIZE as i64,
        "uploadDate": Bson::DateTime(bson::DateTime::now()),
        "filename": filename,
        "contentType": content_type.unwrap_or("application/octet-stream"),
        "md5": md5,
    };
    let mut chunks = Vec::with_capacity(chunk_count);
    for n in 0..chunk_count {
        let start = n * CHUNK_SIZE;
        let end = (start + CHUNK_SIZE).min(data.len());
        chunks.push(doc! {
            "_id": Bson::ObjectId(bson::oid::ObjectId::new()),
            "files_id": Bson::ObjectId(id),
            "n": n as i64,
            "data": Bson::Binary(Binary { subtype: 0u8.into(), bytes: data[start..end].to_vec() }),
        });
    }
    (file_doc, chunks)
}

pub fn join_chunks(mut chunks: Vec<Document>) -> Vec<u8> {
    chunks.sort_by_key(|d| d.get("n").and_then(|v| v.as_i64()).unwrap_or(0));
    let mut out = Vec::new();
    for c in chunks {
        if let Some(Bson::Binary(bin)) = c.get("data") {
            out.extend_from_slice(&bin.bytes);
        }
    }
    out
}

pub fn bucket_collections(bucket: &str) -> (String, String) {
    (
        format!("{}.files", bucket.trim_end_matches('.')),
        format!("{}.chunks", bucket.trim_end_matches('.')),
    )
}

#[cfg(test)]
mod test {
    use super::*;
    #[test]
    fn roundtrip() {
        let id = bson::oid::ObjectId::new();
        let data = (0..500_000u32).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let (file, chunks) = split_file(id, "a.bin", None, &data);
        assert_eq!(file.get("length").unwrap().as_i64().unwrap(), 500_000);
        assert_eq!(chunks.len(), 2);
        let joined = join_chunks(chunks);
        assert_eq!(joined, data);
    }

    #[test]
    fn md5_known_vector() {
        let (file, _) = split_file(bson::oid::ObjectId::new(), "abc.txt", None, b"abc");
        assert_eq!(
            file.get_str("md5").unwrap(),
            "900150983cd24fb0d6963f7d28e17f72"
        );
    }
}
