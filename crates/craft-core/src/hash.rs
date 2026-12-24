//! A small, fast and stable content hash.
//!
//! It detects changed or torn files. It is written out here, rather than taken
//! from `std`, because journal files must stay readable across releases.

const SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const PRIME: u64 = 0xD6E8_FEB8_6659_FD93;

/// Streaming hasher; feeding the same bytes in any split gives the same result.
#[derive(Clone, Debug)]
pub struct Hasher {
    state: u64,
    pending: [u8; 8],
    pending_len: usize,
    total: u64,
}

impl Default for Hasher {
    fn default() -> Self {
        Self {
            state: SEED,
            pending: [0; 8],
            pending_len: 0,
            total: 0,
        }
    }
}

const fn mix(state: u64, word: u64) -> u64 {
    // Every step is a bijection of the state, so a difference in one word
    // can never cancel itself out.
    let mixed = (state ^ word).wrapping_mul(PRIME);
    mixed ^ (mixed >> 32)
}

impl Hasher {
    pub fn update(&mut self, mut bytes: &[u8]) {
        self.total = self.total.wrapping_add(bytes.len() as u64);
        if self.pending_len > 0 {
            let take = bytes.len().min(8 - self.pending_len);
            self.pending[self.pending_len..self.pending_len + take].copy_from_slice(&bytes[..take]);
            self.pending_len += take;
            bytes = &bytes[take..];
            if self.pending_len < 8 {
                return;
            }
            self.state = mix(self.state, u64::from_le_bytes(self.pending));
            self.pending_len = 0;
        }
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.state = mix(self.state, u64::from_le_bytes(*word));
        }
        self.pending[..rest.len()].copy_from_slice(rest);
        self.pending_len = rest.len();
    }

    #[must_use]
    pub fn finish(&self) -> u64 {
        let mut last = [0; 8];
        last[..self.pending_len].copy_from_slice(&self.pending[..self.pending_len]);
        mix(
            mix(self.state, u64::from_le_bytes(last)),
            self.total ^ SEED.rotate_left(17),
        )
    }
}

/// Hashes one block of bytes.
#[must_use]
pub fn hash64(bytes: &[u8]) -> u64 {
    let mut hasher = Hasher::default();
    hasher.update(bytes);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_do_not_matter() {
        let data: Vec<u8> = (0..1000u32).map(|n| (n * 7 % 251) as u8).collect();
        let whole = hash64(&data);
        for size in [1, 3, 7, 8, 9, 64, 999] {
            let mut hasher = Hasher::default();
            data.chunks(size).for_each(|c| hasher.update(c));
            assert_eq!(hasher.finish(), whole, "chunk size {size}");
        }
    }

    #[test]
    fn small_differences_show() {
        assert_ne!(hash64(b""), hash64(b"\0"));
        assert_ne!(hash64(b"abc"), hash64(b"abc\0"));
        assert_ne!(hash64(b"abcdefgh12345678"), hash64(b"12345678abcdefgh"));
    }

    #[test]
    fn value_is_stable() {
        // Journals store this value; changing the algorithm would orphan them.
        assert_eq!(hash64(b""), 6_113_639_411_895_535_530);
    }
}
