use super::{Palette, mapping};
use egui::{Button, ComboBox, Grid, Label, RichText, ScrollArea, Ui};
use engine::profinet::*;

#[derive(Default, Clone, Copy, PartialEq)]
enum Tab {
    #[default]
    Watch,
    Traffic,
    Diagnostics,
}

pub(super) enum Action {
    Command(Command),
    Export(bool),
}

#[derive(Default)]
pub(super) struct Inspector {
    tab: Tab,
    stream: usize,
    editor: mapping::Editor,
    selection: Option<Evidence>,
}

struct Evidence {
    link: Link,
    point: Option<PointEvidence>,
}

struct PointEvidence {
    description: String,
    reading: String,
    sample: Sample,
}

fn ms(ns: u64) -> String {
    format!("{:.3} ms", ns as f64 / 1e6)
}

fn identity(key: &Key) -> String {
    let vlan = key.vlan.map_or("Untagged".into(), |v| format!("VLAN {v}"));
    format!(
        "{:04X}    {}  to  {}    {vlan}",
        key.frame_id, key.src, key.dst
    )
}

fn apdu_text(apdu: Apdu) -> String {
    format!(
        "Cycle {:04X}   ·   DataStatus {:02X}   ·   TransferStatus {:02X}",
        apdu.cycle, apdu.data_status, apdu.transfer_status
    )
}

fn value(sample: &Sample, unit: &str) -> String {
    let Some(value) = sample.value else {
        return "—".into();
    };
    let value = if value.abs() >= 1e7 || (value != 0.0 && value.abs() < 0.001) {
        format!("{value:.4e}")
    } else {
        let text = format!("{value:.4}");
        let trimmed = text.trim_end_matches('0');
        if trimmed.ends_with('.') {
            format!("{value:.1}")
        } else {
            trimmed.to_owned()
        }
    };
    format!("{value} {unit}")
}

fn clock(ns: u64) -> String {
    let secs = ns / 1_000_000_000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        secs / 3600 % 24,
        secs / 60 % 60,
        secs % 60,
        ns / 1_000_000 % 1_000
    )
}

fn loss(ui: &mut Ui, c: Palette, state: &Snapshot) {
    let s = &state.stats;
    if s.dropped + s.expired_frames + s.expired_samples + s.expired_events > 0 {
        ui.colored_label(
            c.warn,
            format!(
                "{} dropped   ·   Expired   {} frames   /   {} samples   /   {} events",
                s.dropped, s.expired_frames, s.expired_samples, s.expired_events
            ),
        );
    }
}

