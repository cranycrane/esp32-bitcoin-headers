//! Proudové ověřování bitcoinových hlaviček v konstantní paměti.
//!
//! * [`HeadersParser`] skládá hlavičky z libovolně nasekaných kousků zprávy `headers`.
//! * [`Chain`] drží stav jednoho řetězce a ověřuje každou další hlavičku.
//! * [`Syncer`] spojuje obojí a řeší větvení a reorganizace.
//!
//! Crate nealokuje, nepoužívá `unsafe` a nic neví o síti ani o flash.
#![no_std]
#![forbid(unsafe_code)]

mod chain;
mod hash;
mod header;
mod params;
mod parser;
mod snapshot;
mod sync;
mod u256;

pub use chain::{Chain, Checkpoint, HeaderError};
#[cfg(feature = "soft-sha")]
pub use hash::SoftSha;
pub use hash::{BlockHash, Sha256d};
pub use header::{Header, HEADER_LEN};
pub use params::{Params, MAINNET, MAINNET_CHECKPOINT, MAINNET_GENESIS, RETARGET_INTERVAL};
pub use parser::{HeadersParser, ParseError, MAX_HEADERS};
pub use snapshot::SnapshotError;
pub use sync::{Reorg, Summary, SyncError, Syncer};
pub use u256::U256;
