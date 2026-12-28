use super::{LogTab, Workbench, Workspace, icon, icon_button};
use egui::{
    Align, Button, CentralPanel, ComboBox, Frame, Label, Layout, Panel, RichText, ScrollArea,
    TextEdit, Ui,
};
use egui_extras::{Column, TableBuilder};
use engine::goose::{self, Command, Data, Health, Snapshot, Source, Stream};
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Default)]
pub(super) struct View {
    pub view: Snapshot,
    pub pending: Option<Receiver<Result<(), String>>>,
    interfaces: Vec<goose::Adapter>,
    interface: String,
    error: Option<String>,
    selected: Option<u64>,
    filter: Filters,
}

#[derive(Default)]
struct Filters {
    name: String,
    vlan: String,
    app: String,
}

fn app_id(text: &str) -> Option<u16> {
    let value = text.trim();
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16).ok()
    } else {
        value.parse().ok()
    }
}

impl Filters {
    fn matches(&self, s: &Stream) -> bool {
        let f = &s.frame;
        (self.name.is_empty()
            || f.go_cb_ref
                .to_lowercase()
                .contains(&self.name.to_lowercase()))
            && (self.vlan.is_empty()
                || f.vlan
                    .is_some_and(|v| Some(v.id) == self.vlan.trim().parse().ok()))
            && (self.app.is_empty() || Some(f.app_id) == app_id(&self.app))
    }
}

impl View {
    pub fn refresh_interfaces(&mut self) {
        match goose::adapters() {
            Ok(list) => {
                if !list.iter().any(|a| a.id == self.interface) {
                    self.interface.clear();
                }
                self.interfaces = list;
                self.error = self
                    .interfaces
                    .is_empty()
                    .then(|| "No Ethernet interfaces available".into());
            }
            Err(e) => {
                self.error = Some(e.to_string());
                self.interfaces.clear();
                self.interface.clear();
            }
        }
    }

    fn interface_label<'a>(&'a self, id: &'a str) -> &'a str {
        self.interfaces
            .iter()
            .find(|a| a.id == id)
            .map_or(id, |a| &a.label)
    }

    fn stream(&self) -> Option<&Stream> {
        self.view
            .streams
            .iter()
            .find(|s| Some(s.id) == self.selected)
    }

    fn sync_selection(&mut self) {
        if !self.stream().is_some_and(|s| self.filter.matches(s)) {
            self.selected = self
                .view
                .streams
                .iter()
                .find(|s| self.filter.matches(s))
                .map(|s| s.id);
        }
    }
}

impl Workbench {
    pub(super) fn refresh_goose(&mut self) {
        let pending = self.goose.pending.is_some();
        if let Some(request) = self.goose.pending.take() {
            match request.try_recv() {
                Ok(Err(error)) => self.notice = Some(Err(error)),
                Err(TryRecvError::Empty) => self.goose.pending = Some(request),
                Err(TryRecvError::Disconnected) => {
                    self.notice = Some(Err("Monitor unavailable".into()))
                }
                Ok(Ok(())) => {}
            }
        }
        if self.workspace == Workspace::Goose || self.goose.view.running || pending {
            self.goose.view = self.session.goose().snapshot();
            self.goose.sync_selection();
        }
    }

    fn monitor(&mut self, cmd: Command) {
        self.notice = None;
        self.goose.pending = Some(self.session.goose().submit(cmd));
    }

