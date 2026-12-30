use super::{
    AuthProtocol, Oid, PrivProtocol, SecurityLevel, Value, VarBind,
    worker::{self, Event, Peer, Query},
};
use std::{
    collections::VecDeque,
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    runtime::{Builder, Runtime},
    sync::mpsc,
    task::JoinHandle,
};

pub const LIMIT: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Version {
    V2c,
    V3,
}

/// In-memory configuration only. Deliberately neither Debug nor serializable.
#[derive(Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub timeout_ms: u32,
    pub retries: u32,
    pub version: Version,
    pub community: String,
    pub username: String,
    pub level: SecurityLevel,
    pub auth: AuthProtocol,
    pub privacy: PrivProtocol,
    pub auth_password: String,
    pub priv_password: String,
    pub context: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 161,
            timeout_ms: 2000,
            retries: 1,
            version: Version::V2c,
            community: "public".into(),
            username: String::new(),
            level: SecurityLevel::AuthPriv,
            auth: AuthProtocol::Sha256,
            privacy: PrivProtocol::Aes128,
            auth_password: String::new(),
            priv_password: String::new(),
            context: String::new(),
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.host.trim().is_empty() || self.host.len() > 255 || self.port == 0 {
            return Err("Enter a UDP host and nonzero port".into());
        }
        if !(1..=60_000).contains(&self.timeout_ms) || self.retries > 5 {
            return Err("Use a timeout of 1–60000 ms and 0–5 retries".into());
        }
        match self.version {
            Version::V2c if self.community.is_empty() || self.community.len() > 255 => {
                Err("Community must contain 1–255 bytes".into())
            }
            Version::V3 if !(1..=32).contains(&self.username.len()) || self.context.len() > 32 => {
                Err("USM username must contain 1–32 bytes and context at most 32 bytes".into())
            }
            Version::V3
                if self.level != SecurityLevel::NoAuthNoPriv && self.auth_password.len() < 8 =>
            {
                Err("Authentication passphrase requires at least 8 bytes".into())
            }
            Version::V3
                if self.level == SecurityLevel::AuthPriv
                    && matches!(self.privacy, PrivProtocol::Des | PrivProtocol::Des3) =>
            {
                Err("Use AES privacy".into())
            }
            Version::V3
                if self.level == SecurityLevel::AuthPriv && self.priv_password.len() < 8 =>
            {
                Err("Privacy passphrase requires at least 8 bytes".into())
            }
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operation {
    Get,
    GetNext,
    GetBulk,
    Walk,
    BulkWalk,
    Watch,
}

impl Operation {
    pub(super) fn row_status(self, count: usize) -> String {
        let unit = if count == 1 { "row" } else { "rows" };
        format!("{self} • {count} {unit}")
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Get => "GET",
            Self::GetNext => "GETNEXT",
            Self::GetBulk => "GETBULK",
            Self::Walk => "WALK",
            Self::BulkWalk => "BULKWALK",
            Self::Watch => "Watch GET",
        })
    }
}

pub struct Watch {
    pub oid: Oid,
    /// Last successful sample, preserved when the next read fails.
    pub latest: Option<Value>,
    pub observed: Option<String>,
    pub latency: Option<Duration>,
    pub error: Option<String>,
}

/// One side of a logical exchange. Retry and discovery bytes are aggregated.
/// A local outcome (timeout or cancellation) has both direction flags false.
pub struct Frame {
    pub id: u64,
    pub time: String,
    pub tx: bool,
    pub received: bool,
    pub bytes: u64,
    pub operation: Operation,
    pub status: String,
    pub latency: Option<Duration>,
    pub bindings: Vec<VarBind>,
}

