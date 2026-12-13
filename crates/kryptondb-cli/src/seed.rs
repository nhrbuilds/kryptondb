//! Load BSON and Extended JSON documents into the seed database.

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};

use bson::{Bson, Document};
use kryptondb_core::Engine;
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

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
    // The streaming read below builds the BSON value directly off the JSON
    // token stream. Anything it declines -- malformed JSON, a top-level
    // scalar -- goes through the value tree instead, so the answer and the
    // error text are the ones the tree path gives.
    if let Some(doc) = stream_json_doc(text) {
        return Ok(doc);
    }
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    match json_to_bson_ext(&v) {
        Some(Bson::Document(d)) => Ok(d),
        Some(_) => Err("expected a JSON object".to_string()),
        None => Err("unsupported JSON value".to_string()),
    }
}

fn stream_json_doc(text: &str) -> Option<Document> {
    match serde_json::from_str::<SeedValue>(text) {
        Ok(SeedValue(Bson::Document(doc))) => Some(doc),
        _ => None,
    }
}

/// One Extended JSON value, encoded into BSON as it is read.
///
/// The reader never builds a `serde_json::Value` tree: the type is decided
/// per token, so a fixture document costs one pass instead of parse, tree,
/// convert and re-encode. The conversions are the ones [`json_to_bson_ext`]
/// applies to a tree, including the single-key Extended JSON forms.
struct SeedValue(Bson);

impl<'de> Deserialize<'de> for SeedValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SeedVisitor)
    }
}

struct SeedVisitor;

impl<'de> Visitor<'de> for SeedVisitor {
    type Value = SeedValue;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("an Extended JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(SeedValue(Bson::Boolean(value)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(SeedValue(Bson::Int64(value)))
    }

    // A JSON integer is an Int64 when it fits one and a Double when it does
    // not, which is what the tree path's `as_i64`/`as_f64` pair answers.
    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(SeedValue(match i64::try_from(value) {
            Ok(value) => Bson::Int64(value),
            Err(_) => Bson::Double(value as f64),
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

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        while let Some(SeedValue(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(SeedValue(Bson::Array(items)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        // The document is built as the members arrive: a repeated key keeps
        // its first position and its last value, the way the tree path's map
        // collapses one, and the single-member test below is then the map's
        // own length.
        let mut doc = Document::new();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            let SeedValue(value) = map.next_value()?;
            doc.insert(key, value);
        }
        if doc.len() == 1 {
            let (key, value) = doc.iter().next().expect("one member");
            match json_special_value(key, value) {
                Typed::Value(typed) => return Ok(SeedValue(typed)),
                // The value tree refuses the whole document here, so this
                // read has to decline and let it report.
                Typed::Refused => {
                    return Err(serde::de::Error::custom("unusable extended JSON payload"))
                }
                Typed::Document => {}
            }
        }
        Ok(SeedValue(Bson::Document(doc)))
    }
}

/// Which of the extended JSON forms a one-member object is.
enum Typed {
    /// The value the form spells out.
    Value(Bson),
    /// No form applies: the object stays an ordinary document.
    Document,
    /// The form applies and its payload is unusable, which makes the whole
    /// document one the seed loader refuses, exactly as the value tree does.
    Refused,
}

/// The Extended JSON forms that one key spells out, the same set
/// [`json_to_bson_ext`] recognises, including which of them refuse a
/// malformed payload instead of leaving a plain document behind.
fn json_special_value(key: &str, value: &Bson) -> Typed {
    match (key, value) {
        ("$oid", Bson::String(oid)) => match bson::oid::ObjectId::parse_str(oid) {
            Ok(oid) => Typed::Value(Bson::ObjectId(oid)),
            Err(_) => Typed::Refused,
        },
        ("$date", Bson::String(date)) => match bson::datetime::DateTime::parse_rfc3339_str(date) {
            Ok(date) => Typed::Value(Bson::DateTime(date)),
            Err(_) => Typed::Document,
        },
        ("$numberLong", Bson::String(n)) => match n.parse::<i64>() {
            Ok(n) => Typed::Value(Bson::Int64(n)),
            Err(_) => Typed::Refused,
        },
        ("$numberLong", Bson::Int64(n)) => Typed::Value(Bson::Int64(*n)),
        ("$numberDouble", Bson::String(n)) => match n.parse::<f64>() {
            Ok(n) => Typed::Value(Bson::Double(n)),
            Err(_) => Typed::Refused,
        },
        ("$numberDouble", Bson::Double(n)) => Typed::Value(Bson::Double(*n)),
        ("$numberDouble", Bson::Int64(n)) => Typed::Value(Bson::Double(*n as f64)),
        ("$numberDecimal", Bson::String(n)) => {
            use std::str::FromStr;
            match bson::Decimal128::from_str(n) {
                Ok(n) => Typed::Value(Bson::Decimal128(n)),
                Err(_) => Typed::Refused,
            }
        }
        ("$binary", Bson::Document(parts)) => {
            let (Some(Bson::String(base64)), Some(Bson::String(subtype))) =
                (parts.get("base64"), parts.get("subType"))
            else {
                return Typed::Document;
            };
            use base64::{engine::general_purpose::STANDARD as B64, Engine};
            let Ok(bytes) = B64.decode(base64) else {
                return Typed::Document;
            };
            let subtype_byte = if subtype == "04" { 4u8 } else { 0u8 };
            Typed::Value(Bson::Binary(bson::Binary {
                subtype: subtype_byte.into(),
                bytes,
            }))
        }
        ("$regex", Bson::String(pattern)) => Typed::Value(Bson::RegularExpression(bson::Regex {
            pattern: pattern.clone(),
            options: String::new(),
        })),
        _ => Typed::Document,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The document the value-tree path builds for `text`: the answer the
    /// seed loader gives for anything the streaming reader declines.
    fn tree_doc(text: &str) -> Document {
        let value: serde_json::Value = serde_json::from_str(text).expect("JSON");
        match json_to_bson_ext(&value) {
            Some(Bson::Document(doc)) => doc,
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
            r#"{"$date":{"$numberLong":"1767607200000"}}"#,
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
            r#"{"$numberDouble":"1.5"}"#,
            r#"{"$numberDecimal":"12.34"}"#,
            r#"{"$binary":{"base64":"AQID","subType":"00"}}"#,
            r#"{"$regex":"^a.*b$"}"#,
            // A form whose payload is unusable makes the whole document one
            // the loader refuses, the same refusal the value tree gives.
            r#"{"$oid":"not-an-object-id"}"#,
            r#"{"$numberLong":"not a number"}"#,
            r#"{"$numberDouble":"not a number"}"#,
            r#"{"$numberDecimal":"not a decimal"}"#,
            // A repeated key collapses before the form is chosen, so this is
            // a one-member object too.
            r#"{"$oid":"507f1f77bcf86cd799439011","$oid":"507f1f77bcf86cd799439012"}"#,
        ] {
            let tree = serde_json::from_str::<serde_json::Value>(text).map_err(|e| e.to_string());
            let parsed = parse_json_doc(text);
            match tree {
                Ok(value) => match json_to_bson_ext(&value) {
                    Some(Bson::Document(_)) => assert!(parsed.is_ok(), "{text}"),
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
}