impl Inspector {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        c: Palette,
        state: &Snapshot,
        ready: bool,
        export_idle: bool,
    ) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            for (tab, title) in [
                (Tab::Watch, "Watch"),
                (Tab::Traffic, "Traffic"),
                (Tab::Diagnostics, "Diagnostics"),
            ] {
                if c.tab(ui, self.tab == tab, title) {
                    self.tab = tab;
                }
            }
            if self.tab != Tab::Diagnostics {
                let csv = self.tab == Tab::Watch;
                let name = if csv {
                    "Export CSV…"
                } else {
                    "Export PCAP…"
                };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            export_idle && !state.frames.is_empty(),
                            Button::new(if export_idle { name } else { "Exporting…" }),
                        )
                        .on_hover_text("Save a snapshot of retained history")
                        .clicked()
                    {
                        action = Some(Action::Export(csv));
                    }
                });
            }
        });
        ui.separator();
        if state.source.is_none() {
            ui.heading("Offline monitor");
            ui.label("Start the synthetic Lab or replay a local classic Ethernet PCAP.");
            ui.weak("Session data stays in memory unless you export a snapshot.");
            return action;
        }
        loss(ui, c, state);
        ui.push_id(("profinet", self.tab as u8), |ui| {
            ui.add_enabled_ui(ready, |ui| {
                if let Some(command) = match self.tab {
                    Tab::Watch => self.watch(ui, c, state),
                    Tab::Traffic => self.traffic(ui, c, state),
                    Tab::Diagnostics => self.diagnostics(ui, c, state),
                } {
                    action = Some(Action::Command(command));
                }
            });
        });
        action
    }

    fn select(&mut self, state: &Snapshot, link: Link, point: Option<PointEvidence>) -> Command {
        self.selection = Some(Evidence { link, point });
        self.tab = Tab::Traffic;
        Command::Pin(state.frame(link).map(|_| link))
    }

    fn watch(&mut self, ui: &mut Ui, c: Palette, state: &Snapshot) -> Option<Command> {
        if state.streams.is_empty() {
            ui.label("No cyclic streams yet. Inspect all Ethernet frames in Traffic.");
            return None;
        }
        self.stream = self.stream.min(state.streams.len() - 1);
        ComboBox::from_id_salt("stream")
            .width(ui.available_width() - 5.)
            .selected_text(identity(&state.streams[self.stream].key))
            .show_ui(ui, |ui| {
                for (i, stream) in state.streams.iter().enumerate() {
                    ui.selectable_value(&mut self.stream, i, identity(&stream.key));
                }
            });
        let stream = &state.streams[self.stream];
        let mut command = None;
        let wide = ui.available_width() >= 780.;
        ScrollArea::both().auto_shrink(false).show(ui, |ui| {
            if matches!(state.source, Some(Source::Replay(_))) {
                if let Some(layout) = self.editor.show(ui, c, stream, state.fcs) {
                    if let Some(selection) = &mut self.selection {
                        selection.point = None;
                    }
                    command = Some(Command::Map(stream.id, layout));
                }
                ui.separator();
            }
            ui.horizontal(|ui| {
                ui.heading(mapping::title(&stream.layout));
                if stream.stale {
                    ui.colored_label(c.warn, "Stale");
                }
                ui.weak(format!("Stream age {}", ms(stream.age_ns)));
            });
            if let Some(frame) = state.frame(stream.last) {
                if let Some(reason) = &frame.reason {
                    ui.colored_label(c.warn, reason);
                }
                if let Some(apdu) = frame.apdu {
                    ui.colored_label(
                        if apdu.usable() { c.quiet } else { c.error },
                        apdu_text(apdu),
                    );
                }
                if !frame.status.is_empty() {
                    let kind = if stream.layout == Layout::DemoReturn {
                        "IOCS"
                    } else {
                        "IOPS"
                    };
                    ui.monospace(format!("{kind}   DAP and modules   {:02X?}", frame.status));
                }
                if stream.watch.is_empty()
                    && ui
                        .link(format!("Inspect frame {}", frame.link.number))
                        .clicked()
                {
                    command = Some(self.select(state, frame.link, None));
                }
            } else {
                ui.colored_label(c.warn, "Frame expired");
            }
            if stream.watch.is_empty() {
                return;
            }
            ui.weak("Select a frame or last good time to inspect its bytes.");
            let manual = matches!(stream.layout, Layout::Manual(_));
            let iocs = stream.watch.iter().any(|w| w.latest.iocs.is_some());
            Grid::new(("points", self.stream))
                .spacing(egui::vec2(if wide { 36. } else { 8. }, 6.))
                .striped(true)
                .min_col_width(22.)
                .show(ui, |ui| {
                    ui.label(c.caption("POINT"));
                    if manual {
                        ui.label(c.caption("DECODED"));
                    }
                    for title in ["LAST GOOD", "QUALITY", "IOPS"] {
                        ui.label(c.caption(title));
                    }
                    if iocs {
                        ui.label(c.caption("IOCS"));
                    }
                    for title in ["FRAME", "GOOD UTC", "GOOD AGE"] {
                        ui.label(c.caption(title));
                    }
                    ui.end_row();
                    for watch in &stream.watch {
                        let sample = &watch.latest;
                        let name = &watch.name;
                        let description = watch.slot.map_or_else(
                            || name.clone(),
                            |m| {
                                format!(
                                    "Module {m}   /   {}   ·   Float32 little-endian",
                                    watch.name
                                )
                            },
                        );
                        ui.allocate_ui_with_layout(
                            egui::vec2(if wide { 175. } else { 112. }, 26.),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.add(Label::new(name).truncate())
                                    .on_hover_text(&description);
                            },
                        );
                        if manual {
                            let color = if sample.quality == Quality::Good && !stream.stale {
                                c.text
                            } else {
                                c.warn
                            };
                            ui.colored_label(color, value(sample, &watch.unit))
                                .on_hover_text("Latest decoded value. Check quality before use.");
                        }
                        let last = watch
                            .good
                            .as_ref()
                            .map_or("—".into(), |s| value(s, &watch.unit));
                        if watch.stale {
                            ui.colored_label(c.warn, format!("{last} · Stale"));
                        } else {
                            ui.monospace(last);
                        }
                        let color = if stream.stale {
                            c.warn
                        } else if sample.quality == Quality::Good {
                            c.accent
                        } else {
                            c.error
                        };
                        let code = sample
                            .code
                            .map_or(String::new(), |code| format!("{code}  "));
                        ui.colored_label(color, format!("{code}{:?}", sample.quality));
                        for (status, good) in [
                            (sample.iops, sample.iops_good),
                            (sample.iocs, sample.iocs_good),
                        ]
                        .into_iter()
                        .take(if iocs { 2 } else { 1 })
                        {
                            let color = match good {
                                Some(true) => c.accent,
                                Some(false) => c.error,
                                None => c.quiet,
                            };
                            ui.colored_label(
                                color,
                                status.map_or("—".into(), |v| format!("{v:02X}")),
                            );
                        }
                        let mut inspect = |ui: &mut Ui, s: &Sample, label: String| {
                            let text = if state.frame(s.link).is_some() {
                                label
                            } else {
                                format!("{label} · Frame expired")
                            };
                            if ui
                                .link(text)
                                .on_hover_text(format!(
                                    "{}   ·   age {}",
                                    timestamp(s.time_ns),
                                    ms(state.now_ns.saturating_sub(s.time_ns))
                                ))
                                .clicked()
                            {
                                command = Some(self.select(
                                    state,
                                    s.link,
                                    Some(PointEvidence {
                                        description: description.clone(),
                                        reading: value(s, &watch.unit),
                                        sample: s.clone(),
                                    }),
                                ));
                            }
                        };
                        inspect(ui, sample, sample.link.number.to_string());
                        if let Some(good) = &watch.good {
                            inspect(ui, good, clock(good.time_ns));
                            ui.weak(ms(state.now_ns.saturating_sub(good.time_ns)));
                        } else {
                            ui.weak("—");
                            ui.weak("—");
                        }
                        ui.end_row();
                    }
                });
        });
        command
    }

    fn traffic(&mut self, ui: &mut Ui, c: Palette, state: &Snapshot) -> Option<Command> {
        let mut command = None;
        ui.add_sized(
            [ui.available_width(), 20.],
            Label::new(
                RichText::new(format!(
                    "{:<8} {:<14} {:<6} {:<7} {:<13} {:>5}",
                    "FRAME", "TIME UTC", "ID", "CYCLE", "TYPE", "BYTES"
                ))
                .monospace()
                .color(c.quiet),
            ),
        );
        let height = if self.selection.is_some() {
            ui.available_height() * 0.28
        } else {
            ui.available_height() - 28.
        };
        ScrollArea::vertical()
            .id_salt("frames")
            .max_height(height)
            .auto_shrink(false)
            .show_rows(ui, 26., state.frames.len(), |ui, rows| {
                for i in rows {
                    let f = &state.frames[state.frames.len() - 1 - i];
                    let id = f
                        .key
                        .as_ref()
                        .map_or("—".into(), |k| format!("{:04X}", k.frame_id));
                    let cycle = f.apdu.map_or("—".into(), |a| format!("{:04X}", a.cycle));
                    let text = format!(
                        "{:<8} {:<14} {id:<6} {cycle:<7} {:<13} {:>5}",
                        f.link.number,
                        clock(f.time_ns),
                        f.kind,
                        f.raw.len()
                    );
                    let selected = self.selection.as_ref().is_some_and(|s| s.link == f.link);
                    if ui
                        .add_sized(
                            [ui.available_width(), 26.],
                            Button::selectable(selected, RichText::new(text).monospace())
                                .truncate(),
                        )
                        .clicked()
                    {
                        command = Some(self.select(state, f.link, None));
                    }
                }
            });
        let Some(selection) = &self.selection else {
            ui.weak("Select a frame to pin it through history eviction.");
            return command;
        };
        ui.separator();
        let mut close = false;
        ui.horizontal(|ui| {
            ui.heading(format!(
                "Session {}   /   Frame {}",
                selection.link.session, selection.link.number
            ));
            if state
                .pinned
                .as_ref()
                .is_some_and(|f| f.link == selection.link)
            {
                ui.colored_label(c.accent, "Pinned");
                if ui.button("Unpin").clicked() {
                    command = Some(Command::Pin(None));
                }
            } else if state.frame(selection.link).is_some() && ui.button("Pin").clicked() {
                command = Some(Command::Pin(Some(selection.link)));
            }
            close = ui.button("Close").clicked();
        });
        if close {
            self.selection = None;
            return Some(Command::Pin(None));
        }
        ScrollArea::both().id_salt("evidence").show(ui, |ui| {
            if let Some(frame) = state.frame(selection.link) {
                details(ui, c, frame, state.fcs, selection.point.as_ref());
            } else {
                ui.colored_label(c.warn, "Frame expired");
            }
        });
        command
    }

    fn diagnostics(&mut self, ui: &mut Ui, c: Palette, state: &Snapshot) -> Option<Command> {
        let mut command = None;
        let s = &state.stats;
        ui.heading(format!(
            "Session {}   /   {} frames",
            state.session, s.frames
        ));
        if let Some(Source::Replay(path)) = &state.source {
            ui.add(Label::new(path.display().to_string()).truncate())
                .on_hover_text(path.display().to_string());
        }
        ui.label(format!(
            "FCS {:?}   ·   {} malformed   ·   {} local drops",
            state.fcs, s.malformed, s.dropped
        ));
        ui.label(format!(
            "{} gaps   ·   {} duplicates   ·   {} reordered   ·   {} wraps",
            s.gaps, s.duplicates, s.reordered, s.wraps
        ));
        ui.weak("A counter gap alone cannot establish network loss.");
        ui.separator();
        ui.label(c.caption("STREAMS"));
        ScrollArea::vertical()
            .id_salt("streams")
            .max_height(ui.available_height() * 0.45)
            .show(ui, |ui| {
                for stream in &state.streams {
                    ui.label(format!(
                        "Stream {}   ·   {}",
                        stream.id,
                        identity(&stream.key)
                    ));
                    let mut interval = stream.interval_ns.map_or("—".into(), ms);
                    if let (Some(ns), Some(period)) =
                        (stream.interval_ns, stream.layout.period_ns())
                    {
                        interval
                            .push_str(&format!(" ({:+.3} ms)", (ns as f64 - period as f64) / 1e6));
                    }
                    ui.colored_label(
                        if stream.stale { c.warn } else { c.quiet },
                        format!(
                            "{} frames   ·   interval {interval}   ·   age {}   {}",
                            stream.frames,
                            ms(stream.age_ns),
                            if stream.stale { "Stale" } else { "" }
                        ),
                    );
                    ui.weak(format!(
                        "{} gaps   ·   {} duplicates   ·   {} reordered   ·   {} wraps",
                        stream.gaps, stream.duplicates, stream.reordered, stream.wraps
                    ));
                    ui.separator();
                }
            });
        ui.label(c.caption("EVENTS"));
        ScrollArea::vertical().id_salt("events").show_rows(
            ui,
            26.,
            state.events.len(),
            |ui, rows| {
                for i in rows {
                    let event = &state.events[state.events.len() - 1 - i];
                    ui.horizontal(|ui| {
                        ui.monospace(timestamp(event.time_ns));
                        if let Some(link) = event.link {
                            let label = if state.frame(link).is_some() {
                                format!("#{}", link.number)
                            } else {
                                "Frame expired".into()
                            };
                            if ui.link(label).clicked() {
                                command = Some(self.select(state, link, None));
                            }
                        }
                        ui.add(
                            Label::new(RichText::new(&event.message).color(if event.error {
                                c.error
                            } else {
                                c.text
                            }))
                            .truncate(),
                        )
                        .on_hover_text(&event.message);
                    });
                }
            },
        );
        command
    }
}

