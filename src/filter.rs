//! Compact block filters (BIP 158): which blocks concern us, without telling
//! anybody what we look for.
use crate::hash::BlockHash;
use sha2::{Digest, Sha256};

/// Bits of each difference that are stored directly.
const P: u32 = 19;
/// One in so many foreign scripts matches by chance.
const M: u64 = 784_931;
/// Filter type and block hash in front of the filter.
const FRONT: usize = 1 + 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FilterError {
    /// Another type than the basic filter.
    WrongType,
    /// The data ends early, or something is left over.
    Malformed,
}

/// What one filter says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Filter {
    pub block: BlockHash,
    /// Length of the filter in bytes.
    pub len: u32,
    /// Number of scripts in the filter.
    pub scripts: u32,
    /// The block probably pays to or spends from one of our scripts. If false, it
    /// certainly does not, as long as the peer sent the right filter.
    pub matched: bool,
    /// Honest nodes agree on it, so it tells whether two of them sent the same filter.
    pub hash: [u8; 32],
}

/// Checks `cfilter` messages for our scripts while they arrive, in constant memory.
///
/// `T` is working memory, an array or a vector with one number for each script. If
/// it is too short, every block counts as matched, so nothing is missed.
pub struct FilterScanner<T> {
    targets: T,
    /// How many targets are used, and how many are already ruled out.
    used: usize,
    passed: usize,
    front: [u8; FRONT],
    front_len: usize,
    /// Length of the filter in bytes, then the number of its items.
    numbers: [Number; 2],
    left: u32,
    hash: Sha256,
    bits: Bits,
    /// Items that are not decoded yet.
    items_left: u32,
    value: u64,
    matched: bool,
}

impl<T: AsMut<[u64]>> FilterScanner<T> {
    pub fn new(memory: T) -> Self {
        FilterScanner {
            targets: memory,
            used: 0,
            passed: 0,
            front: [0; FRONT],
            front_len: 0,
            numbers: [Number::default(); 2],
            left: 0,
            hash: Sha256::new(),
            bits: Bits::default(),
            items_left: 0,
            value: 0,
            matched: false,
        }
    }

    /// Call at the start of every message, also after an error.
    pub fn begin(&mut self) {
        self.front_len = 0;
        self.numbers = [Number::default(); 2];
        self.hash = Sha256::new();
        self.bits = Bits::default();
        self.value = 0;
        self.matched = false;
    }

    /// Next part of the message, of any size. `scripts` are output scripts.
    pub fn feed<S: AsRef<[u8]>>(
        &mut self,
        mut data: &[u8],
        scripts: impl IntoIterator<Item = S>,
    ) -> Result<(), FilterError> {
        let n = data.len().min(FRONT - self.front_len);
        self.front[self.front_len..][..n].copy_from_slice(&data[..n]);
        self.front_len += n;
        data = &data[n..];
        if !self.numbers[0].done {
            data = self.numbers[0].read(data)?;
            self.left = self.numbers[0].value;
        }
        if data.is_empty() {
            return Ok(());
        }
        self.left = self
            .left
            .checked_sub(data.len() as u32)
            .ok_or(FilterError::Malformed)?;
        self.hash.update(data);
        if !self.numbers[1].done {
            data = self.numbers[1].read(data)?;
            if !self.numbers[1].done {
                return Ok(());
            }
            self.start(scripts);
        }
        self.decode(data);
        Ok(())
    }

    /// Places our scripts among the numbers of this filter. Each block has its own
    /// key, so this cannot be prepared in advance.
    fn start<S: AsRef<[u8]>>(&mut self, scripts: impl IntoIterator<Item = S>) {
        let count = self.numbers[1].value;
        self.items_left = count;
        (self.used, self.passed) = (0, 0);
        if count == 0 {
            return;
        }
        let key = |i: usize| {
            let mut k = [0; 8];
            k.copy_from_slice(&self.front[1 + i..][..8]);
            u64::from_le_bytes(k)
        };
        let (k0, k1) = (key(0), key(8));
        let range = count as u64 * M;
        let targets = self.targets.as_mut();
        for script in scripts {
            let script = script.as_ref();
            // Filters leave empty scripts out.
            if script.is_empty() {
                continue;
            }
            let Some(target) = targets.get_mut(self.used) else {
                self.matched = true;
                break;
            };
            *target = ((siphash(k0, k1, script) as u128 * range as u128) >> 64) as u64;
            self.used += 1;
        }
        targets[..self.used].sort_unstable();
    }

    fn decode(&mut self, mut data: &[u8]) {
        let targets = &self.targets.as_mut()[..self.used];
        while self.items_left > 0 {
            let Some(difference) = self.bits.next(&mut data) else {
                return;
            };
            self.items_left -= 1;
            self.value += difference;
            while targets.get(self.passed).is_some_and(|&t| t < self.value) {
                self.passed += 1;
            }
            self.matched |= targets.get(self.passed) == Some(&self.value);
        }
        self.bits.unused += data.len() as u32 * 8;
    }

