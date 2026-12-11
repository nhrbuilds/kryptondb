//! Standalone differential harness: compiles the in-tree dateparse directly.
//!
//! Usage: harness < corpus.hex > results.txt
//!
//! Reads hex-encoded UTF-8 inputs, one per line; writes one result line
//! per input: "OK\t<millis>" or "ERR\t<hex-encoded message>".

#[path = "../../../crates/kryptondb-core/src/zone_abbreviations.rs"]
mod zone_abbreviations;

#[path = "../../../crates/kryptondb-core/src/dateparse.rs"]
mod dateparse;

use std::io::{self, BufRead, Write};

fn hex_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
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

fn hex_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.as_bytes() {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let bytes = hex_decode(&line);
        let text = String::from_utf8_lossy(&bytes).to_string();
        match dateparse::parse_date_string(&text) {
            Ok(millis) => {
                writeln!(out, "OK\t{}", millis).unwrap();
            }
            Err(error) => {
                writeln!(out, "ERR\t{}", hex_encode(&error.message)).unwrap();
            }
        }
    }
}
