use super::{Direction, Event, Publication, Snapshot, State};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

static NEXT: AtomicU64 = AtomicU64::new(1);
const EVENT_BYTES: usize = 4 * 1024 * 1024;
const EVENT_ROWS: usize = 256;

impl Event {
    fn bytes(&self) -> usize {
        self.detail.len()
            + self
                .message
                .as_ref()
                .map_or(0, |m| m.topic.len() + m.payload.len())
    }
}

#[derive(Default)]
pub(super) struct Data {
    pub snapshot: Snapshot,
    queue: VecDeque<Event>,
    bytes: usize,
}

#[derive(Default, Clone)]
pub(super) struct Shared(Arc<Mutex<Data>>);

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, Data> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn stopping(&self) -> bool {
        self.lock().snapshot.state == State::Stopping
    }

    pub fn attempt(&self) -> u64 {
        let mut data = self.lock();
        if data.snapshot.state != State::Stopping {
            data.snapshot.dropped += data.queue.len() as u64;
            data.queue.clear();
            data.bytes = 0;
            data.snapshot.state = State::Starting;
            data.snapshot.generation = NEXT.fetch_add(1, Ordering::Relaxed);
            data.snapshot.detail = "Connecting".into();
            data.snapshot.subscriptions.clear();
        }
        data.snapshot.generation
    }

    pub fn running(&self, detail: String) {
        let mut data = self.lock();
        if data.snapshot.state == State::Starting {
            data.snapshot.state = State::Running;
            data.snapshot.detail = detail;
        }
    }

    pub fn note(&self, generation: u64, detail: impl Into<String>, error: bool) {
        self.event(generation, Direction::System, detail.into(), error, None)
    }

    pub fn event(
        &self,
        generation: u64,
        direction: Direction,
        mut detail: String,
        error: bool,
        message: Option<Publication>,
    ) {
        detail.truncate(detail.floor_char_boundary(4096));
        let event = Event {
            received: std::time::Instant::now(),
            generation,
            time: crate::now_utc(),
            direction,
            detail,
            error,
            message,
        };
        let mut data = self.lock();
        if data.snapshot.generation != generation {
            return;
        }
        data.bytes += event.bytes();
        while data.queue.len() >= EVENT_ROWS || data.bytes > EVENT_BYTES {
            let Some(old) = data.queue.pop_front() else {
                break;
            };
            data.snapshot.dropped += 1;
            data.bytes -= old.bytes();
        }
        data.queue.push_back(event);
    }
}

#[derive(Default)]
pub(super) struct Session(pub Shared, Option<thread::JoinHandle<()>>);

impl Session {
    pub fn launch(
        &mut self,
        name: &str,
        run: impl FnOnce(Shared) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        if !matches!(self.0.lock().snapshot.state, State::Idle | State::Failed) {
            return Err("Stop the current MQTT session first".into());
        }
        let shared = Shared::default();
        shared.attempt();
        let worker = shared.clone();
        self.join();
        let handle = thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let outcome =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(worker.clone())))
                        .unwrap_or_else(|_| Err("MQTT worker panicked".into()));
                let generation = worker.lock().snapshot.generation;
                let error = outcome.is_err() && !worker.stopping();
                let detail = if error {
                    outcome.unwrap_err()
                } else {
                    "Stopped".into()
                };
                worker.note(generation, &detail, error);
                let mut data = worker.lock();
                data.snapshot.state = if error { State::Failed } else { State::Idle };
                data.snapshot.detail = detail;
                data.snapshot.clients.clear();
                data.snapshot.subscriptions.clear();
                data.snapshot.retained.clear();
            })
            .map_err(|e| e.to_string())?;
        self.1 = Some(handle);
        self.0 = shared;
        Ok(())
    }

    fn join(&mut self) {
        if let Some(handle) = self.1.take() {
            let _ = handle.join();
        }
    }

    pub fn stop(&self) {
        let mut data = self.0.lock();
        if matches!(data.snapshot.state, State::Starting | State::Running) {
            data.snapshot.state = State::Stopping;
            data.snapshot.detail = "Stopping".into();
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.0.lock().snapshot.clone()
    }

    pub fn drain(&self) -> Vec<Event> {
        let mut data = self.0.lock();
        data.bytes = 0;
        data.queue.drain(..).collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        self.join();
    }
}
