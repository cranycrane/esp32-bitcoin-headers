//! Measures how fast this board downloads and checks compact block filters.
//! `FILTERS=1 cargo run --release` runs it instead of the normal program.
use crate::screen::State;
use crate::{status, Sync, SYNC};
use esp_idf_svc::ping::{self, EspPing, Reply};
use esp_idf_svc::sys::{
    esp_get_free_heap_size, esp_get_minimum_free_heap_size, esp_random,
    uxTaskGetStackHighWaterMark, EspError,
};
use headers_core::{
    is_public, BlockHash, Connection, Event, FilterScanner, MAINNET, MAINNET_CHECKPOINT,
    MAINNET_FILTER_SEEDS, MAINNET_SEEDS,
};
use log::{info, warn};
use sha2::{Digest, Sha256};
use std::error::Error;
use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

pub const ENABLED: bool = option_env!("FILTERS").is_some();
/// Nodes to download from at once.
const NODES: usize = 3;
/// Ordinary nodes to ask for nodes with filters.
const HELPERS: usize = 5;
/// Filters from each node, about 3 MB.
const COUNT: u32 = 150;
/// A node that is slower to answer is too far away.
const LATENCY_MAX: Duration = Duration::from_millis(800);
/// Size of the imagined wallet.
const SCRIPTS: u32 = 1000;

pub fn run(router: Ipv4Addr) {
    if let Err(e) = measure_wifi(router) {
        warn!("Ping failed: {e}");
    }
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
    info!("{} different nodes with filters", addresses.len());
    measure_hashing();

    // A node sends at most one TCP window per round trip, so near ones are faster.
    let mut near: Vec<_> = addresses
        .into_iter()
        .filter_map(|a| Some((latency(a)?, a)))
        .collect();
    near.sort_unstable();
    info!("{} of them answer", near.len());
    let mut good = Vec::new();
    for (latency, address) in near {
        if good.len() == NODES {
            break;
        }
        info!("{address}: latency {} ms", latency.as_millis());
        match measure(&[address], &mut sync) {
            Ok(()) => good.push(address),
            Err(e) => warn!("{address}: {e}"),
        }
    }
    if good.len() > 1 {
        if let Err(e) = measure(&good, &mut sync) {
            warn!("All at once: {e}");
        }
    }
    info!("Done. Flash the board without FILTERS to go back.");
    status::set_state(State::Live);
}

/// Large pings to the router show how many packets Wi-Fi alone loses.
fn measure_wifi(router: Ipv4Addr) -> Result<(), EspError> {
    let pings = ping::Configuration {
        count: 200,
        interval: Duration::from_millis(50),
        timeout: Duration::from_millis(500),
        data_size: 1400,
        ..Default::default()
    };
    let mut slowest = Duration::ZERO;
    let result = EspPing::default().ping_details(router, &pings, |_, reply| {
        if let Reply::Success(info) = reply {
            slowest = slowest.max(info.elapsed_time);
        }
    })?;
    info!(
        "RESULT Wi-Fi: {} of {} packets lost on the way to the router and back, slowest {} ms",
        result.transmitted - result.received,
        result.transmitted,
        slowest.as_millis()
    );
    Ok(())
}

/// Time of one round trip, or `None` if the node does not answer.
fn latency(address: Ipv4Addr) -> Option<Duration> {
    let started = Instant::now();
    TcpStream::connect_timeout(&(address, MAINNET.port).into(), LATENCY_MAX).ok()?;
    Some(started.elapsed())
}