    /// End of the message. Use the result only if its checksum is correct.
    pub fn finish(&mut self) -> Result<Filter, FilterError> {
        if self.front_len < FRONT || !self.numbers[1].done || self.left > 0 {
            return Err(FilterError::Malformed);
        }
        if self.front[0] != 0 {
            return Err(FilterError::WrongType);
        }
        // Zeros only fill the last byte up.
        if self.items_left > 0 || self.bits.unused + self.bits.len >= 8 {
            return Err(FilterError::Malformed);
        }
        let mut block = [0; 32];
        block.copy_from_slice(&self.front[1..]);
        Ok(Filter {
            block: BlockHash(block),
            len: self.numbers[0].value,
            scripts: self.numbers[1].value,
            matched: self.matched,
            hash: Sha256::digest(self.hash.finalize_reset()).into(),
        })
    }
}

/// A variable-length number that may arrive in parts.
#[derive(Clone, Copy, Default)]
struct Number {
    bytes: [u8; 5],
    len: usize,
    value: u32,
    done: bool,
}

impl Number {
    /// Returns what is left of `data`.
    fn read<'a>(&mut self, mut data: &'a [u8]) -> Result<&'a [u8], FilterError> {
        while let [byte, rest @ ..] = data {
            data = rest;
            self.bytes[self.len] = *byte;
            self.len += 1;
            let b = &self.bytes;
            let (size, value) = match b[0] {
                n @ 0..=0xfc => (1, n as u32),
                0xfd => (3, u16::from_le_bytes([b[1], b[2]]) as u32),
                0xfe => (5, u32::from_le_bytes([b[1], b[2], b[3], b[4]])),
                0xff => return Err(FilterError::Malformed),
            };
            if self.len == size {
                (self.value, self.done) = (value, true);
                break;
            }
        }
        Ok(data)
    }
}

/// Decodes differences between sorted numbers: ones, a zero, and `P` bits.
#[derive(Clone, Copy, Default)]
struct Bits {
    /// Bits that wait, from the highest one.
    waiting: u32,
    len: u32,
    /// Ones read so far.
    ones: u64,
    /// The zero was read and `P` bits follow.
    after_zero: bool,
    /// Bits after the last item.
    unused: u32,
}

impl Bits {
    /// `None` if all of `data` was read before the end of the item.
    #[inline]
    fn next(&mut self, data: &mut &[u8]) -> Option<u64> {
        loop {
            while self.len <= 24 {
                let Some((&byte, rest)) = data.split_first() else {
                    break;
                };
                self.waiting |= (byte as u32) << (24 - self.len);
                self.len += 8;
                *data = rest;
            }
            if self.after_zero {
                if self.len < P {
                    return None;
                }
                let value = self.ones << P | (self.waiting >> (32 - P)) as u64;
                self.skip(P);
                (self.ones, self.after_zero) = (0, false);
                return Some(value);
            }
            if self.len == 0 {
                return None;
            }
            let ones = self.waiting.leading_ones().min(self.len);
            self.ones += ones as u64;
            if ones < self.len {
                self.after_zero = true;
                self.skip(ones + 1);
            } else {
                self.skip(ones);
            }
        }
    }

    #[inline]
    fn skip(&mut self, n: u32) {
        self.waiting = self.waiting.checked_shl(n).unwrap_or(0);
        self.len -= n;
    }
}

/// SipHash-2-4.
fn siphash(k0: u64, k1: u64, data: &[u8]) -> u64 {
    let mut v = [
        k0 ^ 0x736f_6d65_7073_6575,
        k1 ^ 0x646f_7261_6e64_6f6d,
        k0 ^ 0x6c79_6765_6e65_7261,
        k1 ^ 0x7465_6462_7974_6573,
    ];
    let mut add = |word: u64| {
        v[3] ^= word;
        sip_round(&mut v);
        sip_round(&mut v);
        v[0] ^= word;
    };
    let (words, rest) = data.split_at(data.len() & !7);
    for chunk in words.chunks_exact(8) {
        let mut word = [0; 8];
        word.copy_from_slice(chunk);
        add(u64::from_le_bytes(word));
    }
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    last[7] = data.len() as u8;
    add(u64::from_le_bytes(last));
    v[2] ^= 0xff;
    for _ in 0..4 {
        sip_round(&mut v);
    }
    v[0] ^ v[1] ^ v[2] ^ v[3]
}

#[inline]
fn sip_round(v: &mut [u64; 4]) {
    v[0] = v[0].wrapping_add(v[1]);
    v[1] = v[1].rotate_left(13) ^ v[0];
    v[0] = v[0].rotate_left(32);
    v[2] = v[2].wrapping_add(v[3]);
    v[3] = v[3].rotate_left(16) ^ v[2];
    v[0] = v[0].wrapping_add(v[3]);
    v[3] = v[3].rotate_left(21) ^ v[0];
    v[2] = v[2].wrapping_add(v[1]);
    v[1] = v[1].rotate_left(17) ^ v[2];
    v[2] = v[2].rotate_left(32);
}
