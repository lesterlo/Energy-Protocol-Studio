use super::*;
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

const MAX_ROWS: usize = 1_000;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_WATCHES: usize = 256;

struct Row {
    role: Role,
    id: u64,
    event: Event,
}

impl Row {
    fn size(&self) -> usize {
        let e = &self.event;
        std::mem::size_of::<Row>()
            + e.time.capacity()
            + e.detail.capacity()
            + e.message
                .as_ref()
                .map_or(0, |m| m.topic.capacity() + m.payload.capacity())
    }
}

#[derive(Default)]
struct Traffic {
    rows: VecDeque<Row>,
    bytes: usize,
    count: u64,
    selected: Option<u64>,
    display: Display,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Display {
    #[default]
    Text,
    Json,
    Hex,
    Raw,
}

struct Watch {
    role: Role,
    topic: String,
    pointer: String,
    unit: String,
    timeout: Duration,
    value: String,
    generation: u64,
    when: Instant,
    time: String,
    error: Option<&'static str>,
}

fn shorten(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.into();
    }
    format!("{}…", &s[..s.floor_char_boundary(max)])
}

fn preview(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return shorten(s, 512);
    }
    let end = bytes.len().min(48);
    format!(
        "{:02X?}{}",
        &bytes[..end],
        if end < bytes.len() { "…" } else { "" }
    )
}

// Parsing and indentation both have a per-frame budget. Use Hex or Raw for the full bytes.
fn json_preview(payload: &[u8]) -> Result<String, String> {
    if payload.len() > 16 * 1024 {
        return Err("JSON preview limited to 16 KiB. Inspect Hex or Raw for exact bytes.".into());
    }
    let value: Value =
        serde_json::from_slice(payload).map_err(|e| format!("Invalid JSON · {e}"))?;
    let mut bytes = [0; 4096];
    let mut remaining = &mut bytes[..];
    let truncated = serde_json::to_writer_pretty(&mut remaining, &value).is_err();
    let used = 4096 - remaining.len();
    let mut text = String::from_utf8_lossy(&bytes[..used]).into_owned();
    if truncated {
        text.push('…');
    }
    Ok(text)
}

impl Watch {
    fn sample(&mut self, row: &Row, msg: &Publication, json: &mut Option<Option<Value>>) {
        if self.pointer.is_empty() {
            self.value = preview(&msg.payload);
        } else {
            let Some(node) = json.get_or_insert_with(|| serde_json::from_slice(&msg.payload).ok())
            else {
                self.error = Some("Invalid JSON");
                return;
            };
            let Some(value) = node.pointer(&self.pointer) else {
                self.error = Some("Missing field");
                return;
            };
            self.value = match value {
                Value::String(s) => shorten(s, 512),
                Value::Object(_) | Value::Array(_) => {
                    self.error = Some("Select a scalar");
                    return;
                }
                _ => value.to_string(),
            };
        }
        self.error = None;
        self.generation = row.event.generation;
        self.when = row.event.received;
        self.time.clone_from(&row.event.time);
    }

    fn stale(&self, state: &Snapshot) -> bool {
        state.state != State::Running
            || self.generation != state.generation
            || self.when.elapsed() >= self.timeout
    }
}

struct Picker {
    role: Role,
    topic: String,
    pointer: String,
    unit: String,
    stale: u32,
    filter: String,
    qos: u8,
}

impl Default for Picker {
    fn default() -> Self {
        Self {
            role: Role::Client,
            topic: String::new(),
            pointer: String::new(),
            unit: String::new(),
            stale: 10,
            filter: "energy/#".into(),
            qos: 1,
        }
    }
}

#[derive(Default)]
pub(super) struct Monitor {
    traffic: Traffic,
    watches: Vec<Watch>,
    picker: Picker,
    pub evicted: u64,
}

