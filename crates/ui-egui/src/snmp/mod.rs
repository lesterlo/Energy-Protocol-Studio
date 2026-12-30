//! Read-only SNMP manager. All session and MIB state is transient.
mod browser;
mod connection;
mod monitor;
mod requests;
#[cfg(test)]
mod tests;

use super::Palette;
use browser::Browser;
use connection::Connection;
use egui::{Button, CentralPanel, Frame, Grid, Label, Panel, RichText, ScrollArea, TextEdit, Ui};
use engine::snmp::{Oid, Operation, Session, Value, Version, mib::Catalog};
use requests::Request;
use std::time::Duration;

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Browser,
    Requests,
    Watch,
    Traffic,
}

#[derive(Default)]
pub(super) struct View {
    session: Session,
    connection: Connection,
    tab: Tab,
    browser: Browser,
    request: Request,
    watch: monitor::Watch,
    frame: Option<(u64, bool)>,
}

impl View {
    pub fn refresh(&mut self) {
        // Snapshot the manual request outcome once. Background watch updates
        // can replace session.error without changing the manual sequence.
        let pending = self.session.elapsed.is_none();
        self.session.update();
        if pending && self.session.elapsed.is_some() {
            self.request.completed(&self.session);
        }
        if self.browser.refresh() {
            self.request.sequence = None;
        }
    }

    pub fn active(&self) -> bool {
        self.session.ready || self.session.busy
    }

    pub fn updating(&self) -> bool {
        self.session.busy || self.session.polling || self.browser.loading()
    }

    fn ready(&self) -> bool {
        self.session.ready && !self.session.busy && !self.session.polling
    }

    fn add_watch(&mut self, oid: Oid) {
        self.session.error = self.session.watch_add(oid.clone()).err();
        if self.session.error.is_none() {
            self.watch.selection = Some(oid);
            self.tab = Tab::Watch;
        }
    }

    pub fn panels(&mut self, ui: &mut Ui, c: Palette) {
        Panel::top("SNMP status")
            .frame(c.panel(14, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("SNMP");
                    ui.separator();
                    let s = &mut self.session;
                    let (text, color) = if s.polling {
                        ("Polling", c.accent)
                    } else if s.busy {
                        ("Busy", c.quiet)
                    } else if !s.ready {
                        ("Disconnected", c.quiet)
                    } else if s.error.is_some() {
                        ("Check agent", c.warn)
                    } else if s.responded {
                        ("Responding", c.accent)
                    } else {
                        ("Ready", c.quiet)
                    };
                    ui.colored_label(color, text);
                    if s.ready || s.busy {
                        let endpoint = self.connection.endpoint();
                        ui.add_sized([310., 26.], Label::new(&endpoint).truncate())
                            .on_hover_text(endpoint);
                    }
                    if (s.busy || s.polling)
                        && ui
                            .button(if s.polling { "Stop polling" } else { "Cancel" })
                            .clicked()
                    {
                        s.cancel();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.colored_label(c.quiet, "Read only");
                    });
                });
                if let Some(error) = &self.session.error
                    && !(self.tab == Tab::Requests
                        && self.request.failure(&self.session) == Some(error))
                {
                    ui.add(Label::new(RichText::new(error).color(c.error)).truncate())
                        .on_hover_text(error);
                }
            });
        let sidebar = if ui.available_width() < 1050. {
            293.
        } else {
            344.
        };
        Panel::left("SNMP settings")
            .exact_size(sidebar)
            .resizable(false)
            .frame(c.panel(14, 12))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("SNMP connection")
                    .show(ui, |ui| self.connection(ui, c));
            });
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas).inner_margin(14))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (tab, title) in [
                        (Tab::Browser, "MIB Browser"),
                        (Tab::Requests, "Requests"),
                        (Tab::Watch, "Watch"),
                        (Tab::Traffic, "Traffic"),
                    ] {
                        if c.tab(ui, self.tab == tab, title) {
                            self.tab = tab;
                        }
                    }
                });
                ui.separator();
                ui.add_space(5.);
                ui.push_id(("SNMP", self.tab as u8), |ui| match self.tab {
                    Tab::Browser => self.browser(ui, c),
                    Tab::Requests => self.requests(ui, c),
                    Tab::Watch => self.watch(ui, c),
                    Tab::Traffic => self.traffic(ui, c),
                });
            });
    }
}

