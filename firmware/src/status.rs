//! What the board knows right now, shared by the display and the web page.
use crate::screen::{Charts, State, View};
use crate::Sync;
use headers_core::BlockHash;
use std::net::Ipv4Addr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Older prices would only mislead.
const PRICE_VALID: Duration = Duration::from_secs(10 * 60);
const CHARTS_VALID: Duration = Duration::from_secs(60 * 60);
/// How long a new block blinks.
const NEW_BLOCK: Duration = Duration::from_secs(6);

pub struct Status {
    /// What the client does. Without Wi-Fi, that does not matter.
    state: State,
    /// Is Wi-Fi connected?
    pub online: bool,
    /// Zero until the chain is loaded.
    pub height: u32,
    pub tip: BlockHash,
    pub tip_time: u32,
    /// Time of the first block of the current difficulty epoch.
    pub epoch_start: u32,
    /// Connected nodes.
    pub nodes: Vec<Ipv4Addr>,
    /// Address of the board.
    pub address: Option<Ipv4Addr>,
    price: Option<(Instant, (u32, u32))>,
    charts: Option<(Instant, Charts)>,
    new_block: Option<Instant>,
}

static STATUS: Mutex<Status> = Mutex::new(Status {
    state: State::Syncing,
    online: false,
    height: 0,
    tip: BlockHash::ZERO,
    tip_time: 0,
    epoch_start: 0,
    nodes: Vec::new(),
    address: None,
    price: None,
    charts: None,
    new_block: None,
});

static NO_CHARTS: Charts = Charts {
    day: Vec::new(),
    week: Vec::new(),
};

/// Everybody waits while this is held, so do nothing slow with it.
pub fn lock() -> MutexGuard<'static, Status> {
    STATUS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn set_state(state: State) {
    lock().state = state;
}

/// Shows the current tip.
pub fn set_chain(sync: &Sync) {
    let chain = sync.chain();
    let mut status = lock();
    status.height = chain.height();
    status.tip = chain.tip();
    status.tip_time = chain.tip_time();
    status.epoch_start = chain.epoch_start_time();
}

impl Status {
    pub fn state(&self) -> State {
        if self.online {
            self.state
        } else {
            State::Wifi
        }
    }

    /// Dollars and crowns for one bitcoin, if recent.
    pub fn price(&self) -> Option<(u32, u32)> {
        let (time, price) = self.price?;
        (time.elapsed() < PRICE_VALID).then_some(price)
    }

    pub fn set_price(&mut self, usd: u32, czk: u32) {
        self.price = Some((Instant::now(), (usd, czk)));
    }

    /// Empty if there are none or they are too old.
    pub fn charts(&self) -> &Charts {
        match &self.charts {
            Some((time, charts)) if time.elapsed() < CHARTS_VALID => charts,
            _ => &NO_CHARTS,
        }
    }

    pub fn set_charts(&mut self, charts: Charts) {
        self.charts = Some((Instant::now(), charts));
    }

    /// Makes the display blink for a few seconds.
    pub fn announce_block(&mut self) {
        self.new_block = Some(Instant::now());
    }

    /// What the display needs, without the charts.
    pub fn view(&self) -> View {
        View {
            state: self.state(),
            height: self.height,
            tip_time: self.tip_time,
            epoch_start: self.epoch_start,
            price: self.price(),
            address: self.address,
            new_block: self.new_block.is_some_and(|t| t.elapsed() < NEW_BLOCK),
        }
    }
}
