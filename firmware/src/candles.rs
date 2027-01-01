//! Reads price history from Coinbase Exchange: `[[time,low,high,open,close,volume],...]`.
//! The answer has about 20 KB, so it is parsed while it arrives and never stored.

const TIME: u8 = 0;
const CLOSE: u8 = 4;

pub struct Candles {
    /// Closing prices in whole dollars, oldest first. Zero means unknown.
    points: Vec<u32>,
    /// Number of the current time interval, counted from 1970.
    current: u32,
    /// Length of an interval in seconds.
    interval: u32,
    /// Index of the value being read in its row.
    field: u8,
    /// Whole part of that value.
    number: u32,
    fraction: bool,
    time: u32,
    close: u32,
}

impl Candles {
    /// Keeps the last `count` intervals. `now` is Unix time.
    pub fn new(count: usize, interval: u32, now: u32) -> Self {
        Candles {
            points: vec![0; count],
            current: now / interval,
            interval,
            field: 0,
            number: 0,
            fraction: false,
            time: 0,
            close: 0,
        }
    }

    /// Takes the next part of the answer, split anywhere.
    pub fn feed(&mut self, data: &[u8]) {
        for &byte in data {
            match byte {
                b'[' => {
                    (self.field, self.time, self.close) = (0, 0, 0);
                    self.start_value();
                }
                b',' | b']' => {
                    match self.field {
                        TIME => self.time = self.number,
                        CLOSE => self.close = self.number,
                        _ => {}
                    }
                    self.field = self.field.saturating_add(1);
                    self.start_value();
                    if byte == b']' {
                        self.end_row();
                    }
                }
                b'.' => self.fraction = true,
                b'0'..=b'9' if !self.fraction => {
                    let digit = (byte - b'0') as u32;
                    self.number = self.number.saturating_mul(10).saturating_add(digit);
                }
                _ => {}
            }
        }
    }

    fn start_value(&mut self) {
        (self.number, self.fraction) = (0, false);
    }

    /// Stores by time, so the order of rows does not matter.
    fn end_row(&mut self) {
        let age = self.current.checked_sub(self.time / self.interval);
        let index = age.and_then(|age| self.points.len().checked_sub(age as usize + 1));
        if let (Some(index), 1..) = (index, self.close) {
            self.points[index] = self.close;
        }
        self.close = 0;
    }

    /// Prices oldest first, or `None` if too many are missing. An interval without
    /// trades has no row, so it gets the price before it.
    pub fn finish(mut self) -> Option<Vec<u32>> {
        let known = self.points.iter().filter(|&&p| p > 0).count();
        if known * 4 < self.points.len() * 3 {
            return None;
        }
        let mut last = *self.points.iter().find(|&&p| p > 0)?;
        for p in &mut self.points {
            if *p == 0 {
                *p = last;
            }
            last = *p;
        }
        Some(self.points)
    }
}