impl Monitor {
    pub fn ingest(&mut self, client: Vec<Event>, broker: Vec<Event>) {
        let mut events = client
            .into_iter()
            .map(|event| (Role::Client, event))
            .chain(broker.into_iter().map(|event| (Role::Broker, event)))
            .collect::<Vec<_>>();
        events.sort_by_key(|(_, e)| e.received);
        let traffic = &mut self.traffic;
        for (role, event) in events {
            traffic.count += 1;
            let row = Row {
                role,
                id: traffic.count,
                event,
            };
            if row.event.direction == Direction::Rx
                && let Some(msg) = &row.event.message
            {
                let mut json = None;
                for w in &mut self.watches {
                    if w.role == role && w.topic == msg.topic {
                        w.sample(&row, msg, &mut json);
                    }
                }
            }
            traffic.bytes += row.size();
            traffic.rows.push_front(row);
            while traffic.bytes > MAX_BYTES || traffic.rows.len() > MAX_ROWS {
                let old = traffic.rows.pop_back().unwrap();
                traffic.bytes -= old.size();
                self.evicted += 1;
            }
        }
    }

    fn add_watch(&mut self, generation: u64) -> Result<(), String> {
        let p = &self.picker;
        if self.watches.len() >= MAX_WATCHES {
            return Err("At most 256 watches".into());
        }
        if !p.pointer.is_empty() && !p.pointer.starts_with('/') {
            return Err(
                "Use a JSON pointer such as /power or leave it blank for the entire topic".into(),
            );
        }
        if self
            .watches
            .iter()
            .any(|w| w.role == p.role && w.topic == p.topic && w.pointer == p.pointer)
        {
            return Err("This value is already watched".into());
        }
        let (row, msg) = self
            .traffic
            .observed(p.role, generation)
            .get(p.topic.as_str())
            .copied()
            .ok_or("Choose an observed topic")?;
        let mut watch = Watch {
            role: p.role,
            topic: p.topic.clone(),
            pointer: p.pointer.clone(),
            unit: p.unit.clone(),
            timeout: Duration::from_secs(p.stale.into()),
            value: "—".into(),
            generation,
            when: row.event.received,
            time: String::new(),
            error: None,
        };
        watch.sample(row, msg, &mut None);
        self.watches.push(watch);
        Ok(())
    }
}

impl Traffic {
    // Borrow the newest incoming sample per topic. History eviction also bounds the tree.
    fn observed(&self, role: Role, generation: u64) -> BTreeMap<&str, (&Row, &Publication)> {
        let mut result = BTreeMap::new();
        for row in &self.rows {
            if row.role == role
                && row.event.direction == Direction::Rx
                && row.event.generation == generation
                && let Some(msg) = &row.event.message
            {
                result.entry(msg.topic.as_str()).or_insert((row, msg));
            }
        }
        result
    }
}

fn tree(ui: &mut Ui, topics: &BTreeMap<&str, (&Row, &Publication)>, selected: &mut String) {
    // Cap indentation even for deeply nested or empty topic levels.
    let mut paths = topics
        .keys()
        .map(|s| (s.splitn(12, '/').collect::<Vec<_>>(), *s))
        .collect::<Vec<_>>();
    paths.sort_unstable();
    let mut previous = Vec::new();
    let mut nodes = Vec::new();
    for (path, topic) in paths {
        let common = path
            .iter()
            .zip(&previous)
            .take_while(|(a, b)| a == b)
            .count();
        for (depth, &label) in path.iter().enumerate().skip(common) {
            nodes.push((depth, label, (depth + 1 == path.len()).then_some(topic)));
        }
        previous = path;
    }
    ScrollArea::vertical()
        .id_salt("tree")
        .max_height(186.)
        .show_rows(ui, 26., nodes.len(), |ui, rows| {
            for n in rows {
                let (level, label, topic) = nodes[n];
                ui.horizontal(|ui| {
                    ui.add_space(level as f32 * 15.);
                    let name = if label.is_empty() {
                        "(empty level)".into()
                    } else {
                        shorten(label, 42)
                    };
                    if let Some(topic) = topic {
                        if ui
                            .selectable_label(*selected == topic, name)
                            .on_hover_text(topic)
                            .clicked()
                        {
                            *selected = topic.into();
                        }
                    } else {
                        ui.weak(format!("{}  {name}", crate::icon::FOLDER_OPEN));
                    }
                });
            }
        });
}

