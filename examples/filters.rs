//! Measures how fast nodes send compact block filters (BIP 157) and checks the
//! filters for 1,000 made-up scripts, as a wallet would.
//!
//! ```sh
//! cargo run --release --example filters -- [--count N] [--nodes N] [HOST:PORT ...]
//! ```
//!
//! By default, it downloads 1,000 filters, about 22 MB, from each of 3 nodes.
mod common;

use headers_core::*;
use std::{
    collections::hash_map::RandomState, env, hash::BuildHasher, net::SocketAddr,
    net::ToSocketAddrs, time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SCRIPTS: u32 = 1000;

fn main() -> Result<()> {
    let (mut count, mut nodes) = (MAX_FILTERS, 3);
    let mut addresses: Vec<SocketAddr> = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        let mut number = || args.next().unwrap_or_default().parse::<u32>();
        match a.as_str() {
            "--count" => count = number()?.clamp(1, MAX_FILTERS),
            "--nodes" => nodes = number()?,
            _ => addresses.extend(a.to_socket_addrs()?),
        }
    }
    if addresses.is_empty() {
        addresses = common::from_dns(&MAINNET_FILTER_SEEDS);
        println!(
            "{} addresses of nodes with filters from DNS",
            addresses.len()
        );
        // Ordinary nodes know some too.
        addresses.extend(recommended()?);
    }

    let (mut tried, mut done) = (0, 0);
    for address in addresses {
        if done == nodes {
            break;
        }
        tried += 1;
        match measure(address, count) {
            Ok(()) => done += 1,
            Err(e) => println!("{address}: {e}"),
        }
    }
    println!("\n{done} of {tried} nodes worked");
    Ok(())
}

fn open(address: SocketAddr, sync: &mut Syncer<SoftSha>) -> Result<Connection> {
    // The standard library has no random numbers, but seeds its hash maps with them.
    let nonce = RandomState::new().hash_one(address);
    let mut connection = Connection::open_for_filters(address, &MAINNET, nonce)?;
    while connection.next_event(sync)? != Event::Connected {}
    Ok(connection)
}

/// Asks a few ordinary nodes for nodes with filters.
fn recommended() -> Result<Vec<SocketAddr>> {
    let mut sync = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    let mut found = Vec::new();
    for address in common::from_dns(&MAINNET_SEEDS).into_iter().take(6) {
        let Ok(mut connection) = open(address, &mut sync) else {
            continue;
        };
        connection.request_addresses();
        while matches!(connection.next_event(&mut sync), Ok(e) if e != Event::Addresses) {}
        found.extend(
            connection
                .addresses()
                .iter()
                .map(|&ip| SocketAddr::from((ip, MAINNET.port))),
        );
    }
    println!("{} more from other nodes", found.len());
    Ok(found)
}

fn measure(address: SocketAddr, count: u32) -> Result<()> {
    let mut sync = Syncer::new(SoftSha, &MAINNET, &MAINNET_CHECKPOINT);
    let mut connection = open(address, &mut sync)?;
    if !connection.serves_filters() {
        return Err("does not serve filters".into());
    }
    let scripts: Vec<[u8; 22]> = (0..SCRIPTS).map(made_up_script).collect();
    let mut scanner = FilterScanner::new(vec![0; scripts.len()]);
    let (mut bytes, mut matches, mut last) = (0u64, 0, BlockHash::ZERO);
    let end = MAINNET_CHECKPOINT;
    let (started, busy) = (Instant::now(), connection.busy());
    connection.scan_filters(
        end.height,
        end.hash,
        count,
        &scripts,
        &mut scanner,
        &mut sync,
        |f| {
            bytes += f.len as u64;
            matches += f.matched as u32;
            last = f.block;
        },
    )?;
    if last != end.hash {
        return Err("sent filters of other blocks".into());
    }
    let time = started.elapsed().as_secs_f64();
    println!(
        "{address}: {count} filters, {:.1} MB in {time:.1} s = {:.1} Mbit/s, {:.2} s computing, {matches} false matches",
        bytes as f64 / 1e6,
        bytes as f64 * 8e-6 / time,
        (connection.busy() - busy).as_secs_f64(),
    );
    Ok(())
}

/// Looks like a payment to a SegWit address.
fn made_up_script(i: u32) -> [u8; 22] {
    let mut script = [0; 22];
    script[1] = 20;
    script[2..6].copy_from_slice(&i.to_le_bytes());
    script
}
