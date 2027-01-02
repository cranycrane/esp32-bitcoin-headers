//! Shared by the examples.
use headers_core::{is_public, MAINNET_SEEDS};
use std::net::{SocketAddr, ToSocketAddrs};

/// Asks the DNS seeds for mainnet nodes.
pub fn from_dns() -> Vec<SocketAddr> {
    let mut lists: Vec<Vec<SocketAddr>> = Vec::new();
    for seed in MAINNET_SEEDS {
        match (seed, 8333).to_socket_addrs() {
            Ok(found) => lists.push(found.collect()),
            Err(e) => println!("{seed}: {e}"),
        }
    }
    // Take turns between seeds, so that no single one picks all our peers.
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut all: Vec<SocketAddr> = Vec::new();
    for i in 0..longest {
        for a in lists.iter().filter_map(|l| l.get(i)) {
            if is_public(a.ip()) && !all.contains(a) {
                all.push(*a);
            }
        }
    }
    all.truncate(40);
    all
}
