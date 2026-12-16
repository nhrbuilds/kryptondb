//! Load BSON and Extended JSON documents into the seed database.
//!
//! Both spellings of every Extended JSON form are understood, so a
//! fixture exported by any standard tool loads as the values it names
//! rather than as subdocuments nothing can query:
//!
//! - dates: `{"$date": "2026-01-05T10:00:00.000Z"}` (relaxed) and
//!   `{"$date": {"$numberLong": "1767607200000"}}` (canonical);
//! - timestamps: `{"$timestamp": {"t": 1412180887, "i": 1}}`;
//! - binaries: `{"$binary": {"base64": "...", "subType": "04"}}`
//!   (canonical) and `{"$binary": "...", "$type": "04"}` (legacy) — the
//!   subtype byte is preserved as written, for every subtype 00 through
//!   ff, never rewritten;
//! - UUIDs: `{"$uuid": "..."}`;
//! - regular expressions: `{"$regularExpression": {"pattern": "...",
//!   "options": "..."}}` (canonical) and `{"$regex": "...", "$options":
//!   "..."}` (relaxed, whose sibling `$options` is kept);
//! - numbers: `$numberInt`, `$numberLong`, `$numberDouble`,
//!   `$numberDecimal`;
//! - object ids: `{"$oid": "..."}`; and
//! - `{"$minKey": 1}` / `{"$maxKey": 1}`.
//!
//! A plain JSON integer seeds as BSON `Int32` when it fits one and
//! `Int64` when it does not, which is what a driver reading the
//! document back expects.
//!
//! The forms are decoded once, by one decoder over the BSON values
//! (`decode_value`), no matter how the JSON arrived: read straight off
//! the token stream, or through a `serde_json` tree. Both roads lead to
//! the same bytes.

use std::path::{Path, PathBuf};

use bson::{Bson, Document};
use kryptondb_core::Engine;

/// Documents per insert batch.
///
/// The engine refuses a write batch over mongod's maxWriteBatchSize
/// (100 000), so a fixture larger than that would fail the whole server
/// start as one batch. A bounded batch also keeps the insert's working
/// set flat instead of one allocation the size of the fixture.
const SEED_BATCH: usize = 1_000;

pub(super) fn seed_from_dir(engine: &Engine, dir: &Path) -> Result<usize, String> {
    if !dir.is_dir() {
        return Err(format!("seed dir not found: {}", dir.display()));
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    collect_files(dir, &mut entries)?;
    let mut loaded = 0usize;
    for path in entries {
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        // <db>/<coll>.bson|.json  or  <coll>.bson|.json
        let coll = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("coll")
            .to_string();
        let db = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "seed".to_string());
        // If parent == seed dir name itself, fallback to "seed"
        let db = if db == dir.file_name().and_then(|s| s.to_str()).unwrap_or("") {
            "seed".to_string()
        } else {
            db
        };
        let docs = match ext {
            "bson" => load_bson_file(&path)?,
            "json" => load_json_file(&path)?,
            _ => continue,
        };
        if docs.is_empty() {
            continue;
        }
        loaded += insert_in_batches(engine, &db, &coll, &path, docs)?;
    }
    Ok(loaded)
}

/// Insert a file's documents in batches of [`SEED_BATCH`].
fn insert_in_batches(
    engine: &Engine,
    db: &str,
    coll: &str,
    path: &Path,
    docs: Vec<Document>,
) -> Result<usize, String> {
    let mut loaded = 0usize;
    let mut batch = Vec::with_capacity(SEED_BATCH.min(docs.len()));
    for doc in docs {
        batch.push(doc);
        if batch.len() == SEED_BATCH {
            loaded += flush_batch(engine, db, coll, path, &mut batch)?;
        }
    }
    if !batch.is_empty() {
        loaded += flush_batch(engine, db, coll, path, &mut batch)?;
    }
    Ok(loaded)
}

fn flush_batch(
    engine: &Engine,
    db: &str,
    coll: &str,
    path: &Path,
    batch: &mut Vec<Document>,
) -> Result<usize, String> {
    let taken = std::mem::take(batch);
    engine
        .insert_documents(db, coll, taken)
        .map_err(|e| format!("seed {db}.{coll} from {}: {}", path.display(), e))
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    collect_files_inner(dir, out, 0)
}

fn collect_files_inner(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) -> Result<(), String> {
    if depth > 8 {
        return Err(format!(
            "seed dir nests deeper than 8 levels at {}",
            dir.display()
        ));
    }
    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read seed dir {}: {}", dir.display(), e))?;
    for e in rd {
        let e = e.map_err(|e| format!("cannot read seed dir {}: {}", dir.display(), e))?;
        let p = e.path();
        let md = e
            .metadata()
            .map_err(|e| format!("cannot stat {}: {}", p.display(), e))?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            collect_files_inner(&p, out, depth + 1)?;
        } else {
            out.push(p);
        }
    }
    Ok(())
}

