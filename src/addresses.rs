//! Finding nodes without DNS: addresses that nodes send to each other.
use core::net::{IpAddr, Ipv4Addr};

/// Fallback for when neither DNS nor any known node works. A sample of the list
/// that Bitcoin Core 31.4 ships for the same purpose, each from a different network.
pub const MAINNET_FIXED_NODES: [Ipv4Addr; 24] = [
    Ipv4Addr::new(23, 93, 18, 82),
    Ipv4Addr::new(24, 16, 202, 74),
    Ipv4Addr::new(40, 160, 1, 232),
    Ipv4Addr::new(44, 223, 26, 178),
    Ipv4Addr::new(64, 23, 97, 128),
    Ipv4Addr::new(68, 61, 69, 53),
    Ipv4Addr::new(79, 19, 180, 178),
    Ipv4Addr::new(84, 16, 39, 139),
    Ipv4Addr::new(86, 22, 20, 13),
    Ipv4Addr::new(87, 125, 52, 211),
    Ipv4Addr::new(90, 26, 202, 86),
    Ipv4Addr::new(93, 57, 81, 162),
    Ipv4Addr::new(104, 128, 64, 58),
    Ipv4Addr::new(107, 5, 153, 70),
    Ipv4Addr::new(108, 3, 147, 53),
    Ipv4Addr::new(134, 65, 193, 149),
    Ipv4Addr::new(147, 91, 80, 50),
    Ipv4Addr::new(158, 160, 127, 230),
    Ipv4Addr::new(167, 253, 34, 251),
    Ipv4Addr::new(169, 155, 170, 211),
    Ipv4Addr::new(177, 140, 143, 71),
    Ipv4Addr::new(183, 88, 223, 208),
    Ipv4Addr::new(201, 0, 21, 163),
    Ipv4Addr::new(220, 88, 50, 234),
];

/// Can this be a node on the internet? DNS filters answer queries for blocked
/// names, including DNS seeds, with a private or unspecified address.
pub fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(a) => {
            let [first, second, ..] = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_documentation()
                || first == 0
                || first >= 224 // multicast, reserved and broadcast
                || (first == 100 && second & 0xc0 == 64)) // shared by a provider's customers
        }
        IpAddr::V6(a) => {
            // fc00::/7 is private, fe80::/10 link-local.
            let first = a.segments()[0];
            !(a.is_loopback()
                || a.is_unspecified()
                || first & 0xfe00 == 0xfc00
                || first & 0xffc0 == 0xfe80)
        }
    }
}

/// Do the addresses share the first 16 bits? Those are easy for one operator to
/// get, while many different networks are not.
pub fn same_network(a: Ipv4Addr, b: Ipv4Addr) -> bool {
    a.octets()[..2] == b.octets()[..2]
}

/// A small random choice from what one peer sent, however much that was. Limits
/// how many addresses a single peer can give us.
#[cfg(feature = "p2p")]
#[derive(Clone)]
pub(crate) struct Sample {
    chosen: [Ipv4Addr; Self::SIZE],
    len: usize,
    seen: u32,
    random: u64,
}

#[cfg(feature = "p2p")]
impl Sample {
    const SIZE: usize = 8;

    pub fn new(seed: u64) -> Sample {
        Sample {
            chosen: [Ipv4Addr::UNSPECIFIED; Self::SIZE],
            len: 0,
            seen: 0,
            random: seed | 1,
        }
    }

    pub fn as_slice(&self) -> &[Ipv4Addr] {
        &self.chosen[..self.len]
    }

    /// Reservoir sampling: every address has the same chance to stay.
    pub fn add(&mut self, address: Ipv4Addr) {
        if self.as_slice().iter().any(|&a| same_network(a, address)) {
            return;
        }
        self.seen += 1;
        if self.len < Self::SIZE {
            self.chosen[self.len] = address;
            self.len += 1;
            return;
        }
        // xorshift64; the seed is random and the result decides nothing secret.
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        let i = (self.random >> 32) as u32 % self.seen;
        if let Some(slot) = self.chosen.get_mut(i as usize) {
            *slot = address;
        }
    }
}

/// Addresses to try later, at most one from each network.
#[derive(Clone)]
pub struct AddressBook<const N: usize = 64> {
    entries: [Ipv4Addr; N],
    len: usize,
}

impl<const N: usize> Default for AddressBook<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> AddressBook<N> {
    pub const fn new() -> Self {
        AddressBook {
            entries: [Ipv4Addr::UNSPECIFIED; N],
            len: 0,
        }
    }

    pub fn as_slice(&self) -> &[Ipv4Addr] {
        &self.entries[..self.len]
    }

    /// Adds an address. A full book drops a random one; `random` chooses which.
    /// Returns false if it is not public or its network is already present.
    pub fn insert(&mut self, address: Ipv4Addr, random: u32) -> bool {
        if !is_public(address.into()) || self.as_slice().iter().any(|&a| same_network(a, address)) {
            return false;
        }
        if self.len < N {
            self.entries[self.len] = address;
            self.len += 1;
        } else if let Some(slot) = self.entries.get_mut(random as usize % N.max(1)) {
            *slot = address;
        }
        true
    }

    pub fn remove(&mut self, address: Ipv4Addr) {
        if let Some(i) = self.as_slice().iter().position(|&a| a == address) {
            self.len -= 1;
            self.entries[i] = self.entries[self.len];
        }
    }
}