/// Each filter is hashed twice: for the checksum of the message and for its own hash.
fn measure_hashing() {
    let data = vec![7u8; 16 * 1024];
    let started = Instant::now();
    black_box(Sha256::digest(black_box(&data)));
    let software = started.elapsed().as_micros();
    let started = Instant::now();
    black_box(crate::hardware_sha256(black_box(&data)));
    let hardware = started.elapsed().as_micros();
    info!("RESULT SHA-256 of 16 KB: software {software} us, hardware {hardware} us");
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

struct Download {
    address: Ipv4Addr,
    connection: Connection,
    scanner: FilterScanner<Vec<u64>>,
    received: u32,
    last: BlockHash,
}

/// Downloads the same filters from all the nodes at once.
fn measure(addresses: &[Ipv4Addr], sync: &mut Sync) -> Result<(), Box<dyn Error>> {
    let scripts: Vec<[u8; 22]> = (0..SCRIPTS).map(made_up_script).collect();
    let end = MAINNET_CHECKPOINT;
    let mut downloads = Vec::new();
    for &address in addresses {
        let mut connection = open(address, sync)?;
        if !connection.serves_filters() {
            return Err("does not serve filters".into());
        }
        connection.request_filters(end.height, end.hash, COUNT);
        connection.send(sync)?;
        downloads.push(Download {
            address,
            connection,
            scanner: FilterScanner::new(vec![0; scripts.len()]),
            received: 0,
            last: BlockHash::ZERO,
        });
    }

    let (mut bytes, mut matches, mut scanning) = (0u64, 0, Duration::ZERO);
    let (started, mut busy) = (Instant::now(), Duration::ZERO);
    let mut active = downloads.len();
    while active > 0 {
        let ready = wait_for_data(&downloads)?;
        if ready.is_empty() {
            return Err("no data for too long".into());
        }
        for i in ready {
            let d = &mut downloads[i];
            let mut result = Ok(());
            let scanner = &mut d.scanner;
            let before = d.connection.busy();
            let event = d.connection.step_with(sync, &mut |data| {
                let started = Instant::now();
                if result.is_ok() {
                    result = scanner.feed(data, &scripts);
                }
                scanning += started.elapsed();
            })?;
            busy += d.connection.busy() - before;
            if event == Some(Event::Filter) {
                let filter = result.and_then(|()| d.scanner.finish());
                let filter = filter.map_err(|e| format!("bad filter: {e:?}"))?;
                d.scanner.begin();
                bytes += filter.len as u64;
                matches += filter.matched as u32;
                d.last = filter.block;
                d.received += 1;
                if d.received == COUNT {
                    info!(
                        "{}: finished after {:.1} s",
                        d.address,
                        started.elapsed().as_secs_f32()
                    );
                    active -= 1;
                }
            } else if result.is_err() {
                return Err("bad filter".into());
            }
        }
    }
    if downloads.iter().any(|d| d.last != end.hash) {
        return Err("sent filters of other blocks".into());
    }

    let time = started.elapsed().as_secs_f32();
    let filters = (COUNT as usize * downloads.len()) as f32;
    info!(
        "RESULT {addresses:?}: {bytes} bytes in {time:.1} s = {:.2} Mbit/s, {:.1} ms of computing \
         per filter, {:.1} of it scanning, {matches} false matches",
        bytes as f32 * 8e-6 / time,
        busy.as_secs_f32() * 1e3 / filters,
        scanning.as_secs_f32() * 1e3 / filters,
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

/// Indexes of the unfinished downloads that have data, empty after 20 seconds.
fn wait_for_data(downloads: &[Download]) -> Result<Vec<usize>, std::io::Error> {
    let active = || (0..downloads.len()).filter(|&i| downloads[i].received < COUNT);
    let unread: Vec<usize> = active()
        .filter(|&i| downloads[i].connection.has_unread())
        .collect();
    if !unread.is_empty() {
        return Ok(unread);
    }
    let mut sockets: Vec<_> = active()
        .map(|i| libc::pollfd {
            fd: downloads[i].connection.stream().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // SAFETY: the pointer and the length describe a live vector, and the sockets
    // stay open because `downloads` is borrowed.
    if unsafe { libc::poll(sockets.as_mut_ptr(), sockets.len() as _, 20_000) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(active()
        .zip(sockets)
        .filter(|(_, s)| s.revents != 0)
        .map(|(i, _)| i)
        .collect())
}

/// Looks like a payment to a SegWit address.
fn made_up_script(i: u32) -> [u8; 22] {
    let mut script = [0; 22];
    script[1] = 20;
    script[2..6].copy_from_slice(&i.to_le_bytes());
    script
}
