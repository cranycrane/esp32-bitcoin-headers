//! Streaming Bitcoin header verification in constant memory.
//!
//! * [`HeadersParser`] reassembles headers from arbitrarily split `headers` payloads.
//! * [`Chain`] holds the state of one chain and verifies each new header.
//! * [`Syncer`] combines the two and handles forks and reorganizations.
//! * [`Peer`] speaks the Bitcoin P2P protocol over any byte stream.
//!
//! * [`FilterScanner`] finds blocks that concern given scripts (BIP 158).
//! * [`Connection`] runs a peer over a TCP socket (feature `std`).
//! * [`broadcast`] sends a signed transaction and waits until it spreads (feature `std`).
//!
//! Without the `std` feature, the crate is `no_std`, never allocates and does no
//! I/O. It uses no `unsafe`.
#![no_std]
#![forbid(unsafe_code)]

mod addresses;
#[cfg(feature = "std")]
mod broadcast;
mod chain;
#[cfg(feature = "std")]
mod connection;
#[cfg(feature = "p2p")]
mod filter;
mod hash;
mod header;
mod params;
mod parser;
#[cfg(feature = "p2p")]
mod peer;
mod snapshot;
mod sync;
#[cfg(feature = "p2p")]
mod transaction;
mod u256;

pub use addresses::{is_public, same_network, AddressBook, MAINNET_FIXED_NODES};
#[cfg(feature = "std")]
pub use broadcast::{broadcast, Progress};
pub use chain::{Chain, Checkpoint, HeaderError, LOCATOR_MAX};
#[cfg(feature = "std")]
pub use connection::{unix_time, Connection, ConnectionError, MAINNET_FILTER_SEEDS, MAINNET_SEEDS};
#[cfg(feature = "p2p")]
pub use filter::{Filter, FilterError, FilterScanner};
#[cfg(feature = "soft-sha")]
pub use hash::SoftSha;
pub use hash::{BlockHash, Sha256d};
pub use header::{Header, HEADER_LEN};
pub use params::{
    Params, MAINNET, MAINNET_CHECKPOINT, MAINNET_GENESIS, REGTEST, REGTEST_GENESIS,
    RETARGET_INTERVAL,
};
pub use parser::{HeadersParser, ParseError, MAX_HEADERS};
#[cfg(feature = "p2p")]
pub use peer::{Event, Peer, PeerError, MAX_FILTERS};
pub use snapshot::SnapshotError;
pub use sync::{Reorg, Summary, SyncError, Syncer};
#[cfg(feature = "p2p")]
pub use transaction::{Output, Transaction, TransactionError, Txid};
pub use u256::U256;
