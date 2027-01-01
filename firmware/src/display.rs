//! SSD1306 OLED display on I2C. Optional: without it, the client works the same.
use crate::screen::draw;
use crate::{settings, status};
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
use std::thread;
use std::time::{Duration, Instant};

/// 0x3C is usual; a resistor on the back of the module can select 0x3D.
const ADDRESSES: [u8; 2] = [0x3c, 0x3d];
const STACK: usize = 8 * 1024;
const RETRY: Duration = Duration::from_secs(3);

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
    if let Err(e) = display.init() {
        return e;
    }
    let started = Instant::now();
    let mut inverted = false;
    let mut bright = None;
    loop {
        display.clear_buffer();
        let uptime = started.elapsed().as_secs() as u32;
        // The lock must not wait for the slow wires, so it ends before `flush`.
        let (drawn, new_block) = {
            let status = status::lock();
            let view = status.view();
            let drawn = draw(&mut display, &view, status.charts(), unix_time(), uptime);
            (drawn, view.new_block)
        };
        inverted = new_block && !inverted;
        let mut shown = drawn
            .and_then(|()| display.flush())
            .and_then(|()| display.set_invert(inverted));
        let wanted = settings::get().bright;
        if shown.is_ok() && bright != Some(wanted) {
            // Full brightness is rarely needed indoors and wears the display out.
            shown = display.set_brightness(if wanted {
                Brightness::BRIGHTEST
            } else {
                Brightness::DIM
            });
            bright = Some(wanted);
        }
        if let Err(e) = shown {
            return e;
        }
        thread::sleep(Duration::from_secs(1));
    }
}
