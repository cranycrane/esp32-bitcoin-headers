//! Announces a new block: blinks the LED and plays two notes on a buzzer.
//! Without a buzzer, only the sound is missing.
use crate::settings;
use esp_idf_svc::hal::{
    gpio::{Gpio2, Gpio25, PinDriver},
    ledc::{config::TimerConfig, LedcDriver, LedcTimerDriver, CHANNEL0, TIMER0},
    units::FromValueType,
};
use esp_idf_svc::sys::{localtime_r, setenv, time_t, tm, tzset, EspError};
use headers_core::unix_time;
use log::{info, warn};
use std::error::Error;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

/// Central European Time with daylight saving.
const TIME_ZONE: &std::ffi::CStr = c"CET-1CEST,M3.5.0,M10.5.0/3";
/// Frequency in hertz and length in milliseconds.
const NOTES: [(u32, u64); 2] = [(1047, 90), (1568, 220)];
const BLINKS: usize = 6;
const STACK: usize = 4 * 1024;

pub struct Wires {
    pub led: Gpio2<'static>,
    pub buzzer: Gpio25<'static>,
    pub timer: TIMER0<'static>,
    pub channel: CHANNEL0<'static>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Alert {
    Block,
    /// Asked for on the web page, so it plays at night too.
    Test,
}

static SENDER: OnceLock<SyncSender<Alert>> = OnceLock::new();

/// Starts the alert thread and plays the alert once, so that the wiring can be
/// checked without waiting for a block.
pub fn start(wires: Wires) -> Result<(), Box<dyn Error>> {
    // SAFETY: called before other threads start, and both strings are constants.
    unsafe {
        setenv(c"TZ".as_ptr(), TIME_ZONE.as_ptr(), 1);
        tzset();
    }
    let mut led = PinDriver::output(wires.led)?;
    let mut timer =
        LedcTimerDriver::new(wires.timer, &TimerConfig::new().frequency(1.kHz().into()))?;
    let mut buzzer = LedcDriver::new(wires.channel, &timer, wires.buzzer)?;
    let mut play = move || -> Result<(), EspError> {
        let settings = settings::get();
        if settings.sound {
            for (frequency, length) in NOTES {
                timer.set_frequency(frequency.Hz())?;
                buzzer.set_duty(buzzer.get_max_duty() / 2)?;
                thread::sleep(Duration::from_millis(length));
            }
            buzzer.set_duty(0)?;
        }
        if settings.light {
            for _ in 0..BLINKS {
                led.set_high()?;
                thread::sleep(Duration::from_millis(150));
                led.set_low()?;
                thread::sleep(Duration::from_millis(150));
            }
        }
        Ok(())
    };

    let (sender, receiver) = sync_channel(1);
    let _ = SENDER.set(sender);
    thread::Builder::new().stack_size(STACK).spawn(move || {
        report(play());
        for alert in receiver {
            if alert == Alert::Block && is_quiet_time() {
                info!("New block, but it is quiet time");
            } else {
                report(play());
            }
        }
    })?;
    Ok(())
}

/// Returns at once. Blocks that come while the alert plays are announced together.
pub fn new_block() {
    send(Alert::Block);
}

/// Plays the alert now.
pub fn test() {
    send(Alert::Test);
}

fn send(alert: Alert) {
    if let Some(sender) = SENDER.get() {
        let _ = sender.try_send(alert);
    }
}

fn report(result: Result<(), EspError>) {
    if let Err(e) = result {
        warn!("Alert failed: {e}");
    }
}

/// Better silent than loud in the middle of the night, so unknown time is quiet.
fn is_quiet_time() -> bool {
    let Some(now) = unix_time() else {
        return true;
    };
    let now = now as time_t;
    let mut local = tm::default();
    // SAFETY: both pointers are valid for the whole call.
    unsafe { localtime_r(&now, &mut local) };
    settings::get().is_quiet(local.tm_hour as u8)
}
