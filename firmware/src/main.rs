//! Bitcoin header client for the ESP32. Connects to Wi-Fi, verifies block
//! headers from several nodes and then waits for new blocks.

// The file may be shared with other projects and contain more than we need.
#[allow(dead_code)]
mod config;
mod store;

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::log::EspLogger;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sntp::EspSntp;
use esp_idf_svc::sys::{
    esp_get_free_heap_size, esp_get_minimum_free_heap_size, esp_random, link_patches,
    mbedtls_sha256, uxTaskGetStackHighWaterMark, EspError,
};
use esp_idf_svc::wifi::{
    AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi, PowerSaveMode,
};
use headers_core::{
    is_public, unix_time, Connection, Sha256d, SoftSha, Syncer, HEADER_LEN, MAINNET,
    MAINNET_CHECKPOINT, MAINNET_GENESIS, MAINNET_SEEDS,
};
use log::{error, info, warn};
use std::error::Error;
use std::hint::black_box;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use store::Store;

type Sync = Syncer<SoftSha>;

/// `GENESIS=1 cargo run --release` ignores the saved state and verifies the
/// whole history.
const FROM_GENESIS: bool = option_env!("GENESIS").is_some();
/// How many nodes must have no better chain. A single one could hide new blocks.
const PEERS: usize = 3;
const CLIENT_STACK: usize = 12 * 1024;
/// Nodes ping every 2 minutes, so a longer silence means a dead connection.
const WATCH_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// After this long without a new block, ask other nodes whether there is one.
const STALE_AFTER: Duration = Duration::from_secs(30 * 60);
/// Flash wears out, so do not write it after every block.
const SAVE_EVERY: Duration = Duration::from_secs(60 * 60);
const REPORT_EVERY: Duration = Duration::from_secs(5);

/// In a `static`, so that the 12 KB never pass through a stack.
static SYNC: Mutex<Sync> = Mutex::new(Syncer::new(
    SoftSha,
    &MAINNET,
    if FROM_GENESIS {
        &MAINNET_GENESIS
    } else {
        &MAINNET_CHECKPOINT
    },
));