struct Pending {
    task: JoinHandle<()>,
    events: mpsc::Receiver<Event>,
    op: Option<Operation>,
    started: Instant,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Single-flight manager. Each task has its own bounded event queue. Dropping
/// Pending disconnects that queue, so cancelled generations cannot publish.
#[derive(Default)]
pub struct Session {
    pub ready: bool,
    pub busy: bool,
    pub responded: bool,
    pub polling: bool,
    pub status: String,
    pub error: Option<String>,
    pub results: Vec<VarBind>,
    pub watches: Vec<Watch>,
    pub traffic: VecDeque<Frame>,
    pub sequence: u64,
    pub elapsed: Option<Duration>,
    pub observed: Option<String>,
    target: Option<(String, u16)>,
    peer: Option<Arc<Peer>>,
    runtime: Option<Runtime>,
    pending: Option<Pending>,
    poll_interval: Duration,
    next_poll: Option<Instant>,
    next_id: u64,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.pending = None;
        self.peer = None;
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

impl Session {
    pub fn connect(&mut self, mut config: Config) -> Result<(), String> {
        config.host = config.host.trim().to_owned();
        config.validate()?;
        if self.runtime.is_none() {
            self.runtime = Some(
                Builder::new_multi_thread()
                    .enable_all()
                    .worker_threads(1)
                    .thread_name("snmp-manager")
                    .build()
                    .map_err(|_| "Cannot start SNMP worker")?,
            );
        }
        self.disconnect();
        let target = (config.host.clone(), config.port);
        if self.target.as_ref().is_some_and(|t| t != &target) {
            self.watches.clear();
        }
        self.target = Some(target);
        self.status = "Preparing UDP session".into();
        self.start(None, |tx| async move {
            let _ = tx.send(Event::Connected(Peer::connect(config).await)).await;
        });
        Ok(())
    }

    fn start<F: Future<Output = ()> + Send + 'static>(
        &mut self,
        op: Option<Operation>,
        job: impl FnOnce(mpsc::Sender<Event>) -> F,
    ) {
        let (tx, events) = mpsc::channel(16);
        self.error = None;
        self.busy = true;
        self.pending = Some(Pending {
            task: self
                .runtime
                .as_ref()
                .expect("initialized at connect")
                .spawn(job(tx)),
            events,
            op,
            started: Instant::now(),
        });
    }

    fn clear_results(&mut self) {
        self.sequence = self.sequence.wrapping_add(1);
        self.results.clear();
        self.elapsed = None;
        self.observed = None;
    }

    pub fn disconnect(&mut self) {
        self.cancel();
        self.ready = false;
        self.responded = false;
        self.peer = None;
        self.clear_results();
        self.traffic.clear();
        self.status = "Disconnected".into();
        self.error = None;
        for watch in &mut self.watches {
            watch.latest = None;
            watch.observed = None;
            watch.latency = None;
            watch.error = None;
        }
    }

    pub fn cancel(&mut self) {
        self.polling = false;
        self.next_poll = None;
        if let Some(pending) = self.pending.take() {
            self.busy = false;
            self.status = "Cancelled".into();
            if pending.op.is_some_and(|op| op != Operation::Watch) {
                self.elapsed = Some(pending.started.elapsed());
            }
            if let Some(last) = self.traffic.back_mut().filter(|f| f.tx) {
                last.status = "Cancelled".into();
            }
        }
    }

    pub fn request(
        &mut self,
        operation: Operation,
        oids: Vec<Oid>,
        non_repeaters: u32,
        max_repetitions: u32,
        row_limit: usize,
    ) -> Result<(), String> {
        if operation == Operation::Watch {
            return Err("Use read_watches for watches".into());
        }
        self.submit(Query {
            operation,
            oids,
            non_repeaters,
            max_repetitions,
            row_limit,
            test_agent: false,
        })
    }

    /// Read uptime, with a single GETNEXT for agents lacking that scalar.
    pub fn test_agent(&mut self) -> Result<(), String> {
        self.submit(Query {
            operation: Operation::Get,
            oids: vec![async_snmp::notification::oids::sys_uptime()],
            non_repeaters: 0,
            max_repetitions: 1,
            row_limit: 1,
            test_agent: true,
        })
    }

    fn submit(&mut self, query: Query) -> Result<(), String> {
        let peer = self.peer.clone().ok_or("Prepare a session first")?;
        if self.busy {
            return Err("A request is already running".into());
        }
        query.validate()?;
        let operation = query.operation;
        if operation != Operation::Watch {
            self.clear_results();
        }
        self.status = format!("{operation} in progress");
        self.start(Some(operation), move |tx| worker::run(peer, query, tx));
        Ok(())
    }

    pub fn watch_add(&mut self, oid: Oid) -> Result<(), String> {
        oid.validate_for_wire().map_err(|_| "Invalid watch OID")?;
        if self.watches.iter().any(|w| w.oid == oid) {
            return Err("OID already watched".into());
        }
        if self.watches.len() >= LIMIT {
            return Err("Watch limit reached (256)".into());
        }
        self.watches.push(Watch {
            oid,
            latest: None,
            observed: None,
            latency: None,
            error: None,
        });
        Ok(())
    }

