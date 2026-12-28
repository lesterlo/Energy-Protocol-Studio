use crate::{
    Activity, Command, Point, Profile, Reply, Sample, Snapshot, Watch, profiles, reports, sample,
};
use iec61850::{Cancellation, Client};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

type ResultReply = Result<Reply, String>;
type Shared = Arc<Mutex<State>>;

// A profile can be edited between associations. Never inspect a former
// target's block on a different endpoint.
type Endpoint = (String, String, u16);

fn endpoint(profile: &Profile) -> Endpoint {
    (profile.id.clone(), profile.host.clone(), profile.port)
}

#[derive(Default)]
struct State {
    view: Snapshot,
    reports: reports::Snapshot,
    report_history: reports::History,
    pending_starts: usize,
    recheck: BTreeMap<Endpoint, BTreeMap<String, String>>,
    history: VecDeque<Sample>,
    cancel: Cancellation,
    stopping: bool,
}

impl State {
    fn uncertain(&mut self, reference: &str, error: &str) -> String {
        let warning =
            format!("Cleanup uncertain for {reference}. {error}. Reconnect and verify before use");
        self.reports.warning = Some(warning.clone());
        if let Some(p) = self
            .view
            .profiles
            .iter()
            .find(|p| Some(&p.id) == self.view.active.as_ref())
        {
            self.recheck
                .entry(endpoint(p))
                .or_default()
                .insert(reference.into(), warning.clone());
        }
        self.log("Engine", &warning, true);
        warning
    }

    fn verified(&mut self, target: &Endpoint, reference: &str) {
        if let Some(warnings) = self.recheck.get_mut(target)
            && warnings.remove(reference).is_some()
        {
            if warnings.is_empty() {
                self.recheck.remove(target);
            }
            self.reports.warning = self
                .recheck
                .get(target)
                .and_then(|w| w.values().next().cloned());
            self.log("Engine", &format!("{reference} verified free"), false);
        }
    }

    fn log(&mut self, source: &str, message: &str, error: bool) {
        if self.view.log.len() == 500 {
            self.view.log.remove(0);
        }
        self.view.log.push(Activity {
            time: sample::now(),
            source: source.to_owned(),
            message: message.chars().take(512).collect(),
            error,
        });
    }

    fn record(&mut self, sample: Sample) {
        if let Some(watch) = self
            .view
            .watches
            .iter_mut()
            .find(|w| w.point == sample.point)
        {
            watch.latest = Some(sample.clone());
        }
        if self.history.len() == 10_000 {
            self.history.pop_front();
        }
        self.history.push_back(sample);
    }
}

struct Request {
    command: Command,
    source: &'static str,
    generation: u64,
    reply: Sender<ResultReply>,
}

