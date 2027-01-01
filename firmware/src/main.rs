//! Bitcoin header client for the ESP32. Connects to Wi-Fi, verifies block
//! headers from several nodes and then waits for new blocks.

mod alert;
mod candles;
// The file may be shared with other projects and contain more than we need.
#[allow(dead_code)]
mod config;
mod display;
mod measure;
mod nodes;
mod price;
mod screen;
mod settings;
mod status;
mod store;
mod watch;
mod web;

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::log::EspLogger;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sntp::EspSntp;
use esp_idf_svc::sys::{
    esp_get_free_heap_size, esp_get_minimum_free_heap_size, esp_log_level_set,
    esp_log_level_t_ESP_LOG_WARN, esp_random, link_patches, mbedtls_sha256,
    uxTaskGetStackHighWaterMark, EspError,
};
use esp_idf_svc::wifi::{
    AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi, PowerSaveMode,
};
use headers_core::{
    unix_time, Connection, Sha256d, SoftSha, Syncer, HEADER_LEN, MAINNET, MAINNET_CHECKPOINT,
    MAINNET_GENESIS,
};
use log::{error, info, warn};
use nodes::{Nodes, PEERS};
use screen::State;
use settings::Network;
use std::error::Error;
use std::hint::black_box;
use std::net::SocketAddr;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use store::Store;
use watch::watch;

type Sync = Syncer<SoftSha>;

