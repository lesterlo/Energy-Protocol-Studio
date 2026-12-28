//! Single-link, read-only BACnet session. The UI drains events on every workspace.
mod properties;
mod worker;
pub use ::bacnet::{Address, Device, Property, Reading, Traffic, Value};
pub use properties::*;
use std::{
    collections::VecDeque,
    net::SocketAddrV4,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, TryRecvError},
    },
    time::{Duration, Instant, SystemTime},
};
use worker::{Event, Job};

/// Open an 8N1 serial port and run MS/TP at the configured bus speed.
pub fn open_mstp(
    path: &str,
    baud: u32,
    mac: u8,
    max_master: u8,
    max_info: u8,
) -> std::io::Result<::bacnet::Link> {
    ::bacnet::validate_mstp(baud, mac, max_master, max_info)?;
    let port = crate::serial::builder(path, baud).open()?;
    ::bacnet::Link::serial(port, baud, mac, max_master, max_info)
}

pub use crate::utc_time as utc;

pub const PAGE_SIZE: u32 = 32;
pub const WATCH_LIMIT: usize = 256;

#[derive(Debug, Clone)]
pub enum Transport {
    Ip {
        bind: SocketAddrV4,
        broadcast: SocketAddrV4,
    },
    Mstp {
        path: String,
        baud: u32,
        mac: u8,
        max_master: u8,
        max_info_frames: u8,
    },
}