struct Handle {
    scl: crate::scl::Store,
    goose: crate::goose::Monitor,
    _lock: File,
    shared: Shared,
    sender: Option<SyncSender<Request>>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        {
            let mut state = self.shared.lock().unwrap();
            state.stopping = true;
            state.cancel.cancel();
        }
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Clones share one command queue and one native association. No locks are
/// held across native calls, DNS, or profile file operations.
#[derive(Clone)]
pub struct Session(Arc<Handle>);

impl Session {
    pub fn open(dir: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("profiles.lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock()
            .map_err(|e| format!("Cannot lock profiles. Close other desktop instances ({e})"))?;
        let profiles = profiles::load(&dir)?;
        let state = State {
            reports: reports::Snapshot {
                state: "Disconnected".into(),
                ..Default::default()
            },
            view: Snapshot {
                profiles,
                ..Snapshot::default()
            },
            ..State::default()
        };
        let shared = Arc::new(Mutex::new(state));
        let worker_state = shared.clone();
        let goose = crate::goose::Monitor::new()?;
        let (sender, queue) = mpsc::sync_channel(64);
        let worker = thread::Builder::new()
            .name("mms-session".into())
            .spawn(move || {
                Worker {
                    shared: worker_state,
                    dir,
                    client: None,
                    monitor: None,
                    next: Instant::now(),
                    index: 0,
                }
                .run(queue)
            })
            .map_err(|e| e.to_string())?;
        Ok(Self(Arc::new(Handle {
            scl: Default::default(),
            goose,
            _lock: lock,
            shared,
            sender: Some(sender),
            worker: Some(worker),
        })))
    }

    pub fn scl(&self) -> &crate::scl::Store {
        &self.0.scl
    }

    pub fn goose(&self) -> &crate::goose::Monitor {
        &self.0.goose
    }

    pub fn snapshot(&self) -> Snapshot {
        self.0.shared.lock().unwrap().view.clone()
    }

    pub fn report_events(&self) -> Vec<reports::Event> {
        self.0
            .shared
            .lock()
            .unwrap()
            .report_history
            .events
            .iter()
            .cloned()
            .collect()
    }

    pub fn reports(&self) -> reports::Snapshot {
        self.0.shared.lock().unwrap().reports.clone()
    }

    pub fn samples(&self) -> Vec<Sample> {
        self.0
            .shared
            .lock()
            .unwrap()
            .history
            .iter()
            .cloned()
            .collect()
    }

    pub fn submit(&self, command: Command) -> Receiver<ResultReply> {
        self.enqueue(command, "UI")
    }

    pub fn submit_mcp(&self, command: Command) -> Receiver<ResultReply> {
        self.enqueue(command, "MCP")
    }

    pub fn log_mcp(&self, message: &str) {
        self.0.shared.lock().unwrap().log("MCP", message, false);
    }

    fn enqueue(&self, command: Command, source: &'static str) -> Receiver<ResultReply> {
        let (tx, rx) = mpsc::channel();
        let mut state = self.0.shared.lock().unwrap();
        let disconnect = matches!(command, Command::Disconnect);
        let start = matches!(command, Command::ReportStart { .. });
        if source == "MCP"
            && (start
                || matches!(command, Command::ReportStop)
                || (matches!(command, Command::Connect(_) | Command::Disconnect)
                    && (state.pending_starts != 0 || state.reports.active.is_some())))
        {
            let message = "MCP cannot change a desktop report subscription or its association";
            state.log(source, message, true);
            let _ = tx.send(Err(message.into()));
            return rx;
        }
        let request = Request {
            command,
            source,
            generation: state.view.generation,
            reply: tx,
        };
        if let Err(e) = self.0.sender.as_ref().unwrap().try_send(request) {
            let message = "Session queue full or unavailable";
            state.log(source, message, true);
            let (mpsc::TrySendError::Full(request) | mpsc::TrySendError::Disconnected(request)) = e;
            let _ = request.reply.send(Err(message.into()));
        } else if start {
            state.pending_starts += 1;
        } else if disconnect {
            state.cancel.cancel();
        }
        rx
    }
}

struct Worker {
    shared: Shared,
    dir: PathBuf,
    client: Option<Client>,
    monitor: Option<reports::Block>,
    next: Instant,
    index: usize,
}

impl Worker {
    fn run(mut self, queue: Receiver<Request>) {
        loop {
            let delay = {
                let state = self.shared.lock().unwrap();
                if state.stopping {
                    break;
                }
                let tick = Duration::from_millis(if self.monitor.is_some() { 15 } else { 100 });
                if state.view.polling {
                    self.next
                        .saturating_duration_since(Instant::now())
                        .min(tick)
                } else {
                    tick
                }
            };
            match queue.recv_timeout(delay) {
                Ok(request) => self.process(request),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= self.next {
                        self.poll_one();
                    }
                }
            }
            if self.client.as_ref().is_some_and(|c| !c.is_connected()) {
                self.disconnect(true);
            } else {
                self.collect_reports();
            }
        }
        if self.monitor.is_some() {
            let _ = self.stop_report();
        }
        if let Some(warning) = &self.shared.lock().unwrap().reports.warning {
            eprintln!("{warning}");
        }
    }

    fn process(&mut self, request: Request) {
        let label = match &request.command {
            Command::Save(_) => "Save profile".to_owned(),
            Command::Delete(_) => "Delete profile".to_owned(),
            Command::Connect(_) => "Connect".to_owned(),
            Command::Disconnect => "Disconnect".to_owned(),
            Command::Browse { domain, .. } => {
                format!("Browse {}", domain.as_deref().unwrap_or("logical devices"))
            }
            Command::Read(p) => format!("Read {} [{}]", p.reference, p.fc),
            Command::WatchAdd(p) => format!("Watch {} [{}]", p.reference, p.fc),
            Command::WatchRemove(p) => format!("Remove {} [{}]", p.reference, p.fc),
            Command::ReportStart { reference, .. } => format!("Start monitoring {reference}"),
            Command::ReportStop => "Stop monitoring and verify release".into(),
            Command::ReportDiscover => "Discover live report blocks".into(),
            Command::ReportInspect(reference) => format!("Inspect {reference}"),
            Command::Poll(true) => "Start polling".into(),
            Command::Poll(false) => "Stop polling".into(),
        };
        let start = matches!(request.command, Command::ReportStart { .. });
        let result = self.execute(request.command, request.source, request.generation);
        if start {
            self.shared.lock().unwrap().pending_starts -= 1;
        }
        let error = match &result {
            Err(e) => Some(e),
            Ok(Reply::Sample(sample)) => sample.error.as_ref(),
            _ => None,
        };
        let message = error.map_or_else(|| label.clone(), |e| format!("{label}: {e}"));
        self.shared
            .lock()
            .unwrap()
            .log(request.source, &message, error.is_some());
        let _ = request.reply.send(result);
    }

