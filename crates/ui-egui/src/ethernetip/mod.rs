//! Independent read-only explicit messaging workspace.
mod connection;
mod inspector;
mod monitor;

use super::Palette;
use connection::Connection;
use egui::{Button, CentralPanel, Grid, Label, Panel, RichText, ScrollArea, TextEdit, Ui};
use engine::{
    ethernetip::{Config, Frame, Kind, PRESETS, Point, Sample, Session},
    utc_time as utc,
};
use inspector::Inspector;

#[derive(Default, PartialEq, Clone, Copy)]
enum Tab {
    #[default]
    Devices,
    Objects,
    Assemblies,
    Watch,
    Traffic,
}

pub(super) struct View {
    pub session: Session,
    connection: Connection,
    tab: Tab,
    inspector: Inspector,
    interval: String,
    selected: Option<Point>,
    frame: Option<Frame>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            session: Session::default(),
            connection: Connection::default(),
            tab: Tab::Devices,
            inspector: Inspector::default(),
            interval: "1000".into(),
            selected: None,
            frame: None,
        }
    }
}

fn parse<T: std::str::FromStr>(s: &str, label: &str) -> Result<T, String> {
    s.trim().parse().map_err(|_| format!("Invalid {label}"))
}

fn field(ui: &mut Ui, text: &mut String, width: f32) {
    ui.add(
        TextEdit::singleline(text)
            .min_size(egui::vec2(width, 0.))
            .desired_width(width)
            .char_limit(32),
    );
}

impl View {
    pub fn updating(&self) -> bool {
        self.session.busy() || self.session.polling() || self.session.closing()
    }

    fn ready(&self) -> bool {
        self.session.connected() && !self.updating()
    }

    fn status(&mut self, ui: &mut Ui, c: Palette) {
        let s = &mut self.session;
        ui.horizontal(|ui| {
            ui.heading("EtherNet/IP");
            ui.separator();
            let status = if s.closing() {
                "Closing"
            } else if s.polling() {
                "Polling"
            } else if s.busy() {
                "Busy"
            } else if s.connected() {
                "Connected"
            } else {
                "Disconnected"
            };
            ui.colored_label(if s.connected() { c.accent } else { c.quiet }, status);
            if let Some(id) = s.session_id {
                ui.label(format!(
                    "TCP   /   {}:{}    ·    Session 0x{id:08X}",
                    self.connection.host.trim(),
                    self.connection.port.trim()
                ));
            } else {
                ui.label("CIP   /   Explicit messaging");
            }
            ui.colored_label(c.quiet, "Read only");
            if !s.closing() {
                if s.polling() {
                    if ui.button("Stop polling").clicked() {
                        s.stop_poll();
                    }
                } else if s.busy() && ui.button("Cancel").clicked() {
                    s.cancel();
                }
            }
        });
        if let Some(e) = &s.error {
            ui.add(Label::new(RichText::new(e).color(c.error)).truncate())
                .on_hover_text(e);
        }
    }

    pub fn panels(&mut self, ui: &mut Ui, c: Palette) {
        Panel::top("EtherNet/IP status")
            .frame(c.panel(14, 8))
            .show(ui, |ui| self.status(ui, c));
        let width = if ui.available_width() < 1050. {
            293.
        } else {
            344.
        };
        Panel::left("EtherNet/IP settings")
            .exact_size(width)
            .resizable(false)
            .frame(c.panel(14, 12))
            .show(ui, |ui| {
                ScrollArea::vertical().show(ui, |ui| self.connection(ui, c));
            });
        CentralPanel::default()
            .frame(egui::Frame::new().fill(c.canvas).inner_margin(14))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (tab, title) in [
                        (Tab::Devices, "Devices"),
                        (Tab::Objects, "Objects"),
                        (Tab::Assemblies, "Assemblies"),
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
                ui.push_id(("EtherNet/IP", self.tab as u8), |ui| match self.tab {
                    Tab::Devices => self.devices(ui, c),
                    Tab::Objects | Tab::Assemblies => self.inspect(ui, c),
                    Tab::Watch => self.watch(ui, c),
                    Tab::Traffic => self.traffic(ui, c),
                });
            });
    }
}
