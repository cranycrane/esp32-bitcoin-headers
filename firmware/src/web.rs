//! Web page with the status, charts and settings, for the local network only.
//!
//! There is no password, so anybody in the network can use it. What must not
//! work is a foreign web page that acts through a visitor's browser. See `check`.
use crate::settings::{self, Network, Settings};
use crate::status;
use crate::{alert, screen::State};
use embedded_svc::{
    http::{Headers, Method},
    io::Write as _,
};
use esp_idf_svc::http::server::{Configuration, EspHttpConnection, EspHttpServer, Request};
use esp_idf_svc::sys::{
    esp_get_free_heap_size, esp_get_minimum_free_heap_size, esp_timer_get_time,
    esp_wifi_sta_get_ap_info, wifi_ap_record_t, ESP_OK,
};
use headers_core::unix_time;
use log::info;
use std::error::Error;
use std::fmt::Write as _;
use std::net::Ipv4Addr;

const PAGE: &str = include_str!("../assets/index.html");
/// Same as `CONFIG_LWIP_LOCAL_HOSTNAME`.
const HOST_NAME: &str = "esp32-headers";
const HTML: [(&str, &str); 4] = [
    ("Content-Type", "text/html; charset=utf-8"),
    ("Cache-Control", "no-cache"),
    ("X-Frame-Options", "DENY"),
    (
        "Content-Security-Policy",
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
         connect-src 'self'; img-src data:; frame-ancestors 'none'",
    ),
];
const JSON: [(&str, &str); 2] = [
    ("Content-Type", "application/json"),
    ("Cache-Control", "no-store"),
];
const TEXT: [(&str, &str); 1] = [("Content-Type", "text/plain; charset=utf-8")];
/// More than the longest network name and password.
const BODY_MAX: usize = 256;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type Connection<'r, 'c> = Request<&'r mut EspHttpConnection<'c>>;

/// The page works until the returned server is dropped.
pub fn start() -> Result<EspHttpServer<'static>> {
    let mut server = EspHttpServer::new(&Configuration {
        stack_size: 8 * 1024,
        ..Default::default()
    })?;
    server.fn_handler("/", Method::Get, |request| -> Result<()> {
        let mut response = request.into_response(200, None, &HTML)?;
        response.write_all(PAGE.as_bytes())?;
        Ok(())
    })?;
    server.fn_handler("/api/status", Method::Get, |request| {
        answer(request, |_| Ok(status_json()))
    })?;
    server.fn_handler("/api/charts", Method::Get, |request| {
        answer(request, |_| Ok(charts_json()))
    })?;
    server.fn_handler("/api/settings", Method::Post, |request| {
        answer(request, |body| {
            let new = Settings::parse(body).ok_or("Invalid settings")?;
            settings::set(new).map_err(|_| "The settings could not be saved")?;
            Ok("{}".into())
        })
    })?;
    server.fn_handler("/api/test", Method::Post, |request| {
        answer(request, |_| {
            alert::test();
            Ok("{}".into())
        })
    })?;
    server.fn_handler("/api/wifi", Method::Post, |request| {
        answer(request, |body| {
            settings::want_network(Network::parse(body)?);
            Ok("{}".into())
        })
    })?;
    info!("The web page is ready");
    Ok(server)
}

/// Answers with the JSON from `run`, or with its error.
fn answer(
    mut request: Connection,
    run: impl FnOnce(&str) -> std::result::Result<String, &'static str>,
) -> Result<()> {
    if let Err(problem) = check(&request) {
        request
            .into_response(403, None, &TEXT)?
            .write_all(problem.as_bytes())?;
        return Ok(());
    }
    let mut body = [0; BODY_MAX];
    let result = match read_body(&mut request, &mut body)? {
        Some(body) => run(body),
        None => Err("The request is too long or is not text"),
    };
    match result {
        Ok(json) => request
            .into_response(200, None, &JSON)?
            .write_all(json.as_bytes())?,
        Err(problem) => request
            .into_response(400, None, &TEXT)?
            .write_all(problem.as_bytes())?,
    }
    Ok(())
}