fn main() -> Result<(), Box<dyn Error>> {
    link_patches();
    EspLogger::initialize_default();
    measure_hashing();

    let peripherals = Peripherals::take()?;
    let events = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;
    let mut store = Some(Store::open(nvs.clone())?);
    let mut wifi = BlockingWifi::wrap(
        EspWifi::new(peripherals.modem, events.clone(), Some(nvs))?,
        events,
    )?;
    wifi.set_configuration(&wifi_configuration()?)?;
    wifi.start()?;
    // Power saving would slow the download down.
    wifi.wifi_mut().set_power_save(PowerSaveMode::None)?;

    let mut sntp = None;
    loop {
        if !wifi.is_connected()? {
            info!("Connecting to Wi-Fi {}", config::WIFI_SSID);
            if let Err(e) = connect(&mut wifi) {
                warn!("Wi-Fi failed ({e}), will try again");
                // Cleans up a half-open connection; an error means there is none.
                let _ = wifi.disconnect();
                thread::sleep(Duration::from_secs(5));
                continue;
            }
            info!(
                "Connected, address {}",
                wifi.wifi().sta_netif().get_ip_info()?.ip
            );
        }
        if sntp.is_none() {
            sntp = Some(EspSntp::new_default()?);
        }
        // `take` makes sure the client starts only once.
        if let Some(store) = store.take() {
            thread::Builder::new()
                .stack_size(CLIENT_STACK)
                .spawn(move || run_client(store))?;
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn wifi_configuration() -> Result<Configuration, Box<dyn Error>> {
    let auth_method = if config::WIFI_PASSWORD.is_empty() {
        AuthMethod::None
    } else {
        AuthMethod::WPA2Personal // the weakest accepted; WPA3 works too
    };
    Ok(Configuration::Client(ClientConfiguration {
        ssid: config::WIFI_SSID
            .try_into()
            .map_err(|_| "config.rs: the Wi-Fi name is too long")?,
        password: config::WIFI_PASSWORD
            .try_into()
            .map_err(|_| "config.rs: the Wi-Fi password is too long")?,
        auth_method,
        ..Default::default()
    }))
}

fn connect(wifi: &mut BlockingWifi<EspWifi<'static>>) -> Result<(), EspError> {
    wifi.connect()?;
    wifi.wait_netif_up()
}

/// Runs forever. After an error it starts over with other nodes; the verified
/// chain stays.
fn run_client(mut store: Store) {
    let mut sync = SYNC.lock().unwrap_or_else(PoisonError::into_inner);
    if !FROM_GENESIS {
        if let Err(e) = store.load(&mut sync) {
            warn!("Cannot read the saved state: {e}");
        }
    }
    wait_for_time();
    let mut known = Vec::new();
    loop {
        if let Err(e) = follow_chain(&mut sync, &mut store, &mut known) {
            warn!("{e}, starting over");
        }
        if let Err(e) = store.save(&sync) {
            error!("Cannot save the state: {e}");
        }
        thread::sleep(Duration::from_secs(10));
    }
}

/// Without the time, headers from the future cannot be rejected. That check is
/// not worth waiting for forever, so the client then runs without it.
fn wait_for_time() {
    for _ in 0..30 {
        if unix_time().is_some() {
            return;
        }
        thread::sleep(Duration::from_millis(500));
    }
    warn!("No time from NTP yet, continuing without it");
}

/// Compares several nodes, then waits for new blocks from one of them. The others
/// stay connected as a reserve.
fn follow_chain(
    sync: &mut Sync,
    store: &mut Store,
    known: &mut Vec<SocketAddr>,
) -> Result<(), Box<dyn Error>> {
    info!("Starting at height {}", sync.chain().height());
    let mut connections = compare_nodes(sync, known);
    if connections.is_empty() {
        return Err("No node could be used".into());
    }

    let chain = sync.chain();
    info!("Height {}, tip {}", chain.height(), chain.tip());
    info!("Work {:x}", chain.chain_work());
    info!(
        "{} of {PEERS} nodes have no better chain",
        connections.len()
    );
    log_memory();
    store.save(sync)?;

    info!("Waiting for new blocks");
    let mut result = Ok(());
    while let Some(connection) = connections.pop() {
        result = watch(connection, sync, store);
        if let (Err(e), false) = (&result, connections.is_empty()) {
            warn!("{e}, {} nodes in reserve", connections.len());
        }
    }
    result
}

/// Follows new blocks from one node until the connection fails.
fn watch(
    mut connection: Connection,
    sync: &mut Sync,
    store: &mut Store,
) -> Result<(), Box<dyn Error>> {
    connection.set_timeout(WATCH_TIMEOUT)?;
    connection.set_deadline(Some(Instant::now() + STALE_AFTER));
    let mut saved = Instant::now();
    loop {
        let summary = connection.next_headers(sync)?;
        if let Some(r) = summary.reorg {
            warn!(
                "Reorg after height {}, dropped {}",
                r.fork_height, r.old_tip
            );
        }
        if summary.added > 0 {
            info!("New block {} {}", sync.chain().height(), sync.chain().tip());
            log_memory();
            connection.set_deadline(Some(Instant::now() + STALE_AFTER));
        }
        if saved.elapsed() >= SAVE_EVERY {
            saved = Instant::now();
            store.save(sync)?;
        }
    }
}

/// Brings the state up to what the node offers and returns the open connection.
fn sync_with(address: SocketAddr, sync: &mut Sync) -> Result<Connection, Box<dyn Error>> {
    // SAFETY: only reads the hardware generator, which is random while Wi-Fi is on.
    let nonce = unsafe { (esp_random() as u64) << 32 | esp_random() as u64 };
    let mut connection = Connection::open(address, &MAINNET, nonce)?;
    let (started, mut reported) = (Instant::now(), Instant::now());
    let mut received = 0u32;
    loop {
        let summary = connection.next_headers(sync)?;
        received += summary.received as u32;
        if let Some(r) = summary.reorg {
            warn!(
                "{address}: better chain, reorg after height {}",
                r.fork_height
            );
        }
        if !summary.more_available() || summary.added == 0 {
            break;
        }
        if reported.elapsed() >= REPORT_EVERY {
            reported = Instant::now();
            info!("{address}: height {}", sync.chain().height());
        }
    }
    let (total, busy) = (
        started.elapsed().as_secs_f32(),
        connection.busy().as_secs_f32(),
    );
    info!("{address}: {received} headers in {total:.1} s, {busy:.1} s computing");
    if received >= 1000 {
        info!(
            "{:.0} headers/s, {:.0} us of computing per header",
            received as f32 / total,
            busy * 1e6 / received as f32
        );
    }
    Ok(connection)
}

/// Syncs with up to `PEERS` nodes and returns the open connections.
///
/// Nodes that worked before go first, so that a reconnect does not depend on DNS.
/// At least one node is always a new one: old acquaintances alone could mislead us.
fn compare_nodes(sync: &mut Sync, known: &mut Vec<SocketAddr>) -> Vec<Connection> {
    let mut good = Vec::new();
    let mut connections = Vec::new();
    let mut attempt = |address, good: &mut Vec<SocketAddr>| match sync_with(address, sync) {
        Ok(connection) => {
            good.push(address);
            connections.push(connection);
            true
        }
        Err(e) => {
            warn!("{address}: {e}");
            false
        }
    };

    for &address in known.iter() {
        if good.len() < PEERS - 1 {
            attempt(address, &mut good);
        }
    }

    // One node from each seed, so that no single seed picks all of them. A random
    // start keeps one bad seed from blocking us.
    // SAFETY: only reads the hardware generator.
    let start = unsafe { esp_random() } as usize;
    let mut failed_lookups = 0;
    for i in 0..MAINNET_SEEDS.len() {
        // Without DNS, each lookup takes 14 seconds. Try the known nodes again instead.
        if good.len() == PEERS || failed_lookups == 2 {
            break;
        }
        let seed = MAINNET_SEEDS[(start % MAINNET_SEEDS.len() + i) % MAINNET_SEEDS.len()];
        match (seed, 8333).to_socket_addrs() {
            Ok(found) => {
                for address in found {
                    if !is_public(address.ip()) {
                        warn!("{seed}: blocked by a DNS filter? It gave {}", address.ip());
                        continue;
                    }
                    let seen = known.contains(&address) || good.contains(&address);
                    if !seen && attempt(address, &mut good) {
                        break;
                    }
                }
            }
            Err(e) => {
                failed_lookups += 1;
                warn!("{seed}: {e}");
            }
        }
    }

    // If nothing worked, the network is probably down and the old nodes are still fine.
    if !good.is_empty() {
        *known = good;
    }
    connections
}

/// Baseline for optimization: how long one header hash takes on this chip.
fn measure_hashing() {
    const ROUNDS: u32 = 1000;
    let mut header = [0u8; HEADER_LEN];
    let mut micros = |hash: &mut dyn FnMut(&[u8; HEADER_LEN]) -> [u8; 32]| {
        let started = Instant::now();
        for i in 0..ROUNDS {
            header[76..].copy_from_slice(&i.to_le_bytes());
            black_box(hash(black_box(&header)));
        }
        started.elapsed().as_micros() / ROUNDS as u128
    };
    let software = micros(&mut |h| SoftSha.sha256d(h));
    let hardware = micros(&mut |h| hardware_sha256(&hardware_sha256(h)));
    info!("SHA256d of a header: software {software} us, hardware through mbedTLS {hardware} us");
}

fn hardware_sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    // SAFETY: the pointers and the length describe live buffers; the output has
    // 32 bytes, as SHA-256 (last argument 0) requires.
    let result = unsafe { mbedtls_sha256(data.as_ptr(), data.len(), out.as_mut_ptr(), 0) };
    assert_eq!(result, 0, "SHA hardware failed");
    out
}

fn log_memory() {
    // SAFETY: these functions only read counters; null means the current task.
    let (free, lowest, stack) = unsafe {
        (
            esp_get_free_heap_size(),
            esp_get_minimum_free_heap_size(),
            uxTaskGetStackHighWaterMark(std::ptr::null_mut()),
        )
    };
    info!(
        "Free RAM {} KB, lowest {} KB; at least {stack} of {CLIENT_STACK} stack bytes free",
        free / 1024,
        lowest / 1024
    );
}
