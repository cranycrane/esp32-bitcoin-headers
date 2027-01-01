use crate::header::{Header, HEADER_LEN};

/// Most headers in one message, as set by the protocol.
pub const MAX_HEADERS: u16 = 2000;
/// A header and its transaction count, which is always zero in this message.
const ITEM_LEN: usize = HEADER_LEN + 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParseError {
    /// The header count is above 2000 or badly encoded.
    BadCount,
    /// The transaction count after a header is not zero.
    BadTxCount,
    /// The message has extra bytes.
    TrailingData,
    /// The message ended early.
    Truncated,
}

/// Reassembles headers from chunks of a `headers` payload (without the 24-byte envelope).
///
/// A header that lies whole in a chunk is passed on by reference. Only headers
/// split by a chunk boundary are copied.
#[derive(Clone)]
pub struct HeadersParser {
    buf: [u8; ITEM_LEN],
    fill: usize,
    /// Headers left to read; `None` until the count is known.
    left: Option<u16>,
}

impl Default for HeadersParser {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadersParser {
    pub const fn new() -> Self {
        HeadersParser {
            buf: [0; ITEM_LEN],
            fill: 0,
            left: None,
        }
    }

    /// Processes the next chunk and calls `each` for every complete header.
    pub fn feed<E: From<ParseError>>(
        &mut self,
        mut data: &[u8],
        mut each: impl FnMut(Header<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        while !data.is_empty() {
            let Some(left) = self.left else {
                self.buf[self.fill] = data[0];
                self.fill += 1;
                data = &data[1..];
                self.left = self.count()?;
                if self.left.is_some() {
                    self.fill = 0;
                }
                continue;
            };
            if left == 0 {
                return Err(ParseError::TrailingData.into());
            }

            if self.fill == 0 {
                if let Some((item, rest)) = data.split_first_chunk::<ITEM_LEN>() {
                    data = rest;
                    self.left = Some(left - 1);
                    emit(item, &mut each)?;
                    continue;
                }
            }
            let n = data.len().min(ITEM_LEN - self.fill);
            self.buf[self.fill..self.fill + n].copy_from_slice(&data[..n]);
            self.fill += n;
            data = &data[n..];
            if self.fill == ITEM_LEN {
                self.fill = 0;
                self.left = Some(left - 1);
                emit(&self.buf, &mut each)?;
            }
        }
        Ok(())
    }

    /// Checks that the whole message has arrived.
    pub fn finish(&self) -> Result<(), ParseError> {
        match self.left {
            Some(0) => Ok(()),
            _ => Err(ParseError::Truncated),
        }
    }

    fn count(&self) -> Result<Option<u16>, ParseError> {
        let n = match (self.buf[0], self.fill) {
            (0xfe.., _) => return Err(ParseError::BadCount),
            (0xfd, 1 | 2) => return Ok(None),
            (0xfd, _) => {
                let n = u16::from_le_bytes([self.buf[1], self.buf[2]]);
                if n < 0xfd {
                    return Err(ParseError::BadCount);
                }
                n
            }
            (n, _) => n as u16,
        };
        if n > MAX_HEADERS {
            return Err(ParseError::BadCount);
        }
        Ok(Some(n))
    }
}

fn emit<E: From<ParseError>>(
    item: &[u8; ITEM_LEN],
    each: &mut impl FnMut(Header<'_>) -> Result<(), E>,
) -> Result<(), E> {
    match item.split_first_chunk::<HEADER_LEN>() {
        Some((header, [0])) => each(Header(header)),
        _ => Err(ParseError::BadTxCount.into()),
    }
}
