use super::{lab, pcap::Capture, *};
use std::{
    sync::{
        Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub enum Command {
    Lab,
    Replay(PathBuf, Fcs),
    Pause(bool),
    Fault(Fault),
    Map(u64, Layout),
    Pin(Option<Link>),
    Stop,
    Reset,
}

type Response = Result<(), String>;
type Request = (Command, Sender<Response>);
type Shared = Arc<Mutex<Snapshot>>;

pub struct Monitor {
    sender: Option<SyncSender<Request>>,
    worker: Option<JoinHandle<()>>,
    shared: Shared,
}

impl Monitor {
    pub fn new() -> Result<Self, String> {
        let (sender, queue) = mpsc::sync_channel(16);
        let shared = Shared::default();
        let state = shared.clone();
        let worker = thread::Builder::new()
            .name("profinet-offline".into())
            .spawn(move || run(queue, state))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            sender: Some(sender),
            worker: Some(worker),
            shared,
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().unwrap().clone()
    }

    pub fn submit(&self, command: Command) -> Receiver<Response> {
        let (tx, rx) = mpsc::channel();
        if let Err(
            mpsc::TrySendError::Full((_, reply)) | mpsc::TrySendError::Disconnected((_, reply)),
        ) = self.sender.as_ref().unwrap().try_send((command, tx))
        {
            let _ = reply.send(Err("Monitor busy or unavailable".into()));
        }
        rx
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

enum Input {
    Idle,
    Lab(u64),
    Replay(Capture, u64, Vec<u8>),
}

struct Worker {
    input: Input,
    origin_ns: u64,
    started: Option<Instant>,
}

impl Worker {
    fn command(&mut self, cmd: Command, state: &Shared) -> Response {
        match cmd {
            Command::Lab | Command::Replay(..) if !matches!(self.input, Input::Idle) => {
                Err("Stop the current source first".into())
            }
            Command::Lab => {
                self.origin_ns = lab::EPOCH_NS;
                state
                    .lock()
                    .unwrap()
                    .start(Source::Lab, Fcs::Stripped, self.origin_ns);
                self.input = Input::Lab(0);
                self.started = Some(Instant::now());
                Ok(())
            }
            Command::Replay(path, fcs) => {
                let mut capture = Capture::open(&path, fcs)?;
                let (ns, raw) = capture.next()?.ok_or("No Ethernet records in PCAP")?;
                self.origin_ns = ns;
                state
                    .lock()
                    .unwrap()
                    .start(Source::Replay(path), capture.fcs, ns);
                self.input = Input::Replay(capture, ns, raw);
                self.started = Some(Instant::now());
                Ok(())
            }
            Command::Pause(paused) => {
                let mut s = state.lock().unwrap();
                if !s.running {
                    return Err("No active source".into());
                }
                if s.paused != paused {
                    self.origin_ns = s.now_ns;
                    self.started = (!paused).then(Instant::now);
                    s.paused = paused;
                }
                Ok(())
            }
            Command::Stop => {
                self.input = Input::Idle;
                self.started = None;
                let mut s = state.lock().unwrap();
                if s.running {
                    s.running = false;
                    s.paused = false;
                    s.event(None, "Stopped", false);
                }
                Ok(())
            }
            Command::Reset => {
                if !matches!(self.input, Input::Idle) {
                    return Err("Stop before reset".into());
                }
                state.lock().unwrap().clear();
                Ok(())
            }
            Command::Fault(fault) => {
                if !matches!(self.input, Input::Lab(_)) {
                    return Err("Start the synthetic lab first".into());
                }
                state.lock().unwrap().fault = fault;
                Ok(())
            }
            Command::Map(id, layout) => state.lock().unwrap().map(id, layout),
            Command::Pin(link) => {
                let mut s = state.lock().unwrap();
                s.pinned = match link {
                    Some(link) => Some(
                        s.pinned
                            .iter()
                            .chain(&s.frames)
                            .find(|f| f.link == link)
                            .ok_or("Frame expired")?
                            .clone(),
                    ),
                    None => None,
                };
                Ok(())
            }
        }
    }

    // Process at most one record or lab cycle per turn. Poll the bounded
    // command queue even if every timestamp in a capture is identical.
    fn advance(&mut self, state: &Shared) -> Option<Duration> {
        let start = self.started?;
        let now = self.origin_ns + start.elapsed().as_nanos() as u64;
        let due = match self.input {
            Input::Idle => return None,
            Input::Lab(n) => lab::EPOCH_NS + n * lab::PERIOD_NS,
            Input::Replay(_, ns, _) => ns,
        };
        if due > now {
            state.lock().unwrap().age(now);
            return Some(Duration::from_nanos(due - now).min(Duration::from_millis(16)));
        }
        match &mut self.input {
            Input::Idle => return None,
            Input::Lab(n) => {
                let mut s = state.lock().unwrap();
                for raw in lab::cycle(*n, s.fault) {
                    s.ingest(due, raw)
                }
                *n += 1;
                if s.fault == Fault::Skip {
                    s.fault = Fault::Normal
                }
            }
            Input::Replay(capture, ns, raw) => {
                let mut s = state.lock().unwrap();
                s.ingest(*ns, std::mem::take(raw));
                drop(s);
                match capture.next() {
                    Ok(Some((t, bytes))) => {
                        *ns = t;
                        *raw = bytes;
                    }
                    result => {
                        self.input = Input::Idle;
                        self.started = None;
                        let mut s = state.lock().unwrap();
                        s.running = false;
                        match result {
                            Err(e) => {
                                s.stats.malformed += 1;
                                s.event(None, e, true);
                            }
                            Ok(_) => {
                                s.eof = true;
                                s.event(None, "End of capture", false);
                            }
                        }
                    }
                }
            }
        }
        Some(Duration::ZERO)
    }
}

fn run(queue: Receiver<Request>, state: Shared) {
    let mut worker = Worker {
        input: Input::Idle,
        origin_ns: 0,
        started: None,
    };
    loop {
        let request = match worker.advance(&state) {
            None => queue.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(wait) => queue.recv_timeout(wait),
        };
        match request {
            Ok((cmd, reply)) => {
                let _ = reply.send(worker.command(cmd, &state));
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