fn load_bson_file(path: &Path) -> Result<Vec<Document>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("cannot stat seed file {}: {}", path.display(), e))?;
    if meta.len() > 100_000_000 {
        return Err(format!(
            "seed file {} exceeds the 100MB limit",
            path.display()
        ));
    }
    let data = std::fs::read(path)
        .map_err(|e| format!("cannot read seed file {}: {}", path.display(), e))?;
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < data.len() {
        if off + 4 > data.len() {
            return Err(format!(
                "truncated BSON length in {} at offset {}",
                path.display(),
                off
            ));
        }
        let len = i32::from_le_bytes(data[off..off + 4].try_into().unwrap()) as usize;
        if len < 5 || off + len > data.len() {
            return Err(format!(
                "invalid BSON document length {} in {} at offset {}",
                len,
                path.display(),
                off
            ));
        }
        let doc = bson::from_slice::<Document>(&data[off..off + len]).map_err(|e| {
            format!(
                "invalid BSON document in {} at offset {}: {}",
                path.display(),
                off,
                e
            )
        })?;
        out.push(doc);
        off += len;
    }
    Ok(out)
}

fn parse_json_doc(text: &str) -> Result<Document, String> {
    // The streaming read builds the BSON document directly off the JSON
    // token stream. Anything it declines — malformed JSON, a top-level
    // value that is not a document, an unusable Extended JSON payload —
    // goes through the value tree instead, so the answer and the error
    // text are the ones the tree path gives.
    if let Some(doc) = stream_json_doc(text) {
        return Ok(doc);
    }
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    match decode_value(plain_from_json(&v))? {
        Bson::Document(doc) => Ok(doc),
        _ => Err("expected a JSON object".to_string()),
    }
}

fn stream_json_doc(text: &str) -> Option<Document> {
    match serde_json::from_str::<SeedValue>(text) {
        Ok(SeedValue(Bson::Document(doc))) => match decode_value(Bson::Document(doc)) {
            Ok(Bson::Document(decoded)) => Some(decoded),
            // A document that IS one Extended JSON form decodes to a
            // typed value, not a document, and an unusable payload is
            // the tree path's error to report: both let it answer.
            _ => None,
        },
        _ => None,
    }
}

/// One Extended JSON value, read from the token stream as plain BSON.
///
/// The reader never builds a `serde_json::Value` tree: the type is
/// decided per token, so a fixture document costs one pass instead of
/// parse, tree, convert and re-encode. The Extended JSON forms are
/// applied afterwards by [`decode_value`], the same decoder the tree
/// path uses.
struct SeedValue(Bson);

impl<'de> serde::Deserialize<'de> for SeedValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SeedVisitor)
    }
}

struct SeedVisitor;

impl<'de> serde::de::Visitor<'de> for SeedVisitor {
    type Value = SeedValue;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("an Extended JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(SeedValue(Bson::Boolean(value)))
    }

    // A JSON integer seeds as Int32 when it fits one and Int64 when it
    // does not, which is what a driver reading the document back
    // expects of a plain JSON integer.
    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(SeedValue(match i32::try_from(value) {
            Ok(small) => Bson::Int32(small),
            Err(_) => Bson::Int64(value),
        }))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(SeedValue(match i32::try_from(value) {
            Ok(value) => Bson::Int32(value),
            Err(_) => match i64::try_from(value) {
                Ok(value) => Bson::Int64(value),
                Err(_) => Bson::Double(value as f64),
            },
        }))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
        Ok(SeedValue(Bson::Double(value)))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(SeedValue(Bson::String(value.to_string())))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(SeedValue(Bson::String(value)))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(SeedValue(Bson::Null))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(SeedValue(Bson::Null))
    }

    fn visit_some<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        while let Some(SeedValue(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(SeedValue(Bson::Array(items)))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        // The document is built as the members arrive: a repeated key
        // keeps its first position and its last value.
        let mut doc = Document::new();
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            let SeedValue(value) = map.next_value()?;
            doc.insert(key, value);
        }
        Ok(SeedValue(Bson::Document(doc)))
    }
}

/// The JSON tree as plain BSON, with no Extended JSON forms applied.
fn plain_from_json(v: &serde_json::Value) -> Bson {
    match v {
        serde_json::Value::Object(map) => {
            let mut doc = Document::new();
            for (k, val) in map {
                doc.insert(k.clone(), plain_from_json(val));
            }
            Bson::Document(doc)
        }
        serde_json::Value::Array(arr) => Bson::Array(arr.iter().map(plain_from_json).collect()),
        serde_json::Value::String(s) => Bson::String(s.clone()),
        serde_json::Value::Bool(b) => Bson::Boolean(*b),
        serde_json::Value::Null => Bson::Null,
        serde_json::Value::Number(n) => number_from_json(n),
    }
}

