//! SSD1306 OLED display on I2C. Optional: without it, the client works the same.
use crate::screen::{draw, Charts, State, View};
use crate::Sync;
use esp_idf_svc::hal::{
    delay::TickType,
    gpio::{Gpio21, Gpio22, InputPin, PinDriver, Pull},
    i2c::{I2cConfig, I2cDriver, I2C0},
    units::FromValueType,
};
use esp_idf_svc::sys::EspError;
use headers_core::unix_time;
use log::{info, warn};
use ssd1306::{
    mode::DisplayConfig, prelude::*, rotation::DisplayRotation, size::DisplaySize128x64,
    I2CDisplayInterface, Ssd1306,
};
use std::error::Error;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// 0x3C is usual; a resistor on the back of the module can select 0x3D.
const ADDRESSES: [u8; 2] = [0x3c, 0x3d];
const STACK: usize = 8 * 1024;
const RETRY: Duration = Duration::from_secs(3);

/// An older price would only mislead.
const PRICE_VALID: Duration = Duration::from_secs(10 * 60);
const CHARTS_VALID: Duration = Duration::from_secs(60 * 60);
/// How long a new block blinks.
const NEW_BLOCK: Duration = Duration::from_secs(6);

static PRICE_TIME: Mutex<Option<Instant>> = Mutex::new(None);
static CHARTS: Mutex<Charts> = Mutex::new(Charts {
    day: Vec::new(),
    week: Vec::new(),
});
static CHARTS_TIME: Mutex<Option<Instant>> = Mutex::new(None);
static BLOCK_TIME: Mutex<Option<Instant>> = Mutex::new(None);
static VIEW: Mutex<View> = Mutex::new(View {
    state: State::Wifi,
    height: 0,
    tip_time: 0,
    epoch_start: 0,
    price: None,
    new_block: false,
});

fn lock<T>(value: &'static Mutex<T>) -> MutexGuard<'static, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn set_state(state: State) {
    lock(&VIEW).state = state;
}

pub fn set_price(usd: u32, czk: u32) {
    lock(&VIEW).price = Some((usd, czk));
    *lock(&PRICE_TIME) = Some(Instant::now());
}

pub fn set_charts(charts: Charts) {
    *lock(&CHARTS) = charts;
    *lock(&CHARTS_TIME) = Some(Instant::now());
}

/// Makes the display blink for a few seconds.
pub fn new_block() {
    *lock(&BLOCK_TIME) = Some(Instant::now());
}

fn is_recent(time: Option<Instant>, limit: Duration) -> bool {
    time.is_some_and(|t| t.elapsed() < limit)
}

/// What to show now, without things that are too old.
fn current_view() -> View {
    let mut view = *lock(&VIEW);
    if !is_recent(*lock(&PRICE_TIME), PRICE_VALID) {
        view.price = None;
    }
    view.new_block = is_recent(*lock(&BLOCK_TIME), NEW_BLOCK);
    view
}

/// Shows the current tip.
pub fn set_chain(sync: &Sync) {
    let chain = sync.chain();
    let mut view = lock(&VIEW);
    view.height = chain.height();
    view.tip_time = chain.tip_time();
    view.epoch_start = chain.epoch_start_time();
}

/// Where the display is connected.
pub struct Wires {
    pub i2c: I2C0<'static>,
    pub sda: Gpio21<'static>,
    pub scl: Gpio22<'static>,
}

/// Why there is no display.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Problem {
    NoPullUps,
    NoSda,
    NoScl,
    NoAnswer,
    OtherDevice(u8),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::NoPullUps => {
                f.write_str("GPIO 21 and 22 are both dead: no power on VCC (3V3), or no wires")
            }
            Problem::NoSda => f.write_str("the SDA wire (GPIO 21) has no contact"),
            Problem::NoScl => f.write_str("the SCL wire (GPIO 22) has no contact"),
            Problem::NoAnswer => {
                f.write_str("SDA, SCL and VCC have contact, but nothing answers; check GND")
            }
            Problem::OtherDevice(a) => write!(f, "only an unknown device at {a:#x}"),
        }
    }
}