#[derive(Debug, Clone)]
pub struct Config {
    pub transport: Transport,
    pub timeout_ms: u32,
    pub retries: u8,
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=60_000).contains(&self.timeout_ms) || self.retries > 5 {
            return Err("Use a timeout of 1–60000 ms and 0–5 retries".into());
        }
        match &self.transport {
            Transport::Ip { bind, broadcast } => {
                if bind.ip().is_multicast()
                    || bind.ip().is_broadcast()
                    || broadcast.port() == 0
                    || broadcast.ip().is_unspecified()
                    || broadcast.ip().is_multicast()
                {
                    return Err("Use a local IPv4 address and a valid broadcast destination".into());
                }
            }
            Transport::Mstp {
                path,
                baud,
                mac,
                max_master,
                max_info_frames,
            } => {
                if path.trim().is_empty() || path.contains('\0') || *baud == 0 {
                    return Err("Specify a serial port and nonzero baud rate".into());
                }
                if *mac > *max_master || !(1..=127).contains(max_master) || *max_info_frames == 0 {
                    return Err(
                        "Use Max Master 1–127, local MAC ≤ Max Master and Max Info Frames ≥ 1"
                            .into(),
                    );
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Object {
    pub object_type: u16,
    pub instance: u32,
    pub name: String,
}

#[derive(Debug)]
pub struct Page {
    pub device: Device,
    pub count: u32,
    pub start: u32,
    pub objects: Vec<Object>,
    pub errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub address: Address,
    pub property: Property,
}

fn unicast(address: Address) -> bool {
    match address {
        Address::Broadcast => false,
        Address::Ip(addr) => {
            addr.port() != 0
                && !addr.ip().is_multicast()
                && !addr.ip().is_unspecified()
                && !addr.ip().is_broadcast()
        }
        Address::Mstp(mac) => mac != 255,
    }
}

impl Point {
    pub fn validate(self) -> Result<(), String> {
        let p = self.property;
        if !unicast(self.address)
            || p.object_type > 1023
            || p.instance > 0x3f_ffff
            || p.property_id > 0xff_ffff
            || p.array_index == Some(u32::MAX)
        {
            return Err("Use a unicast address, 10-bit type, 22-bit instance and 24-bit property ID. Array index must be less than 4294967295".into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Sample {
    pub point: Point,
    pub time: SystemTime,
    pub latency: Duration,
    pub readings: Vec<Reading>,
}

#[derive(Debug)]
pub struct Watch {
    pub point: Point,
    pub name: String,
    pub last: Option<Sample>,
    pub error: Option<String>,
}

impl Watch {
    fn update(&mut self, result: Result<Sample, String>) {
        match result {
            Ok(s) => {
                self.error = None;
                self.last = Some(s);
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn quality(&self) -> String {
        match (&self.last, &self.error) {
            (Some(_), Some(_)) => "Stale".into(),
            (None, Some(_)) => "Error".into(),
            (None, None) => "Pending".into(),
            (Some(last), None) => quality(&last.readings),
        }
    }
}

struct Worker {
    jobs: Option<Sender<Job>>,
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    busy: bool,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub struct Session {
    worker: Option<Worker>,
    poll: Option<(Duration, Instant)>,
    pub local: Option<Address>,
    pub devices: Vec<Device>,
    names: std::collections::HashMap<(Address, u32), String>,
    pub page: Option<Page>,
    pub sample: Option<Sample>,
    pub error: Option<String>,
    pub traffic: VecDeque<Traffic>,
    watch: Vec<Watch>,
}

impl Session {
    pub fn active(&self) -> bool {
        self.worker.is_some()
    }
    pub fn busy(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.busy)
    }
    pub fn closing(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.jobs.is_none())
    }
    pub fn polling(&self) -> bool {
        self.poll.is_some()
    }
    pub fn device_name(&self, device: &Device) -> Option<&str> {
        self.names
            .get(&(device.address, device.instance))
            .map(String::as_str)
    }

    pub fn watch(&self) -> &[Watch] {
        &self.watch
    }

    pub fn connect(&mut self, config: Config) -> Result<(), String> {
        if self.active() {
            return Err("Close the current link first".into());
        }
        config.validate()?;
        *self = Self {
            worker: Some(worker::spawn(config)?),
            ..Default::default()
        };
        Ok(())
    }

    pub fn disconnect(&mut self) {
        self.cancel();
        if let Some(worker) = &mut self.worker {
            worker.jobs = None;
            worker.busy = true;
        }
    }

    pub fn cancel(&mut self) {
        self.poll = None;
        if let Some(w) = &self.worker
            && self.local.is_some()
            && w.busy
        {
            w.cancel.store(true, Ordering::Release);
        }
    }

    fn ready(&self) -> Result<(), String> {
        if self.local.is_none() || self.closing() {
            return Err("Open a link first".into());
        }
        if self.busy() || self.polling() {
            return Err("Stop the current operation first".into());
        }
        Ok(())
    }

    fn submit(&mut self, job: Job) -> Result<(), String> {
        self.ready()?;
        let worker = self.worker.as_mut().ok_or("BACnet worker unavailable")?;
        worker
            .jobs
            .as_ref()
            .ok_or("Link closing")?
            .send(job)
            .map_err(|_| "BACnet worker stopped")?;
        worker.busy = true;
        self.error = None;
        Ok(())
    }

    pub fn discover(
        &mut self,
        target: Address,
        low: Option<u32>,
        high: Option<u32>,
    ) -> Result<(), String> {
        if target != Address::Broadcast
            && (!unicast(target)
                || matches!(target, Address::Mstp(128..))
                || Some(target) == self.local)
        {
            return Err(
                "Use another device’s unicast IPv4 address and port or master MAC 0–127".into(),
            );
        }
        if low.unwrap_or(0) > high.unwrap_or(0x3f_ffff) || high > Some(0x3f_ffff) {
            return Err("Device IDs must be ordered and within 0–4194303".into());
        }
        self.submit(Job::Discover(target, low, high))?;
        self.devices.clear();
        self.names.clear();
        self.sample = None;
        self.page = None;
        Ok(())
    }

    pub fn browse(&mut self, device: Device, start: u32) -> Result<(), String> {
        if !unicast(device.address) {
            return Err("Browse a single device address".into());
        }
        if start == 0 || start == u32::MAX {
            return Err("Object list starts at index 1".into());
        }
        self.submit(Job::Browse(device, start))?;
        self.sample = None;
        self.page = None;
        Ok(())
    }

    pub fn read(&mut self, point: Point, inspect: bool) -> Result<(), String> {
        point.validate()?;
        self.submit(Job::Read(point, inspect))?;
        self.sample = None;
        Ok(())
    }

    pub fn add(&mut self, point: Point, name: String) -> Result<(), String> {
        self.ready()?;
        point.validate()?;
        if self.watch.iter().any(|w| w.point == point) {
            return Ok(());
        }
        if self.watch.len() >= WATCH_LIMIT {
            return Err("Watch list full (256 properties)".into());
        }
        self.watch.push(Watch {
            point,
            name,
            last: None,
            error: None,
        });
        Ok(())
    }

    pub fn remove(&mut self, point: Point) -> Result<(), String> {
        self.ready()?;
        self.watch.retain(|w| w.point != point);
        Ok(())
    }

    fn cycle(&mut self) -> Result<(), String> {
        if self.watch.is_empty() {
            return Err("Add a property to watch first".into());
        }
        self.submit(Job::Poll(self.watch.iter().map(|w| w.point).collect()))
    }

    pub fn poll(&mut self, interval_ms: Option<u32>) -> Result<(), String> {
        if interval_ms.is_some_and(|ms| ms < 100) {
            return Err("Minimum poll interval is 100 ms".into());
        }
        self.cycle()?;
        self.poll = interval_ms.map(|ms| (Duration::from_millis(ms.into()), Instant::now()));
        Ok(())
    }

    fn closed(&mut self, error: Option<String>) {
        self.worker = None;
        self.poll = None;
        self.local = None;
        self.error = error;
        self.sample = None;
        for w in &mut self.watch {
            w.error = Some("Link closed".into());
        }
    }

    /// Advance the schedule after a cycle finishes. Skip missed ticks instead
    /// of queuing work when the device responds slower than the chosen rate.
    pub fn refresh(&mut self) {
        while let Some(w) = &mut self.worker {
            match w.events.try_recv() {
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.closed(Some("BACnet worker stopped".into()))
                }
                Ok(Event::Closed(err)) => self.closed(err),
                Ok(_) if w.jobs.is_none() => continue,
                Ok(Event::Opened(address)) => {
                    self.local = Some(address);
                    w.busy = false;
                }
                Ok(Event::Devices(devices)) => self.devices = devices,
                Ok(Event::Name(address, id, name)) => {
                    self.names.insert((address, id), name);
                }
                Ok(Event::Page(page)) => {
                    let d = &page.device;
                    if let Some(o) = page.objects.iter().find(|o| {
                        o.object_type == DEVICE && o.instance == d.instance && !o.name.is_empty()
                    }) {
                        self.names.insert((d.address, d.instance), o.name.clone());
                    }
                    self.page = Some(page);
                }
                Ok(Event::Sample(s)) => self.sample = Some(s),
                Ok(Event::Watch(index, result)) => self.watch[index].update(result),
                Ok(Event::Finished(error, traffic)) => {
                    w.busy = false;
                    w.cancel.store(false, Ordering::Release);
                    self.error = error;
                    self.traffic.extend(traffic);
                    self.traffic.drain(..self.traffic.len().saturating_sub(256));
                }
            }
        }
        if let Some((interval, start)) = self.poll
            && !self.busy()
            && start.elapsed() >= interval
        {
            self.poll = None;
            match self.cycle() {
                Ok(()) => self.poll = Some((interval, Instant::now())),
                Err(e) => self.error = Some(e),
            }
        }
    }
}

#[cfg(test)]
mod tests;