fn latency(duration: Option<Duration>) -> String {
    duration.map_or_else(
        || "—".into(),
        |d| format!("{:.1} ms", d.as_secs_f64() * 1000.),
    )
}

fn parse<T: std::str::FromStr>(s: &str, label: &str) -> Result<T, String> {
    s.trim().parse().map_err(|_| format!("Invalid {label}."))
}

fn count_label(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Integer(_) => "Integer32",
        Value::OctetString(_) => "OCTET STRING",
        Value::Null => "NULL",
        Value::ObjectIdentifier(_) => "OBJECT IDENTIFIER",
        Value::IpAddress(_) => "IpAddress",
        Value::Counter32(_) => "Counter32",
        Value::Gauge32(_) => "Gauge32",
        Value::UInteger32(_) => "UInteger32",
        Value::TimeTicks(_) => "TimeTicks",
        Value::Opaque(_) => "Opaque",
        Value::Nsap(_) => "NsapAddress",
        Value::Counter64(_) => "Counter64",
        Value::NoSuchObject => "noSuchObject",
        Value::NoSuchInstance => "noSuchInstance",
        Value::EndOfMibView => "endOfMibView",
        _ => "Unknown",
    }
}

fn raw_value(value: &Value) -> String {
    match value {
        Value::TimeTicks(ticks) => format!("{ticks} (1/100 s)"),
        _ => preview(value.to_string(), 4096),
    }
}

fn binding(ui: &mut Ui, c: Palette, catalog: &Catalog, oid: &Oid, value: &Value) {
    let name = catalog.name(oid);
    let numeric = oid.to_string();
    if name != numeric {
        ui.colored_label(c.blue, name);
    }
    ui.monospace(numeric);
    if !matches!(value, Value::Null) {
        ui.colored_label(
            if value.is_exception() {
                c.warn
            } else {
                c.accent
            },
            preview(catalog.display(oid, value), 4096),
        );
        if !value.is_exception() {
            ui.colored_label(
                c.quiet,
                format!(
                    "{}    /    Raw value   {}",
                    type_name(value),
                    raw_value(value)
                ),
            );
        }
    }
}

// Keep text shaping bounded, including the inspector and hover text. An
// OCTET STRING (or its hex representation) can fill an entire datagram.
fn preview(mut text: String, limit: usize) -> String {
    if text.len() > limit {
        text.truncate(text.floor_char_boundary(limit));
        text.push('…');
    }
    text
}

fn clock(timestamp: &str) -> &str {
    let time = timestamp
        .split_once('T')
        .map_or(timestamp, |(_, t)| t)
        .trim_end_matches('Z');
    time.get(..12).unwrap_or(time)
}

fn object_name(catalog: &Catalog, oid: &Oid) -> String {
    let name = catalog.name(oid);
    name.rsplit("::").next().unwrap_or(&name).to_owned()
}

/// Fixed-height virtual rows keep even a full walk responsive. Column weights
/// leave room for the selected object's inspector at either window size.
fn table<const N: usize>(
    ui: &mut Ui,
    c: Palette,
    columns: [(&str, f32); N],
    count: usize,
    selected: Option<usize>,
    mut cells: impl FnMut(usize) -> [(String, egui::Color32); N],
) -> Option<usize> {
    use egui_extras::{Column, TableBuilder};
    let width = (ui.available_width() - ui.spacing().item_spacing.x * (N - 1) as f32 - 18.).max(1.);
    let height = (ui.available_height() * 0.57).max(74.);
    let mut table = TableBuilder::new(ui)
        .striped(true)
        .sense(egui::Sense::click())
        .min_scrolled_height(35.)
        .max_scroll_height(height)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
    for (_, weight) in columns {
        table = table.column(Column::exact(width * weight).clip(true));
    }
    let mut clicked = None;
    table
        .header(24., |mut row| {
            for (title, _) in columns {
                row.col(|ui| {
                    ui.add(Label::new(c.caption(title)).truncate())
                        .on_hover_text(title);
                });
            }
        })
        .body(|body| {
            body.rows(28., count, |mut row| {
                let i = row.index();
                row.set_selected(Some(i) == selected);
                for (text, color) in cells(i) {
                    row.col(|ui| {
                        let text = preview(text, 512);
                        ui.add(
                            Label::new(RichText::new(&text).color(color))
                                .truncate()
                                .selectable(false),
                        )
                        .on_hover_text(text);
                    });
                }
                if row.response().clicked() {
                    clicked = Some(i);
                }
            });
        });
    clicked
}
