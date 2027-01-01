//! Measures how fast this board downloads and checks compact block filters.
//! `FILTERS=1 cargo run --release` runs it instead of the normal program.
use crate::screen::State;
use crate::{status, Sync, SYNC};
use esp_idf_svc::sys::{
    esp_get_free_heap_size, esp_get_minimum_free_heap_size, esp_random, uxTaskGetStackHighWaterMark,
};
use headers_core::{
    is_public, BlockHash, Connection, Event, FilterScanner, MAINNET, MAINNET_CHECKPOINT,
    MAINNET_FILTER_SEEDS, MAINNET_SEEDS, MAX_FILTERS,
};
use log::{info, warn};
use std::error::Error;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::sync::PoisonError;
use std::time::Instant;

pub const ENABLED: bool = option_env!("FILTERS").is_some();
/// Nodes to measure.
const NODES: usize = 3;
/// Ordinary nodes to ask for nodes with filters.
const HELPERS: usize = 4;
/// Size of the imagined wallet.
const SCRIPTS: u32 = 1000;

pub fn run() {
    let mut sync = SYNC.lock().unwrap_or_else(PoisonError::into_inner);
    status::set_state(State::Syncing);
    let mut addresses = from_dns(&MAINNET_FILTER_SEEDS);
    info!("DNS knows {} nodes with filters", addresses.len());
    for helper in from_dns(&MAINNET_SEEDS).into_iter().take(HELPERS) {
        match ask(helper, &mut sync) {
            Ok(found) => {
                info!("{helper} knows {} nodes with filters", found.len());
                addresses.extend(found);
            }
            Err(e) => warn!("{helper}: {e}"),
        }
    }
    addresses.sort_unstable();
    addresses.dedup();
    // Otherwise the same ones would be measured every time.
    if !addresses.is_empty() {
        let middle = random() as usize % addresses.len();
        addresses.rotate_left(middle);
    }
    info!("{} different nodes with filters", addresses.len());

    let (mut tried, mut done) = (0, 0);
    for address in addresses {
        if done == NODES {
            break;
        }
        tried += 1;
        match measure(address, &mut sync) {
            Ok(()) => done += 1,
            Err(e) => warn!("{address}: {e}"),
        }
    }
    info!("Done: {done} of {tried} nodes worked. Flash the board without FILTERS to go back.");
    status::set_state(State::Live);
}

fn from_dns(seeds: &[&str]) -> Vec<Ipv4Addr> {
    let mut all = Vec::new();
    for &seed in seeds {
        match (seed, MAINNET.port).to_socket_addrs() {
            Ok(found) => all.extend(found.filter_map(|a| match a.ip() {
                IpAddr::V4(ip) if is_public(ip.into()) => Some(ip),
                _ => None,
            })),
            Err(e) => warn!("{seed}: {e}"),
        }
    }
    all
}

fn random() -> u32 {
    // SAFETY: only reads the hardware generator, which is random while Wi-Fi is on.
    unsafe { esp_random() }
}

fn open(address: Ipv4Addr, sync: &mut Sync) -> Result<Connection, Box<dyn Error>> {
    let nonce = (random() as u64) << 32 | random() as u64;
    let address = (address, MAINNET.port).into();
    let mut connection = Connection::open_for_filters(address, &MAINNET, nonce)?;
    while connection.next_event(sync)? != Event::Connected {}
    Ok(connection)
}

/// Asks an ordinary node for nodes with filters.
fn ask(address: Ipv4Addr, sync: &mut Sync) -> Result<Vec<Ipv4Addr>, Box<dyn Error>> {
    let mut connection = open(address, sync)?;
    connection.request_addresses();
    while connection.next_event(sync)? != Event::Addresses {}
    Ok(connection.addresses().to_vec())
}

fn measure(address: Ipv4Addr, sync: &mut Sync) -> Result<(), Box<dyn Error>> {
    let mut connection = open(address, sync)?;
    if !connection.serves_filters() {
        return Err("does not serve filters".into());
    }
    info!("{address}: downloading {MAX_FILTERS} filters");
    let scripts: Vec<[u8; 22]> = (0..SCRIPTS).map(made_up_script).collect();
    let mut scanner = FilterScanner::new(vec![0; scripts.len()]);
    let (mut bytes, mut matches, mut last) = (0u64, 0, BlockHash::ZERO);
    let (mut received, mut slowest, mut previous) = (0, 0.0f32, Instant::now());
    let end = MAINNET_CHECKPOINT;
    let (started, busy) = (Instant::now(), connection.busy());
    connection.scan_filters(
        end.height,
        end.hash,
        MAX_FILTERS,
        &scripts,
        &mut scanner,
        sync,
        |f| {
            bytes += f.len as u64;
            matches += f.matched as u32;
            last = f.block;
            received += 1;
            slowest = slowest.max(previous.elapsed().as_secs_f32());
            previous = Instant::now();
            if received % 250 == 0 {
                info!("{received} filters, {} KB", bytes / 1000);
            }
        },
    )?;
    if last != end.hash {
        return Err("sent filters of other blocks".into());
    }
    let time = started.elapsed().as_secs_f32();
    let busy = (connection.busy() - busy).as_secs_f32();
    info!(
        "RESULT {address}: {bytes} bytes in {time:.1} s = {:.2} Mbit/s, computing {busy:.1} s, \
         {:.1} ms per filter, longest wait {slowest:.1} s, {matches} false matches",
        bytes as f32 * 8e-6 / time,
        busy * 1e3 / MAX_FILTERS as f32,
    );
    // SAFETY: these functions only read counters; null means the current task.
    let (free, lowest, stack) = unsafe {
        (
            esp_get_free_heap_size(),
            esp_get_minimum_free_heap_size(),
            uxTaskGetStackHighWaterMark(std::ptr::null_mut()),
        )
    };
    info!("RESULT free RAM {free}, lowest {lowest}, stack left {stack} bytes");
    Ok(())
}

/// Looks like a payment to a SegWit address.
fn made_up_script(i: u32) -> [u8; 22] {
    let mut script = [0; 22];
    script[1] = 20;
    script[2..6].copy_from_slice(&i.to_le_bytes());
    script
}
