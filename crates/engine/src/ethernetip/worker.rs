use super::{Config, Device, Frame, LIMIT, Point, Sample, Worker, wire};
use std::{
    collections::HashSet,
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

const SLICE: Duration = Duration::from_millis(25);
static SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn sequence() -> u64 {
    SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

pub(super) enum Event {
    Opened(u32),
    Device(Device),
    Frame(Frame),
    Reading(Point, Result<Sample, String>),
    Closed(Option<String>),
}

struct Link {
    config: Config,
    events: Sender<Event>,
    stop: Arc<AtomicBool>,
}

pub(super) fn spawn(config: Config, discovery: Option<bool>) -> Result<Worker, String> {
    let (events, inbox) = mpsc::channel();
    let (jobs, requests) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let link = Link {
        config,
        events,
        stop: cancel.clone(),
    };
    thread::Builder::new()
        .name("ethernetip".into())
        .spawn(move || {
            let result = match discovery {
                Some(broadcast) => link.discover(broadcast),
                None => link.connect(requests),
            };
            let error = result.err().filter(|_| !link.cancelled());
            let _ = link.events.send(Event::Closed(error));
        })
        .map_err(|e| e.to_string())?;
    Ok(Worker {
        jobs: Some(jobs),
        events: inbox,
        cancel,
        busy: true,
    })
}

fn retry(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
    )
}

impl Frame {
    fn new(peer: SocketAddrV4, udp: bool, tx: bool, summary: &str) -> Self {
        Self {
            id: sequence(),
            peer,
            udp,
            tx,
            time: SystemTime::now(),
            summary: summary.to_owned(),
            latency: None,
            bytes: Vec::new(),
            error: None,
        }
    }
}

impl Link {
    fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn remaining(&self, deadline: Instant) -> Result<Duration, String> {
        if self.cancelled() {
            return Err("Cancelled".into());
        }
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "EtherNet/IP request timed out".into())
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn discover(&self, broadcast: bool) -> Result<(), String> {
        let target = if broadcast {
            SocketAddrV4::new(Ipv4Addr::BROADCAST, self.config.port)
        } else {
            self.config.peer()
        };
        let socket =
            UdpSocket::bind((self.config.bind, 0)).map_err(|e| format!("UDP bind failed: {e}"))?;
        socket.set_broadcast(broadcast).map_err(|e| e.to_string())?;
        socket
            .set_write_timeout(Some(SLICE))
            .map_err(|e| e.to_string())?;
        let mut tx = Frame::new(target, true, true, "ListIdentity");
        tx.bytes = wire::list(sequence());
        let request = tx.bytes.clone();
        let start = Instant::now();
        let deadline = start
            + if broadcast {
                Duration::from_millis(2500)
            } else {
                self.config.timeout()
            };
        self.remaining(deadline)?;
        let result = socket
            .send_to(&request, target)
            .map_err(|e| format!("ListIdentity send failed: {e}"));
        tx.error = result.as_ref().err().cloned();
        self.emit(Event::Frame(tx));
        result?;

        let mut seen = HashSet::new();
        let mut buf = [0; wire::MAX_FRAME + 1];
        let mut error = None;
        // Bound delivery to the UI even under unsolicited traffic.
        let mut received = 0;
        while received < LIMIT {
            if Instant::now() >= deadline {
                break;
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(SLICE);
            if wait.is_zero() || self.cancelled() {
                break;
            }
            socket
                .set_read_timeout(Some(wait))
                .map_err(|e| e.to_string())?;
            let (len, addr) = match socket.recv_from(&mut buf) {
                Ok((len, SocketAddr::V4(peer))) => (len, peer),
                Ok(_) => continue,
                Err(e) if retry(&e) => continue,
                Err(e) => return Err(format!("ListIdentity receive failed: {e}")),
            };
            received += 1;
            let mut rx = Frame::new(addr, true, false, "ListIdentity");
            rx.latency = Some(start.elapsed());
            rx.bytes.extend(&buf[..len]);
            let reply = if (!broadcast && addr != target)
                || addr.port() != target.port()
                || addr.ip().is_multicast()
                || addr.ip().is_unspecified()
                || addr.ip().is_broadcast()
            {
                Err("Unexpected discovery peer".into())
            } else {
                wire::identity(&request, &rx.bytes, addr)
            };
            match reply {
                Ok(device) => {
                    let name: String = device
                        .name
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(40)
                        .collect();
                    rx.summary = format!(
                        "ListIdentity · {name} · rev {}.{}",
                        device.major, device.minor
                    );
                    if seen.insert(addr) {
                        self.emit(Event::Device(device));
                    }
                }
                Err(e) => {
                    rx.error = Some(e.clone());
                    error = Some(e);
                }
            }
            self.emit(Event::Frame(rx));
            if !broadcast && !seen.is_empty() {
                break;
            }
        }
        if seen.is_empty() {
            return Err(error.unwrap_or_else(|| "ListIdentity timed out without a reply".into()));
        }
        Ok(())
    }

    fn connect(&self, requests: Receiver<Point>) -> Result<(), String> {
        let deadline = Instant::now() + self.config.timeout();
        let peer = self.config.peer();
        let mut stream = loop {
            // Limit time spent inside an uncancellable OS connect call.
            let timeout = self.remaining(deadline)?.min(Duration::from_millis(250));
            match TcpStream::connect_timeout(&peer.into(), timeout) {
                Ok(stream) => break stream,
                Err(e) if retry(&e) => continue,
                Err(e) => return Err(format!("TCP connection failed: {e}")),
            }
        };
        let request = wire::register(sequence());
        let session = self.exchange(
            &mut stream,
            "RegisterSession",
            request,
            deadline,
            |tx, rx| {
                let id = wire::registered(tx, &rx.bytes)?;
                rx.summary = format!("RegisterSession · 0x{id:08X}");
                Ok(id)
            },
        )?;
        self.emit(Event::Opened(session));
        while !self.cancelled() {
            let point = match requests.recv_timeout(Duration::from_millis(200)) {
                Ok(p) => p,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    // Detect a remote FIN during idle without sending keepalive traffic.
                    stream
                        .set_read_timeout(Some(Duration::from_millis(1)))
                        .map_err(|e| e.to_string())?;
                    match stream.peek(&mut [0]) {
                        Err(e) if retry(&e) => continue,
                        Err(e) => return Err(e.to_string()),
                        Ok(0) => return Err("TCP peer closed the connection".into()),
                        Ok(_) => return Err("Unexpected TCP data while idle".into()),
                    }
                }
            };
            let request = wire::get(
                session,
                sequence(),
                point.class,
                point.instance,
                point.attribute,
            );
            let summary = format!(
                "Get_Attribute_Single {}/{}/{}",
                point.class, point.instance, point.attribute
            );
            let result = self.exchange(
                &mut stream,
                &summary,
                request,
                Instant::now() + self.config.timeout(),
                |tx, rx| match wire::attribute(tx, &rx.bytes)? {
                    wire::Reply::Data(data) => {
                        rx.summary
                            .push_str(&format!(" · CIP 0x00 · {} bytes", data.len()));
                        let mut sample = Sample::new(point, data, rx.latency.unwrap_or_default());
                        sample.frame_id = rx.id;
                        rx.error = sample.decode_error.clone();
                        Ok(Ok(sample))
                    }
                    wire::Reply::Rejected(e) => {
                        rx.summary
                            .push_str(&format!(" · CIP 0x{:02X}", rx.bytes[wire::HEADER + 18]));
                        rx.error = Some(e.clone());
                        Ok(Err(e))
                    }
                },
            )?;
            self.emit(Event::Reading(point, result));
        }
        // Unregister only on a synchronized connection. A malformed/partial
        // exchange returns early above and closes the socket immediately.
        let mut tx = Frame::new(peer, false, true, "UnregisterSession");
        tx.bytes = wire::unregister(session);
        tx.error = stream
            .set_write_timeout(Some(SLICE))
            .and_then(|_| stream.write_all(&tx.bytes))
            .err()
            .map(|e| e.to_string());
        self.emit(Event::Frame(tx));
        Ok(())
    }

    fn exchange<T>(
        &self,
        stream: &mut TcpStream,
        summary: &str,
        request: Vec<u8>,
        deadline: Instant,
        parse: impl FnOnce(&[u8], &mut Frame) -> Result<T, String>,
    ) -> Result<T, String> {
        let start = Instant::now();
        let peer = self.config.peer();
        let mut tx = Frame::new(peer, false, true, summary);
        let sent = self.transfer(stream, &mut tx, &request, deadline);
        tx.error = sent.as_ref().err().cloned();
        self.emit(Event::Frame(tx));
        sent?;
        let mut rx = Frame::new(peer, false, false, summary);
        let result = self
            .transfer(stream, &mut rx, &[], deadline)
            .and_then(|()| {
                rx.latency = Some(start.elapsed());
                parse(&request, &mut rx)
            });
        rx.time = SystemTime::now();
        if let Err(e) = &result {
            rx.latency = Some(start.elapsed());
            rx.error = Some(e.clone());
        }
        self.emit(Event::Frame(rx));
        result.map_err(|e| format!("{summary}: {e}"))
    }

    // One absolute deadline for header, payload and all partial I/O. Keep
    // bytes actually transferred, including any truncated failure frames.
    fn transfer(
        &self,
        stream: &mut TcpStream,
        frame: &mut Frame,
        request: &[u8],
        deadline: Instant,
    ) -> Result<(), String> {
        let mut target = if frame.tx {
            request.len()
        } else {
            wire::HEADER
        };
        let mut buffer = [0u8; wire::MAX_FRAME];
        while frame.bytes.len() < target {
            let timeout = Some(self.remaining(deadline)?.min(SLICE));
            let offset = frame.bytes.len();
            let result = if frame.tx {
                stream
                    .set_write_timeout(timeout)
                    .map_err(|e| e.to_string())?;
                stream.write(&request[offset..])
            } else {
                stream
                    .set_read_timeout(timeout)
                    .map_err(|e| e.to_string())?;
                stream.read(&mut buffer[..target - offset])
            };
            match result {
                Ok(0) => return Err("TCP peer closed the connection".into()),
                Ok(n) if frame.tx => frame.bytes.extend(&request[offset..offset + n]),
                Ok(n) => {
                    frame.bytes.extend(&buffer[..n]);
                    if frame.bytes.len() == wire::HEADER {
                        target = wire::frame_len(&frame.bytes)?;
                    }
                }
                Err(e) if retry(&e) => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    }
}
