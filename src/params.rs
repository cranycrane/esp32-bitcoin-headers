use crate::{chain::Checkpoint, hash::BlockHash, u256::U256};

/// Počet bloků mezi změnami obtížnosti.
pub const RETARGET_INTERVAL: u32 = 2016;

/// Pravidla sítě. Testnet tu není schválně: má výjimky z obtížnosti, které crate neumí.
#[derive(Debug)]
pub struct Params {
    /// Nejsnazší povolený cíl ve formátu `bits`.
    pub pow_limit_bits: u32,
    /// Cílová délka jednoho období v sekundách.
    pub target_timespan: u32,
    /// Od těchto výšek musí být verze bloku aspoň 2, 3 a 4 (BIP 34, 66, 65).
    pub min_version_heights: [u32; 3],
}

pub const MAINNET: Params = Params {
    pow_limit_bits: 0x1d00_ffff,
    target_timespan: 14 * 24 * 60 * 60,
    min_version_heights: [227_931, 363_725, 388_381],
};

pub const MAINNET_GENESIS: Checkpoint = Checkpoint {
    height: 0,
    hash: BlockHash::from_hex("000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f"),
    time: 1_231_006_505,
    bits: 0x1d00_ffff,
    chain_work: U256([0x0001_0001, 1, 0, 0, 0, 0, 0, 0]),
};

/// Rychlý start (listopad 2025). `tests/mainnet.rs` a příklad `verify_file` hlídají hodnoty.
pub const MAINNET_CHECKPOINT: Checkpoint = Checkpoint {
    height: 925_344,
    hash: BlockHash::from_hex("000000000000000000019da7efa2859c82bea00c18a6557845c967386f9de72c"),
    time: 1_764_206_208,
    bits: 0x1701_e2a0,
    chain_work: U256([0x2498_36fc, 0x3c5d_562d, 0xf8aa_2713, 0, 0, 0, 0, 0]),
};
