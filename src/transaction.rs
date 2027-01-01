//! Reading signed transactions: just enough to identify and send them.
use core::fmt;
use sha2::{Digest, Sha256};

/// Nodes do not relay heavier transactions.
const MAX_WEIGHT: usize = 400_000;
/// Nodes do not relay transactions smaller than this, witness excluded.
const MIN_BASE_SIZE: usize = 65;
/// 21 million bitcoins in satoshis.
const MAX_MONEY: u64 = 2_100_000_000_000_000;

/// Transaction ID in network byte order (displayed reversed, as usual).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Txid(pub [u8; 32]);

impl fmt::Display for Txid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0.iter().rev() {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Txid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TransactionError {
    /// Not a transaction, or only a part of one.
    Malformed,
    /// Some input has no signature.
    Unsigned,
    /// Nodes would not relay a transaction of this size.
    Size,
}

impl fmt::Display for TransactionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TransactionError::Malformed => "not a complete transaction",
            TransactionError::Unsigned => "the transaction is not signed",
            TransactionError::Size => "nodes do not relay transactions of this size",
        })
    }
}

impl core::error::Error for TransactionError {}

/// A signed transaction in its usual serialized form. Borrows the bytes.
///
/// Only the structure is checked. Whether the signatures are valid and the coins
/// exist can be decided only with the whole block chain.
#[derive(Clone, Copy, Debug)]
pub struct Transaction<'a> {
    bytes: &'a [u8],
    txid: Txid,
    outputs: &'a [u8],
}

/// Receiver and amount.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Output<'a> {
    pub satoshis: u64,
    pub script: &'a [u8],
}

impl<'a> Transaction<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, TransactionError> {
        Self::read(bytes).ok_or(TransactionError::Malformed)?
    }

    /// `None` means malformed.
    fn read(bytes: &'a [u8]) -> Option<Result<Self, TransactionError>> {
        let mut r = Reader(bytes);
        let version = r.take(4)?;
        // No inputs cannot happen, so a zero here announces witness data.
        let segwit = r.0.starts_with(&[0, 1]);
        if segwit {
            r.take(2)?;
        }

        let body = r.0;
        let inputs = r.count()?;
        if inputs == 0 {
            return None;
        }
        let mut in_scripts = r;
        for _ in 0..inputs {
            r.input()?;
        }
        let outputs = r.count()?;
        if outputs == 0 {
            return None;
        }
        let output_bytes = r.0;
        let mut total = 0u64;
        for _ in 0..outputs {
            total = total.checked_add(r.output()?.satoshis)?;
            if total > MAX_MONEY {
                return None;
            }
        }
        let output_bytes = &output_bytes[..output_bytes.len() - r.0.len()];
        let body = &body[..body.len() - r.0.len()];

        let mut signed = true;
        for _ in 0..inputs {
            let mut has_witness = false;
            if segwit {
                for _ in 0..r.count()? {
                    let n = r.count()?;
                    r.take(n)?;
                    has_witness = true;
                }
            }
            let has_script = !in_scripts.input()?.is_empty();
            signed &= has_witness || has_script;
        }
        let lock_time = r.take(4)?;
        if !r.0.is_empty() {
            return None;
        }

        let base = version.len() + body.len() + lock_time.len();
        if !signed {
            return Some(Err(TransactionError::Unsigned));
        }
        if base < MIN_BASE_SIZE || 3 * base + bytes.len() > MAX_WEIGHT {
            return Some(Err(TransactionError::Size));
        }
        let hash = Sha256::new()
            .chain_update(version)
            .chain_update(body)
            .chain_update(lock_time);
        let txid = Txid(Sha256::digest(hash.finalize()).into());
        Some(Ok(Transaction {
            bytes,
            txid,
            outputs: output_bytes,
        }))
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn txid(&self) -> Txid {
        self.txid
    }

    pub fn outputs(&self) -> impl Iterator<Item = Output<'a>> {
        let mut r = Reader(self.outputs);
        core::iter::from_fn(move || r.output())
    }
}

#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(part)
    }

    /// A variable-length number. Each must use its shortest form.
    fn count(&mut self) -> Option<usize> {
        let (size, min) = match self.take(1)?[0] {
            n @ 0..=0xfc => return Some(n as usize),
            0xfd => (2, 0xfd),
            0xfe => (4, 0x1_0000),
            // More than any message can hold.
            0xff => return None,
        };
        let mut n = [0; 4];
        n[..size].copy_from_slice(self.take(size)?);
        Some(u32::from_le_bytes(n) as usize).filter(|&n| n >= min)
    }

    /// Returns the signature script.
    fn input(&mut self) -> Option<&'a [u8]> {
        self.take(32 + 4)?;
        let n = self.count()?;
        let script = self.take(n)?;
        self.take(4)?;
        Some(script)
    }

    fn output(&mut self) -> Option<Output<'a>> {
        let satoshis = u64::from_le_bytes(self.take(8)?.try_into().ok()?);
        let n = self.count()?;
        Some(Output {
            satoshis,
            script: self.take(n)?,
        })
    }
}
