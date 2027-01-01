use crate::{chain::Checkpoint, hash::BlockHash, u256::U256};

/// Number of blocks between difficulty changes.
pub const RETARGET_INTERVAL: u32 = 2016;

/// Network rules. Testnet is missing on purpose: this crate does not implement
/// its difficulty exceptions.
#[derive(Debug)]
pub struct Params {
    /// First four bytes of every P2P message.
    pub magic: [u8; 4],
    /// Default port of nodes.
    pub port: u16,
    /// Easiest allowed target in `bits` form.
    pub pow_limit_bits: u32,
    /// Intended length of one difficulty epoch in seconds.
    pub target_timespan: u32,
    /// Difficulty never changes (regtest).
    pub no_retargeting: bool,
    /// Heights from which the block version must be at least 2, 3 and 4 (BIP 34, 66, 65).
    pub min_version_heights: [u32; 3],
}

pub const MAINNET: Params = Params {
    magic: [0xf9, 0xbe, 0xb4, 0xd9],
    port: 8333,
    pow_limit_bits: 0x1d00_ffff,
    target_timespan: 14 * 24 * 60 * 60,
    no_retargeting: false,
    min_version_heights: [227_931, 363_725, 388_381],
};

pub const MAINNET_GENESIS: Checkpoint = Checkpoint {
    height: 0,
    hash: BlockHash::from_hex("000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f"),
    time: 1_231_006_505,
    bits: 0x1d00_ffff,
    chain_work: U256([0x0001_0001, 1, 0, 0, 0, 0, 0, 0]),
};

/// Fast start (November 2025). Checked by `tests/mainnet.rs` and the `verify_file` example.
pub const MAINNET_CHECKPOINT: Checkpoint = Checkpoint {
    height: 925_344,
    hash: BlockHash::from_hex("000000000000000000019da7efa2859c82bea00c18a6557845c967386f9de72c"),
    time: 1_764_206_208,
    bits: 0x1701_e2a0,
    chain_work: U256([0x2498_36fc, 0x3c5d_562d, 0xf8aa_2713, 0, 0, 0, 0, 0]),
};

/// Local test network of Bitcoin Core, for trying the P2P layer against a real node.
pub const REGTEST: Params = Params {
    magic: [0xfa, 0xbf, 0xb5, 0xda],
    port: 18444,
    pow_limit_bits: 0x207f_ffff,
    target_timespan: 14 * 24 * 60 * 60,
    no_retargeting: true,
    min_version_heights: [1, 1, 1],
};

pub const REGTEST_GENESIS: Checkpoint = Checkpoint {
    height: 0,
    hash: BlockHash::from_hex("0f9188f13cb7b2c71f2a335e3a4fc328bf5beb436012afca590b1a11466e2206"),
    time: 1_296_688_602,
    bits: 0x207f_ffff,
    chain_work: U256([2, 0, 0, 0, 0, 0, 0, 0]),
};