impl View {
    pub(super) fn topics(&mut self, ui: &mut Ui, c: Palette) {
        ScrollArea::vertical().show(ui, |ui| {
            self.subscriptions(ui, c);
            self.observed_topics(ui, c);
        });
    }

    fn subscriptions(&mut self, ui: &mut Ui, c: Palette) {
        let p = &mut self.monitor.picker;
        let connected = self.client_state.state == State::Running;
        ui.heading("Subscriptions");
        ui.horizontal(|ui| {
            edit(
                ui,
                &mut p.filter,
                ui.available_width() - 208.,
                "Filter · energy/+/telemetry",
            );
            qos(ui, &mut p.qos);
            if ui.add_enabled(connected, c.primary("Subscribe")).clicked() {
                self.error = self.client.subscribe(p.filter.clone(), p.qos).err();
            }
        });
        if !connected {
            ui.weak("Connect the client to subscribe. Use + for one level or # for all remaining levels.");
        }
        let filters = &self.client_state.subscriptions;
        if !filters.is_empty() {
            ScrollArea::vertical()
                .id_salt("filters")
                .max_height(112.)
                .show(ui, |ui| {
                    for filter in filters {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [ui.available_width() - 134., 26.],
                                Label::new(RichText::new(filter).color(c.accent).monospace())
                                    .truncate()
                                    .halign(egui::Align::LEFT),
                            )
                            .on_hover_text(filter);
                            if ui
                                .add_enabled(connected, Button::new("Unsubscribe"))
                                .clicked()
                            {
                                self.error = self.client.unsubscribe(filter.clone()).err();
                            }
                        });
                    }
                });
        }
        ui.separator();
    }
    fn observed_topics(&mut self, ui: &mut Ui, c: Palette) {
        let p = &mut self.monitor.picker;
        ui.horizontal(|ui| {
            ui.label(c.caption("OBSERVED TOPICS"));
            ui.selectable_value(&mut p.role, Role::Client, "Client");
            ui.selectable_value(&mut p.role, Role::Broker, "Broker");
        });
        let generation = match p.role {
            Role::Client => self.client_state.generation,
            Role::Broker => self.broker_state.generation,
        };
        let topics = self.monitor.traffic.observed(p.role, generation);
        if topics.is_empty() {
            ui.weak("Received topics appear here as traffic arrives.");
            if self.client_state.state == State::Idle && self.broker_state.state == State::Idle {
                ui.separator();
                ui.heading("Try a local meter");
                ui.label("Start the embedded broker and a meter. Connect the client, then subscribe to energy/#.");
                if ui.button("Set up broker").clicked() {
                    self.settings.role = Role::Broker;
                    self.tab = Tab::Broker;
                }
            }
            return;
        }
        tree(ui, &topics, &mut p.topic);
        let Some((row, msg)) = topics.get(p.topic.as_str()) else {
            ui.weak("Select a topic to inspect its latest payload or add a watch.");
            return;
        };
        ui.separator();
        ui.add(Label::new(RichText::new(&p.topic).monospace().color(c.accent)).truncate())
            .on_hover_text(&p.topic);
        ui.weak(format!(
            "QoS {}    /    Retain {}    /    {} bytes    /    {}",
            msg.qos,
            msg.retain,
            msg.payload.len(),
            row.event.time
        ));
        let row_id = row.id;
        let mut samples = self
            .monitor
            .traffic
            .rows
            .iter()
            .filter(|r| {
                r.role == p.role
                    && r.event.generation == generation
                    && r.event.direction == Direction::Rx
                    && r.event.message.as_ref().is_some_and(|m| m.topic == p.topic)
            })
            .skip(1);
        let interval = if let Some(prior) = samples.next() {
            let elapsed = row
                .event
                .received
                .saturating_duration_since(prior.event.received);
            format!(
                "{} in history   /   Last interval {} ms",
                samples.count() + 2,
                elapsed.as_millis()
            )
        } else {
            "1 in history".into()
        };
        ui.weak(interval);
        ui.add(Label::new(RichText::new(preview(&msg.payload)).monospace()).truncate());
        ui.horizontal_wrapped(|ui| {
            edit(ui, &mut p.pointer, 192., "JSON pointer · /power");
            edit(ui, &mut p.unit, 65., "Unit");
            ui.add(
                egui::DragValue::new(&mut p.stale)
                    .range(1..=86400)
                    .prefix("Stale ")
                    .suffix(" s"),
            );
            if ui.button("Inspect bytes").clicked() {
                self.monitor.traffic.selected = Some(row_id);
                self.tab = Tab::Traffic;
            }
        });
        ui.weak("Leave the pointer blank to watch the whole topic.");
        if ui.add(c.primary("Add to watch")).clicked() {
            self.error = self.monitor.add_watch(generation).err();
            if self.error.is_none() {
                self.tab = Tab::Watch;
            }
        }
    }

    pub(super) fn watch(&mut self, ui: &mut Ui, c: Palette) {
        ui.heading(format!("Watch   /   {}", self.monitor.watches.len()));
        if self.monitor.watches.is_empty() {
            ui.weak("Select an observed topic in Topics, then choose Add to watch.");
        }
        let mut remove = None;
        ScrollArea::vertical().show(ui, |ui| {
            for (index, w) in self.monitor.watches.iter().enumerate() {
                let s = match w.role {
                    Role::Client => &self.client_state,
                    Role::Broker => &self.broker_state,
                };
                let stale = w.stale(s);
                let status = w.error.unwrap_or(if stale { "Stale" } else { "Live" });
                let color = if w.error.is_some() {
                    c.error
                } else if stale {
                    c.warn
                } else {
                    c.accent
                };
                ui.horizontal(|ui| {
                    ui.colored_label(color, status);
                    if w.time.is_empty() {
                        ui.weak("No valid sample");
                    } else {
                        let stamp = w.time.get(11..23).unwrap_or(&w.time);
                        ui.weak(format!(
                            "{:?}   /   {stamp} UTC   /   {} s ago",
                            w.role,
                            w.when.elapsed().as_secs()
                        ))
                        .on_hover_text(&w.time);
                    }
                    if ui.small_button("Remove").clicked() {
                        remove = Some(index);
                    }
                });
                ui.add(
                    Label::new(RichText::new(format!("{}    {}", w.topic, w.pointer)).monospace())
                        .truncate(),
                )
                .on_hover_text(format!(
                    "{}   {}    ·    Stale after {} s",
                    w.topic,
                    w.pointer,
                    w.timeout.as_secs()
                ));
                ui.add(
                    Label::new(RichText::new(format!("{} {}", w.value, w.unit)).strong())
                        .truncate(),
                )
                .on_hover_text(&w.value);
                ui.separator();
            }
        });
        if let Some(n) = remove {
            self.monitor.watches.remove(n);
        }
    }
}