/// Starts a thread that redraws the display every second. A display that is
/// missing or stops answering is tried again, so wires can be fixed while it runs.
pub fn start(mut wires: Wires) -> Result<(), Box<dyn Error>> {
    thread::Builder::new().stack_size(STACK).spawn(move || {
        let mut reported = None;
        loop {
            match connect(&mut wires) {
                Ok(problem) if problem == reported => {}
                Ok(problem) => {
                    if let Some(problem) = problem {
                        warn!("No display: {problem}");
                    }
                    reported = problem;
                }
                Err(e) => warn!("I2C failed: {e}"),
            }
            thread::sleep(RETRY);
        }
    })?;
    Ok(())
}

/// Runs the display while it works, or finds out why it does not.
fn connect(wires: &mut Wires) -> Result<Option<Problem>, EspError> {
    // The module pulls both wires up to its VCC, more strongly than the chip pulls
    // them down here. A low level therefore means no contact or no power.
    // SAFETY: each borrowed pin is released before it is used again.
    let sda = is_pulled_up(unsafe { wires.sda.reborrow() })?;
    let scl = is_pulled_up(unsafe { wires.scl.reborrow() })?;
    match (sda, scl) {
        (false, false) => return Ok(Some(Problem::NoPullUps)),
        (false, true) => return Ok(Some(Problem::NoSda)),
        (true, false) => return Ok(Some(Problem::NoScl)),
        (true, true) => {}
    }

    // Slow, but reliable with loose wires. One redraw takes 0.1 s.
    let config = I2cConfig::new().baudrate(100.kHz().into());
    let mut other = None;
    for swapped in [false, true] {
        // SAFETY: the driver from the previous round has been dropped.
        let (i2c, sda, scl) = unsafe {
            (
                wires.i2c.reborrow(),
                wires.sda.reborrow(),
                wires.scl.reborrow(),
            )
        };
        let mut i2c = if swapped {
            I2cDriver::new(i2c, scl, sda, &config)?
        } else {
            I2cDriver::new(i2c, sda, scl, &config)?
        };
        if let Some(address) = ADDRESSES.into_iter().find(|&a| answers(&mut i2c, a)) {
            info!("Display found at address {address:#x}");
            if swapped {
                warn!("SDA and SCL are swapped; using them that way");
            }
            let error = run(&mut i2c, address);
            warn!("Display stopped answering: {error:?}");
            return Ok(None);
        }
        other = other.or_else(|| (0x08..0x78).find(|&a| answers(&mut i2c, a)));
    }
    Ok(Some(other.map_or(Problem::NoAnswer, Problem::OtherDevice)))
}

fn is_pulled_up(pin: impl InputPin) -> Result<bool, EspError> {
    let pin = PinDriver::input(pin, Pull::Down)?;
    thread::sleep(Duration::from_millis(10));
    Ok(pin.is_high())
}

fn answers(i2c: &mut I2cDriver, address: u8) -> bool {
    const NO_OPERATION: [u8; 2] = [0x00, 0xe3];
    i2c.write(address, &NO_OPERATION, TickType::new_millis(20).into())
        .is_ok()
}

/// Returns only when the display fails.
fn run(i2c: &mut I2cDriver, address: u8) -> impl std::fmt::Debug {
    let interface = I2CDisplayInterface::new_custom_address(i2c, address);
    let mut display = Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0)
        .into_buffered_graphics_mode();
    // Full brightness is not needed indoors and wears the display out.
    if let Err(e) = display
        .init()
        .and_then(|()| display.set_brightness(Brightness::DIM))
    {
        return e;
    }
    let started = Instant::now();
    let mut inverted = false;
    loop {
        let view = current_view();
        display.clear_buffer();
        let mut charts = lock(&CHARTS);
        if !is_recent(*lock(&CHARTS_TIME), CHARTS_VALID) {
            charts.day.clear();
            charts.week.clear();
        }
        let drawn = draw(
            &mut display,
            &view,
            &charts,
            unix_time(),
            started.elapsed().as_secs() as u32,
        );
        drop(charts);
        inverted = view.new_block && !inverted;
        if let Err(e) = drawn
            .and_then(|()| display.flush())
            .and_then(|()| display.set_invert(inverted))
        {
            return e;
        }
        thread::sleep(Duration::from_secs(1));
    }
}
