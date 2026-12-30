//! Independent UDP notification receiver. The sender filter runs before USM.
mod state;
use super::{Config, LIMIT, Oid, SecurityLevel, Value, VarBind, Version};
use async_snmp::{
    EncodedInformResponse, EndpointId, InformResponse,
    NotificationAdmissionDecision::{Admit, Reject},
    NotificationProcessResult as Outcome, NotificationProcessor, NotificationVarbindValidation,
    ProcessingInput, ProcessingLimits, ReceivedMessageInfo, ReceivedPacket, UsmFailure,
    UsmSecurityContext, UsmUser, UsmUserEntry,
    notification::oids,
};
use std::{
    io::ErrorKind,
    net::{IpAddr, SocketAddr, UdpSocket},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::sync::mpsc;

const CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Trap,
    Sent,
    TooBig,
    Suppressed,
    Failed,
}

#[derive(Clone)]
pub struct Notice {
    pub time: String,
    pub source: SocketAddr,
    pub version: Version,
    pub level: Option<SecurityLevel>,
    pub oid: Oid,
    /// Includes the validated sysUpTime.0 and snmpTrapOID.0 prefix.
    pub bindings: Vec<VarBind>,
    pub reply: Reply,
    pub bytes: usize,
}

#[derive(Default)]
struct Progress {
    ready: AtomicBool,
    stop: AtomicBool,
    rejected: AtomicU64,
    dropped: AtomicU64,
    last_oversize: Mutex<Option<Reply>>,
}

#[derive(Default)]
pub struct Listener {
    pub ready: bool,
    pub error: Option<String>,
    /// Inputs refused by the source filter, protocol checks or admission policy.
    pub rejected: u64,
    /// Deliverable notifications lost to local limits. Excludes kernel UDP loss.
    pub dropped: u64,
    /// Last response disposition for an oversized Inform rejected before delivery.
    pub last_oversize: Option<Reply>,
    progress: Arc<Progress>,
    worker: Option<JoinHandle<Result<(), String>>>,
    events: Option<mpsc::Receiver<Notice>>,
}

impl Listener {
    pub fn active(&self) -> bool {
        self.worker.is_some()
    }

    /// The port is local. The only permitted sender is the literal IP in host.
    pub fn start(
        &mut self,
        mut config: Config,
        local: IpAddr,
        confirmed: bool,
        dir: &Path,
    ) -> Result<(), String> {
        if self.active() {
            return Err("Stop the running notification listener first".into());
        }
        if self.events.as_ref().is_some_and(|rx| !rx.is_empty()) {
            return Err("Drain pending notifications before restarting".into());
        }
        config.host = config.host.trim().to_owned();
        config.validate()?;
        let peer = config
            .host
            .parse::<IpAddr>()
            .map_err(|_| "Enter the sender IP address")?
            .to_canonical();
        let local = local.to_canonical();
        if [local, peer].iter().any(|ip| {
            ip.is_unspecified()
                || ip.is_multicast()
                || matches!(ip, IpAddr::V4(v4) if v4.is_broadcast())
        }) || local.is_ipv4() != peer.is_ipv4()
        {
            return Err("Use two unicast addresses of the same IP version".into());
        }
        if !local.is_loopback() && !confirmed {
            return Err("Confirm listening on a non-loopback address".into());
        }
        let bind = SocketAddr::new(local, config.port);
        let dir = dir.to_owned();
        let (tx, rx) = mpsc::channel(CAPACITY);
        let progress = Arc::new(Progress::default());
        let state = Arc::clone(&progress);
        let worker = thread::Builder::new()
            .name("snmp-listener".into())
            .spawn(move || receive(config, bind, peer, &dir, tx, &state))
            .map_err(|_| "Cannot start the notification worker")?;
        self.progress = progress;
        self.events = Some(rx);
        self.worker = Some(worker);
        self.error = None;
        self.ready = false;
        self.dropped = 0;
        self.last_oversize = None;
        self.rejected = 0;
        Ok(())
    }

