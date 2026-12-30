//! Shared protocol session for the desktop and MCP front ends.
pub mod bacnet;
pub mod ethernetip;
pub mod goose;
pub mod modbus;
pub mod mqtt;
mod profiles;
pub mod profinet;
pub mod reports;
mod sample;
pub mod scl;
mod serial;
mod session;
pub mod snmp;
pub use sample::{export_csv, now as now_utc};
use serde::{Deserialize, Serialize};
pub use session::Session;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub connect_ms: u32,
    pub request_ms: u32,
    pub poll_ms: u32,
    pub points: Vec<Point>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            host: String::new(),
            port: 102,
            connect_ms: 5000,
            request_ms: 3000,
            poll_ms: 1000,
            points: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Point {
    pub reference: String,
    pub fc: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Sample {
    pub profile_id: String,
    pub point: Point,
    pub observed: String,
    pub kind: String,
    pub value: String,
    pub quality: Option<u16>,
    pub timestamp: Option<String>,
    pub timestamp_raw: Option<[u8; 8]>,
    pub error: Option<String>,
    pub quality_error: Option<String>,
    pub timestamp_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Watch {
    pub point: Point,
    pub latest: Option<Sample>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Activity {
    pub time: String,
    pub source: String,
    pub message: String,
    pub error: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    pub profiles: Vec<Profile>,
    pub active: Option<String>,
    pub connected: bool,
    pub polling: bool,
    pub watches: Vec<Watch>,
    pub log: Vec<Activity>,
    pub generation: u64,
}

#[derive(Clone, Debug, Serialize)]
pub enum Command {
    Save(Profile),
    Delete(String),
    Connect(String),
    Disconnect,
    Browse {
        domain: Option<String>,
        after: Option<String>,
    },
    Read(Point),
    WatchAdd(Point),
    WatchRemove(Point),
    Poll(bool),
    ReportDiscover,
    ReportInspect(String),
    ReportStart {
        reference: String,
        inspection_id: u64,
    },
    ReportStop,
}

#[derive(Clone, Debug, Serialize)]
#[allow(
    clippy::large_enum_variant,
    reason = "Each request has a single reply, usually a sample. Keep samples inline."
)]
pub enum Reply {
    Ok,
    Sample(Sample),
    Page { names: Vec<String>, more: bool },
}

pub fn quality_label(q: u16) -> &'static str {
    match q & 3 {
        0 => "Good",
        1 => "Reserved",
        2 => "Invalid",
        _ => "Questionable",
    }
}

pub fn utc_time(time: std::time::SystemTime) -> String {
    let t = time::OffsetDateTime::from(time);
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        t.hour(),
        t.minute(),
        t.second(),
        t.millisecond()
    )
}