    pub(super) fn goose_toolbar(&mut self, ui: &mut Ui) {
        let c = self.colors;
        ui.label(c.caption("SOURCE"));
        ui.add_enabled_ui(self.goose.pending.is_none(), |ui| {
            if !self.goose.view.running {
                let v = &mut self.goose;
                ComboBox::from_id_salt("ethernet")
                    .width(180.)
                    .truncate()
                    .selected_text(if v.interface.is_empty() {
                        "Select interface"
                    } else {
                        v.interface_label(&v.interface)
                    })
                    .show_ui(ui, |ui| {
                        ui.set_max_width(320.);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        for adapter in &v.interfaces {
                            ui.selectable_value(
                                &mut v.interface,
                                adapter.id.clone(),
                                &adapter.label,
                            )
                            .on_hover_text(&adapter.id);
                        }
                    });
                if icon_button(ui, icon::ARROWS_CLOCKWISE, "Refresh Ethernet interfaces") {
                    v.refresh_interfaces();
                }
                if ui
                    .add_enabled(!v.interface.is_empty(), c.primary("Start"))
                    .on_hover_text("Listen passively on the selected Ethernet interface")
                    .clicked()
                {
                    let interface = v.interface.clone();
                    self.monitor(Command::Start(interface));
                }
                if ui
                    .button("Lab Simulator")
                    .on_hover_text("Generate three streams in memory without Ethernet access")
                    .clicked()
                {
                    self.monitor(Command::Lab);
                }
            } else {
                match &self.goose.view.source {
                    Some(Source::Live(name)) => {
                        ui.add_sized(
                            [180., ui.spacing().interact_size.y],
                            Label::new(self.goose.interface_label(name)).truncate(),
                        )
                        .on_hover_text(name);
                    }
                    _ => {
                        ui.colored_label(c.warn, "Lab Simulator");
                    }
                }
                if ui.button("Stop").clicked() {
                    self.monitor(Command::Stop);
                }
                if self.goose.view.source == Some(Source::Lab) {
                    if let Some(s) = self.goose.stream() {
                        let (id, paused) = (s.id, s.paused);
                        if ui
                            .add_enabled(!paused, Button::new("Change state"))
                            .clicked()
                        {
                            self.monitor(Command::ChangeState(id));
                        }
                        if ui
                            .add_enabled(!paused, Button::new("Sequence gap"))
                            .clicked()
                        {
                            self.monitor(Command::SequenceGap(id));
                        }
                        if ui
                            .button(if paused {
                                "Resume stream"
                            } else {
                                "Pause stream"
                            })
                            .clicked()
                        {
                            self.monitor(Command::Pause(id, !paused));
                        }
                    }
                    if ui
                        .button("Reset")
                        .on_hover_text("Reset all lab streams, events and counters")
                        .clicked()
                    {
                        self.monitor(Command::Reset);
                    }
                }
            }
        });
        if self.goose.pending.is_some() {
            ui.spinner();
        }
    }

    pub(super) fn goose_status(&self, ui: &mut Ui) {
        let c = self.colors;
        let v = &self.goose.view;
        if !v.running {
            ui.colored_label(
                c.quiet,
                if v.streams.is_empty() {
                    "Stopped"
                } else {
                    "Stopped · frozen data"
                },
            );
        }
        match &v.source {
            Some(Source::Lab) => {
                ui.colored_label(c.warn, "Lab Simulator · in memory only");
            }
            Some(Source::Live(name)) => {
                let label = self.goose.interface_label(name);
                ui.add_sized(
                    [220., ui.spacing().interact_size.y],
                    Label::new(RichText::new(format!("Passive · {label}")).color(c.accent))
                        .truncate(),
                )
                .on_hover_text(name);
            }
            None => {}
        }
        ui.separator();
        ui.weak("IEC 61850   /   GOOSE");
        if self.snapshot.connected {
            ui.weak("MMS connected");
        }
    }

    pub(super) fn export_goose(&mut self) {
        let v = &self.goose.view;
        if v.events.is_empty() {
            self.notice = Some(Err("No GOOSE events to export.".into()));
        } else if let Some(path) = rfd::FileDialog::new()
            .add_filter("CSV", &["csv"])
            .set_file_name("goose-events.csv")
            .save_file()
        {
            self.notice = Some(
                v.export_csv(&path)
                    .map(|_| format!("Exported {} GOOSE events", v.events.len())),
            );
        }
    }

