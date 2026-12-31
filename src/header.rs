use crate::hash::BlockHash;

pub const HEADER_LEN: usize = 80;

/// View over the 80 header bytes. Copies nothing and decodes fields on demand.
#[derive(Clone, Copy)]
pub struct Header<'a>(pub &'a [u8; HEADER_LEN]);

impl Header<'_> {
    fn word(&self, at: usize) -> u32 {
        let b = self.0;
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    pub fn version(&self) -> i32 {
        self.word(0) as i32
    }

    pub fn prev(&self) -> BlockHash {
        let mut h = [0; 32];
        h.copy_from_slice(&self.0[4..36]);
        BlockHash(h)
    }

    pub fn time(&self) -> u32 {
        self.word(68)
    }

    pub fn bits(&self) -> u32 {
        self.word(72)
    }

    pub fn nonce(&self) -> u32 {
        self.word(76)
    }
}
