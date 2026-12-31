use crate::header::HEADER_LEN;
use core::fmt;

/// Block hash in network byte order (displayed reversed, as usual).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BlockHash(pub [u8; 32]);

impl BlockHash {
    pub const ZERO: BlockHash = BlockHash([0; 32]);

    /// Parses the usual notation (leading zeros first). Panics on bad input,
    /// which is a compile error in `const` context.
    pub const fn from_hex(s: &str) -> BlockHash {
        let s = s.as_bytes();
        assert!(s.len() == 64);
        let mut out = [0u8; 32];
        let mut i = 0;
        while i < 32 {
            out[31 - i] = nibble(s[2 * i]) << 4 | nibble(s[2 * i + 1]);
            i += 1;
        }
        BlockHash(out)
    }
}

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("invalid hex digit"),
    }
}

impl fmt::Display for BlockHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0.iter().rev() {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for BlockHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Double SHA-256 of a header. A trait, so a board can swap the software
/// implementation for a hardware one without touching the verification.
pub trait Sha256d {
    fn sha256d(&mut self, header: &[u8; HEADER_LEN]) -> [u8; 32];
}

#[cfg(feature = "soft-sha")]
#[derive(Clone, Copy, Default)]
pub struct SoftSha;

#[cfg(feature = "soft-sha")]
impl Sha256d for SoftSha {
    fn sha256d(&mut self, header: &[u8; HEADER_LEN]) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(Sha256::digest(header)).into()
    }
}