    /// Stop the socket and release the engine lock. Already admitted events
    /// remain available to the next update.
    pub fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.progress.stop.store(true, Ordering::Relaxed);
            self.error = worker
                .join()
                .unwrap_or_else(|_| Err("Notification worker stopped unexpectedly".into()))
                .err();
        }
        self.refresh();
    }

    fn refresh(&mut self) {
        self.ready = self.active() && self.progress.ready.load(Ordering::Relaxed);
        self.rejected = self.progress.rejected.load(Ordering::Relaxed);
        self.dropped = self.progress.dropped.load(Ordering::Relaxed);
        self.last_oversize = *self.progress.last_oversize.lock().unwrap();
    }

    pub fn update(&mut self, mut accept: impl FnMut(Notice)) {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.stop();
        }
        if let Some(events) = &mut self.events {
            for _ in 0..CAPACITY {
                let Ok(event) = events.try_recv() else { break };
                accept(event);
            }
        }
        self.refresh();
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

fn processor(config: Config, dir: &Path) -> Result<NotificationProcessor, &'static str> {
    const INVALID: &str = "Cannot configure notification security";
    let builder =
        NotificationProcessor::builder().varbind_validation(NotificationVarbindValidation::Strict);
    let builder = match config.version {
        Version::V2c => builder.community(config.community).admission_policy(|n| {
            if n.version == async_snmp::Version::V2c {
                Admit
            } else {
                Reject
            }
        }),
        Version::V3 => {
            let engine = state::load(dir)?;
            let username = config.username;
            let context = config.context;
            let level = config.level;
            let user = UsmUser::new(username.clone());
            let security = if level == SecurityLevel::NoAuthNoPriv {
                UsmSecurityContext::new([UsmUserEntry::new(user)])
            } else {
                let user = if level == SecurityLevel::AuthPriv {
                    user.auth_priv(
                        config.auth,
                        config.auth_password,
                        config.privacy,
                        config.priv_password,
                    )
                } else {
                    user.auth(config.auth, config.auth_password)
                }
                .map_err(|_| INVALID)?;
                // Informs use our local engine. Authenticated traps use the sender's.
                let id = engine.engine_id().to_vec();
                let local = user.clone().localize(id.clone()).map_err(|_| INVALID)?;
                UsmSecurityContext::with_trap_engine_discovery(
                    [
                        UsmUserEntry::for_engine(id, local).map_err(|_| INVALID)?,
                        UsmUserEntry::new(user),
                    ],
                    8,
                )
            }
            .map_err(|_| INVALID)?;
            builder
                .local_engine(engine)
                .security_context(security)
                .admission_policy(move |n| {
                    if n.version == async_snmp::Version::V3
                        && n.username == Some(username.as_bytes())
                        && n.security_level == Some(level)
                        && n.context_name == Some(context.as_bytes())
                    {
                        Admit
                    } else {
                        Reject
                    }
                })
        }
    };
    builder.build().map_err(|_| INVALID)
}

fn acknowledge(socket: &UdpSocket, source: SocketAddr, response: InformResponse) -> Reply {
    let (bytes, outcome) = match response.encode() {
        Ok(EncodedInformResponse::Response(bytes)) => (bytes, Reply::Sent),
        Ok(EncodedInformResponse::TooBig(bytes)) => (bytes, Reply::TooBig),
        Ok(EncodedInformResponse::Suppressed) => return Reply::Suppressed,
        _ => return Reply::Failed,
    };
    send_reply(socket, source, &bytes, outcome)
}

fn send_reply(socket: &UdpSocket, source: SocketAddr, bytes: &[u8], outcome: Reply) -> Reply {
    if socket
        .send_to(bytes, source)
        .is_ok_and(|n| n == bytes.len())
    {
        outcome
    } else {
        Reply::Failed
    }
}

