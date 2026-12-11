//! Standalone differential harness for the accumulators: $sum, $avg and
//! $percentile.
//!
//! Reads one value per line from stdin, in the canonical form:
//!
//!     i32:<v>  i64:<v>  f64:<16 hex of the IEEE bits>  dec:<32 hex of the
//!     128-bit value>  null  str:<text>
//!
//! and writes the answer in the same canonical form:
//!
//!     i32:<v>  i64:<v>  f64:<16 hex>  dec:<32 hex>  null
//!
//! Usage:
//!     harness_acc sum   < corpus.txt
//!     harness_acc avg   < corpus.txt
//!     harness_acc pct 0.25,0.5 < corpus.txt
//!
//! A value that is not a number is ignored by the accumulators, exactly as
//! mongod ignores it.

use std::io::{self, BufRead, Write};

use bson::{Bson, Decimal128};

use kryptondb_core::mongo_sum::MongoSum;
use kryptondb_core::percentile;

fn hex_to_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0;
    while index + 1 < bytes.len() {
        let hi = (bytes[index] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (bytes[index + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push(hi << 4 | lo);
        index += 2;
    }
    out
}

fn parse_value(line: &str) -> Bson {
    let (kind, rest) = line.split_once(':').unwrap_or((line, ""));
    match kind {
        "i32" => Bson::Int32(rest.parse::<i32>().unwrap()),
        "i64" => Bson::Int64(rest.parse::<i64>().unwrap()),
        "f64" => {
            let bytes = hex_to_bytes(rest);
            let mut raw = [0u8; 8];
            raw.copy_from_slice(&bytes);
            Bson::Double(f64::from_le_bytes(raw))
        }
        "dec" => {
            let bytes = hex_to_bytes(rest);
            let mut raw = [0u8; 16];
            raw.copy_from_slice(&bytes);
            Bson::Decimal128(Decimal128::from_bytes(raw))
        }
        "null" => Bson::Null,
        "str" => Bson::String(rest.to_string()),
        other => panic!("unknown corpus kind {other:?}"),
    }
}

/// The canonical rendering of an answer, matching the Python side.
fn render(value: &Bson) -> String {
    match value {
        Bson::Int32(v) => format!("i32:{v}"),
        Bson::Int64(v) => format!("i64:{v}"),
        Bson::Double(v) => {
            let mut text = String::with_capacity(16);
            for byte in v.to_le_bytes() {
                text.push_str(&format!("{byte:02x}"));
            }
            format!("f64:{text}")
        }
        Bson::Decimal128(v) => {
            let mut text = String::with_capacity(32);
            for byte in v.bytes() {
                text.push_str(&format!("{byte:02x}"));
            }
            format!("dec:{text}")
        }
        Bson::Null => "null".to_string(),
        other => format!("other:{other:?}"),
    }
}

fn read_corpus() -> Vec<Bson> {
    let stdin = io::stdin();
    let mut corpus: Vec<Bson> = Vec::new();
    for line in stdin.lock().lines() {
        let line = line.expect("a corpus line");
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        corpus.push(parse_value(line));
    }
    corpus
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).cloned().unwrap_or_default();
    let corpus = read_corpus();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    match mode.as_str() {
        "sum" => {
            let mut total = MongoSum::default();
            for value in &corpus {
                total.add(value);
            }
            let _ = writeln!(out, "{}", render(&total.get_value()));
        }
        "avg" => {
            let mut total = MongoSum::default();
            let mut numeric = 0u64;
            for value in &corpus {
                if total.add(value) {
                    numeric += 1;
                }
            }
            let avg = if numeric == 0 {
                Bson::Null
            } else {
                total.avg_value(numeric)
            };
            let _ = writeln!(out, "{}", render(&avg));
        }
        "pct" => {
            let ps: Vec<f64> = args
                .get(2)
                .map(|text| {
                    text.split(',')
                        .filter(|s| !s.is_empty())
                        .map(|s| s.parse::<f64>().unwrap())
                        .collect()
                })
                .unwrap_or_default();
            // The server drops the values that are not numbers before the
            // accumulator sees them; the harness does the same.
            let numbers: Vec<Bson> = corpus
                .iter()
                .filter(|v| {
                    matches!(
                        v,
                        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
                    )
                })
                .cloned()
                .collect();
            let answers = percentile::compute(&numbers, &ps);
            let rendered: Vec<String> = answers.iter().map(render).collect();
            let _ = writeln!(out, "{}", rendered.join(","));
        }
        other => panic!("unknown mode {other:?}"),
    }
}