/// `GENESIS=1 cargo run --release` ignores the saved state and verifies the
/// whole history.
const FROM_GENESIS: bool = option_env!("GENESIS").is_some();
const CLIENT_STACK: usize = 12 * 1024;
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
    // It reports every connection to the price server.
    // SAFETY: the name is a C string that lives forever.
    unsafe {
        esp_log_level_set(
            c"esp-x509-crt-bundle".as_ptr(),
            esp_log_level_t_ESP_LOG_WARN,
        )
    };

    let peripherals = Peripherals::take()?;
    let pins = peripherals.pins;
    let nvs = EspDefaultNvsPartition::take()?;
    settings::open(nvs.clone())?;
    display::start(display::Wires {
        i2c: peripherals.i2c0,
        sda: pins.gpio21,
        scl: pins.gpio22,
    })?;

    alert::start(alert::Wires {
        led: pins.gpio2,
        buzzer: pins.gpio25,
        timer: peripherals.ledc.timer0,
        channel: peripherals.ledc.channel0,
    })?;

    let events = EspSystemEventLoop::take()?;
    let mut store = Some(Store::open(nvs.clone())?);
    let mut wifi = BlockingWifi::wrap(
        EspWifi::new(peripherals.modem, events.clone(), Some(nvs))?,
        events,
    )?;
    let mut network = settings::network();
    wifi.set_configuration(&wifi_configuration(&network)?)?;
    wifi.start()?;
    // Power saving would slow the download down.
    wifi.wifi_mut().set_power_save(PowerSaveMode::None)?;

    let mut sntp = None;
    // Keeps the server alive.
    let mut _web = None;
    loop {
        if let Some(wanted) = settings::take_wanted_network() {
            // Let the web page get its answer first.
            thread::sleep(Duration::from_secs(1));
            status::lock().online = false;
            let message = match switch(&mut wifi, &wanted) {
                Ok(()) => {
                    network = wanted;
                    format!("Connected to {}", network.name)
                }
                Err(e) => {
                    warn!("Wi-Fi {} failed ({e}), going back", wanted.name);
                    let _ = wifi.disconnect();
                    wifi.set_configuration(&wifi_configuration(&network)?)?;
                    format!("Could not connect to {}", wanted.name)
                }
            };
            settings::set_wifi_status(&network.name, Some(message));
        }
        if !wifi.is_connected()? {
            status::lock().online = false;
            info!("Connecting to Wi-Fi {}", network.name);
            if let Err(e) = connect(&mut wifi) {
                warn!("Wi-Fi failed ({e}), will try again");
                // Cleans up a half-open connection; an error means there is none.
                let _ = wifi.disconnect();
                thread::sleep(Duration::from_secs(5));
                continue;
            }
            settings::set_wifi_status(&network.name, None);
        }
        let address = wifi.wifi().sta_netif().get_ip_info()?.ip;
        let before = {
            let mut status = status::lock();
            status.online = true;
            status.address.replace(address)
        };
        if before != Some(address) {
            info!("Connected, web page at http://{address}");
        }
        if sntp.is_none() {
            sntp = Some(EspSntp::new_default()?);
        }
        // `take` makes sure the client starts only once.
        if let Some(store) = store.take() {
            let router = wifi.wifi().sta_netif().get_ip_info()?.subnet.gateway;
            thread::Builder::new()
                .stack_size(CLIENT_STACK)
                .spawn(move || {
                    if measure::ENABLED {
                        measure::run(router)
                    } else {
                        run_client(store)
                    }
                })?;
            if measure::ENABLED {
                // Nothing else may use the network.
                continue;
            }
            price::start()?;
            // Without the page, the client still works.
            match web::start() {
                Ok(server) => _web = Some(server),
                Err(e) => error!("No web page: {e}"),
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
}

/// Connects to another network and remembers it, but only if it works.
fn switch(
    wifi: &mut BlockingWifi<EspWifi<'static>>,
    network: &Network,
) -> Result<(), Box<dyn Error>> {
    info!("Switching to Wi-Fi {}", network.name);
    // An error means there is nothing to disconnect.
    let _ = wifi.disconnect();
    wifi.set_configuration(&wifi_configuration(network)?)?;
    connect(wifi).or_else(|_| {
        let _ = wifi.disconnect();
        connect(wifi)
    })?;
    settings::save_network(network)
}

fn wifi_configuration(network: &Network) -> Result<Configuration, Box<dyn Error>> {
    let auth_method = if network.password.is_empty() {
        AuthMethod::None
    } else {
        AuthMethod::WPA2Personal // the weakest accepted; WPA3 works too
    };
    Ok(Configuration::Client(ClientConfiguration {
        ssid: network
            .name
            .as_str()
            .try_into()
            .map_err(|_| "the Wi-Fi name is too long")?,
        password: network
            .password
            .as_str()
            .try_into()
            .map_err(|_| "the Wi-Fi password is too long")?,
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
    measure_hashing();
    let mut sync = SYNC.lock().unwrap_or_else(PoisonError::into_inner);
    if !FROM_GENESIS {
        if let Err(e) = store.load(&mut sync) {
            warn!("Cannot read the saved state: {e}");
        }
    }
    status::set_chain(&sync);
    wait_for_time();
    let mut nodes = Nodes::default();
    if let Err(e) = store.load_nodes(&mut nodes) {
        warn!("Cannot read the saved nodes: {e}");
    }
    loop {
        if let Err(e) = follow_chain(&mut sync, &mut store, &mut nodes) {
            warn!("{e}, starting over");
            status::set_state(State::Offline);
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

/// Compares several nodes, then waits for new blocks from all of them.
fn follow_chain(
    sync: &mut Sync,
    store: &mut Store,
    nodes: &mut Nodes,
) -> Result<(), Box<dyn Error>> {
    let before = sync.chain().height();
    info!("Starting at height {before}");
    status::set_state(State::Syncing);
    let mut connected = Vec::new();
    nodes.connect(sync, &mut connected);
    if connected.is_empty() {
        return Err("No node could be used".into());
    }

    let chain = sync.chain();
    info!("Height {}, tip {}", chain.height(), chain.tip());
    info!("Work {:x}", chain.chain_work());
    info!("{} of {PEERS} nodes have no better chain", connected.len());
    log_memory();
    store.save(sync)?;

    info!("Waiting for new blocks");
    status::set_state(State::Live);
    if sync.chain().height() > before {
        announce();
    }
    watch(connected, sync, store, nodes)
}

fn announce() {
    status::lock().announce_block();
    alert::new_block();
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
        status::set_chain(sync);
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