    pub(super) fn goose_panels(&mut self, ui: &mut Ui) {
        let c = self.colors;
        if self.layout.inspector {
            Panel::right("goose inspector")
                .default_size(330.)
                .size_range(245.0..=ui.available_width() * 0.36)
                .frame(c.panel(14, 9))
                .show(ui, |ui| self.goose_inspector(ui));
        }
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas).inner_margin(10))
            .show(ui, |ui| self.streams(ui));
    }

    fn streams(&mut self, ui: &mut Ui) {
        let c = self.colors;
        let v = &mut self.goose;
        let stats = &v.view.stats;
        let summary = format!(
            "Frames  {}     Dropped  {}     Malformed  {}     Gaps  {}     Expired  {}",
            stats.frames, stats.dropped, stats.malformed, stats.gaps, stats.expired
        );
        let detail = format!(
            "Duplicates {} · Out of order {} · Over capacity {}\n\
             State changes {} · Configuration changes {} · Recoveries {}",
            stats.duplicates,
            stats.out_of_order,
            stats.over_capacity,
            stats.state_changes,
            stats.configuration_changes,
            stats.recoveries
        );
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(c.accent, format!("Streams    {}", v.view.streams.len()));
            ui.separator();
            ui.weak(summary).on_hover_text(detail);
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                TextEdit::singleline(&mut v.filter.name)
                    .desired_width(205.)
                    .hint_text("Filter control blocks"),
            );
            ui.add(
                TextEdit::singleline(&mut v.filter.vlan)
                    .desired_width(72.)
                    .hint_text("VLAN"),
            );
            ui.add(
                TextEdit::singleline(&mut v.filter.app)
                    .desired_width(114.)
                    .hint_text("APPID  0x…"),
            )
            .on_hover_text("Decimal or hexadecimal with 0x prefix");
            if ui.button("Clear").clicked() {
                v.filter = Filters::default();
            }
        });
        if !v.view.running
            && let Some(error) = &v.error
        {
            ui.colored_label(c.warn, error);
        }
        v.sync_selection();
        if v.view.streams.is_empty() {
            ui.add_space((ui.available_height() * 0.5 - 70.).max(0.));
            ui.vertical_centered(|ui| {
                if v.view.running {
                    ui.heading("Waiting for GOOSE frames");
                    if let Some(e) = v.view.events.back().filter(|e| e.error) {
                        ui.colored_label(c.error, &e.message);
                    }
                } else {
                    ui.heading("Ready to monitor GOOSE");
                    ui.weak("Select an Ethernet interface and press Start for passive capture.");
                    ui.weak("Lab Simulator creates three streams without network access.");
                }
            });
            return;
        }
        if v.selected.is_none() {
            ui.weak("No streams match these filters.");
            return;
        }
        self.stream_table(ui);
    }

    fn stream_table(&mut self, ui: &mut Ui) {
        let c = self.colors;
        let v = &mut self.goose;
        let rows: Vec<_> = v
            .view
            .streams
            .iter()
            .filter(|s| v.filter.matches(s))
            .collect();
        let wide = ui.available_width() > 800.;
        let mut table = TableBuilder::new(ui)
            .id_salt(("goose", wide))
            .striped(true)
            .cell_layout(Layout::left_to_right(Align::Center))
            .sense(egui::Sense::click())
            .column(Column::remainder().clip(true));
        for width in [65., 47., 80., 80.] {
            table = table.column(Column::exact(width));
        }
        if wide {
            for width in [77., 80., 68.] {
                table = table.column(Column::exact(width));
            }
        }
        table
            .column(Column::exact(76.))
            .header(29., |mut row| {
                for label in [
                    "CONTROL BLOCK",
                    "APPID",
                    "VLAN",
                    "stNum",
                    "sqNum",
                    "TTL (ms)",
                    "AGE (ms)",
                    "FRAMES",
                    "HEALTH",
                ] {
                    if !wide && matches!(label, "TTL (ms)" | "AGE (ms)" | "FRAMES") {
                        continue;
                    }
                    row.col(|ui| {
                        ui.label(c.caption(label));
                    });
                }
            })
            .body(|body| {
                body.rows(33., rows.len(), |mut row| {
                    let s = rows[row.index()];
                    let f = &s.frame;
                    row.set_selected(v.selected == Some(s.id));
                    row.col(|ui| {
                        ui.add(Label::new(RichText::new(&f.go_cb_ref).monospace()).truncate())
                            .on_hover_text(&f.go_cb_ref);
                    });
                    row.col(|ui| {
                        ui.colored_label(c.blue, format!("0x{:04X}", f.app_id));
                    });
                    row.col(|ui| {
                        ui.monospace(f.vlan.map_or_else(|| "—".into(), |v| v.id.to_string()));
                    });
                    for n in [f.st_num, f.sq_num] {
                        row.col(|ui| {
                            ui.monospace(n.to_string());
                        });
                    }
                    if wide {
                        for n in [u64::from(f.ttl_ms), s.age_ms, s.frames] {
                            row.col(|ui| {
                                ui.monospace(n.to_string());
                            });
                        }
                    }
                    row.col(|ui| {
                        let (label, color) = match s.health {
                            _ if !v.view.running => ("Stopped", c.quiet),
                            Health::Expired => ("Expired", c.error),
                            _ if s.paused => ("Paused", c.warn),
                            Health::Gap => ("Gap", c.warn),
                            Health::Healthy => ("Healthy", c.accent),
                        };
                        ui.colored_label(color, label);
                    });
                    if row.response().clicked() {
                        v.selected = Some(s.id);
                        self.layout.inspector = true;
                    }
                });
            });
    }

    fn goose_inspector(&mut self, ui: &mut Ui) {
        let c = self.colors;
        ui.horizontal(|ui| {
            ui.strong("Inspector");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, icon::X, "Hide inspector") {
                    self.layout.inspector = false;
                }
            });
        });
        let Some(s) = self.goose.stream() else {
            ui.weak("Select a stream to inspect its data.");
            return;
        };
        let f = &s.frame;
        ScrollArea::vertical()
            .id_salt(("goose values", s.id))
            .show(ui, |ui| {
                ui.label(c.caption("CONTROL BLOCK"));
                ui.monospace(&f.go_cb_ref);
                ui.label(c.caption("DATA SET"));
                ui.monospace(&f.data_set);
                let catalog = self.session.scl().snapshot();
                let mapping = catalog.mapping(f);
                if catalog.catalog.is_some() {
                    match &mapping {
                        Ok(_) => ui.colored_label(c.accent, "SCL mapped • Publisher unverified"),
                        Err(reason) => ui.colored_label(c.warn, format!("Raw only • {reason}")),
                    };
                }
                ui.label(c.caption("DECODED VALUES"));
                for (i, value) in f.values.iter().enumerate() {
                    if let Ok(labels) = &mapping {
                        ui.monospace(&labels[i].label);
                    }
                    let ty = match value {
                        Data::Scalar(x) => x.kind(),
                        Data::Octets(_) => "Octets",
                        Data::BinaryTime(_) => "Binary time",
                        Data::Array(_) => "Array",
                        Data::Structure(_) => "Structure",
                    };
                    ui.horizontal_top(|ui| {
                        ui.weak(format!("[{i}]"));
                        ui.colored_label(c.blue, ty);
                        ui.label(RichText::new(value.to_string()).monospace().color(c.accent));
                    });
                }
                ui.separator();
                ui.label(c.caption("SOURCE   /   DESTINATION"));
                ui.monospace(format!("{} → {}", mac(f.src), mac(f.dst)));
                ui.label(c.caption("GO ID    /    CONFREV    /    PRIORITY"));
                ui.monospace(format!(
                    "{}   /   {}   /   {}",
                    f.go_id,
                    f.conf_rev,
                    f.vlan
                        .map_or_else(|| "—".into(), |v| v.priority.to_string())
                ));
                ui.label(c.caption("PACKET FLAGS"));
                ui.monospace(format!(
                    "test {}   simulation {}   ndsCom {}",
                    u8::from(f.test),
                    u8::from(f.simulation),
                    u8::from(f.nds_com)
                ));
                ui.label(c.caption("AGE    /    TTL    /    FRAMES    /    GAPS"));
                ui.monospace(format!(
                    "{} ms   /   {} ms   /   {}   /   {}",
                    s.age_ms, f.ttl_ms, s.frames, s.gaps
                ));
                ui.label(c.caption("DEVICE TIME   /   UTC"));
                ui.monospace(s.device_time());
                ui.label(c.caption("OBSERVED   /   UTC"));
                ui.monospace(&s.observed);
            });
    }

    pub(super) fn goose_events(&self, ui: &mut Ui) {
        let c = self.colors;
        let entries: Vec<_> = self
            .goose
            .view
            .events
            .iter()
            .filter(|e| self.log_tab == LogTab::Activity || e.error)
            .collect();
        if entries.is_empty() {
            ui.weak("No matching events.");
        }
        ui.spacing_mut().item_spacing.y = 2.;
        ui.spacing_mut().interact_size.y = 22.;
        ScrollArea::vertical()
            .id_salt("goose events")
            .stick_to_bottom(true)
            .show_rows(ui, 24., entries.len(), |ui, rows| {
                for e in &entries[rows] {
                    ui.horizontal(|ui| {
                        ui.monospace(e.observed.get(11..19).unwrap_or(&e.observed))
                            .on_hover_text(&e.observed);
                        ui.add_sized(
                            [83., 20.],
                            Label::new(
                                RichText::new(
                                    e.app_id
                                        .map_or_else(|| "Monitor".into(), |a| format!("0x{a:04X}")),
                                )
                                .color(c.blue),
                            ),
                        )
                        .on_hover_text(e.go_cb_ref.as_deref().unwrap_or("Monitor"));
                        ui.add(
                            Label::new(RichText::new(&e.message).color(if e.error {
                                c.error
                            } else {
                                c.text
                            }))
                            .truncate(),
                        )
                        .on_hover_text(&e.message);
                    });
                }
            });
    }
}

fn mac(addr: [u8; 6]) -> String {
    addr.map(|n| format!("{n:02X}")).join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_accept_decimal_and_hex_appids() {
        assert_eq!(app_id("0x1001"), Some(4097));
        assert_eq!(app_id("0XABCD "), Some(0xabcd));
        assert_eq!(app_id("4097"), Some(4097));
        assert_eq!(app_id("0xfffff"), None);
        assert_eq!(app_id("65536"), None);
        assert_eq!(app_id(""), None);
    }
}