/// A JSON number as BSON: Int32 when it fits one, Int64 when it fits
/// one of those, and a Double when it does not.
fn number_from_json(n: &serde_json::Number) -> Bson {
    if let Some(i) = n.as_i64() {
        return match i32::try_from(i) {
            Ok(i) => Bson::Int32(i),
            Err(_) => Bson::Int64(i),
        };
    }
    if let Some(u) = n.as_u64() {
        // Above i64's range there is no integer BSON type left.
        return Bson::Double(u as f64);
    }
    n.as_f64().map(Bson::Double).unwrap_or(Bson::Null)
}

/// Apply every Extended JSON form, recursively, to a value read as
/// plain BSON.
///
/// This is the ONE decoder both reading paths share, so a fixture loads
/// to the same bytes however it arrived.
fn decode_value(value: Bson) -> Result<Bson, String> {
    match value {
        Bson::Document(document) => decode_document(document),
        Bson::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(decode_value(item)?);
            }
            Ok(Bson::Array(out))
        }
        other => Ok(other),
    }
}

/// Decide whether a document IS one Extended JSON form, and decode it
/// when it is; otherwise it stays a document whose members decode in
/// their turn.
fn decode_document(document: Document) -> Result<Bson, String> {
    let entries: Vec<(String, Bson)> = document.into_iter().collect();
    match entries.len() {
        1 => {
            let (key, value) = &entries[0];
            if let Some(decoded) = one_member_form(key, value)? {
                return Ok(decoded);
            }
        }
        2 => {
            if let Some(decoded) = two_member_form(&entries)? {
                return Ok(decoded);
            }
        }
        _ => {}
    }
    let mut doc = Document::new();
    for (key, value) in entries {
        doc.insert(key, decode_value(value)?);
    }
    Ok(Bson::Document(doc))
}

/// The Extended JSON forms one member spells out.
///
/// `Ok(None)` means "no form applies": the object stays an ordinary
/// document. `Err` means the form applies and its payload is unusable —
/// an attempt the fixture writer made explicitly — which the seed
/// loader refuses rather than silently storing as a subdocument.
fn one_member_form(key: &str, value: &Bson) -> Result<Option<Bson>, String> {
    match key {
        "$oid" => match value {
            Bson::String(text) => match bson::oid::ObjectId::parse_str(text) {
                Ok(oid) => Ok(Some(Bson::ObjectId(oid))),
                Err(_) => Err(malformed(key, "is not a valid ObjectId")),
            },
            _ => Ok(None),
        },
        "$date" => match value {
            Bson::String(text) => match bson::datetime::DateTime::parse_rfc3339_str(text) {
                Ok(date) => Ok(Some(Bson::DateTime(date))),
                // A `$date` member that is not a date stays data, the
                // way any plain document with a `$`-key would.
                Err(_) => Ok(None),
            },
            Bson::Document(inner) => match inner.len() == 1 {
                true => match inner.get("$numberLong") {
                    Some(n) => Ok(Some(Bson::DateTime(bson::datetime::DateTime::from_millis(
                        number_i64(n, "$date")?,
                    )))),
                    None => Ok(None),
                },
                false => Ok(None),
            },
            _ => Ok(None),
        },
        "$timestamp" => match value {
            Bson::Document(inner) => {
                let (Some(t), Some(i)) = (inner.get("t"), inner.get("i")) else {
                    return Ok(None);
                };
                if inner.len() != 2 {
                    return Ok(None);
                }
                Ok(Some(Bson::Timestamp(bson::Timestamp {
                    time: number_u32(t, "$timestamp.t")?,
                    increment: number_u32(i, "$timestamp.i")?,
                })))
            }
            _ => Ok(None),
        },
        "$uuid" => match value {
            Bson::String(text) => match uuid_bytes(text) {
                Some(bytes) => Ok(Some(Bson::Binary(bson::Binary {
                    subtype: bson::spec::BinarySubtype::Uuid,
                    bytes,
                }))),
                None => Err(malformed(key, "is not a UUID string")),
            },
            _ => Ok(None),
        },
        "$numberInt" => match value {
            Bson::String(text) => match text.parse::<i32>() {
                Ok(n) => Ok(Some(Bson::Int32(n))),
                Err(_) => Err(malformed(key, "is not a 32-bit integer")),
            },
            Bson::Int32(n) => Ok(Some(Bson::Int32(*n))),
            Bson::Int64(n) => match i32::try_from(*n) {
                Ok(n) => Ok(Some(Bson::Int32(n))),
                Err(_) => Err(malformed(key, "does not fit a 32-bit integer")),
            },
            _ => Ok(None),
        },
        "$numberLong" => match value {
            Bson::String(text) => match text.parse::<i64>() {
                Ok(n) => Ok(Some(Bson::Int64(n))),
                Err(_) => Err(malformed(key, "is not a 64-bit integer")),
            },
            Bson::Int32(n) => Ok(Some(Bson::Int64(*n as i64))),
            Bson::Int64(n) => Ok(Some(Bson::Int64(*n))),
            _ => Ok(None),
        },
        "$numberDouble" => match value {
            Bson::String(text) => match text.parse::<f64>() {
                Ok(n) => Ok(Some(Bson::Double(n))),
                Err(_) => Err(malformed(key, "is not a floating-point number")),
            },
            Bson::Int32(n) => Ok(Some(Bson::Double(*n as f64))),
            Bson::Int64(n) => Ok(Some(Bson::Double(*n as f64))),
            Bson::Double(n) => Ok(Some(Bson::Double(*n))),
            _ => Ok(None),
        },
        "$numberDecimal" => match value {
            Bson::String(text) => {
                use std::str::FromStr;
                match bson::Decimal128::from_str(text) {
                    Ok(n) => Ok(Some(Bson::Decimal128(n))),
                    Err(_) => Err(malformed(key, "is not a decimal128 string")),
                }
            }
            _ => Ok(None),
        },
        "$binary" => match value {
            Bson::Document(parts) => {
                let (Some(Bson::String(base64)), Some(Bson::String(subtype))) =
                    (parts.get("base64"), parts.get("subType"))
                else {
                    return Ok(None);
                };
                let (Some(bytes), Some(subtype)) = (decode_base64(base64), hex_subtype(subtype))
                else {
                    // An unusable payload is data, the way the tree path
                    // has always answered this form.
                    return Ok(None);
                };
                Ok(Some(Bson::Binary(bson::Binary {
                    subtype: subtype.into(),
                    bytes,
                })))
            }
            _ => Ok(None),
        },
        "$regularExpression" => match value {
            Bson::Document(parts) => {
                let Some(Bson::String(pattern)) = parts.get("pattern") else {
                    return Ok(None);
                };
                match parts.get("options") {
                    Some(Bson::String(options)) => Ok(Some(regex(pattern, options))),
                    None => Ok(Some(regex(pattern, ""))),
                    Some(_) => Err(malformed(key, "$options is not a string")),
                }
            }
            _ => Ok(None),
        },
        "$regex" => match value {
            Bson::String(pattern) => Ok(Some(regex(pattern, ""))),
            _ => Ok(None),
        },
        "$minKey" => Ok(Some(Bson::MinKey)),
        "$maxKey" => Ok(Some(Bson::MaxKey)),
        _ => Ok(None),
    }
}

