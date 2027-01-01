//! Bitcoin price from Coinbase. Unlike everything else on the display, it cannot
//! be verified: the price is not in the block chain.
use crate::display;
use embedded_svc::http::client::Client;
use esp_idf_svc::http::client::{Configuration, EspHttpConnection};
use esp_idf_svc::sys::esp_crt_bundle_attach;
use log::{info, warn};
use std::error::Error;
use std::thread;
use std::time::Duration;

const UPDATE_EVERY: Duration = Duration::from_secs(60);
/// TLS needs most of it.
const STACK: usize = 10 * 1024;

pub fn start() -> Result<(), Box<dyn Error>> {
    thread::Builder::new().stack_size(STACK).spawn(|| {
        // Only changes are logged, not every minute.
        let mut working = None;
        loop {
            match fetch() {
                Ok((usd, czk)) => {
                    display::set_price(usd, czk);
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
            thread::sleep(UPDATE_EVERY);
        }
    })?;
    Ok(())
}

fn fetch() -> Result<(u32, u32), Box<dyn Error>> {
    let mut client = Client::wrap(EspHttpConnection::new(&Configuration {
        crt_bundle_attach: Some(esp_crt_bundle_attach),
        timeout: Some(Duration::from_secs(10)),
        ..Default::default()
    })?);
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
