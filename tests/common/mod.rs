#![allow(dead_code)]
use headers_core::*;

/// Zabalí hlavičky do obsahu zprávy `headers`.
pub fn message(headers: &[[u8; 80]]) -> Vec<u8> {
    let n = headers.len() as u16;
    let mut m = if n < 0xfd { vec![n as u8] } else { [&[0xfd][..], &n.to_le_bytes()].concat() };
    for h in headers {
        m.extend(h);
        m.push(0);
    }
    m
}

pub fn split(raw: &[u8]) -> Vec<[u8; 80]> {
    assert_eq!(raw.len() % 80, 0);
    raw.chunks_exact(80).map(|c| c.try_into().unwrap()).collect()
}

pub fn send<const N: usize>(
    sync: &mut Syncer<SoftSha, N>,
    headers: &[[u8; 80]],
    chunk: usize,
    now: Option<u32>,
) -> Result<Summary, SyncError> {
    sync.begin();
    for part in message(headers).chunks(chunk) {
        sync.feed(part, now)?;
    }
    sync.finish()
}

pub fn hash(h: &[u8; 80]) -> BlockHash {
    BlockHash(SoftSha.sha256d(h))
}
