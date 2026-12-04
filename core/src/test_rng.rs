//! A seeded, dependency-free generator for the parsers' property tests: each test runs a few
//! thousand random or mutated inputs from a fixed seed, so a failure reproduces exactly.

/// xorshift64*: fast, deterministic, good enough to explore parser inputs.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }

    pub(crate) fn u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub(crate) fn u32(&mut self) -> u32 {
        (self.u64() >> 32) as u32
    }

    /// Uniform in `0..n`; `n` must be nonzero.
    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.u64() % n as u64) as usize
    }

    pub(crate) fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }

    pub(crate) fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.u64() as u8).collect()
    }

    /// A copy of `seed` with a few random edits: flipped bytes, a truncation, an extension, or a
    /// slice duplicated. Valid inputs mutated this way reach far deeper than pure noise.
    pub(crate) fn mutate(&mut self, seed: &[u8]) -> Vec<u8> {
        let mut out = seed.to_vec();
        for _ in 0..1 + self.below(4) {
            match self.below(5) {
                0 | 1 if !out.is_empty() => {
                    let i = self.below(out.len());
                    out[i] = self.u64() as u8;
                }
                2 if !out.is_empty() => {
                    let n = self.below(out.len());
                    out.truncate(n);
                }
                3 => {
                    let n = self.below(64);
                    let tail = self.bytes(n);
                    out.extend(tail);
                }
                4 if !out.is_empty() => {
                    let a = self.below(out.len());
                    let b = a + self.below(out.len() - a);
                    let copy = out[a..b].to_vec();
                    let at = self.below(out.len());
                    out.splice(at..at, copy);
                }
                _ => {}
            }
        }
        out
    }
}
