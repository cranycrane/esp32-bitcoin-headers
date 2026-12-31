use core::cmp::Ordering;

/// Unsigned 256-bit integer: eight 32-bit limbs, least significant first,
/// because the ESP32 multiplies 32 x 32 bits quickly.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct U256(pub(crate) [u32; 8]);

impl U256 {
    pub const ZERO: U256 = U256([0; 8]);

    pub const fn from_le_bytes(b: &[u8; 32]) -> U256 {
        let mut w = [0u32; 8];
        let mut i = 0;
        while i < 8 {
            w[i] = u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
            i += 1;
        }
        U256(w)
    }

    pub const fn from_be_bytes(b: &[u8; 32]) -> U256 {
        let mut le = [0u8; 32];
        let mut i = 0;
        while i < 32 {
            le[i] = b[31 - i];
            i += 1;
        }
        U256::from_le_bytes(&le)
    }

    pub fn to_le_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (dst, w) in out.chunks_exact_mut(4).zip(self.0) {
            dst.copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    /// `self < other`, usable in `const`.
    pub const fn lt(&self, other: &U256) -> bool {
        let mut i = 8;
        while i > 0 {
            i -= 1;
            if self.0[i] != other.0[i] {
                return self.0[i] < other.0[i];
            }
        }
        false
    }

    pub const fn is_zero(&self) -> bool {
        let mut i = 0;
        while i < 8 {
            if self.0[i] != 0 {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Sum modulo 2^256.
    pub const fn wrapping_add(&self, other: &U256) -> U256 {
        let mut out = [0u32; 8];
        let mut carry = 0u64;
        let mut i = 0;
        while i < 8 {
            let s = self.0[i] as u64 + other.0[i] as u64 + carry;
            out[i] = s as u32;
            carry = s >> 32;
            i += 1;
        }
        U256(out)
    }

    /// Difference modulo 2^256.
    pub const fn wrapping_sub(&self, other: &U256) -> U256 {
        let mut out = [0u32; 8];
        let mut borrow = 0u64;
        let mut i = 0;
        while i < 8 {
            let d = (self.0[i] as u64)
                .wrapping_sub(other.0[i] as u64)
                .wrapping_sub(borrow);
            out[i] = d as u32;
            borrow = (d >> 32) & 1;
            i += 1;
        }
        U256(out)
    }

    /// `self * m / d` with a 288-bit intermediate; `None` if the result does not fit.
    pub fn mul_div(&self, m: u32, d: u32) -> Option<U256> {
        let mut wide = [0u32; 9];
        let mut carry = 0u64;
        for (dst, w) in wide.iter_mut().zip(self.0) {
            let p = w as u64 * m as u64 + carry;
            *dst = p as u32;
            carry = p >> 32;
        }
        wide[8] = carry as u32;

        let mut rem = 0u64;
        for w in wide.iter_mut().rev() {
            let cur = (rem << 32) | *w as u64;
            *w = (cur / d as u64) as u32;
            rem = cur % d as u64;
        }
        if wide[8] != 0 {
            return None;
        }
        let mut out = [0u32; 8];
        out.copy_from_slice(&wide[..8]);
        Some(U256(out))
    }

    /// Bitwise division. Slow, but only needed when the difficulty changes.
    const fn div(&self, d: &U256) -> U256 {
        let mut quot = [0u32; 8];
        let mut rem = U256::ZERO;
        let mut bit = 256;
        while bit > 0 {
            bit -= 1;
            let overflow = rem.0[7] >> 31 == 1;
            rem = rem.wrapping_add(&rem);
            rem.0[0] |= (self.0[bit / 32] >> (bit % 32)) & 1;
            if overflow || !rem.lt(d) {
                rem = rem.wrapping_sub(d);
                quot[bit / 32] |= 1 << (bit % 32);
            }
        }
        U256(quot)
    }

    /// Expected number of hashes needed to meet a target: 2^256 / (target + 1).
    pub const fn work_from_target(target: &U256) -> U256 {
        let one = U256([1, 0, 0, 0, 0, 0, 0, 0]);
        let mut not = [0u32; 8];
        let mut i = 0;
        while i < 8 {
            not[i] = !target.0[i];
            i += 1;
        }
        U256(not).div(&target.wrapping_add(&one)).wrapping_add(&one)
    }

    /// Expands a `bits` field. `None` for zero, negative and overflowing values.
    pub const fn from_compact(bits: u32) -> Option<U256> {
        let size = (bits >> 24) as usize;
        let mantissa = bits & 0x007f_ffff;
        if mantissa == 0 || bits & 0x0080_0000 != 0 {
            return None;
        }
        let mut le = [0u8; 32];
        let mut i = 0;
        while i < 3 {
            let byte = (mantissa >> (8 * i)) as u8;
            // Mantissa byte i has weight 256^(size - 3 + i).
            if size + i >= 3 {
                let pos = size + i - 3;
                if pos < 32 {
                    le[pos] = byte;
                } else if byte != 0 {
                    return None;
                }
            }
            i += 1;
        }
        let v = U256::from_le_bytes(&le);
        if v.is_zero() {
            None
        } else {
            Some(v)
        }
    }

    /// Packs the number into `bits` form, rounding down like Bitcoin Core.
    pub fn to_compact(&self) -> u32 {
        let le = self.to_le_bytes();
        let mut size = 32;
        while size > 0 && le[size - 1] == 0 {
            size -= 1;
        }
        let at = |i: usize| if i < size { le[size - 1 - i] as u32 } else { 0 };
        let mut mantissa = (at(0) << 16) | (at(1) << 8) | at(2);
        if mantissa & 0x0080_0000 != 0 {
            mantissa >>= 8;
            size += 1;
        }
        ((size as u32) << 24) | mantissa
    }
}

impl Ord for U256 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.iter().rev().cmp(other.0.iter().rev())
    }
}

impl PartialOrd for U256 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl core::fmt::LowerHex for U256 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for w in self.0.iter().rev() {
            write!(f, "{w:08x}")?;
        }
        Ok(())
    }
}