fn details(ui: &mut Ui, c: Palette, f: &Frame, fcs: Fcs, point: Option<&PointEvidence>) {
    ui.monospace(format!(
        "{}   ·   {} B   ·   FCS {fcs:?}",
        timestamp(f.time_ns),
        f.raw.len()
    ));
    if let Some(k) = &f.key {
        ui.label(identity(k));
        ui.weak(format!(
            "Ethernet 0–{}    FrameID {}–{}    Data from {}",
            f.data_start - 3,
            f.data_start - 2,
            f.data_start - 1,
            f.data_start
        ));
    }
    if let Some(reason) = &f.reason {
        ui.colored_label(c.warn, reason);
    }
    let trailer = f.apdu.map(|apdu| {
        let offset = f.raw.len() - if fcs == Fcs::Included { 8 } else { 4 };
        ui.colored_label(
            c.blue,
            format!("APDU {offset}–{}    {}", offset + 3, apdu_text(apdu)),
        );
        offset..offset + 4
    });
    if let Some(point) = point {
        let s = &point.sample;
        ui.strong(format!("{}   ·   {:?}", point.description, s.quality));
        ui.colored_label(
            if s.quality == Quality::Good {
                c.accent
            } else {
                c.warn
            },
            format!("Decoded   {}", point.reading),
        );
        ui.horizontal(|ui| {
            ui.colored_label(
                c.accent,
                format!(
                    "Value {}–{}   {:02X?}",
                    s.bytes.start,
                    s.bytes.end - 1,
                    &f.raw[s.bytes.clone()]
                ),
            );
            for (label, offset) in [
                ("Quality", s.quality_byte),
                ("IOPS", s.iops_byte),
                ("IOCS", s.iocs_byte),
            ] {
                if let Some(i) = offset {
                    ui.colored_label(c.warn, format!("{label} {i}   {:02X}", f.raw[i]));
                }
            }
        });
    }
    let mut job = egui::text::LayoutJob::default();
    for (line, bytes) in f.raw.chunks(16).enumerate() {
        job.append(
            &format!("{}{:04}    ", if line == 0 { "" } else { "\n" }, line * 16),
            0.,
            egui::TextFormat::simple(egui::FontId::monospace(13.), c.quiet),
        );
        for (j, byte) in bytes.iter().enumerate() {
            let i = line * 16 + j;
            let color = if trailer.as_ref().is_some_and(|r| r.contains(&i)) {
                c.blue
            } else if let Some(PointEvidence { sample: s, .. }) = point
                && s.bytes.contains(&i)
            {
                c.accent
            } else if let Some(PointEvidence { sample: s, .. }) = point
                && [s.quality_byte, s.iops_byte, s.iocs_byte].contains(&Some(i))
            {
                c.warn
            } else {
                c.text
            };
            let mut style = egui::TextFormat::simple(egui::FontId::monospace(13.), color);
            if color != c.text {
                style.background = c.tint;
            }
            job.append(&format!("{byte:02X} "), 0., style);
        }
    }
    ui.label(job);
}
