//! Saving the state to flash. Format (little-endian):
//! `"HDR1"`, height, base height, work (32), epoch starts (2 x 4), count (2),
//! headers from the oldest (40 bytes each), CRC-32 of everything before it.
use crate::{
    chain::{Chain, Recent},
    hash::BlockHash,
    params::Params,
    u256::U256,
};

const MAGIC: [u8; 4] = *b"HDR1";
const FIXED: usize = 4 + 4 + 4 + 32 + 8 + 2;
const ENTRY: usize = 40;
const CRC: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SnapshotError {
    /// The output buffer is too small; [`Chain::SNAPSHOT_MAX`] always suffices.
    BufferTooSmall,
    /// The data is missing, damaged or from another version.
    Corrupt,
}

impl<const N: usize> Chain<N> {
    /// Largest possible snapshot.
    pub const SNAPSHOT_MAX: usize = FIXED + N * ENTRY + CRC;

    /// Writes the state to `out` and returns its length. The CRC detects a torn
    /// write, so alternate between two flash slots to always keep a valid one.
    pub fn save(&self, out: &mut [u8]) -> Result<usize, SnapshotError> {
        let total = FIXED + self.len * ENTRY + CRC;
        let out = out.get_mut(..total).ok_or(SnapshotError::BufferTooSmall)?;
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            out[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        put(&MAGIC);
        put(&self.height.to_le_bytes());
        put(&self.base_height.to_le_bytes());
        put(&self.chain_work.to_le_bytes());
        put(&self.epoch_start[0].to_le_bytes());
        put(&self.epoch_start[1].to_le_bytes());
        put(&(self.len as u16).to_le_bytes());
        for depth in (0..self.len).rev() {
            let r = self.recent(depth);
            put(&r.hash.0);
            put(&r.time.to_le_bytes());
            put(&r.bits.to_le_bytes());
        }
        let crc = crc32(&out[..total - CRC]);
        out[total - CRC..].copy_from_slice(&crc.to_le_bytes());
        Ok(total)
    }

    /// Loads a snapshot. On error the state is unchanged. Bytes after the end are
    /// ignored, so you can pass a whole flash sector.
    pub fn load(&mut self, data: &[u8], params: &Params) -> Result<(), SnapshotError> {
        self.try_load(data, params).ok_or(SnapshotError::Corrupt)
    }

    fn try_load(&mut self, data: &[u8], params: &Params) -> Option<()> {
        let fixed: &[u8; FIXED] = data.first_chunk()?;
        let word = |at: usize| {
            u32::from_le_bytes([fixed[at], fixed[at + 1], fixed[at + 2], fixed[at + 3]])
        };
        let len = u16::from_le_bytes([fixed[52], fixed[53]]) as usize;
        let body = FIXED + len * ENTRY;
        let stored = data.get(body..body + CRC)?;
        if fixed[..4] != MAGIC || len == 0 || crc32(&data[..body]).to_le_bytes() != *stored {
            return None;
        }
        let (height, base_height) = (word(4), word(8));
        if height.checked_sub(base_height)? < len as u32 - 1 {
            return None;
        }
        let entry = |i: usize| -> Option<Recent> {
            let e: &[u8; ENTRY] = data.get(FIXED + i * ENTRY..)?.first_chunk()?;
            let mut hash = [0; 32];
            hash.copy_from_slice(&e[..32]);
            Some(Recent {
                hash: BlockHash(hash),
                time: u32::from_le_bytes([e[32], e[33], e[34], e[35]]),
                bits: u32::from_le_bytes([e[36], e[37], e[38], e[39]]),
            })
        };
        let limit = U256::from_compact(params.pow_limit_bits)?;
        for i in 0..len {
            if U256::from_compact(entry(i)?.bits)? > limit {
                return None;
            }
        }
        let target = U256::from_compact(entry(len - 1)?.bits)?;

        // A snapshot from a larger buffer is cut to its newest N headers.
        let keep = len.min(N);
        for (dst, i) in self.ring.iter_mut().zip(len - keep..len) {
            *dst = entry(i)?;
        }
        self.height = height;
        self.base_height = base_height;
        let mut work = [0; 32];
        work.copy_from_slice(&fixed[12..44]);
        self.chain_work = U256::from_le_bytes(&work);
        self.target = target;
        self.work_per_block = U256::work_from_target(&target);
        self.epoch_start = [word(44), word(48)];
        self.head = keep - 1;
        self.len = keep;
        Some(())
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}