    fn execute(&mut self, command: Command, source: &str, generation: u64) -> ResultReply {
        match command {
            Command::Save(_) | Command::Delete(_) if source == "MCP" => {
                Err("MCP cannot edit profiles".into())
            }
            Command::Save(mut p) => {
                let (mut profiles, active) = self.profiles();
                p.name = p.name.trim().to_owned();
                p.host = p.host.trim().to_owned();
                if p.id.is_empty() {
                    p.id = uuid::Uuid::new_v4().to_string();
                    profiles.push(p);
                } else {
                    if active.as_ref() == Some(&p.id) {
                        return Err("Disconnect before editing".into());
                    }
                    let old = profiles
                        .iter_mut()
                        .find(|v| v.id == p.id)
                        .ok_or("Unknown profile")?;
                    *old = p;
                }
                self.persist(profiles)
            }
            Command::Delete(id) => {
                let (mut profiles, active) = self.profiles();
                if active == Some(id.clone()) {
                    return Err("Disconnect before deleting".into());
                }
                let index = profiles
                    .iter()
                    .position(|p| p.id == id)
                    .ok_or("Unknown profile")?;
                profiles.remove(index);
                self.persist(profiles)
            }
            Command::Connect(id) => self.connect(id),
            Command::Disconnect => {
                self.disconnect(false);
                Ok(Reply::Ok)
            }
            _ if self.shared.lock().unwrap().view.generation != generation => {
                Err("Session changed".into())
            }
            _ if self.client.is_none() => Err("Connect to a profile first".into()),
            Command::ReportStart {
                reference,
                inspection_id,
            } => self.start_report(reference, inspection_id),
            Command::ReportStop => self.stop_report(),
            Command::ReportDiscover => {
                {
                    let mut state = self.shared.lock().unwrap();
                    state.reports.invalidate();
                    state.reports.blocks.clear();
                }
                let blocks = self
                    .client
                    .as_mut()
                    .unwrap()
                    .report_blocks()
                    .map_err(|e| e.to_string())?;
                self.shared.lock().unwrap().reports.blocks = blocks;
                Ok(Reply::Ok)
            }
            Command::ReportInspect(reference) => {
                {
                    let mut state = self.shared.lock().unwrap();
                    state.reports.invalidate();
                    if !state.reports.blocks.contains(&reference) {
                        return Err("Discover the live block on this association first".into());
                    }
                }
                let block = self
                    .client
                    .as_mut()
                    .unwrap()
                    .inspect_block(&reference)
                    .map_err(|e| e.to_string())?;
                let mut state = self.shared.lock().unwrap();
                if block.unavailable.is_none()
                    && !self.client.as_ref().unwrap().cleanup_uncertain()
                    && let Some(p) = state
                        .view
                        .profiles
                        .iter()
                        .find(|p| Some(&p.id) == state.view.active.as_ref())
                {
                    let target = endpoint(p);
                    state.verified(&target, &reference);
                }
                state.reports.inspected = Some(block);
                Ok(Reply::Ok)
            }
            Command::Read(point) => self.read(point).map(Reply::Sample),
            Command::Browse { domain, after } => {
                let client = self.client.as_mut().unwrap();
                let page = match domain {
                    None => client.domains(after.as_deref()),
                    Some(domain) => client.variables(&domain, after.as_deref()),
                }
                .map_err(|e| e.to_string())?;
                Ok(Reply::Page {
                    names: page.names,
                    more: page.more,
                })
            }
            Command::WatchAdd(point) => self.watch(point, true),
            Command::WatchRemove(point) => self.watch(point, false),
            Command::Poll(enabled) => {
                let mut state = self.shared.lock().unwrap();
                if enabled && state.view.watches.is_empty() {
                    return Err("Add a watch point first".into());
                }
                state.view.polling = enabled;
                self.index = 0;
                self.next = Instant::now();
                Ok(Reply::Ok)
            }
        }
    }

