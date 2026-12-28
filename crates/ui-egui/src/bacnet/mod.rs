//! Read-only BACnet workspace. Its session stays live behind other protocols.
mod connection;
mod monitor;
mod objects;
use super::Palette;
use connection::{Connection, optional, parse};
use egui::{CentralPanel, Frame, Grid, Panel, RichText, ScrollArea, TextEdit, Ui};
use engine::bacnet::{self as bac, Address, Device, Point, Property, Session, Traffic};

#[derive(Default, PartialEq, Clone, Copy)]
enum Tab {
    #[default]
    Devices,
    Objects,
    Watch,
    Traffic,
}

pub(super) struct View {
    pub session: Session,
    connection: Connection,
    tab: Tab,
    device: Option<Device>,
    filter: String,
    object_type: String,
    instance: String,
    property: String,
    index: String,
    interval: String,
    frame: Option<Traffic>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            session: Session::default(),
            connection: Connection::default(),
            tab: Tab::Devices,
            device: None,
            filter: String::new(),
            object_type: "0".into(),
            instance: "1".into(),
            property: "85".into(),
            index: String::new(),
            interval: "1000".into(),
            frame: None,
        }
    }
}

impl View {
    pub fn updating(&self) -> bool {
        self.session.busy() || self.session.polling()
    }
    fn ready(&self) -> bool {
        self.session.local.is_some() && !self.updating()
    }

    pub fn panels(&mut self, ui: &mut Ui, c: Palette) {
        Panel::top("BACnet status")
            .frame(c.panel(14, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("BACnet");
                    ui.separator();
                    let s = &self.session;
                    let status = if s.closing() {
                        "Closing"
                    } else if s.local.is_none() {
                        if s.active() {
                            "Opening"
                        } else {
                            "Disconnected"
                        }
                    } else if s.polling() {
                        "Polling"
                    } else if s.busy() {
                        "Busy"
                    } else {
                        "Open"
                    };
                    ui.colored_label(if s.local.is_some() { c.accent } else { c.quiet }, status);
                    ui.label(if self.connection.serial {
                        "MS/TP"
                    } else {
                        "BACnet/IP   /   UDP"
                    });
                    if let Some(local) = s.local {
                        ui.label(local.to_string());
                    }
                    ui.colored_label(c.quiet, "Read only");
                    if s.local.is_some()
                        && !s.closing()
                        && self.updating()
                        && ui
                            .button(if s.polling() {
                                "Stop polling"
                            } else {
                                "Cancel"
                            })
                            .clicked()
                    {
                        self.session.cancel();
                    }
                });
                if let Some(e) = &self.session.error {
                    ui.add(egui::Label::new(RichText::new(e).color(c.error)).truncate())
                        .on_hover_text(e);
                }
            });
        let sidebar = if ui.available_width() < 1050. {
            293.
        } else {
            344.
        };
        Panel::left("BACnet settings")
            .exact_size(sidebar)
            .resizable(false)
            .frame(c.panel(14, 12))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("BACnet connection")
                    .show(ui, |ui| self.connection(ui, c));
            });
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas).inner_margin(14))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (tab, label) in [
                        (Tab::Devices, "Devices"),
                        (Tab::Objects, "Objects"),
                        (Tab::Watch, "Watch"),
                        (Tab::Traffic, "Traffic"),
                    ] {
                        if c.tab(ui, self.tab == tab, label) {
                            self.tab = tab;
                        }
                    }
                });
                ui.separator();
                ui.add_space(5.);
                ui.push_id(("BACnet", self.tab as u8), |ui| match self.tab {
                    Tab::Devices => self.devices(ui, c),
                    Tab::Objects => self.objects(ui, c),
                    Tab::Watch => self.watch(ui, c),
                    Tab::Traffic => self.traffic(ui, c),
                });
            });
    }

    fn devices(&mut self, ui: &mut Ui, c: Palette) {
        if self.session.local.is_none() {
            if self.connection.serial {
                ui.heading("Set up MS/TP");
                ui.label("Use an automatic-direction RS-485 adapter and the bus baud rate.");
                ui.colored_label(c.quiet, "Choose an unused MAC at or below Max Master.");
            } else {
                ui.heading("Set up BACnet/IP");
                ui.label("Enter a local IPv4 address or 0.0.0.0 to listen on all interfaces.");
                ui.colored_label(
                    c.quiet,
                    "Set the local subnet broadcast address and UDP port before broadcasting.",
                );
                ui.colored_label(
                    c.quiet,
                    "The simulator listens on 127.0.0.1:47809. Use a different local port.",
                );
            }
            return;
        }
        if self.session.devices.is_empty() {
            ui.heading("Discover devices");
            ui.label(
                "Use Discover to send Who-Is to a single target, or Broadcast for a local search.",
            );
            ui.colored_label(
                c.quiet,
                "You can also open Objects and read a known target by number.",
            );
            return;
        }
        ui.heading("Discovered devices");
        ui.label(format!(
            "I-Am replies   /   {}   ·   Select an address to browse its objects.",
            self.session.devices.len()
        ));
        let mut counts = std::collections::HashMap::new();
        for d in &self.session.devices {
            *counts.entry(d.instance).or_insert(0) += 1;
        }
        if counts.values().any(|n| *n > 1) {
            ui.colored_label(
                c.warn,
                "Duplicate device ID. Check the address before selecting a device.",
            );
        }
        let mut pick = None;
        ScrollArea::both().show(ui, |ui| {
            Grid::new("BACnet devices").striped(true).show(ui, |ui| {
                for h in [
                    "DEVICE ID",
                    "ADDRESS",
                    "NAME",
                    "",
                    "VENDOR",
                    "MAX APDU",
                    "SEGMENTATION",
                ] {
                    ui.label(c.caption(h));
                }
                ui.end_row();
                for d in &self.session.devices {
                    ui.colored_label(
                        if counts[&d.instance] > 1 {
                            c.warn
                        } else {
                            c.text
                        },
                        d.instance.to_string(),
                    );
                    ui.monospace(d.address.to_string());
                    ui.add(egui::Label::new(self.session.device_name(d).unwrap_or("—")).extend())
                        .on_hover_text(
                            self.session
                                .device_name(d)
                                .unwrap_or("Browse the device to read its name"),
                        );
                    if ui
                        .add_enabled(self.ready(), egui::Button::new("Browse objects"))
                        .clicked()
                    {
                        pick = Some(d.clone());
                    }
                    ui.label(d.vendor_id.to_string());
                    ui.label(d.max_apdu.to_string());
                    ui.label(match d.segmentation {
                        0 => "Both",
                        1 => "Transmit",
                        2 => "Receive",
                        _ => "None",
                    });
                    ui.end_row();
                }
            });
        });
        if let Some(device) = pick {
            self.device = Some(device.clone());
            self.tab = Tab::Objects;
            self.filter.clear();
            self.session.error = self.session.browse(device, 1).err();
        }
    }
}
