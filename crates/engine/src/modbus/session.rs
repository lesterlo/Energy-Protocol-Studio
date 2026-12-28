use super::{Config, Reply, Request, Transport, template::Group, transport::Link};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug)]
pub enum Event {
    Connected,
    Exchange(Exchange),
    Disconnected(Option<String>),
}

#[derive(Debug)]
pub struct Exchange {
    pub request: Request,
    pub tx: Vec<u8>,
    pub rx: Vec<u8>,
    pub elapsed: Duration,
    pub result: Result<Reply, String>,
    /// Template point indices for this request, empty for manual traffic.
    pub indices: Vec<usize>,
    pub(super) tcp: bool,
    pub(super) close: bool,
}

impl Exchange {
    /// Half-open byte range within RX, excluding transport framing, function
    /// code and the byte-count field of a typed read.
    pub fn data_range(&self) -> Option<std::ops::Range<usize>> {
        self.result.as_ref().ok()?;
        let start = if self.tcp { 8 } else { 2 }
            + usize::from(matches!(self.request, Request::Read { .. }));
        let end = self.rx.len().checked_sub(if self.tcp { 0 } else { 2 })?;
        (start <= end).then_some(start..end)
    }
}

struct Job {
    indices: Vec<usize>,
    request: Request,
    frame: Vec<u8>,
}

struct Worker {
    jobs: Option<Sender<Job>>,
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    config: Config,
    next_id: Option<u16>,
    state: State,
}

#[derive(PartialEq)]
enum State {
    Opening(Instant),
    Idle,
    Sending,
    Closing(Instant),
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The job sender also drops, waking an idle receiver. Never block the UI on DNS.
        self.cancel.store(true, Ordering::Release);
    }
}

struct Schedule {
    groups: Vec<Group>,
    cursor: usize,
    probe: bool,
    interval: Option<Duration>,
    due: Instant,
}