fn receive(
    config: Config,
    bind: SocketAddr,
    peer: IpAddr,
    dir: &Path,
    tx: mpsc::Sender<Notice>,
    state: &Progress,
) -> Result<(), String> {
    let socket = UdpSocket::bind(bind).map_err(|err| match err.kind() {
        ErrorKind::AddrInUse => "Notification UDP port in use. Choose a free port.",
        ErrorKind::PermissionDenied => "Permission denied. Try a UDP port above 1023.",
        ErrorKind::AddrNotAvailable => "Bind address unavailable. Choose a local interface.",
        _ => "Cannot bind notification UDP socket",
    })?;
    let timeout = Some(Duration::from_millis(40));
    socket
        .set_read_timeout(timeout)
        .and_then(|_| socket.set_write_timeout(timeout))
        .map_err(|_| "Cannot configure notification UDP timeouts")?;
    let version = config.version;
    let processor = processor(config, dir)?;
    let endpoint = EndpointId::new();
    let limits = ProcessingLimits::UDP;
    let _capacity = processor
        .local_engine()
        .register_receive_capacity(limits.receive().advertised());
    let mut buffer = vec![0u8; async_snmp::UDP_RECEIVE_BUFFER_SIZE];
    state.ready.store(true, Ordering::Relaxed);
    while !state.stop.load(Ordering::Relaxed) {
        let (bytes, source) = match socket.recv_from(&mut buffer) {
            Ok(packet) => packet,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::TimedOut
                        | ErrorKind::WouldBlock
                        | ErrorKind::Interrupted
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionRefused
                ) =>
            {
                continue;
            }
            Err(_) => return Err("Cannot receive notification datagrams".into()),
        };
        if source.ip().to_canonical() != peer {
            state.rejected.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let info = ReceivedMessageInfo::udp(
            endpoint,
            bind,
            source,
            None,
            tokio::time::Instant::now(),
            bytes,
        );
        let packet = ReceivedPacket::new(buffer[..bytes].to_vec().into(), info);
        let result =
            ProcessingInput::new(packet, limits).and_then(|input| processor.process(input));
        let (event, response) = match result {
            Ok(Outcome::Trap(event)) => (*event, None),
            Ok(Outcome::Inform(inform)) => (inform.event, Some(inform.response)),
            Ok(Outcome::UsmFailed { failure, report }) => {
                if report.is_none()
                    || !matches!(
                        failure,
                        UsmFailure::UnknownEngineIds | UsmFailure::NotInTimeWindows
                    )
                {
                    state.rejected.fetch_add(1, Ordering::Relaxed);
                }
                if let Some(report) = report {
                    let _ = socket.send_to(&report.bytes, source);
                }
                continue;
            }
            Ok(Outcome::InformTooBig { response }) => {
                let outcome = response.map_or(Reply::Suppressed, |r| {
                    send_reply(&socket, source, &r.bytes, Reply::TooBig)
                });
                *state.last_oversize.lock().unwrap() = Some(outcome);
                state.rejected.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            Ok(Outcome::UnknownPduHandler { report: response }) => {
                state.rejected.fetch_add(1, Ordering::Relaxed);
                if let Some(response) = response {
                    let _ = socket.send_to(&response.bytes, source);
                }
                continue;
            }
            _ => {
                state.rejected.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        let notification = event.notification;
        let (Ok(oid), Some(uptime)) = (notification.trap_oid(), notification.uptime()) else {
            state.rejected.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        // Never acknowledge an Inform that cannot enter the application queue.
        if notification.varbinds().len() > LIMIT {
            state.dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let Ok(permit) = tx.try_reserve() else {
            state.dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let mut bindings = Vec::with_capacity(notification.varbinds().len() + 2);
        bindings.push(VarBind::new(oids::sys_uptime(), Value::TimeTicks(uptime)));
        bindings.push(VarBind::new(
            oids::snmp_trap_oid(),
            Value::ObjectIdentifier(oid.clone()),
        ));
        bindings.extend_from_slice(notification.varbinds());
        permit.send(Notice {
            time: crate::now_utc(),
            source,
            version,
            level: notification.security_level(),
            oid,
            bindings,
            bytes,
            reply: response.map_or(Reply::Trap, |r| acknowledge(&socket, source, r)),
        });
    }
    Ok(())
}