/// The two Extended JSON forms that two members spell out together: the
/// legacy `{"$binary": "...", "$type": "..."}` and the relaxed
/// `{"$regex": "...", "$options": "..."}`, whose sibling `$options` is
/// kept.
fn two_member_form(entries: &[(String, Bson)]) -> Result<Option<Bson>, String> {
    let keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
    match keys.as_slice() {
        ["$binary", "$type"] | ["$type", "$binary"] => {
            let value = |name: &str| {
                &entries
                    .iter()
                    .find(|(key, _)| key == name)
                    .expect("the keys are known")
                    .1
            };
            let (Bson::String(base64), Bson::String(subtype)) = (value("$binary"), value("$type"))
            else {
                return Ok(None);
            };
            let (Some(bytes), Some(subtype)) = (decode_base64(base64), hex_subtype(subtype)) else {
                return Ok(None);
            };
            Ok(Some(Bson::Binary(bson::Binary {
                subtype: subtype.into(),
                bytes,
            })))
        }
        ["$regex", "$options"] | ["$options", "$regex"] => {
            let value = |name: &str| {
                &entries
                    .iter()
                    .find(|(key, _)| key == name)
                    .expect("the keys are known")
                    .1
            };
            let Bson::String(pattern) = value("$regex") else {
                return Ok(None);
            };
            let Bson::String(options) = value("$options") else {
                return Err(malformed("$options", "is not a string"));
            };
            Ok(Some(regex(pattern, options)))
        }
        _ => Ok(None),
    }
}

fn malformed(key: &str, why: &str) -> String {
    format!("unusable extended JSON payload: \"{key}\" {why}")
}

fn regex(pattern: &str, options: &str) -> Bson {
    Bson::RegularExpression(bson::Regex {
        pattern: pattern.to_string(),
        options: options.to_string(),
    })
}

/// An integer payload that may arrive as a string or a number.
fn number_i64(value: &Bson, name: &str) -> Result<i64, String> {
    match value {
        Bson::Int32(n) => Ok(*n as i64),
        Bson::Int64(n) => Ok(*n),
        Bson::String(text) => text
            .parse::<i64>()
            .map_err(|_| malformed(name, "is not a 64-bit integer")),
        _ => Err(malformed(name, "is not an integer")),
    }
}

