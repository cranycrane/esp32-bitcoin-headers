//! Streaming Bitcoin header verification in constant memory.
//!
//! * [`HeadersParser`] reassembles headers from arbitrarily split `headers` payloads.
//! * [`Chain`] holds the state of one chain and verifies each new header.
//! * [`Syncer`] combines the two and handles forks and reorganizations.
//! * [`Peer`] speaks the Bitcoin P2P protocol over any byte stream.
//!
//! * [`Connection`] runs a peer over a TCP socket (feature `std`).
//!
//! Without the `std` feature, the crate is `no_std`, never allocates and does no
//! I/O. It uses no `unsafe`.
#![no_std]
#![forbid(unsafe_code)]

mod addresses;
mod chain;
#[cfg(feature = "std")]
mod connection;
mod hash;
mod header;
mod params;
mod parser;
#[cfg(feature = "p2p")]
mod peer;
mod snapshot;
mod sync;
mod u256;

pub use addresses::{is_public, same_network, AddressBook, MAINNET_FIXED_NODES};
pub use chain::{Chain, Checkpoint, HeaderError, LOCATOR_MAX};
#[cfg(feature = "std")]
pub use connection::{unix_time, Connection, ConnectionError, MAINNET_SEEDS};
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
pub use peer::{Event, Peer, PeerError};
pub use snapshot::SnapshotError;
pub use sync::{Reorg, Summary, SyncError, Syncer};
pub use u256::U256;
