//! Thread-confined MMS associations. A call pumps the native state
//! machine until completion or timeout. Drop closes and destroys the association.
mod bridge;
pub mod goose;
pub mod reports;

use bridge::ffi;
use serde::{Serialize, Serializer};
use std::{
    fmt::{self, Display},
    net::{Ipv4Addr, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Debug)]
pub struct Error(String);

impl Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<cxx::Exception> for Error {
    fn from(value: cxx::Exception) -> Self {
        Self(value.to_string())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub names: Vec<String>,
    pub more: bool,
}

fn decimal<T: Display, S: Serializer>(number: &T, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(number)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Value {
    Boolean(bool),
    Integer(#[serde(serialize_with = "decimal")] i64),
    Unsigned(#[serde(serialize_with = "decimal")] u64),
    Float32(#[serde(serialize_with = "decimal")] f32),
    Float64(#[serde(serialize_with = "decimal")] f64),
    Quality(u16),
    BitString(String),
    UtcTime([u8; 8]),
    String(String),
}

impl Value {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Boolean(_) => "Boolean",
            Self::Integer(_) => "Integer",
            Self::Unsigned(_) => "Unsigned",
            Self::Float32(_) => "Float32",
            Self::Float64(_) => "Float64",
            Self::Quality(_) => "Quality",
            Self::BitString(_) => "BitString",
            Self::UtcTime(_) => "UtcTime",
            Self::String(_) => "String",
        }
    }
}

impl Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Boolean(v) => v.fmt(f),
            Self::Integer(v) => v.fmt(f),
            Self::Unsigned(v) => v.fmt(f),
            Self::Float32(v) => v.fmt(f),
            Self::Float64(v) => v.fmt(f),
            Self::Quality(v) => write!(f, "0x{v:04x}"),
            Self::BitString(v) | Self::String(v) => f.write_str(v),
            Self::UtcTime(bytes) => {
                for byte in bytes {
                    write!(f, "{byte:02x}")?;
                }
                Ok(())
            }
        }
    }
}

/// Shared cancellation flag only. The association itself stays on its owner thread.
#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

pub struct Client {
    native: cxx::UniquePtr<ffi::Connection>,
    lease: Option<reports::Lease>,
    uncertain: bool,
}

/// The pinned library uses AF_INET. Keep the blocking resolver off the native
/// thread so name lookup consumes the same deadline as TCP and MMS setup.
fn resolve(host: &str, timeout: Duration, cancel: &Cancellation) -> Result<Ipv4Addr, Error> {
    if let Ok(ip) = host.parse() {
        return Ok(ip);
    }
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
    {
        return Err(Error("Expected an IPv4 address or DNS hostname".into()));
    }
    let host = host.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("mms-dns".into())
        .spawn(move || {
            let ip = (host.as_str(), 0)
                .to_socket_addrs()
                .ok()?
                .find_map(|address| match address.ip() {
                    std::net::IpAddr::V4(ip) => Some(ip),
                    _ => None,
                });
            tx.send(ip).ok()
        })
        .map_err(|e| Error(e.to_string()))?;
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.cancelled() {
            return Err(Error("Cancelled".into()));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining.min(Duration::from_millis(20))) {
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
            Ok(Some(ip)) => return Ok(ip),
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(Error("DNS lookup timeout".into())),
            _ => return Err(Error("Cannot resolve hostname to IPv4".into())),
        }
    }
}

fn milliseconds(timeout: Duration) -> Result<u32, Error> {
    match timeout.as_millis() {
        ms @ 1..=60_000 => Ok(ms as u32),
        _ => Err(Error("MMS timeout must be 1..=60000 ms".into())),
    }
}

fn identifier(name: &str) -> Result<&str, Error> {
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error(
            "Expected an MMS identifier of 1–64 printable ASCII characters".into(),
        ));
    }
    Ok(name)
}

/// An MMS read of SBO under CO can select a control. Restrict reads to
/// ordinary data attributes, excluding control and service blocks entirely.
pub fn readable(domain: &str, variable: &str) -> bool {
    fn token(part: &str) -> bool {
        part.starts_with(|c: char| c.is_ascii_alphabetic())
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }
    let mut parts = variable.split('$');
    domain.len() <= 64
        && token(domain)
        && variable.len() <= 64
        && parts.next().is_some_and(token)
        && matches!(
            parts.next(),
            Some("ST" | "MX" | "SP" | "SV" | "CF" | "DC" | "SG" | "SE" | "SR" | "OR" | "BL" | "EX")
        )
        && parts.next().is_some_and(token)
        && parts.next().is_some_and(token)
        && parts.all(token)
}