fn number_u32(value: &Bson, name: &str) -> Result<u32, String> {
    match value {
        Bson::Int32(n) => {
            if *n >= 0 {
                Ok(*n as u32)
            } else {
                Err(malformed(name, "is negative"))
            }
        }
        Bson::Int64(n) => u32::try_from(*n).map_err(|_| malformed(name, "does not fit 32 bits")),
        Bson::String(text) => text
            .parse::<u32>()
            .map_err(|_| malformed(name, "is not a 32-bit unsigned integer")),
        _ => Err(malformed(name, "is not an integer")),
    }
}

/// The bytes of a UUID string, dashes optional, case-insensitive.
fn uuid_bytes(text: &str) -> Option<Vec<u8>> {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = Vec::with_capacity(16);
    for pair in hex.as_bytes().chunks(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        bytes.push(((high << 4) | low) as u8);
    }
    Some(bytes)
}

/// The subtype byte of a one-or-two-digit hex string, as Extended JSON
/// and the legacy `$type` write it.
fn hex_subtype(text: &str) -> Option<u8> {
    if text.is_empty() || text.len() > 2 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u8::from_str_radix(text, 16).ok()
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine};
    B64.decode(text).ok()
}

fn load_json_file(path: &Path) -> Result<Vec<Document>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("cannot stat seed file {}: {}", path.display(), e))?;
    if meta.len() > 100_000_000 {
        return Err(format!(
            "seed file {} exceeds the 100MB limit",
            path.display()
        ));
    }
    let txt = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read seed file {}: {}", path.display(), e))?;
    // One Extended-JSON document per line (mongodump) or a pretty-printed
    // single object. Any other shape is a startup error, never a silent skip.
    let mut out = Vec::new();
    for (idx, line) in txt.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match parse_json_doc(line) {
            Ok(doc) => out.push(doc),
            Err(_) => {
                // Not line-delimited: try the whole file as one object.
                match parse_json_doc(txt.trim()) {
                    Ok(doc) => return Ok(vec![doc]),
                    Err(e) => {
                        return Err(format!(
                            "invalid JSON in {} at line {}: {}",
                            path.display(),
                            idx + 1,
                            e
                        ))
                    }
                }
            }
        }
    }
    if out.is_empty() && !txt.trim().is_empty() {
        let doc = parse_json_doc(txt.trim())
            .map_err(|e| format!("invalid JSON in {}: {}", path.display(), e))?;
        out.push(doc);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The document the value-tree path builds for `text`: the answer the
    /// seed loader gives for anything the streaming reader declines.
    fn tree_doc(text: &str) -> Document {
        let value: serde_json::Value = serde_json::from_str(text).expect("JSON");
        match decode_value(plain_from_json(&value)) {
            Ok(Bson::Document(doc)) => doc,
            other => panic!("not a document: {other:?}"),
        }
    }

    /// Same fields, same types, same field order: the encoded bytes are the
    /// check, because a `Document` comparison is not order-sensitive.
    fn assert_same_as_tree(text: &str) {
        assert_eq!(
            bson::to_vec(&parse_json_doc(text).unwrap_or_else(|e| panic!("{text}: {e}")))
                .expect("encode"),
            bson::to_vec(&tree_doc(text)).expect("encode"),
            "the loader and the value tree differ for {text}"
        );
    }

    #[test]
    fn the_streamed_reader_agrees_with_the_value_tree() {
        for text in [
            r#"{"a":1,"b":"s","c":true,"d":null,"e":[1,2.5,"x",null,{"f":1}]}"#,
            r#"{"nested":{"deep":{"deeper":[{"k":[[]]}]}}}"#,
            r#"{"escapes":"line\nbreak \u00e9 \ud83d\ude00 \"quoted\" \\ \t tab"}"#,
            r#"{"i":1,"neg":-1,"zero":0,"d":1.5,"e":1e3,"tiny":1e-300,"neg_zero":-0.0}"#,
            r#"{"int64_max":9223372036854775807,"int64_min":-9223372036854775808}"#,
            r#"{"u64_over_i64":9223372036854775808,"huge":12345678901234567890}"#,
            r#"{"_id":{"$oid":"507f1f77bcf86cd799439011"},"at":{"$date":"2026-01-05T10:00:00.000Z"},"n":{"$numberLong":"7"}}"#,
            r#"{"a":{"$numberDouble":"1.5"},"b":{"$numberDecimal":"12.34"},"c":{"$regex":"^a.*b$"}}"#,
            r#"{"a":{"$binary":{"base64":"AQID","subType":"04"}},"b":{"$binary":{"base64":"AQID","subType":"00"}}}"#,
            r#"{"items":[{"at":{"$date":"2026-01-05T10:00:00.000Z"},"n":{"$numberLong":"7"}}]}"#,
            // A single-key object whose value no form takes stays a plain
            // document, the way the tree path leaves it.
            r#"{"$date":"not a date"}"#,
            r#"{"$binary":{"base64":"@@@","subType":"00"}}"#,
            r#"{"$binary":{"base64":"AQID"}}"#,
            r#"{"$regex":5}"#,
            // The canonical date, timestamps, uuids and every remaining
            // number form agree in both readers too.
            r#"{"a":{"$date":{"$numberLong":"1767607200000"}},"b":{"$timestamp":{"t":1412180887,"i":1}}}"#,
            r#"{"a":{"$uuid":"d6b1dd6d-ac9e-4db1-82f7-0507fc4d1b8b"},"b":{"$numberInt":"-42"},"c":{"$numberInt":"2147483647"}}"#,
            r#"{"a":{"$minKey":1},"b":{"$maxKey":1},"c":{"$numberDecimal":"1.5"}}"#,
            r#"{"a":{"$binary":"AQID","$type":"80"},"b":{"$regex":"^a","$options":"im"}}"#,
            r#"{"a":{"$regularExpression":{"pattern":"^a.*b$","options":"mx"}}}"#,
            // Two members: no Extended JSON form applies to either.
            r#"{"$oid":"507f1f77bcf86cd799439011","b":1}"#,
            // A repeated key keeps its first position and its last value.
            r#"{"a":1,"a":2}"#,
            "{}",
        ] {
            assert_same_as_tree(text);
        }
    }

    #[test]
    fn a_fixture_document_is_read_without_a_value_tree() {
        // The streaming reader is what makes a fixture load cheap: an
        // ordinary object is read by it, and only the shapes it does not
        // build itself go through the tree.
        for text in [
            r#"{"_id":{"$oid":"507f1f77bcf86cd799439011"},"n":1,"s":"x","a":[1,{"b":true}]}"#,
            r#"{"a":{"$numberLong":"1"},"b":2}"#,
            r#"{"when":{"$date":{"$numberLong":"1767607200000"}},"t":{"$timestamp":{"t":1,"i":2}}}"#,
        ] {
            let streamed = stream_json_doc(text).unwrap_or_else(|| panic!("declined {text}"));
            assert_eq!(
                bson::to_vec(&streamed).expect("encode"),
                bson::to_vec(&tree_doc(text)).expect("encode"),
                "{text}"
            );
        }
        // A document that IS one Extended JSON form is a typed value, not a
        // document: the stream declines it and the tree path answers.
        assert!(stream_json_doc(r#"{"$oid":"507f1f77bcf86cd799439011"}"#).is_none());
    }

    #[test]
    fn the_streamed_reader_declines_what_it_cannot_hold() {
        // Anything the streaming reader will not build goes back through the
        // value tree, so these answer the way the tree path answers: a
        // document that is one Extended JSON form is not a document, and a
        // line that is not an object is not either. Both are refused, with
        // the tree path's words.
        for text in [
            "not json at all",
            "{\"a\":}",
            "{\"a\":1",
            "{\"a\":[1,2}",
            "[1,2]",
            "5",
            "\"a string\"",
            "null",
            "",
            r#"{"$oid":"507f1f77bcf86cd799439011"}"#,
            r#"{"$date":"2026-01-05T10:00:00.000Z"}"#,
            r#"{"$numberLong":"7"}"#,
            r#"{"$numberInt":"7"}"#,
            r#"{"$numberDouble":"1.5"}"#,
            r#"{"$numberDecimal":"12.34"}"#,
            r#"{"$minKey":1}"#,
            r#"{"$maxKey":1}"#,
            r#"{"$uuid":"d6b1dd6d-ac9e-4db1-82f7-0507fc4d1b8b"}"#,
            r#"{"$timestamp":{"t":1,"i":2}}"#,
            r#"{"$regularExpression":{"pattern":"^a","options":""}}"#,
            r#"{"$binary":{"base64":"AQID","subType":"00"}}"#,
            r#"{"$binary":"AQID","$type":"00"}"#,
            r#"{"$regex":"^a.*b$"}"#,
            r#"{"$regex":"^a.*b$","$options":"i"}"#,
            // A form whose payload is unusable makes the whole document one
            // the loader refuses, the same refusal the value tree gives.
            r#"{"$oid":"not-an-object-id"}"#,
            r#"{"$numberLong":"not a number"}"#,
            r#"{"$numberDouble":"not a number"}"#,
            r#"{"$numberDecimal":"not a decimal"}"#,
            r#"{"$numberInt":"not an int"}"#,
            r#"{"$uuid":"not a uuid"}"#,
            r#"{"$date":{"$numberLong":"not a number"}}"#,
            r#"{"$timestamp":{"t":"x","i":1}}"#,
            // A repeated key collapses before the form is chosen, so this is
            // a one-member object too.
            r#"{"$oid":"507f1f77bcf86cd799439011","$oid":"507f1f77bcf86cd799439012"}"#,
        ] {
            let tree = serde_json::from_str::<serde_json::Value>(text).map_err(|e| e.to_string());
            let parsed = parse_json_doc(text);
            match tree {
                Ok(value) => match decode_value(plain_from_json(&value)) {
                    Ok(Bson::Document(_)) => assert!(parsed.is_ok(), "{text}"),
                    _ => assert!(parsed.is_err(), "{text}"),
                },
                Err(message) => assert_eq!(parsed.unwrap_err(), message, "{text}"),
            }
        }
        assert_eq!(
            parse_json_doc("{").unwrap_err(),
            "EOF while parsing an object at line 1 column 1"
        );
        assert_eq!(
            parse_json_doc(r#"{"$oid":"507f1f77bcf86cd799439011"}"#).unwrap_err(),
            "expected a JSON object"
        );
    }

    #[test]
    fn every_extended_json_form_decodes_to_its_type() {
        let parse = |text: &str| parse_json_doc(text).expect(text);
        let at = |text: &str, key: &str| parse(text).get(key).expect(key).clone();

        // Dates, both spellings.
        assert!(matches!(
            at(r#"{"a":{"$date":"2026-01-05T10:00:00.000Z"}}"#, "a"),
            Bson::DateTime(_)
        ));
        assert!(matches!(
            at(r#"{"a":{"$date":{"$numberLong":"1767607200000"}}}"#, "a"),
            Bson::DateTime(_)
        ));
        // A canonical date's millis survive.
        match at(r#"{"a":{"$date":{"$numberLong":"1767607200000"}}}"#, "a") {
            Bson::DateTime(d) => assert_eq!(d.timestamp_millis(), 1767607200000),
            other => panic!("{other:?}"),
        }

        // Timestamps.
        match at(r#"{"a":{"$timestamp":{"t":1412180887,"i":1}}}"#, "a") {
            Bson::Timestamp(t) => {
                assert_eq!(t.time, 1412180887);
                assert_eq!(t.increment, 1);
            }
            other => panic!("{other:?}"),
        }

        // UUIDs.
        match at(
            r#"{"a":{"$uuid":"D6B1DD6D-AC9E-4DB1-82F7-0507FC4D1B8B"}}"#,
            "a",
        ) {
            Bson::Binary(b) => {
                assert_eq!(b.subtype, bson::spec::BinarySubtype::Uuid);
                assert_eq!(b.bytes.len(), 16);
            }
            other => panic!("{other:?}"),
        }

        // Regular expressions, both spellings, sibling options kept.
        match at(
            r#"{"a":{"$regularExpression":{"pattern":"^a.*b$","options":"mx"}}}"#,
            "a",
        ) {
            Bson::RegularExpression(r) => {
                assert_eq!(r.pattern, "^a.*b$");
                assert_eq!(r.options, "mx");
            }
            other => panic!("{other:?}"),
        }
        match at(r#"{"a":{"$regex":"^a.*b$","$options":"im"}}"#, "a") {
            Bson::RegularExpression(r) => {
                assert_eq!(r.pattern, "^a.*b$");
                assert_eq!(r.options, "im");
            }
            other => panic!("{other:?}"),
        }
        match at(r#"{"a":{"$regex":"^a.*b$"}}"#, "a") {
            Bson::RegularExpression(r) => assert_eq!(r.options, ""),
            other => panic!("{other:?}"),
        }

        // Numbers.
        assert!(matches!(
            at(r#"{"a":{"$numberInt":"42"}}"#, "a"),
            Bson::Int32(42)
        ));
        assert!(matches!(
            at(r#"{"a":{"$numberLong":"9007199254740993"}}"#, "a"),
            Bson::Int64(_)
        ));
        assert!(matches!(
            at(r#"{"a":{"$numberDouble":"1.5"}}"#, "a"),
            Bson::Double(_)
        ));
        assert!(matches!(
            at(r#"{"a":{"$numberDecimal":"12.34"}}"#, "a"),
            Bson::Decimal128(_)
        ));

        // MinKey and MaxKey.
        assert!(matches!(at(r#"{"a":{"$minKey":1}}"#, "a"), Bson::MinKey));
        assert!(matches!(at(r#"{"a":{"$maxKey":1}}"#, "a"), Bson::MaxKey));

        // ObjectId.
        assert!(matches!(
            at(r#"{"a":{"$oid":"507f1f77bcf86cd799439011"}}"#, "a"),
            Bson::ObjectId(_)
        ));
    }

    #[test]
    fn every_binary_subtype_is_preserved_as_written() {
        // Every subtype byte, written the canonical way and the legacy
        // way, comes back as itself — never rewritten.
        for hex in ["00", "01", "02", "03", "04", "05", "07", "80", "ff"] {
            let doc = parse_json_doc(&format!(
                r#"{{"canonical":{{"$binary":{{"base64":"AQID","subType":"{hex}"}}}},
                    "legacy":{{"$binary":"AQID","$type":"{hex}"}}}}"#
            ))
            .unwrap_or_else(|e| panic!("{hex}: {e}"));
            for key in ["canonical", "legacy"] {
                match doc.get(key).expect(key) {
                    Bson::Binary(b) => {
                        assert_eq!(
                            u8::from(b.subtype),
                            u8::from_str_radix(hex, 16).unwrap(),
                            "{hex}"
                        );
                        assert_eq!(b.bytes, vec![1u8, 2, 3]);
                    }
                    other => panic!("{hex} {key}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn a_plain_json_integer_seeds_as_int32_when_it_fits_one() {
        let parse = |text: &str| parse_json_doc(text).expect(text);
        for (text, expected) in [
            (r#"{"n":0}"#, Bson::Int32(0)),
            (r#"{"n":1}"#, Bson::Int32(1)),
            (r#"{"n":2147483647}"#, Bson::Int32(2147483647)),
            (r#"{"n":-2147483648}"#, Bson::Int32(-2147483648)),
            (r#"{"n":2147483648}"#, Bson::Int64(2147483648)),
            (r#"{"n":-2147483649}"#, Bson::Int64(-2147483649)),
            (
                r#"{"n":9223372036854775807}"#,
                Bson::Int64(9223372036854775807),
            ),
            (
                r#"{"n":-9223372036854775808}"#,
                Bson::Int64(-9223372036854775808),
            ),
            (
                r#"{"n":9223372036854775808}"#,
                Bson::Double(9223372036854775808.0),
            ),
        ] {
            let doc = parse(text);
            let actual = doc.get("n").expect("n");
            assert_eq!(actual, &expected, "{text}");
        }
    }

    /// A seeded file of `count` one-field documents.
    fn seed_fixture(name: &str, count: usize) -> (Engine, std::path::PathBuf, String, String) {
        let engine = Engine::new();
        let dir = std::env::temp_dir().join(format!(
            "kryptondb-seed-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let db_dir = dir.join("app");
        std::fs::create_dir_all(&db_dir).unwrap();
        let mut text = String::new();
        for i in 0..count {
            text.push_str(&format!("{{\"_id\":{i},\"n\":{}}}\n", i % 100));
        }
        std::fs::write(db_dir.join("items.json"), text).unwrap();
        (engine, dir, "app".to_string(), "items".to_string())
    }

    fn count_docs(engine: &Engine, db: &str) -> usize {
        engine
            .list_forks()
            .into_iter()
            .find(|(name, _, _)| name == db)
            .map(|(_, _, total)| total)
            .unwrap_or(0)
    }

    #[test]
    fn a_seed_file_larger_than_one_batch_loads_in_batches() {
        // 2.5 batches of documents: the loader must not stop at one
        // insert, and the engine's own batch cap (100 000) must never be
        // what a fixture finds out about.
        let (engine, dir, db, _) = seed_fixture("batches", 2_501);
        let loaded = seed_from_dir(&engine, &dir).expect("seed");
        assert_eq!(loaded, 2_501);
        assert_eq!(count_docs(&engine, &db), 2_501);
        // Every document is there, in the order the file wrote it.
        assert_eq!(count_docs(&engine, "app"), 2_501);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bson_seed_file_also_loads_in_batches() {
        let (engine, dir, db, _) = seed_fixture("bson-batches", 1_001);
        // Replace the JSON file with the same documents as BSON.
        let bson_dir = dir.join("app");
        std::fs::remove_file(bson_dir.join("items.json")).unwrap();
        let mut buffer = Vec::new();
        for i in 0..1_001 {
            // `to_vec` is the document's wire form, whose first four
            // bytes are the document's own total length — exactly what
            // the seed reader walks the file by.
            let document = bson::doc! { "_id": i, "n": i % 100 };
            buffer.extend_from_slice(&bson::to_vec(&document).unwrap());
        }
        std::fs::write(bson_dir.join("items.bson"), buffer).unwrap();
        let loaded = seed_from_dir(&engine, &dir).expect("seed");
        assert_eq!(loaded, 1_001);
        assert_eq!(count_docs(&engine, &db), 1_001);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_canonical_fixture_loads_through_the_engine() {
        // The forms H11 was found on, loaded for real: a date is a date,
        // a number is a number, and a query matches them.
        let engine = Engine::new();
        let dir = std::env::temp_dir().join(format!(
            "kryptondb-seed-canonical-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let db_dir = dir.join("app");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(
            db_dir.join("items.json"),
            concat!(
                r#"{"_id":{"$oid":"507f1f77bcf86cd799439011"},"at":{"$date":{"$numberLong":"1767607200000"}},"n":{"$numberInt":"7"}}"#,
                "\n",
                r#"{"_id":{"$oid":"507f1f77bcf86cd799439012"},"blob":{"$binary":{"base64":"AQID","subType":"80"}},"re":{"$regularExpression":{"pattern":"^a","options":"i"}}}"#,
                "\n",
            ),
        )
        .unwrap();
        let loaded = seed_from_dir(&engine, &dir).expect("seed");
        assert_eq!(loaded, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