/// Keeps foreign web pages out. A browser lets them send only simple requests to
/// us, without headers of their own. They could also point their own host name to
/// our address, so the name must be ours.
fn check(request: &Connection) -> std::result::Result<(), &'static str> {
    let host = request.header("Host").unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    if host.parse::<Ipv4Addr>().is_err() && !host.eq_ignore_ascii_case(HOST_NAME) {
        return Err("Open the page by its IP address");
    }
    if request.method() != Method::Get && request.header("X-Headers-Page").is_none() {
        return Err("Only the page itself can change settings");
    }
    Ok(())
}

/// `None` if it does not fit or is not text.
fn read_body<'b>(request: &mut Connection, body: &'b mut [u8]) -> Result<Option<&'b str>> {
    let length = request.content_len().unwrap_or(0) as usize;
    let Some(body) = body.get_mut(..length) else {
        return Ok(None);
    };
    let mut read = 0;
    while read < length {
        match request.read(&mut body[read..])? {
            0 => return Ok(None),
            n => read += n,
        }
    }
    Ok(std::str::from_utf8(body).ok())
}

fn status_json() -> String {
    let mut out = String::with_capacity(768);
    {
        let status = status::lock();
        let state = match status.state() {
            State::Wifi => "wifi",
            State::Syncing => "syncing",
            State::Live => "live",
            State::Offline => "offline",
        };
        // Writing to a string cannot fail.
        let _ = write!(
            out,
            r#"{{"state":"{state}","height":{},"tip":"{}","tip_time":{},"epoch_start":{},"#,
            status.height, status.tip, status.tip_time, status.epoch_start
        );
        if let Some((usd, czk)) = status.price() {
            let _ = write!(out, r#""usd":{usd},"czk":{czk},"#);
        }
        out.push_str(r#""nodes":["#);
        for (i, node) in status.nodes.iter().enumerate() {
            let comma = if i > 0 { "," } else { "" };
            let _ = write!(out, r#"{comma}"{node}""#);
        }
        out.push_str("],");
    }
    let (network, message) = settings::wifi_status();
    let s = settings::get();
    // SAFETY: these functions only read counters.
    let (free, lowest, uptime) = unsafe {
        (
            esp_get_free_heap_size(),
            esp_get_minimum_free_heap_size(),
            esp_timer_get_time() / 1_000_000,
        )
    };
    let _ = write!(
        out,
        r#""now":{},"uptime":{uptime},"ram_free":{free},"ram_lowest":{lowest},"signal":{},"network":{},"message":{},"settings":[{},{},{},{},{}],"version":"{}"}}"#,
        unix_time().unwrap_or(0),
        signal().map_or("null".into(), |s| s.to_string()),
        quote(&network),
        quote(&message),
        s.sound as u8,
        s.light as u8,
        s.bright as u8,
        s.quiet_from,
        s.quiet_until,
        env!("CARGO_PKG_VERSION"),
    );
    out
}

fn charts_json() -> String {
    let status = status::lock();
    let charts = status.charts();
    let mut out = String::with_capacity(32 + 7 * (charts.day.len() + charts.week.len()));
    for (name, points) in [("{\"day\":[", &charts.day), ("],\"week\":[", &charts.week)] {
        out.push_str(name);
        for (i, point) in points.iter().enumerate() {
            let comma = if i > 0 { "," } else { "" };
            let _ = write!(out, "{comma}{point}");
        }
    }
    out.push_str("]}");
    out
}

/// Strength of the Wi-Fi signal in dBm.
fn signal() -> Option<i8> {
    let mut info = wifi_ap_record_t::default();
    // SAFETY: the pointer is valid; without a connection it returns an error.
    let result = unsafe { esp_wifi_sta_get_ap_info(&mut info) };
    (result == ESP_OK).then_some(info.rssi)
}

/// Text as a JSON string.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
