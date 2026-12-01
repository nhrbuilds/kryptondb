//! Load BSON and Extended JSON documents into the seed database.

use std::path::{Path, PathBuf};

use bson::{Bson, Document};
use kryptondb_core::Engine;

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
        let n = engine
            .insert_documents(&db, &coll, docs)
            .map_err(|e| format!("seed {}.{} from {}: {}", db, coll, path.display(), e))?;
        loaded += n;
    }
    Ok(loaded)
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
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    match json_to_bson_ext(&v) {
        Some(Bson::Document(d)) => Ok(d),
        Some(_) => Err("expected a JSON object".to_string()),
        None => Err("unsupported JSON value".to_string()),
    }
}

fn json_to_bson_ext(v: &serde_json::Value) -> Option<Bson> {
    match v {
        serde_json::Value::Object(map) => {
            if map.len() == 1 {
                if let Some(serde_json::Value::String(oid)) = map.get("$oid") {
                    return bson::oid::ObjectId::parse_str(oid).ok().map(Bson::ObjectId);
                }
                if let Some(serde_json::Value::String(d)) = map.get("$date") {
                    if let Ok(dt) = bson::datetime::DateTime::parse_rfc3339_str(d) {
                        return Some(Bson::DateTime(dt));
                    }
                }
                if let Some(n) = map.get("$numberLong") {
                    if let Some(s) = n.as_str() {
                        return s.parse::<i64>().ok().map(Bson::Int64);
                    }
                    if let Some(i) = n.as_i64() {
                        return Some(Bson::Int64(i));
                    }
                }
                if let Some(n) = map.get("$numberDouble") {
                    if let Some(s) = n.as_str() {
                        return s.parse::<f64>().ok().map(Bson::Double);
                    }
                    if let Some(f) = n.as_f64() {
                        return Some(Bson::Double(f));
                    }
                }
                if let Some(n) = map.get("$numberDecimal") {
                    use std::str::FromStr;
                    if let Some(s) = n.as_str() {
                        return bson::Decimal128::from_str(s).ok().map(Bson::Decimal128);
                    }
                }
                if let Some(binary) = map.get("$binary") {
                    if let Some(bmap) = binary.as_object() {
                        if let (
                            Some(serde_json::Value::String(b64)),
                            Some(serde_json::Value::String(sub)),
                        ) = (bmap.get("base64"), bmap.get("subType"))
                        {
                            use base64::{engine::general_purpose::STANDARD as B64, Engine};
                            if let Ok(bytes) = B64.decode(b64) {
                                let subtype_byte = if sub == "04" { 4u8 } else { 0u8 };
                                return Some(Bson::Binary(bson::Binary {
                                    subtype: subtype_byte.into(),
                                    bytes,
                                }));
                            }
                        }
                    }
                }
                if let Some(r) = map.get("$regex") {
                    if let Some(pat) = r.as_str() {
                        return Some(Bson::RegularExpression(bson::Regex {
                            pattern: pat.to_string(),
                            options: "".to_string(),
                        }));
                    }
                }
            }
            let mut doc = bson::Document::new();
            for (k, val) in map {
                doc.insert(k, json_to_bson_ext(val)?);
            }
            Some(Bson::Document(doc))
        }
        serde_json::Value::Array(arr) => {
            let mut out = Vec::new();
            for v in arr {
                out.push(json_to_bson_ext(v)?);
            }
            Some(Bson::Array(out))
        }
        serde_json::Value::String(s) => Some(Bson::String(s.clone())),
        serde_json::Value::Bool(b) => Some(Bson::Boolean(*b)),
        serde_json::Value::Null => Some(Bson::Null),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(Bson::Int64(i))
            } else {
                n.as_f64().map(Bson::Double)
            }
        }
    }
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
