//! Sends a signed transaction straight to the Bitcoin network, without any
//! server, and waits until other nodes pass it on.
//!
//! ```sh
//! cargo run --release --example send -- [OPTIONS] HEX [HOST:PORT ...]
//! ```
//!
//! * `HEX`: the signed transaction, or `-` to read it from the standard input
//! * `--check`: only print what the transaction does
//! * `--nodes N`: how many nodes to connect to, 4 by default
//! * `--regtest`: use a local Bitcoin Core test network
mod common;

use headers_core::*;
use std::{
    collections::hash_map::RandomState,
    env,
    hash::BuildHasher,
    io::{self, Read},
    net::ToSocketAddrs,
    process::ExitCode,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "usage: send [--check] [--nodes N] [--regtest] HEX|- [HOST:PORT ...]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let (mut params, mut check, mut nodes) = (&MAINNET, false, 4);
    let (mut hex, mut addresses) = (None, Vec::new());
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--check" => check = true,
            "--regtest" => params = &REGTEST,
            "--nodes" => nodes = args.next().ok_or(USAGE)?.parse::<usize>()?.max(1),
            _ if a.starts_with("--") => return Err(USAGE.into()),
            _ if hex.is_none() => hex = Some(a),
            _ => addresses.extend(
                a.to_socket_addrs()
                    .map_err(|e| format!("{a:?} is not HOST:PORT: {e}"))?,
            ),
        }
    }
    let mut hex = hex.ok_or(USAGE)?;
    if hex == "-" {
        hex.clear();
        io::stdin().read_to_string(&mut hex)?;
    }
    let bytes = decode(hex.trim()).ok_or("the transaction is not in hexadecimal")?;
    let transaction = Transaction::parse(&bytes)?;

    println!("transaction {}", transaction.txid());
    for (i, output) in transaction.outputs().enumerate() {
        let (whole, rest) = (output.satoshis / 100_000_000, output.satoshis % 100_000_000);
        println!("output {i}    {whole}.{rest:08} BTC");
    }
    if check {
        return Ok(());
    }

    if addresses.is_empty() {
        if !std::ptr::eq(params, &MAINNET) {
            return Err("regtest needs an address, for example 127.0.0.1:18444".into());
        }
        addresses = common::from_dns();
    }
    // Headers are not needed here, so the starting point does not matter.
    let mut sync: Syncer<SoftSha> = Syncer::new(SoftSha, params, &MAINNET_CHECKPOINT);
    // The standard library has no random numbers, but seeds its hash maps with them.
    let random = RandomState::new().hash_one(0);
    println!("\nconnecting to {nodes} nodes");
    let mut sent = 0;
    let result = broadcast(
        &transaction,
        params,
        addresses,
        nodes,
        random,
        &mut sync,
        |p| {
            if p.sent > sent {
                sent = p.sent;
                println!("sent to {sent} of {} nodes", p.nodes);
            } else if let Some(address) = p.seen_by {
                println!("{address} has it from the network");
            } else {
                println!("connected to {}", p.nodes);
            }
        },
    );

    match result {
        Progress {
            seen_by: Some(_), ..
        } => {
            println!("\nThe transaction is spreading. Now it waits for a miner.");
            Ok(())
        }
        Progress { nodes: 0, .. } => Err("no node could be used; is the port blocked?".into()),
        Progress { sent: 0, .. } => Err(
            "no node wanted the transaction: they already have it, or they rejected it recently"
                .into(),
        ),
        Progress { nodes: 1, .. } => {
            Err("sent, but there was no other node to confirm that it spreads".into())
        }
        _ => Err(
            "sent, but no other node announced it; it was probably rejected (coins already spent, \
                  fee too low or wrong signature)"
                .into(),
        ),
    }
}

fn decode(hex: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let pairs = hex.as_bytes().chunks(2);
    pairs
        .map(|p| Some(digit(p[0])? << 4 | digit(*p.get(1)?)?))
        .collect()
}
