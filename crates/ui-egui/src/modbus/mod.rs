mod editor;
mod history;
mod templates;
mod viewer;
use super::{Palette, icon};
use editor::Editor;
use egui::{Button, CentralPanel, Frame, Modal, Panel, ScrollArea, Ui};
use engine::modbus::{self, Config, Event, Exchange, Reply, Request, Session, Transport};
use std::{
    sync::Arc,
    sync::mpsc::{self, Receiver},
};

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn destination(config: &Config) -> String {
    let endpoint = match &config.transport {
        Transport::Tcp { host, port } if host.contains(':') => format!("TCP   [{host}]:{port}"),
        Transport::Tcp { host, port } => format!("TCP   {host}:{port}"),
        Transport::Rtu {
            path,
            baud,
            data_bits,
            parity,
            stop_bits,
        } => format!("RTU   {path}   {baud} baud   {data_bits} / {parity:?} / {stop_bits}"),
    };
    format!("{endpoint}   ·   Unit {}", config.unit)
}

struct Confirmation {
    destination: String,
    request: Request,
    frame: Vec<u8>,
}

struct Entry {
    title: String,
    stamp: String,
    tcp: bool,
    exchange: Exchange,
}

#[derive(Default, PartialEq)]
enum Tab {
    #[default]
    Manual,
    Hex,
    Template,
}

#[derive(Default)]
pub(super) struct View {
    session: Session,
    editor: Editor,
    ports: Vec<String>,
    scan: Option<Receiver<Result<Vec<String>, String>>>,
    destination: String,
    confirm: Option<Confirmation>,
    error: Option<String>,
    last: Option<Arc<Entry>>,
    tcp: bool,
    history: history::History,
    tab: Tab,
    viewer: viewer::Viewer,
    templates: templates::Templates,
    show_connection: bool,
    count: u64,
    failures: u64,
}

impl View {
    pub fn active(&self) -> bool {
        self.session.connected() || self.session.busy()
    }
    pub fn updating(&self) -> bool {
        self.session.polling() || self.session.busy() || self.session.probing()
    }

