//! Read-only EtherNet/IP explicit messaging. No implicit I/O or write services.
mod wire;

use std::net::SocketAddrV4;

#[derive(Debug, Clone)]
pub struct Device {
    /// The actual UDP responder, never an address supplied by the payload.
    pub address: SocketAddrV4,
    pub vendor: u16,
    pub device_type: u16,
    pub product_code: u16,
    pub major: u8,
    pub minor: u8,
    pub status: u16,
    pub serial: u32,
    pub name: String,
    pub state: u8,
}

mod decode;
pub use decode::{Kind, Measurement, PRESETS, Point, Sample};

mod worker;

use std::{
    collections::VecDeque,
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, TryRecvError},
    },
    time::{Duration, Instant, SystemTime},
};
use worker::Event;

pub const LIMIT: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub host: Ipv4Addr,
    pub port: u16,
    /// Local interface for UDP discovery. TCP follows system routing.
    pub bind: Ipv4Addr,
    pub timeout_ms: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: Ipv4Addr::LOCALHOST,
            port: 44818,
            bind: Ipv4Addr::UNSPECIFIED,
            timeout_ms: 3000,
        }
    }
}

impl Config {
    pub fn validate(self) -> Result<(), String> {
        if self.port == 0
            || self.host.is_unspecified()
            || self.host.is_multicast()
            || self.host.is_broadcast()
        {
            return Err("Specify a unicast IPv4 address and nonzero port".into());
        }
        if self.bind.is_multicast() || self.bind.is_broadcast() {
            return Err("Specify a local IPv4 address or 0.0.0.0".into());
        }
        if !(1..=60_000).contains(&self.timeout_ms) {
            return Err("Timeout must be 1–60000 ms".into());
        }
        Ok(())
    }
    fn peer(self) -> SocketAddrV4 {
        SocketAddrV4::new(self.host, self.port)
    }
    fn timeout(self) -> Duration {
        Duration::from_millis(self.timeout_ms.into())
    }
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub id: u64,
    pub time: SystemTime,
    pub tx: bool,
    pub peer: SocketAddrV4,
    pub udp: bool,
    pub bytes: Vec<u8>,
    pub summary: String,
    pub error: Option<String>,
    pub latency: Option<Duration>,
}

#[derive(Debug)]
pub struct Watch {
    pub point: Point,
    pub name: String,
    pub last: Option<Sample>,
    pub error: Option<String>,
}

impl Watch {
    pub fn quality(&self) -> &'static str {
        match (&self.last, &self.error) {
            (None, None) => "Pending",
            (None, Some(_)) => "Error",
            (Some(_), Some(_)) => "Stale",
            (Some(s), None) if s.measurements.iter().any(|m| m.value.is_none()) => "Invalid",
            (Some(_), None) => "Good",
        }
    }
}

struct Worker {
    jobs: Option<Sender<Point>>,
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
    target: Option<SocketAddrV4>,
    watch: Vec<Watch>,
    // Queue only indices on the UI side. There is at most one read on the wire.
    next: Option<usize>,
    poll: Option<(Duration, Instant)>,
    pub session_id: Option<u32>,
    pub devices: Vec<Device>,
    pub traffic: VecDeque<Frame>,
    pub sample: Option<Sample>,
    pub error: Option<String>,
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
    pub fn connected(&self) -> bool {
        self.session_id.is_some() && !self.closing()
    }
    pub fn polling(&self) -> bool {
        self.poll.is_some()
    }
    pub fn watch(&self) -> &[Watch] {
        &self.watch
    }

    fn start(&mut self, config: Config, discovery: Option<bool>) -> Result<(), String> {
        if self.active() {
            return Err("Close the current operation first".into());
        }
        config.validate()?;
        self.worker = Some(worker::spawn(config, discovery)?);
        self.error = None;
        self.sample = None;
        Ok(())
    }

    pub fn discover(&mut self, config: Config, broadcast: bool) -> Result<(), String> {
        self.start(config, Some(broadcast))?;
        self.devices.clear();
        Ok(())
    }

    pub fn connect(&mut self, config: Config) -> Result<(), String> {
        self.start(config, None)?;
        if self.target != Some(config.peer()) {
            self.watch.clear();
        }
        self.target = Some(config.peer());
        Ok(())
    }

    pub fn disconnect(&mut self) {
        self.stop_poll();
        if let Some(w) = &mut self.worker {
            w.cancel.store(true, Ordering::Release);
            w.jobs = None;
            w.busy = true;
        }
    }