#[derive(Default)]
pub struct Session {
    worker: Option<Worker>,
    schedule: Option<Schedule>,
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn connected(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|w| matches!(w.state, State::Idle | State::Sending))
    }

    pub fn busy(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.state != State::Idle)
    }

    pub fn polling(&self) -> bool {
        self.schedule.as_ref().is_some_and(|p| p.interval.is_some())
    }

    pub fn probing(&self) -> bool {
        self.schedule.as_ref().is_some_and(|p| p.probe)
    }

    pub fn stop_probe(&mut self) {
        if self.probing() {
            self.schedule = None;
        }
    }

    pub fn connect(&mut self, config: Config) -> Result<(), String> {
        config.validate()?;
        if self.worker.is_some() {
            return Err("Disconnect first".into());
        }
        let (jobs, commands) = mpsc::channel::<Job>();
        let (events, inbox) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + Duration::from_millis(config.timeout_ms.into());
        let settings = config.clone();
        let stop = cancel.clone();
        thread::Builder::new()
            .name("modbus".into())
            .spawn(move || {
                let run = || -> Result<(), String> {
                    let mut link = Link::open(&settings, deadline, &stop)?;
                    if stop.load(Ordering::Acquire) || events.send(Event::Connected).is_err() {
                        return Ok(());
                    }
                    while let Ok(job) = commands.recv() {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let mut exchange = link.exchange(&settings, job.request, job.frame, &stop);
                        exchange.indices = job.indices;
                        let close = exchange.close;
                        if events.send(Event::Exchange(exchange)).is_err() || close {
                            break;
                        }
                    }
                    Ok(())
                };
                let error = run().err().filter(|_| !stop.load(Ordering::Acquire));
                let _ = events.send(Event::Disconnected(error));
            })
            .map_err(|e| e.to_string())?;
        self.worker = Some(Worker {
            jobs: Some(jobs),
            events: inbox,
            cancel,
            next_id: matches!(config.transport, Transport::Tcp { .. }).then_some(1),
            config,
            state: State::Opening(deadline),
        });
        Ok(())
    }

    pub fn preview(&self, request: &Request) -> Result<Vec<u8>, String> {
        let worker = self.worker.as_ref().ok_or("Not connected")?;
        if worker.state != State::Idle || self.schedule.is_some() {
            return Err("Session busy".into());
        }
        request.frame(worker.config.unit, worker.next_id)
    }

    pub fn send(&mut self, request: Request) -> Result<(), String> {
        self.dispatch(request, vec![])
    }

    fn dispatch(&mut self, request: Request, indices: Vec<usize>) -> Result<(), String> {
        let frame = self.preview(&request)?;
        let worker = self.worker.as_mut().ok_or("Not connected")?;
        worker
            .jobs
            .as_ref()
            .ok_or("Disconnected")?
            .send(Job {
                request,
                frame,
                indices,
            })
            .map_err(|_| "Modbus worker stopped")?;
        worker.state = State::Sending;
        worker.next_id = worker.next_id.map(|id| id.wrapping_add(1));
        Ok(())
    }

    pub fn poll(&mut self, request: Request, interval_ms: u32) -> Result<(), String> {
        self.start(
            vec![Group {
                request,
                indices: vec![],
            }],
            Some(interval_ms),
            false,
        )
    }

    /// Probe once, or repeat the sequence at the requested cycle interval.
    /// Every group is checked before the first job can reach the worker.
    pub fn probe(&mut self, groups: Vec<Group>, interval_ms: Option<u32>) -> Result<(), String> {
        self.start(groups, interval_ms, true)
    }

    fn start(
        &mut self,
        groups: Vec<Group>,
        interval_ms: Option<u32>,
        probe: bool,
    ) -> Result<(), String> {
        if interval_ms.is_some_and(|ms| ms < 100) {
            return Err("Poll interval must be at least 100 ms".into());
        }
        if groups.is_empty() {
            return Err("No reads selected".into());
        }
        for group in &groups {
            if !matches!(group.request, Request::Read { .. }) || (probe && group.indices.is_empty())
            {
                return Err("Expected a typed read for each group".into());
            }
            group.request.validate()?;
        }
        self.advance(Schedule {
            groups,
            probe,
            cursor: 0,
            interval: interval_ms.map(|ms| Duration::from_millis(ms.into())),
            due: Instant::now(),
        })
    }

    fn advance(&mut self, mut plan: Schedule) -> Result<(), String> {
        let group = &plan.groups[plan.cursor];
        self.dispatch(group.request.clone(), group.indices.clone())?;
        if plan.cursor == 0 {
            plan.due = Instant::now() + plan.interval.unwrap_or_default();
        }
        plan.cursor = (plan.cursor + 1) % plan.groups.len();
        self.schedule = Some(plan);
        Ok(())
    }

    pub fn stop_poll(&mut self) {
        self.schedule = None;
    }

    pub fn disconnect(&mut self) {
        self.stop_poll();
        if let Some(worker) = &mut self.worker
            && !matches!(worker.state, State::Closing(_))
        {
            worker.cancel.store(true, Ordering::Release);
            worker.state = State::Closing(Instant::now() + Duration::from_millis(250));
            // Drop the only sender to release the worker from recv().
            worker.jobs = None;
        }
    }

    /// Drain regularly. Scheduling the next read here provides backpressure while
    /// the consumer is paused and prevents a backlog of requests or poll events.
    pub fn try_recv(&mut self) -> Option<Event> {
        let worker = self.worker.as_mut()?;
        let event = match worker.events.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Disconnected) => {
                Event::Disconnected(Some("Modbus worker stopped".into()))
            }
            Err(TryRecvError::Empty) => {
                if matches!(worker.state, State::Opening(deadline) if Instant::now() >= deadline) {
                    Event::Disconnected(Some("Connection timed out".into()))
                } else if matches!(worker.state, State::Closing(deadline) if Instant::now() >= deadline)
                {
                    Event::Disconnected(None)
                } else {
                    if worker.state == State::Idle
                        && self
                            .schedule
                            .as_ref()
                            .is_some_and(|p| p.cursor != 0 || Instant::now() >= p.due)
                        && let Some(plan) = self.schedule.take()
                        && let Err(err) = self.advance(plan)
                    {
                        self.worker = None;
                        return Some(Event::Disconnected(Some(err)));
                    }
                    return None;
                }
            }
        };
        match &event {
            Event::Connected if matches!(worker.state, State::Closing(_)) => return None,
            Event::Connected => worker.state = State::Idle,
            Event::Disconnected(_) => {
                self.worker = None;
                self.schedule = None;
            }
            Event::Exchange(exchange) => {
                if exchange.close {
                    self.disconnect();
                } else if !matches!(worker.state, State::Closing(_)) {
                    worker.state = State::Idle;
                }
                if self.schedule.as_ref().is_some_and(|plan| {
                    (!plan.probe && exchange.result.is_err())
                        || (plan.interval.is_none() && plan.cursor == 0)
                }) {
                    self.schedule = None;
                }
            }
        }
        Some(event)
    }
}
