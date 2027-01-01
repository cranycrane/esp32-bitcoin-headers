//! Choosing nodes: the ones that worked, the ones they told us about, DNS seeds,
//! and a fixed list for emergencies.
use crate::{sync_with, Sync};
use esp_idf_svc::sys::esp_random;
use headers_core::{
    is_public, same_network, AddressBook, Connection, MAINNET, MAINNET_FIXED_NODES, MAINNET_SEEDS,
};
use log::{info, warn};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::time::Instant;

/// How many nodes must have no better chain. A single one could hide new blocks.
pub const PEERS: usize = 3;
/// Many addresses that nodes pass around are dead, and each costs 5 seconds.
const BOOK_TRIES: usize = 8;

#[derive(Default)]
pub struct Nodes {
    /// Nodes that worked last time.
    pub good: Vec<Ipv4Addr>,
    /// Addresses learned from other nodes, mostly untested.
    pub book: AddressBook,
}

/// A connected node.
pub struct Node {
    pub address: Ipv4Addr,
    pub connection: Connection,
    /// When it last sent anything.
    pub heard: Instant,
    /// The connection is broken and waits for removal.
    pub failed: bool,
}

/// One round of connecting.
struct Attempt<'a> {
    sync: &'a mut Sync,
    connected: &'a mut Vec<Node>,
    failed: Vec<Ipv4Addr>,
}

impl Attempt<'_> {
    /// Returns false if there was no reason to try the address at all.
    fn connect(&mut self, address: Ipv4Addr) -> bool {
        // Nodes in one network may belong to one person and lie together.
        if self.failed.contains(&address)
            || self
                .connected
                .iter()
                .any(|n| same_network(n.address, address))
        {
            return false;
        }
        match sync_with((address, MAINNET.port).into(), self.sync) {
            Ok(connection) => self.connected.push(Node {
                address,
                connection,
                heard: Instant::now(),
                failed: false,
            }),
            Err(e) => {
                warn!("{address}: {e}");
                self.failed.push(address);
            }
        }
        true
    }

    /// Tries addresses from a random start until there are `wanted` nodes.
    fn connect_any(&mut self, addresses: &[Ipv4Addr], wanted: usize) {
        let start = random_index(addresses.len());
        let mut tries = 0;
        for &address in addresses[start..].iter().chain(&addresses[..start]) {
            if self.connected.len() >= wanted || tries == BOOK_TRIES {
                return;
            }
            tries += self.connect(address) as usize;
        }
    }

    /// Takes one node from each seed, so that no single seed picks all of them.
    fn connect_from_dns(&mut self) {
        let start = random_index(MAINNET_SEEDS.len());
        let mut failed_lookups = 0;
        for i in 0..MAINNET_SEEDS.len() {
            // Without DNS, each lookup takes 14 seconds.
            if self.connected.len() >= PEERS || failed_lookups == 2 {
                return;
            }
            let seed = MAINNET_SEEDS[(start + i) % MAINNET_SEEDS.len()];
            let found = match (seed, MAINNET.port).to_socket_addrs() {
                Ok(found) => found,
                Err(e) => {
                    failed_lookups += 1;
                    warn!("{seed}: {e}");
                    continue;
                }
            };
            let before = self.connected.len();
            for address in found {
                match address.ip() {
                    ip if !is_public(ip) => {
                        warn!("{seed}: blocked by a DNS filter? It gave {ip}");
                    }
                    IpAddr::V4(ip) => {
                        self.connect(ip);
                    }
                    IpAddr::V6(_) => {}
                }
                if self.connected.len() > before {
                    break;
                }
            }
        }
    }
}

impl Nodes {
    /// Syncs with new nodes until `PEERS` are connected, or until there is nothing
    /// more to try.
    ///
    /// Nodes we already know fill all places but one. The last one is for a node
    /// from DNS, because a group of liars could recommend only each other.
    pub fn connect(&mut self, sync: &mut Sync, connected: &mut Vec<Node>) {
        let before = connected.len();
        let mut attempt = Attempt {
            sync,
            connected,
            failed: Vec::new(),
        };
        attempt.connect_any(&self.good, PEERS - 1);
        attempt.connect_any(self.book.as_slice(), PEERS - 1);
        attempt.connect_from_dns();
        attempt.connect_any(self.book.as_slice(), PEERS);
        if attempt.connected.is_empty() {
            warn!("Using the built-in list of nodes");
            attempt.connect_any(&MAINNET_FIXED_NODES, PEERS);
        }

        // If nothing worked, the network is probably down and the nodes are fine.
        let Attempt {
            connected, failed, ..
        } = attempt;
        if connected.len() > before {
            for address in failed {
                self.book.remove(address);
            }
            for node in connected.iter() {
                self.book.insert(node.address, random());
            }
            self.good = connected.iter().map(|n| n.address).collect();
        }
    }

    /// Stores what a node told us about others.
    pub fn learn(&mut self, addresses: &[Ipv4Addr]) {
        let mut added = 0;
        for &address in addresses {
            added += self.book.insert(address, random()) as usize;
        }
        info!(
            "Learned {added} new nodes, {} in stock",
            self.book.as_slice().len()
        );
    }
}

fn random() -> u32 {
    // SAFETY: only reads the hardware generator, which is random while Wi-Fi is on.
    unsafe { esp_random() }
}

fn random_index(len: usize) -> usize {
    random() as usize % len.max(1)
}
