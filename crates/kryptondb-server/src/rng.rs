//! Per-invocation randomness for the stages that need it (`$sample`).
//!
//! kryptondb has no `rand` dependency: a stage that draws random values must
//! still be unpredictable across invocations, so the seed mixes the wall
//! clock (nanoseconds), a process-wide counter (two draws in the same
//! nanosecond still differ) and the address of a stack slot (two
//! processes started together still differ).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A fresh seed for one random draw.
pub fn entropy_seed() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let local = 0u8;
    let addr = &local as *const u8 as u64;
    nanos ^ count.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ addr.rotate_left(17)
}

/// SplitMix64, a small, fast, well-distributed generator. `$sample` only
/// needs uniform draws, so the generator's quality is not observable
/// beyond the sample being unpredictable and unbiased.
pub struct SplitMix64(u64);

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        SplitMix64(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A uniform draw in `[0, bound)` (bound > 0).
    pub fn below(&mut self, bound: usize) -> usize {
        (self.next_u64() >> 33) as usize % bound
    }
}