impl Monitor {
    pub fn traffic(&mut self, ui: &mut Ui, c: Palette) {
        let traffic = &mut self.traffic;
        ui.horizontal(|ui| {
            ui.heading("Traffic");
            ui.weak(format!(
                "{} rows  ·  {:.1} MiB",
                traffic.rows.len(),
                traffic.bytes as f32 / 1048576.
            ));
            if ui.button("Follow latest").clicked() {
                traffic.selected = None;
            }
        });
        if traffic.rows.is_empty() {
            ui.weak("Connection events and messages appear here.");
            return;
        }
        ui.label(
            RichText::new(" UTC            SOURCE    DIR   QOS  RETAIN  BYTES  TOPIC OR EVENT")
                .monospace()
                .color(c.quiet),
        );
        ScrollArea::vertical()
            .id_salt("traffic")
            .max_height((ui.available_height() * 0.43).max(120.))
            .show_rows(ui, 26., traffic.rows.len(), |ui, range| {
                for idx in range {
                    let row = &traffic.rows[idx];
                    let e = &row.event;
                    let (direction, color) = match e.direction {
                        Direction::Rx => ("RX", c.accent),
                        Direction::Tx => ("TX", c.blue),
                        Direction::System => ("— ", c.quiet),
                    };
                    let stamp = e.time.get(11..23).unwrap_or(&e.time);
                    let detail = if let Some(m) = &e.message {
                        format!(
                            "{}    {:<3} {:>7}   {}",
                            m.qos,
                            if m.retain { "Yes" } else { "No" },
                            m.payload.len(),
                            shorten(&m.topic, 80)
                        )
                    } else {
                        shorten(&e.detail, 110)
                    };
                    let label = format!("{stamp}   {:?}    {direction}    {detail}", row.role);
                    let selected = traffic.selected.map_or(idx == 0, |id| id == row.id);
                    if ui
                        .add(
                            Button::selectable(
                                selected,
                                RichText::new(label).monospace().color(if e.error {
                                    c.error
                                } else {
                                    color
                                }),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&e.detail)
                        .clicked()
                    {
                        traffic.selected = Some(row.id);
                    }
                }
            });
        ui.separator();
        let Some(row) = traffic
            .rows
            .iter()
            .find(|r| traffic.selected.is_none_or(|id| id == r.id))
        else {
            ui.weak("Selected row evicted. Choose another or follow latest.");
            return;
        };
        let e = &row.event;
        ScrollArea::vertical()
            .id_salt("event details")
            .show(ui, |ui| {
                ui.weak(format!(
                    "{}   /   {:?}   /   {:?}   /   Session {}",
                    e.time, row.role, e.direction, e.generation
                ));
                ui.colored_label(if e.error { c.error } else { c.text }, &e.detail);
                if let Some(m) = &e.message {
                    ui.monospace(&m.topic);
                    ui.weak(format!(
                        "QoS {}   /   Retain {}   /   {} bytes",
                        m.qos,
                        m.retain,
                        m.payload.len()
                    ));
                    ui.horizontal(|ui| {
                        for (kind, label) in [
                            (Display::Text, "UTF-8"),
                            (Display::Json, "JSON"),
                            (Display::Hex, "Hex"),
                            (Display::Raw, "Raw"),
                        ] {
                            ui.selectable_value(&mut traffic.display, kind, label);
                        }
                    });
                    match traffic.display {
                        Display::Text => match std::str::from_utf8(&m.payload) {
                            Ok(s) => {
                                ui.monospace(shorten(s, 4096));
                            }
                            Err(_) => {
                                ui.colored_label(
                                    c.warn,
                                    "Invalid UTF-8. Inspect Hex or Raw for exact bytes.",
                                );
                            }
                        },
                        Display::Json => match json_preview(&m.payload) {
                            Ok(text) => {
                                ui.monospace(text);
                            }
                            Err(e) => {
                                ui.colored_label(c.warn, e);
                                ui.monospace(preview(&m.payload));
                            }
                        },
                        Display::Hex => publish::hex(ui, &m.payload, 240.),
                        Display::Raw => {
                            ui.weak("Raw byte values  /  decimal");
                            ScrollArea::vertical()
                                .id_salt("raw")
                                .max_height(240.)
                                .show_rows(
                                    ui,
                                    ui.text_style_height(&egui::TextStyle::Monospace),
                                    m.payload.len().div_ceil(10),
                                    |ui, rows| {
                                        for n in rows {
                                            let offset = n * 10;
                                            ui.monospace(format!(
                                                "{offset:07}    {:?}",
                                                &m.payload
                                                    [offset..(offset + 10).min(m.payload.len())]
                                            ));
                                        }
                                    },
                                );
                        }
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(topic: &str, payload: &[u8]) -> Event {
        Event {
            received: Instant::now(),
            generation: 1,
            direction: Direction::Rx,
            message: Some(Publication {
                topic: topic.into(),
                payload: payload.into(),
                ..Publication::default()
            }),
            time: "12:00".into(),
            error: false,
            detail: String::new(),
        }
    }

    #[test]
    fn watch_keeps_last_good_sample_and_receive_time_across_errors() {
        let mut monitor = Monitor::default();
        let mut sample = event("meter", br#"{"a/b":[2875]}"#);
        sample.received -= Duration::from_secs(30);
        let when = sample.received;
        monitor.ingest(vec![sample], vec![]);
        monitor.picker.topic = "meter".into();
        monitor.picker.pointer = "/a~1b/0".into();
        assert!(monitor.add_watch(2).is_err());
        monitor.add_watch(1).unwrap();
        assert!(monitor.add_watch(1).is_err());
        let mut state = Snapshot {
            generation: 1,
            state: State::Running,
            ..Default::default()
        };
        assert!(monitor.watches[0].stale(&state));
        for (bytes, expected) in [
            (&b"{None"[..], "Invalid JSON"),
            (b"{}", "Missing field"),
            (br#"{"a/b":[{}]}"#, "Select a scalar"),
        ] {
            monitor.ingest(vec![event("meter", bytes)], vec![]);
            let watch = &monitor.watches[0];
            assert_eq!(watch.error, Some(expected));
            assert_eq!(watch.value, "2875");
            assert_eq!(watch.when, when);
        }
        let next = event("meter", br#"{"a/b":[42]}"#);
        let mut tx = next.clone();
        tx.direction = Direction::Tx;
        monitor.ingest(vec![tx, event("other", b"{}")], vec![next.clone()]);
        assert_eq!(monitor.watches[0].value, "2875");
        monitor.ingest(vec![next], vec![]);
        let watch = &monitor.watches[0];
        assert_eq!(watch.value, "42");
        assert_eq!(watch.error, None);
        assert!(!watch.stale(&state));
        state.generation += 1;
        assert!(watch.stale(&state));
    }

    #[test]
    fn traffic_evicts_oldest_by_row_and_byte_limits_without_losing_watch() {
        let mut monitor = Monitor::default();
        monitor.ingest(vec![event("binary", &[255, 0])], vec![]);
        monitor.picker.topic = "binary".into();
        monitor.add_watch(1).unwrap();
        monitor.ingest(vec![event("empty", &[]); MAX_ROWS], vec![]);
        assert_eq!(monitor.evicted, 1);
        assert_eq!(monitor.traffic.rows.len(), MAX_ROWS);
        assert!(
            !monitor
                .traffic
                .observed(Role::Client, 1)
                .contains_key("binary")
        );
        monitor.ingest(
            vec![],
            vec![event("large", &vec![0; MAX_PAYLOAD]); MAX_BYTES / MAX_PAYLOAD],
        );
        assert!(monitor.traffic.bytes <= MAX_BYTES);
        assert_eq!(monitor.traffic.rows.len(), MAX_BYTES / MAX_PAYLOAD - 1);
        assert_eq!(monitor.watches[0].value, "[FF, 00]");
    }

    #[test]
    fn json_preview_bounds_input_and_formatted_output() {
        assert!(json_preview(b"{}").is_ok());
        assert!(json_preview(b"{").is_err());
        assert!(
            json_preview(&vec![0; 16 * 1024 + 1])
                .unwrap_err()
                .contains("16 KiB")
        );
        let text = json_preview(format!("[{}0]", "1,".repeat(2000)).as_bytes()).unwrap();
        assert!(text.ends_with('…') && text.len() <= 4099);
    }
}
