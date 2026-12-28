use super::{Snapshot, Source};
use iec61850::goose::{STREAM_APP_IDS, Simulator, capture::Capture, decode};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub enum Command {
    Start(String),
    Lab,
    Stop,
    ChangeState(u64),
    SequenceGap(u64),
    Pause(u64, bool),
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

impl Drop for Monitor {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Monitor {
    pub(crate) fn new() -> Result<Self, String> {
        let (sender, queue) = mpsc::sync_channel(16);
        let shared = Shared::default();
        let state = shared.clone();
        let worker = thread::Builder::new()
            .name("goose-monitor".into())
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

enum Input {
    Idle,
    Live(Capture),
    Lab(Simulator, Instant),
}

impl Input {
    fn command(&mut self, cmd: Command, shared: &Shared) -> Response {
        match cmd {
            Command::Stop => {
                *self = Self::Idle;
                let mut s = shared.lock().unwrap();
                if s.running {
                    s.running = false;
                    s.event(None, "stopped", "Monitoring stopped", false);
                }
            }
            Command::Start(_) | Command::Lab if !matches!(self, Self::Idle) => {
                return Err("Stop the current source first".into());
            }
            Command::Start(interface) => {
                if interface.trim().is_empty() {
                    return Err("Select an Ethernet interface".into());
                }
                let cap = Capture::start(&interface).map_err(|e| e.to_string())?;
                *self = Self::Live(cap);
                shared.lock().unwrap().start(Source::Live(interface));
            }
            Command::Reset if !matches!(self, Self::Lab(..)) => {
                return Err("Lab simulator is not running".into());
            }
            Command::Lab | Command::Reset => {
                *self = Self::Lab(Simulator::default(), Instant::now());
                shared.lock().unwrap().start(Source::Lab);
            }
            Command::ChangeState(id) | Command::SequenceGap(id) | Command::Pause(id, _) => {
                let Self::Lab(sim, _) = self else {
                    return Err("Lab simulator is not running".into());
                };
                let mut s = shared.lock().unwrap();
                let stream = s
                    .streams
                    .iter_mut()
                    .find(|v| v.id == id)
                    .ok_or("Select a lab stream")?;
                let index = STREAM_APP_IDS
                    .iter()
                    .position(|a| *a == stream.frame.app_id)
                    .ok_or("Unknown lab stream")?;
                if let Command::Pause(_, paused) = cmd {
                    sim.set_paused(index, paused);
                    stream.paused = paused;
                    let frame = stream.frame.clone();
                    s.event(
                        Some((id, &frame)),
                        "lab",
                        if paused {
                            "Stream paused"
                        } else {
                            "Stream resumed"
                        },
                        false,
                    );
                } else if stream.paused {
                    return Err("Resume this stream first".into());
                } else if matches!(cmd, Command::ChangeState(_)) {
                    sim.change_state(index);
                } else {
                    sim.skip_sequence(index);
                }
            }
        }
        Ok(())
    }

    fn poll(&mut self, shared: &Shared) -> Result<bool, String> {
        let mut full = false;
        let mut watermark = Instant::now();
        match self {
            Self::Idle => return Ok(false),
            Self::Lab(sim, start) => {
                for packet in sim.tick(start.elapsed().as_millis() as u64) {
                    receive(&packet, Instant::now(), shared);
                }
            }
            Self::Live(cap) => {
                // Bound work between stop requests even under sustained traffic.
                for i in 1..=64 {
                    let Some((arrival, packet)) = cap.try_frame().map_err(|e| e.to_string())?
                    else {
                        break;
                    };
                    watermark = arrival;
                    receive(&packet, arrival, shared);
                    full = i == 64;
                }
                let drops = cap.dropped();
                let mut s = shared.lock().unwrap();
                if drops > s.stats.dropped {
                    s.stats.dropped = drops;
                    s.event(
                        None,
                        "dropped",
                        format!("{drops} captured frames dropped in total"),
                        true,
                    );
                }
            }
        }
        // The next queued frame may have arrived before the current
        // deadline. Do not advance to wall time while draining a backlog.
        // Even a full batch of malformed packets must advance silent streams.
        if !full {
            watermark = Instant::now();
        }
        shared.lock().unwrap().age(watermark);
        Ok(full)
    }
}

pub(super) fn receive(packet: &[u8], arrival: Instant, shared: &Shared) {
    let frame = decode(packet);
    let mut s = shared.lock().unwrap();
    match frame {
        Ok(f) => s.ingest(f, arrival),
        Err(e) => {
            s.stats.malformed += 1;
            s.event(None, "malformed", e.to_string(), true);
        }
    }
}

fn run(queue: Receiver<Request>, shared: Shared) {
    let mut input = Input::Idle;
    let mut delay = Duration::ZERO;
    loop {
        let request = if matches!(input, Input::Idle) {
            queue.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            queue.recv_timeout(delay)
        };
        match request {
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
            Ok((cmd, reply)) => {
                let result = input.command(cmd, &shared);
                if let Err(message) = &result {
                    shared.lock().unwrap().event(None, "error", message, true);
                }
                let _ = reply.send(result);
            }
        }
        delay = match input.poll(&shared) {
            Ok(true) => Duration::ZERO,
            Ok(false) => Duration::from_millis(10),
            Err(error) => {
                input = Input::Idle;
                let mut s = shared.lock().unwrap();
                s.running = false;
                s.event(None, "error", error, true);
                Duration::ZERO
            }
        };
    }
}