    pub fn cancel(&mut self) {
        self.stop_poll();
        if self.busy() {
            self.disconnect();
        }
    }

    fn ready(&self) -> Result<(), String> {
        if !self.connected() {
            return Err("Connect to a device first".into());
        }
        if self.busy() || self.polling() {
            return Err("Stop the current operation first".into());
        }
        Ok(())
    }

    fn submit(&mut self, point: Point) -> Result<(), String> {
        let worker = self.worker.as_mut().ok_or("No worker")?;
        worker
            .jobs
            .as_ref()
            .ok_or("Closing")?
            .send(point)
            .map_err(|_| "Worker stopped")?;
        worker.busy = true;
        Ok(())
    }

    pub fn read(&mut self, point: Point) -> Result<(), String> {
        self.ready()?;
        point.validate()?;
        self.submit(point)?;
        self.sample = None;
        self.error = None;
        Ok(())
    }

    pub fn add(&mut self, point: Point, name: String) -> Result<(), String> {
        self.ready()?;
        point.validate()?;
        if self.watch.iter().any(|w| w.point == point) {
            return Ok(());
        }
        if self.watch.len() >= LIMIT {
            return Err("Watch list full (256 attributes)".into());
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

    pub fn refresh(&mut self) -> Result<(), String> {
        self.ready()?;
        let first = self
            .watch
            .first()
            .ok_or("Add an attribute to watch first")?;
        self.submit(first.point)?;
        self.next = Some(1);
        self.error = None;
        Ok(())
    }

    pub fn start_poll(&mut self, ms: u32) -> Result<(), String> {
        if ms < 100 {
            return Err("Minimum poll interval is 100 ms".into());
        }
        self.refresh()?;
        self.poll = Some((Duration::from_millis(ms.into()), Instant::now()));
        Ok(())
    }

    /// Let an outstanding request finish, but schedule no more reads.
    pub fn stop_poll(&mut self) {
        self.poll = None;
        self.next = None;
    }

    fn close(&mut self, error: Option<String>) {
        self.worker = None;
        self.stop_poll();
        self.sample = None;
        if self.session_id.take().is_some() {
            for w in &mut self.watch {
                if w.error.is_none() {
                    w.error = Some(error.clone().unwrap_or_else(|| "Session closed".into()));
                }
            }
        }
        self.error = error;
    }

    fn received(&mut self, point: Point, result: Result<Sample, String>) {
        let error = match &result {
            Ok(sample) => sample.decode_error.clone(),
            Err(e) => Some(e.clone()),
        };
        if error.is_some() {
            self.error = error.clone();
        }
        if let Some(w) = self.watch.iter_mut().find(|w| w.point == point) {
            w.error = error;
            if w.error.is_none() {
                w.last = result.as_ref().ok().cloned();
            }
        }
        if self.next.is_none() || self.sample.as_ref().is_some_and(|s| s.point == point) {
            self.sample = result.ok();
        }
    }

    pub fn tick(&mut self) {
        while let Some(w) = &mut self.worker {
            match w.events.try_recv() {
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.close(Some("EtherNet/IP worker stopped".into()))
                }
                Ok(Event::Frame(f)) => {
                    if self.traffic.len() == LIMIT {
                        self.traffic.pop_front();
                    }
                    self.traffic.push_back(f);
                }
                Ok(Event::Closed(err)) => self.close(err),
                Ok(_) if w.jobs.is_none() => continue,
                Ok(Event::Opened(id)) => {
                    w.busy = false;
                    self.session_id = Some(id);
                }
                Ok(Event::Device(d)) => self.devices.push(d),
                Ok(Event::Reading(point, result)) => {
                    w.busy = false;
                    self.received(point, result);
                }
            }
        }
        if self.busy() || !self.connected() {
            return;
        }
        if let Some(i) = self.next.take()
            && let Some(w) = self.watch.get(i)
        {
            match self.submit(w.point) {
                Ok(()) => self.next = Some(i + 1),
                Err(e) => {
                    self.error = Some(e);
                    self.stop_poll();
                }
            }
        } else if let Some((interval, start)) = self.poll
            && start.elapsed() >= interval
        {
            self.poll = None;
            match self.refresh() {
                Ok(()) => self.poll = Some((interval, Instant::now())),
                Err(e) => self.error = Some(e),
            }
        }
    }
}