    fn profiles(&self) -> (Vec<Profile>, Option<String>) {
        let state = self.shared.lock().unwrap();
        (state.view.profiles.clone(), state.view.active.clone())
    }

    fn persist(&self, profiles: Vec<Profile>) -> ResultReply {
        profiles::store(&self.dir, &profiles)?;
        self.shared.lock().unwrap().view.profiles = profiles;
        Ok(Reply::Ok)
    }

    fn watch(&mut self, point: Point, add: bool) -> ResultReply {
        point.address()?;
        let (mut profiles, active) = self.profiles();
        let profile = profiles
            .iter_mut()
            .find(|p| active.as_ref() == Some(&p.id))
            .ok_or("No active profile")?;
        if add {
            if profile.points.contains(&point) {
                return Err("Already watching this point".into());
            }
            profile.points.push(point.clone());
        } else {
            let index = profile
                .points
                .iter()
                .position(|p| *p == point)
                .ok_or("Point is not watched")?;
            profile.points.remove(index);
        }
        profiles::store(&self.dir, &profiles)?;
        let mut state = self.shared.lock().unwrap();
        state.view.profiles = profiles;
        if add {
            state.view.watches.push(Watch {
                point,
                latest: None,
            });
        } else {
            state.view.watches.retain(|w| w.point != point);
            if state.view.watches.is_empty() {
                state.view.polling = false;
            }
        }
        self.index = 0;
        Ok(Reply::Ok)
    }

    fn start_report(&mut self, reference: String, inspection_id: u64) -> ResultReply {
        if self.client.as_ref().is_some_and(Client::cleanup_uncertain) {
            return Err("Cleanup uncertain. Reconnect to verify before monitoring".into());
        }
        let block = {
            let mut state = self.shared.lock().unwrap();
            if state.reports.active.is_some() {
                return Err("Stop the active report subscription first".into());
            }
            if state.reports.inspection_id != inspection_id
                || state
                    .reports
                    .inspected
                    .as_ref()
                    .is_none_or(|block| block.reference != reference)
            {
                return Err("Inspection expired. Inspect again before confirming".into());
            }
            let block = state.reports.inspected.take().unwrap();
            state.reports.invalidate();
            state.reports.state = "Starting".into();
            block
        };
        let client = self.client.as_mut().unwrap();
        let result = client.start_reporting(&block);
        let mut state = self.shared.lock().unwrap();
        match result {
            Ok(block) => {
                state.report_history.new_subscription();
                state.reports.active_block = Some(block.clone());
                state.reports.active = Some(reference);
                state.reports.state = "Monitoring".into();
                self.monitor = Some(block);
                Ok(Reply::Ok)
            }
            Err(error) => {
                state.reports.state = "Stopped".into();
                if client.cleanup_uncertain() {
                    return Err(state.uncertain(&reference, &error.to_string()));
                }
                Err(error.to_string())
            }
        }
    }

    fn collect_reports(&mut self) {
        let (Some(block), Some(client)) = (&self.monitor, &mut self.client) else {
            return;
        };
        let batch = client.take_reports();
        if batch.dropped == 0 && batch.reports.is_empty() {
            return;
        }
        let mut state = self.shared.lock().unwrap();
        let State {
            view,
            report_history,
            reports,
            ..
        } = &mut *state;
        report_history.append(block, view.active.as_deref().unwrap(), batch, reports);
    }

    fn stop_report(&mut self) -> ResultReply {
        if self.monitor.is_none() {
            return Err("No active report subscription".into());
        }
        self.shared.lock().unwrap().reports.state = "Stopping".into();
        let result = self.client.as_mut().unwrap().stop_reporting();
        self.collect_reports();
        let block = self.monitor.take().unwrap();
        let mut state = self.shared.lock().unwrap();
        state.reports.invalidate();
        state.reports.active = None;
        state.reports.active_block = None;
        state.reports.state = "Stopped".into();
        match result {
            Ok(()) => Ok(Reply::Ok),
            Err(e) => Err(state.uncertain(&block.reference, &e.to_string())),
        }
    }

