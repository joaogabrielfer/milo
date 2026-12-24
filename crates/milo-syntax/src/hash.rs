//! Hash maps for the compiler's own data. The ones of the standard library protect against keys
//! chosen to collide, which takes longer than the rest of a lookup for small keys.

use std::hash::{BuildHasherDefault, Hasher};

pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<Mix>>;
pub type HashSet<K> = std::collections::HashSet<K, BuildHasherDefault<Mix>>;

/// Multiplies the words of a key together.
#[derive(Debug, Default, Clone, Copy)]
pub struct Mix(u64);

impl Hasher for Mix {
    fn finish(&self) -> u64 {
        // The tables use the lowest bits and the highest, and the lowest are the least mixed.
        self.0 ^ (self.0 >> 32)
    }

    fn write(&mut self, bytes: &[u8]) {
        for word in bytes.chunks(8) {
            let mut b = [0; 8];
            b[..word.len()].copy_from_slice(word);
            self.write_u64(u64::from_le_bytes(b));
        }
    }

    fn write_u8(&mut self, n: u8) {
        self.write_u64(n as u64);
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(n as u64);
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}
