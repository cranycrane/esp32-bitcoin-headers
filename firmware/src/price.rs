//! Bitcoin price and its history from Coinbase. Unlike everything else on the
//! display, they cannot be verified: the price is not in the block chain.
use crate::{candles::Candles, screen::Charts, status};
use embedded_svc::http::client::Client;
use esp_idf_svc::http::client::{Configuration, EspHttpConnection};
use esp_idf_svc::sys::esp_crt_bundle_attach;
use headers_core::unix_time;
use log::{info, warn};
use std::error::Error;
use std::thread;
use std::time::{Duration, Instant};

const UPDATE_EVERY: Duration = Duration::from_secs(60);
const UPDATE_CHARTS_EVERY: Duration = Duration::from_secs(15 * 60);
const RETRY_CHARTS: Duration = Duration::from_secs(5 * 60);
/// TLS needs most of it.
const STACK: usize = 12 * 1024;

pub fn start() -> Result<(), Box<dyn Error>> {
    thread::Builder::new().stack_size(STACK).spawn(|| {
        // Only changes are logged, not every minute.
        let mut working = None;
        let mut next_charts = Instant::now();
        loop {
            match fetch() {
                Ok((usd, czk)) => {
                    status::lock().set_price(usd, czk);
                    if working != Some(true) {
                        info!("Price {usd} USD, {czk} CZK");
                    }
                    working = Some(true);
                }
                Err(e) => {
                    if working != Some(false) {
                        warn!("No price: {e}");
                    }
                    working = Some(false);
                }
            }
            // Without the time, it is not clear which prices are the last ones.
            if let (Some(now), true) = (unix_time(), Instant::now() >= next_charts) {
                let wait = match fetch_charts(now) {
                    Ok(charts) => {
                        status::lock().set_charts(charts);
                        UPDATE_CHARTS_EVERY
                    }
                    Err(e) => {
                        warn!("No price history: {e}");
                        RETRY_CHARTS
                    }
                };
                next_charts = Instant::now() + wait;
            }
            thread::sleep(UPDATE_EVERY);
        }
    })?;
    Ok(())
}

fn client() -> Result<Client<EspHttpConnection>, Box<dyn Error>> {
    Ok(Client::wrap(EspHttpConnection::new(&Configuration {
        crt_bundle_attach: Some(esp_crt_bundle_attach),
        timeout: Some(Duration::from_secs(10)),
        ..Default::default()
    })?))
}

/// A day in steps of 15 minutes and a week in steps of an hour.
fn fetch_charts(now: u32) -> Result<Charts, Box<dyn Error>> {
    let mut client = client()?;
    Ok(Charts {
        day: get_candles(&mut client, 24 * 4 + 1, 15 * 60, now)?,
        week: get_candles(&mut client, 7 * 24 + 1, 60 * 60, now)?,
    })
}

fn get_candles(
    client: &mut Client<EspHttpConnection>,
    count: usize,
    interval: u32,
    now: u32,
) -> Result<Vec<u32>, Box<dyn Error>> {
    let url = format!(
        "https://api.exchange.coinbase.com/products/BTC-USD/candles?granularity={interval}"
    );
    let mut response = client.get(&url)?.submit()?;
    let status = response.status();
    if status != 200 {
        return Err(format!("the server answered {status}").into());
    }
    let mut candles = Candles::new(count, interval, now);
    // On the heap, because the stack belongs to TLS.
    let mut buffer = vec![0; 1024];
    loop {
        match response.read(&mut buffer)? {
            0 => break,
            n => candles.feed(&buffer[..n]),
        }
    }
    candles
        .finish()
        .ok_or_else(|| "too few prices in the answer".into())
}

fn fetch() -> Result<(u32, u32), Box<dyn Error>> {
    let mut client = client()?;
    Ok((
        get(
            &mut client,
            "https://api.coinbase.com/v2/prices/BTC-USD/spot",
        )?,
        get(
            &mut client,
            "https://api.coinbase.com/v2/prices/BTC-CZK/spot",
        )?,
    ))
}

fn get(client: &mut Client<EspHttpConnection>, url: &str) -> Result<u32, Box<dyn Error>> {
    let mut response = client.get(url)?.submit()?;
    let status = response.status();
    if status != 200 {
        return Err(format!("the server answered {status}").into());
    }
    let mut body = [0; 256];
    let mut len = 0;
    while len < body.len() {
        match response.read(&mut body[len..])? {
            0 => break,
            n => len += n,
        }
    }
    let body = std::str::from_utf8(&body[..len])?;
    amount(body).ok_or_else(|| format!("unexpected answer {body:?}").into())
}

/// The whole part of `"amount":"12345.67"`.
fn amount(body: &str) -> Option<u32> {
    let (_, rest) = body.split_once("\"amount\":\"")?;
    let (number, _) = rest.split_once('"')?;
    let whole = number.split('.').next()?;
    whole.parse().ok().filter(|&n| n > 0)
}
