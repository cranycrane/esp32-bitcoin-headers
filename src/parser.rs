use crate::header::{Header, HEADER_LEN};

/// Nejvíc hlaviček v jedné zprávě podle protokolu.
pub const MAX_HEADERS: u16 = 2000;
/// Hlavička a počet transakcí, který je v této zprávě vždy nula.
const ITEM_LEN: usize = HEADER_LEN + 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParseError {
    /// Počet hlaviček je větší než 2000 nebo špatně zakódovaný.
    BadCount,
    /// Za hlavičkou není nulový počet transakcí.
    BadTxCount,
    /// Zpráva obsahuje bajty navíc.
    TrailingData,
    /// Zpráva skončila dřív, než měla.
    Truncated,
}

/// Skládá hlavičky z kousků obsahu zprávy `headers` (bez 24bajtové obálky).
///
/// Hlavička, která leží v kousku celá, se předá přímo odkazem. Kopíruje se
/// jen ta, kterou rozdělila hranice kousku.
#[derive(Clone)]
pub struct HeadersParser {
    buf: [u8; ITEM_LEN],
    fill: usize,
    /// Kolik hlaviček zbývá; `None`, dokud není přečtený počet.
    left: Option<u16>,
}

impl Default for HeadersParser {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadersParser {
    pub const fn new() -> Self {
        HeadersParser { buf: [0; ITEM_LEN], fill: 0, left: None }
    }

    /// Zpracuje další kousek a pro každou hotovou hlavičku zavolá `each`.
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

    /// Zkontroluje, že zpráva dorazila celá.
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