    fn connect(&mut self, id: String) -> ResultReply {
        let (profile, cancel) = {
            let mut state = self.shared.lock().unwrap();
            if state.stopping {
                return Err("Session closing".into());
            }
            // A disconnect may already be queued before this connect starts.
            if state.cancel.cancelled() {
                return Err("Cancelled".into());
            }
            if state.view.active.is_some() {
                return Err("Disconnect before switching profiles".into());
            }
            let p = state
                .view
                .profiles
                .iter()
                .find(|p| p.id == id)
                .ok_or("Unknown profile")?
                .clone();
            state.view.active = Some(id);
            state.view.generation += 1;
            state.view.watches = p
                .points
                .iter()
                .cloned()
                .map(|point| Watch {
                    point,
                    latest: None,
                })
                .collect();
            (p, state.cancel.clone())
        };
        let mut result = Client::connect_cancellable(
            &profile.host,
            profile.port,
            Duration::from_millis(profile.connect_ms.into()),
            Duration::from_millis(profile.request_ms.into()),
            cancel,
        )
        .map_err(|e| e.to_string());
        let target = endpoint(&profile);
        if let Ok(client) = &mut result {
            let warnings = self.shared.lock().unwrap().recheck.get(&target).cloned();
            if let Some(warnings) = warnings {
                for reference in warnings.keys() {
                    if let Ok(block) = client.inspect_block(reference)
                        && block.unavailable.is_none()
                    {
                        self.shared.lock().unwrap().verified(&target, reference);
                    }
                    if !client.is_connected() {
                        result = Err("Disconnected during report recheck".into());
                        break;
                    }
                }
            }
        }
        let mut state = self.shared.lock().unwrap();
        state.view.generation += 1;
        match result {
            Ok(client) if !state.cancel.cancelled() => {
                self.client = Some(client);
                state.view.connected = true;
                state.reports.warning = state
                    .recheck
                    .get(&target)
                    .and_then(|w| w.values().next().cloned());
                state.reports.state = "Stopped".into();
                Ok(Reply::Ok)
            }
            result => {
                state.view.active = None;
                Err(result.err().unwrap_or_else(|| "Cancelled".into()))
            }
        }
    }

    fn disconnect(&mut self, lost: bool) {
        if self.monitor.is_some() {
            let _ = self.stop_report();
        }
        self.client.take();
        let mut state = self.shared.lock().unwrap();
        if lost && !state.cancel.cancelled() {
            state.log("Engine", "MMS connection lost", true);
        }
        // Only an explicit disconnect consumes the cancellation. A lost
        // transport may be observed first, while disconnect is still queued.
        if !lost {
            state.cancel = Cancellation::default();
        }
        state.reports.invalidate();
        state.reports.blocks.clear();
        state.reports.state = "Disconnected".into();
        state.view.connected = false;
        state.view.polling = false;
        state.view.active = None;
        state.view.generation += 1;
    }

    fn read(&mut self, point: Point) -> Result<Sample, String> {
        let id = self
            .shared
            .lock()
            .unwrap()
            .view
            .active
            .clone()
            .ok_or("No active profile")?;
        let sample = sample::read(self.client.as_mut().ok_or("Disconnected")?, id, point)?;
        let mut state = self.shared.lock().unwrap();
        if state.cancel.cancelled() {
            return Err("Cancelled".into());
        }
        state.record(sample.clone());
        Ok(sample)
    }

    // One point per iteration. User commands run between points, and an
    // overrun skips missed intervals instead of queueing catch-up cycles.
    fn poll_one(&mut self) {
        let (point, period) = {
            let state = self.shared.lock().unwrap();
            let view = &state.view;
            if !view.polling {
                return;
            }
            let Some(profile) = view
                .profiles
                .iter()
                .find(|p| Some(&p.id) == view.active.as_ref())
            else {
                return;
            };
            let point = view.watches[self.index].point.clone();
            self.index = (self.index + 1) % view.watches.len();
            (point, Duration::from_millis(profile.poll_ms.into()))
        };
        if let Ok(sample) = self.read(point)
            && let Some(error) = sample.error
        {
            self.shared.lock().unwrap().log(
                "Engine",
                &format!("{}: {error}", sample.point.reference),
                true,
            );
        }
        if self.index == 0 {
            self.next += period;
            if self.next < Instant::now() {
                self.next = Instant::now() + period;
            }
        }
    }
}