    pub fn refresh(&mut self) {
        self.templates.refresh();
        if let Some(rx) = &self.scan {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {}
                result => {
                    self.scan = None;
                    match result.unwrap_or_else(|_| Err("Port scan stopped".into())) {
                        Ok(ports) => self.ports = ports,
                        Err(e) => self.error = Some(e),
                    }
                }
            }
        }
        while let Some(event) = self.session.try_recv() {
            match event {
                Event::Connected => {
                    self.error = None;
                    self.last = None;
                }
                Event::Disconnected(reason) => {
                    self.confirm = None;
                    self.templates.stale();
                    if reason.is_some() {
                        self.error = reason;
                    }
                }
                Event::Exchange(exchange) => {
                    let stamp = engine::now_utc();
                    self.count += 1;
                    let failed = exchange.result.is_err();
                    self.failures += u64::from(failed);
                    let status = exchange.result.as_ref().err().map_or("OK", String::as_str);
                    let entry = Arc::new(Entry {
                        title: format!(
                            "{stamp}  {status}  {:.1} ms  {}",
                            exchange.elapsed.as_secs_f64() * 1000.,
                            self.destination
                        ),
                        stamp,
                        tcp: self.tcp,
                        exchange,
                    });
                    self.templates.record(&entry);
                    self.history.push(entry.clone());
                    self.last = Some(entry);
                }
            }
        }
    }

    pub fn panels(&mut self, ui: &mut Ui, c: Palette, about_open: bool) {
        Panel::top("modbus header")
            .frame(c.panel(14, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Modbus");
                    ui.separator();
                    if c.tab(ui, self.tab == Tab::Manual, "Manual Request") {
                        self.tab = Tab::Manual;
                    }
                    if c.tab(ui, self.tab == Tab::Hex, "Hex Viewer") {
                        self.tab = Tab::Hex;
                    }
                    if c.tab(ui, self.tab == Tab::Template, "Device Template") {
                        self.tab = Tab::Template;
                    }
                    if self.tab != Tab::Manual
                        && ui
                            .selectable_label(self.show_connection, "Connection")
                            .clicked()
                    {
                        self.show_connection ^= true;
                    }
                    if self.session.probing() {
                        if ui.button("Stop reads").clicked() {
                            self.session.stop_probe();
                        }
                    } else if self.session.polling() && ui.button("Stop polling").clicked() {
                        self.session.stop_poll();
                    }
                    let status = if self.session.polling() {
                        "Polling"
                    } else if self.session.probing() {
                        "Reading"
                    } else if self.session.busy() {
                        "Busy"
                    } else if self.session.connected() {
                        "Connected"
                    } else {
                        "Disconnected"
                    };
                    ui.colored_label(if self.active() { c.accent } else { c.quiet }, status);
                    if self.active() {
                        ui.add(egui::Label::new(&self.destination).truncate());
                    }
                });
                if let Some(e) = &self.error {
                    ui.add(egui::Label::new(egui::RichText::new(e).color(c.error)).truncate())
                        .on_hover_text(e);
                }
            });
        if self.tab == Tab::Manual || self.show_connection {
            Panel::left("modbus editor")
                .exact_size(344.)
                .resizable(false)
                .frame(c.panel(14, 12))
                .show(ui, |ui| {
                    ScrollArea::vertical().id_salt("editor").show(ui, |ui| {
                        self.connection(ui, c);
                        if self.tab == Tab::Manual {
                            ui.add_space(7.);
                            ui.separator();
                            self.request(ui, c);
                        }
                    });
                });
        }
        Panel::bottom("wire log")
            .default_size(160.)
            .size_range(125.0..=(ui.available_height() * 0.52).max(125.))
            .frame(c.panel(14, 8))
            .show(ui, |ui| self.traffic(ui, c));
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas).inner_margin(14))
            .show(ui, |ui| match self.tab {
                Tab::Manual => self.result(ui, c),
                Tab::Hex => self.viewer.show(ui, c, &mut self.history),
                Tab::Template => {
                    let locked = about_open || self.updating();
                    if let Some(inspection) = self.templates.show(ui, c, &mut self.session, locked)
                    {
                        self.viewer.point(
                            inspection.offset,
                            inspection.format,
                            inspection.coil_bit,
                        );
                        self.history.select(Some(inspection.frame));
                        self.tab = Tab::Hex;
                    }
                }
            });
        self.confirmation(ui.ctx(), c);
    }

    fn connection(&mut self, ui: &mut Ui, c: Palette) {
        ui.label(c.caption("CONNECTION"));
        let scan = ui
            .add_enabled_ui(!self.active(), |ui| self.editor.connection(ui, &self.ports))
            .inner;
        if scan && self.scan.is_none() {
            let (tx, rx) = mpsc::channel();
            self.scan = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(modbus::serial_ports());
            });
        }
        if self.active() {
            if ui.button(format!("{}  Disconnect", icon::PLUGS)).clicked() {
                self.session.disconnect();
            }
        } else {
            let config = self.editor.config();
            if ui
                .add_enabled(
                    config.is_ok(),
                    c.primary(format!("{}  Connect", icon::PLUGS_CONNECTED)),
                )
                .clicked()
                && let Ok(cfg) = &config
            {
                self.last = None;
                self.destination = destination(cfg);
                self.tcp = matches!(cfg.transport, Transport::Tcp { .. });
                self.error = self.session.connect(cfg.clone()).err();
            }
            if let Err(e) = config {
                ui.colored_label(c.warn, e);
            }
        }
    }

    fn request(&mut self, ui: &mut Ui, c: Palette) {
        ui.label(c.caption("REQUEST"));
        ui.add_enabled_ui(!self.updating(), |ui| self.editor.compose(ui));
        let request = match self.editor.request() {
            Ok(req) => req,
            Err(e) => {
                ui.colored_label(c.warn, e);
                return;
            }
        };
        let read = matches!(request, Request::Read { .. });
        let ready = self.session.connected() && !self.updating();
        let interval = self.editor.interval();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    ready,
                    c.primary(if read {
                        "Read once"
                    } else {
                        "Review & send…"
                    }),
                )
                .clicked()
            {
                self.error = None;
                if read {
                    self.error = self.session.send(request.clone()).err();
                } else {
                    match self.session.preview(&request) {
                        Ok(frame) => {
                            self.confirm = Some(Confirmation {
                                destination: self.destination.clone(),
                                request: request.clone(),
                                frame,
                            })
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
            }
            if !self.session.polling()
                && read
                && ui
                    .add_enabled(ready && interval.is_ok(), Button::new("Start polling"))
                    .clicked()
                && let Ok(ms) = interval
            {
                self.error = self.session.poll(request.clone(), ms).err();
            }
        });
        if read && let Err(e) = interval {
            ui.colored_label(c.warn, e);
        }
        ui.add_space(6.);
        ui.label(c.caption("PDU   /   HEX"));
        if let Ok(pdu) = request.pdu() {
            ui.monospace(hex(&pdu));
        }
        if !self.updating() {
            let frame = if ready {
                self.session.preview(&request)
            } else {
                self.editor.config().and_then(|cfg| {
                    request.frame(
                        cfg.unit,
                        matches!(cfg.transport, Transport::Tcp { .. }).then_some(1),
                    )
                })
            };
            if let Ok(frame) = frame {
                ui.label(c.caption(if ready { "NEXT FRAME" } else { "EXAMPLE FRAME" }));
                ui.monospace(hex(&frame));
            }
        }
    }

    fn confirmation(&mut self, ctx: &egui::Context, c: Palette) {
        let Some(pending) = self.confirm.take() else {
            return;
        };
        let mut send = false;
        let mut cancel = false;
        let modal = Modal::new(egui::Id::unique("confirm modbus")).show(ctx, |ui| {
            ui.set_width(492.);
            ui.heading("Send one Modbus request?");
            ui.colored_label(c.warn, "This operation can change device state.");
            ScrollArea::vertical().max_height(300.).show(ui, |ui| {
                ui.strong(&pending.destination);
                match &pending.request {
                    Request::Write {
                        fc,
                        address,
                        values,
                    } => {
                        ui.label(format!(
                            "FC {fc:02}   ·   Address {address}   ·   {} value(s)",
                            values.len()
                        ));
                        ui.monospace(format!("{values:?}"));
                    }
                    Request::Raw { fc, .. } => {
                        ui.label(format!("Raw FC {fc:02}"));
                    }
                    Request::Read { .. } => unreachable!(),
                }
                ui.label(c.caption("OUTGOING FRAME   /   HEX"));
                ui.monospace(hex(&pending.frame));
            });
            ui.horizontal(|ui| {
                cancel = ui.button("Cancel").clicked();
                send = ui.add(c.primary("Send once")).clicked();
            });
        });
        if cancel || modal.should_close() {
            return;
        }
        if send {
            if self.destination != pending.destination
                || self.session.preview(&pending.request).as_ref() != Ok(&pending.frame)
            {
                self.error = Some("Connection changed. Review the request again.".into());
                return;
            }
            self.error = self.session.send(pending.request).err();
        } else {
            self.confirm = Some(pending);
        }
    }

    fn traffic(&mut self, ui: &mut Ui, c: Palette) {
        ui.horizontal(|ui| {
            ui.label(c.caption("TRAFFIC   /   HEX"));
            ui.label(format!("{} requests", self.count));
            ui.colored_label(
                if self.failures > 0 { c.error } else { c.quiet },
                format!("{} errors", self.failures),
            );
            if ui.button("Clear log").clicked() {
                self.history = Default::default();
                self.count = 0;
                self.failures = 0;
            }
        });
        let line = ui.text_style_height(&egui::TextStyle::Monospace);
        let row = 3. * line + 2. * ui.spacing().item_spacing.y;
        ScrollArea::both().stick_to_bottom(true).show_rows(
            ui,
            row,
            self.history.entries.len(),
            |ui, range| {
                for index in range {
                    let item = self.history.entries[index].clone();
                    let color = if item.exchange.result.is_err() {
                        c.error
                    } else {
                        c.quiet
                    };
                    ui.add(
                        egui::Label::new(egui::RichText::new(&item.title).monospace().color(color))
                            .extend(),
                    );
                    for (tx, label, color) in [(true, "TX", c.blue), (false, "RX", c.accent)] {
                        let text = format!("{label}   {}", hex(item.raw(tx)));
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(text).monospace().color(color),
                                )
                                .extend()
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_text("Inspect in Hex Viewer")
                            .clicked()
                        {
                            self.tab = Tab::Hex;
                            self.viewer.inspect(tx, 0);
                            self.history.select(Some(item.clone()));
                        }
                    }
                }
            },
        );
    }

    fn result(&self, ui: &mut Ui, c: Palette) {
        ui.label(c.caption("LAST RESPONSE   /   UTC"));
        let Some(entry) = &self.last else {
            ui.add_space(16.);
            ui.heading("No response yet");
            ui.weak("Connect to a device and send a request.");
            return;
        };
        let exchange = &entry.exchange;
        ui.horizontal_wrapped(|ui| {
            ui.monospace(&entry.stamp);
            ui.label(format!("{:.1} ms", exchange.elapsed.as_secs_f64() * 1000.));
        });
        ui.add(egui::Label::new(&self.destination).truncate())
            .on_hover_text(&self.destination);
        ui.separator();
        match (&exchange.request, &exchange.result) {
            (_, Err(error)) => {
                ui.colored_label(c.error, error);
            }
            (_, Ok(Reply::Raw(bytes))) => {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.label("Raw reply data");
                    ui.monospace(hex(bytes));
                });
            }
            (
                Request::Write {
                    address, values, ..
                },
                Ok(Reply::Written),
            ) => {
                ui.colored_label(
                    c.accent,
                    format!(
                        "Write acknowledged   ·   Address {address}   ·   {} value(s)",
                        values.len()
                    ),
                );
            }
            (Request::Read { address, fc, .. }, Ok(Reply::Values(values))) => {
                ui.colored_label(
                    c.accent,
                    format!("FC {fc:02}   ·   {} values", values.len()),
                );
                ui.monospace("Address    Decimal    Hex       Binary");
                ScrollArea::vertical().show_rows(
                    ui,
                    ui.text_style_height(&egui::TextStyle::Monospace),
                    values.len(),
                    |ui, range| {
                        for i in range {
                            let value = values[i];
                            let offset = usize::from(*address) + i;
                            ui.monospace(format!(
                                "{offset:<11}{value:<11}0x{value:04X}    {value:016b}"
                            ));
                        }
                    },
                );
            }
            _ => {
                ui.colored_label(c.error, "Unexpected reply type");
            }
        }
    }
}