    pub fn watch_remove(&mut self, oid: &Oid) {
        self.watches.retain(|w| &w.oid != oid);
        if self.watches.is_empty() {
            self.stop_poll();
        }
    }

    pub fn read_watches(&mut self) -> Result<(), String> {
        if self.watches.is_empty() {
            return Err("Add an OID to watch first".into());
        }
        self.submit(Query {
            operation: Operation::Watch,
            oids: self.watches.iter().map(|w| w.oid.clone()).collect(),
            non_repeaters: 0,
            max_repetitions: 1,
            row_limit: LIMIT,
            test_agent: false,
        })
    }

    fn stop_poll(&mut self) {
        self.polling = false;
        self.next_poll = None;
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.op == Some(Operation::Watch))
        {
            self.cancel();
        }
    }

    pub fn poll(&mut self, enabled: bool, interval_ms: u32) -> Result<(), String> {
        if !enabled {
            self.stop_poll();
            return Ok(());
        }
        if interval_ms < 100 {
            return Err("Polling requires at least 100 ms".into());
        }
        self.read_watches()?;
        self.poll_interval = Duration::from_millis(interval_ms.into());
        self.polling = true;
        Ok(())
    }

    /// Drain a bounded amount of work per UI tick, even for long walks.
    pub fn update(&mut self) {
        for _ in 0..32 {
            let Some(pending) = &mut self.pending else {
                break;
            };
            let event = match pending.events.try_recv() {
                Ok(event) => event,
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.disconnect();
                    self.error = Some("SNMP worker stopped".into());
                    break;
                }
            };
            match event {
                Event::Connected(result) => {
                    self.busy = false;
                    self.pending = None;
                    match result {
                        Ok(peer) => {
                            self.peer = Some(Arc::new(peer));
                            self.ready = true;
                            self.status = "Ready • awaiting first request".into();
                        }
                        Err(error) => {
                            self.error = Some(error);
                            self.status = "Session preparation failed".into();
                        }
                    }
                }
                Event::Tx(mut frame) => {
                    self.next_id = self.next_id.wrapping_add(1);
                    frame.id = self.next_id;
                    self.record(frame);
                }
                Event::Outcome {
                    mut frame,
                    sent,
                    rows,
                    watched,
                } => {
                    frame.id = self.next_id;
                    if let Some(request) = self.traffic.back_mut() {
                        request.bytes = sent;
                        request.status = if sent > 0 { "Sent" } else { "Not sent" }.into();
                    }
                    self.responded |= frame.received;
                    if frame.operation == Operation::Watch {
                        self.observe_watches(&frame, &watched);
                    } else if rows > 0 {
                        self.results.extend_from_slice(&frame.bindings[..rows]);
                        self.observed = Some(frame.time.clone());
                        self.status = frame.operation.row_status(self.results.len());
                    }
                    self.record(frame);
                }
                Event::Done(result, elapsed) => {
                    if pending.op != Some(Operation::Watch) {
                        self.elapsed = Some(elapsed);
                    }
                    self.pending = None;
                    self.busy = false;
                    if self.polling {
                        self.next_poll = Some(Instant::now() + self.poll_interval);
                    }
                    match result {
                        Ok(status) => self.status = status,
                        Err(error) => {
                            self.error = Some(error);
                            self.status = "Request failed".into();
                        }
                    }
                }
            }
        }
        if !self.busy
            && self.polling
            && self.next_poll.is_some_and(|due| Instant::now() >= due)
            && let Err(error) = self.read_watches()
        {
            self.stop_poll();
            self.error = Some(error);
        }
    }

    fn observe_watches(&mut self, frame: &Frame, watched: &[Oid]) {
        for (i, oid) in watched.iter().enumerate() {
            let Some(w) = self.watches.iter_mut().find(|w| &w.oid == oid) else {
                continue;
            };
            match frame.bindings.get(i) {
                Some(vb) if vb.value.is_exception() => w.error = Some(vb.value.to_string()),
                Some(vb) => {
                    w.latest = Some(vb.value.clone());
                    w.observed = Some(frame.time.clone());
                    w.latency = frame.latency;
                    w.error = None;
                }
                None => w.error = Some(frame.status.clone()),
            }
        }
    }

    fn record(&mut self, frame: Frame) {
        if self.traffic.len() >= LIMIT {
            self.traffic.pop_front();
        }
        self.traffic.push_back(frame);
    }
}
