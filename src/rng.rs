//! Tiny xorshift RNG so we don't pull in the `rand` crate for a toy pet.

pub struct Rng(u64);

impl Rng {
    pub fn new() -> Self {
        // Seed from the clock; quality is irrelevant for a wandering sheep.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E3779B97F4A7C15)
            | 1;
        Rng(seed)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// Uniform in `[0.0, 1.0)`.
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Uniform in `[0.0, max)`.
    pub fn range(&mut self, max: f32) -> f32 {
        self.unit() * max
    }

    /// Uniform integer in `[0, n)`.
    pub fn below(&mut self, n: u32) -> u32 {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as u32
        }
    }
}

impl Default for Rng {
    fn default() -> Self {
        Self::new()
    }
}
