//! Settings that can be changed on the web page. They are kept in NVS.
use crate::config;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::{info, warn};
use std::error::Error;
use std::sync::{Mutex, MutexGuard, PoisonError};

const SETTINGS: &str = "settings";
const WIFI: &str = "wifi";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settings {
    pub sound: bool,
    pub light: bool,
    /// Full brightness of the display. It wears out faster.
    pub bright: bool,
    /// Blocks come at night too. From the first hour until the second one, the
    /// alert neither shines nor sounds. Equal hours mean never.
    pub quiet_from: u8,
    pub quiet_until: u8,
}

const DEFAULT: Settings = Settings {
    sound: true,
    light: true,
    bright: false,
    quiet_from: 22,
    quiet_until: 8,
};

#[derive(Clone, PartialEq, Eq)]
pub struct Network {
    pub name: String,
    /// Empty for an open network.
    pub password: String,
}

struct Shared {
    nvs: Option<EspNvs<NvsDefault>>,
    settings: Settings,
    /// The network that the web page wants to switch to.
    wanted: Option<Network>,
    /// What the web page says about the last switch.
    message: String,
    current: String,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    nvs: None,
    settings: DEFAULT,
    wanted: None,
    message: String::new(),
    current: String::new(),
});

fn lock() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Loads the settings. Damaged ones are replaced by the defaults.
pub fn open(partition: EspDefaultNvsPartition) -> Result<(), Box<dyn Error>> {
    let nvs = EspNvs::new(partition, "settings", true)?;
    let mut buffer = [0; 16];
    let saved = nvs.get_blob(SETTINGS, &mut buffer)?;
    let mut shared = lock();
    if let Some(settings) = saved.and_then(Settings::from_bytes) {
        shared.settings = settings;
    }
    shared.nvs = Some(nvs);
    Ok(())
}

pub fn get() -> Settings {
    lock().settings
}

pub fn set(settings: Settings) -> Result<(), Box<dyn Error>> {
    let mut shared = lock();
    if shared.settings != settings {
        shared.settings = settings;
        let nvs = shared.nvs.as_mut().ok_or("no storage")?;
        nvs.set_blob(SETTINGS, &settings.to_bytes())?;
        info!("New settings: {settings:?}");
    }
    Ok(())
}

impl Settings {
    fn to_bytes(self) -> [u8; 5] {
        [
            self.sound as u8,
            self.light as u8,
            self.bright as u8,
            self.quiet_from,
            self.quiet_until,
        ]
    }

    fn from_bytes(bytes: &[u8]) -> Option<Settings> {
        let &[sound @ 0..=1, light @ 0..=1, bright @ 0..=1, quiet_from @ 0..=23, quiet_until @ 0..=23] =
            bytes
        else {
            return None;
        };
        Some(Settings {
            sound: sound == 1,
            light: light == 1,
            bright: bright == 1,
            quiet_from,
            quiet_until,
        })
    }

    /// Reads five numbers in the order of the fields, separated by spaces.
    pub fn parse(text: &str) -> Option<Settings> {
        let numbers: Result<Vec<u8>, _> = text.split(' ').map(str::parse).collect();
        Settings::from_bytes(&numbers.ok()?)
    }

    pub fn is_quiet(&self, hour: u8) -> bool {
        let (from, until) = (self.quiet_from, self.quiet_until);
        if from <= until {
            (from..until).contains(&hour)
        } else {
            !(until..from).contains(&hour)
        }
    }
}

impl Network {
    /// Reads the name and the password from two lines.
    pub fn parse(text: &str) -> Result<Network, &'static str> {
        let (name, password) = text.split_once('\n').ok_or("The password is missing")?;
        if !(1..=32).contains(&name.len()) {
            return Err("The name must have 1 to 32 characters");
        }
        if !password.is_empty() && !(8..=63).contains(&password.len()) {
            return Err("The password must have 8 to 63 characters");
        }
        if text.chars().filter(|c| c.is_control()).count() != 1 {
            return Err("The name or the password has an invalid character");
        }
        Ok(Network {
            name: name.into(),
            password: password.into(),
        })
    }
}

/// The network chosen on the web page, or else the one from `config.rs`.
pub fn network() -> Network {
    let mut buffer = [0; 128];
    let saved = match &lock().nvs {
        Some(nvs) => nvs.get_blob(WIFI, &mut buffer).unwrap_or_else(|e| {
            warn!("Cannot read the saved Wi-Fi: {e}");
            None
        }),
        None => None,
    };
    saved
        .and_then(|data| std::str::from_utf8(data).ok())
        .and_then(|text| Network::parse(text).ok())
        .unwrap_or_else(from_config)
}

fn from_config() -> Network {
    Network {
        name: config::WIFI_SSID.into(),
        password: config::WIFI_PASSWORD.into(),
    }
}

/// Uses the network from now on, also after a restart.
pub fn save_network(network: &Network) -> Result<(), Box<dyn Error>> {
    let mut shared = lock();
    let nvs = shared.nvs.as_mut().ok_or("no storage")?;
    if *network == from_config() {
        nvs.remove(WIFI)?;
    } else {
        let text = format!("{}\n{}", network.name, network.password);
        nvs.set_blob(WIFI, text.as_bytes())?;
    }
    Ok(())
}

/// Asks the main thread to switch to another network.
pub fn want_network(network: Network) {
    let mut shared = lock();
    shared.message = format!("Connecting to {}", network.name);
    shared.wanted = Some(network);
}

pub fn take_wanted_network() -> Option<Network> {
    lock().wanted.take()
}

pub fn set_wifi_status(current: &str, message: Option<String>) {
    let mut shared = lock();
    shared.current = current.into();
    if let Some(message) = message {
        shared.message = message;
    }
}

/// Name of the current network and the result of the last switch.
pub fn wifi_status() -> (String, String) {
    let shared = lock();
    (shared.current.clone(), shared.message.clone())
}
