//! SSD1306 OLED display on I2C. Optional: without it, the client works the same.
use crate::screen::{draw, State, View};
use crate::Sync;
use esp_idf_svc::hal::{
    delay::TickType,
    gpio::{InputPin, OutputPin},
    i2c::{I2c, I2cConfig, I2cDriver},
    units::FromValueType,
};
use headers_core::unix_time;
use log::{info, warn};
use ssd1306::{
    mode::DisplayConfig, prelude::*, rotation::DisplayRotation, size::DisplaySize128x64,
    I2CDisplayInterface, Ssd1306,
};
use std::error::Error;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// 0x3C is usual; a resistor on the back of the module can select 0x3D.
const ADDRESSES: [u8; 2] = [0x3c, 0x3d];
const STACK: usize = 8 * 1024;
const RETRY: Duration = Duration::from_secs(10);

static VIEW: Mutex<View> = Mutex::new(View {
    state: State::Wifi,
    height: 0,
    tip_time: 0,
    epoch_start: 0,
});

pub fn set_state(state: State) {
    VIEW.lock().unwrap_or_else(PoisonError::into_inner).state = state;
}

/// Shows the current tip.
pub fn set_chain(sync: &Sync) {
    let chain = sync.chain();
    let mut view = VIEW.lock().unwrap_or_else(PoisonError::into_inner);
    view.height = chain.height();
    view.tip_time = chain.tip_time();
    view.epoch_start = chain.epoch_start_time();
}

/// Starts a thread that redraws the display every second. A display that is
/// missing or stops answering is tried again later.
pub fn start(
    i2c: impl I2c + 'static,
    sda: impl InputPin + OutputPin + 'static,
    scl: impl InputPin + OutputPin + 'static,
) -> Result<(), Box<dyn Error>> {
    let config = I2cConfig::new().baudrate(400.kHz().into());
    let mut i2c = I2cDriver::new(i2c, sda, scl, &config)?;
    thread::Builder::new().stack_size(STACK).spawn(move || {
        let mut reported = false;
        loop {
            match find(&mut i2c) {
                Some(address) => {
                    info!("Display found at address {address:#x}");
                    let error = run(&mut i2c, address);
                    warn!("Display stopped answering: {error:?}");
                    reported = false;
                }
                // Once is enough, because the display is optional.
                None if !reported => {
                    warn!("No display; connect SDA and SCL as described in README.md");
                    reported = true;
                }
                None => {}
            }
            thread::sleep(RETRY);
        }
    })?;
    Ok(())
}

fn find(i2c: &mut I2cDriver) -> Option<u8> {
    const NO_OPERATION: [u8; 2] = [0x00, 0xe3];
    ADDRESSES.into_iter().find(|&a| {
        i2c.write(a, &NO_OPERATION, TickType::new_millis(100).into())
            .is_ok()
    })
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
    loop {
        let view = *VIEW.lock().unwrap_or_else(PoisonError::into_inner);
        display.clear_buffer();
        let drawn = draw(
            &mut display,
            &view,
            unix_time(),
            started.elapsed().as_secs() as u32,
        );
        if let Err(e) = drawn.and_then(|()| display.flush()) {
            return e;
        }
        thread::sleep(Duration::from_secs(1));
    }
}