impl Client {
    pub fn connect(
        host: &str,
        port: u16,
        connect_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Self, Error> {
        Self::connect_cancellable(
            host,
            port,
            connect_timeout,
            request_timeout,
            Cancellation::default(),
        )
    }

    pub fn connect_cancellable(
        host: &str,
        port: u16,
        connect_timeout: Duration,
        request_timeout: Duration,
        cancel: Cancellation,
    ) -> Result<Self, Error> {
        if port == 0 {
            return Err(Error("Port must be nonzero".into()));
        }
        milliseconds(connect_timeout)?;
        let request = milliseconds(request_timeout)?;
        let start = Instant::now();
        let ip = resolve(host, connect_timeout, &cancel)?;
        let remaining = connect_timeout.saturating_sub(start.elapsed());
        let connect = milliseconds(remaining).map_err(|_| Error("MMS connect timeout".into()))?;
        Ok(Self {
            native: ffi::connect(&ip.to_string(), port, connect, request, Box::new(cancel))?,
            lease: None,
            uncertain: false,
        })
    }

    pub fn is_connected(&self) -> bool {
        self.native.is_connected()
    }

    pub fn domains(&mut self, after: Option<&str>) -> Result<Page, Error> {
        self.browse("", after)
    }

    pub fn variables(&mut self, domain: &str, after: Option<&str>) -> Result<Page, Error> {
        self.browse(identifier(domain)?, after)
    }

    fn browse(&mut self, domain: &str, after: Option<&str>) -> Result<Page, Error> {
        let cursor = after.map(identifier).transpose()?.unwrap_or_default();
        let page = self.native.pin_mut().browse(domain, cursor)?;
        for name in &page.names {
            identifier(name)?;
        }
        Ok(Page {
            names: page.names,
            more: page.more,
        })
    }

    pub fn read(&mut self, domain: &str, variable: &str) -> Result<Value, Error> {
        if !readable(domain, variable) {
            return Err(Error(
                "Expected an ordinary data attribute. Controls and service blocks are disabled"
                    .into(),
            ));
        }
        let value = self
            .native
            .pin_mut()
            .read(identifier(domain)?, identifier(variable)?)?;
        value.try_into()
    }
}

impl TryFrom<ffi::Scalar> for Value {
    type Error = Error;

    fn try_from(value: ffi::Scalar) -> Result<Self, Error> {
        use ffi::Kind;
        Ok(match value.kind {
            Kind::Boolean => Value::Boolean(value.unsigned_value != 0),
            Kind::Integer => Value::Integer(value.integer),
            Kind::Unsigned => Value::Unsigned(value.unsigned_value),
            Kind::Float32 => Value::Float32(value.number as f32),
            Kind::Float64 => Value::Float64(value.number),
            Kind::Quality => Value::Quality(value.unsigned_value as u16),
            Kind::BitString => Value::BitString(value.text),
            Kind::UtcTime => Value::UtcTime(value.time),
            Kind::String => Value::String(value.text),
            _ => return Err(Error("Unsupported MMS value".into())),
        })
    }
}

#[cfg(feature = "fixture")]
pub struct Fixture(cxx::UniquePtr<ffi::Server>);

#[cfg(feature = "fixture")]
impl Fixture {
    pub fn start(port: u16) -> Result<Self, Error> {
        Ok(Self(ffi::start_fixture(port, true, false)?))
    }

    pub fn preassigned(port: u16) -> Result<Self, Error> {
        Ok(Self(ffi::start_fixture(port, true, true)?))
    }

    pub fn without_optional_attributes(port: u16) -> Result<Self, Error> {
        Ok(Self(ffi::start_fixture(port, false, false)?))
    }

    pub fn access(&self) -> Vec<String> {
        self.0.access()
    }

    pub fn access_policy(&mut self, deny: &str, delay_enable_ms: u32) {
        self.0.pin_mut().access_policy(deny, delay_enable_ms);
    }

    pub fn update(&mut self, mag: f32) {
        self.0.pin_mut().update(mag);
    }
}

#[cfg(all(test, feature = "fixture"))]
mod probe;
