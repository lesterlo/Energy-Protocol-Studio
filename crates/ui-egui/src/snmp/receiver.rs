use super::{alarms::AlarmView, connection::input, *};
use engine::snmp::{Config, listener::Listener};
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Endpoint {
    local: SocketAddr,
    peer: IpAddr,
}

pub(super) struct Receiver {
    pub service: Listener,
    pub settings: Connection,
    pub bind: String,
    pub consent: Option<Endpoint>,
    pub view: AlarmView,
    source: Option<IpAddr>,
    pending: Option<IpAddr>,
    last_dropped: u64,
}

impl Default for Receiver {
    fn default() -> Self {
        let mut settings = Connection::default();
        settings.port = "1162".into();
        settings.config = Config {
            port: 1162,
            version: Version::V3,
            username: "reader".into(),
            ..Config::default()
        };
        Self {
            service: Listener::default(),
            settings,
            bind: "127.0.0.1".into(),
            consent: None,
            view: AlarmView::default(),
            source: None,
            pending: None,
            last_dropped: 0,
        }
    }
}

impl Receiver {
    pub fn endpoint(&self) -> Result<Endpoint, String> {
        let bind: IpAddr = parse(&self.bind, "bind address")?;
        let source: IpAddr = parse(&self.settings.config.host, "source IP")?;
        Ok(Endpoint {
            local: SocketAddr::new(bind.to_canonical(), parse(&self.settings.port, "UDP port")?),
            peer: source.to_canonical(),
        })
    }

    pub fn start(&mut self, dir: &Path) -> Result<(), String> {
        let endpoint = self.endpoint()?;
        self.service.start(
            self.settings.settings()?,
            endpoint.local.ip(),
            self.consent == Some(endpoint),
            dir,
        )?;
        self.pending = Some(endpoint.peer);
        self.last_dropped = 0;
        self.consent = None;
        Ok(())
    }

    pub fn update(&mut self, catalog: &Catalog) {
        // A failed rebind must preserve the previous source's history. The first
        // notice may already be queued before the UI observes the ready flag.
        let activate =
            |view: &mut AlarmView, pending: &mut Option<IpAddr>, source: &mut Option<IpAddr>| {
                if let Some(peer) = pending.take()
                    && source.replace(peer) != Some(peer)
                {
                    *view = AlarmView::default();
                }
            };
        self.service.update(|notice| {
            activate(&mut self.view, &mut self.pending, &mut self.source);
            self.view.alarms.receive_with_catalog(notice, catalog);
        });
        if self.service.ready {
            activate(&mut self.view, &mut self.pending, &mut self.source);
        } else if !self.service.active() {
            self.pending = None;
            if self.source.is_some() && self.view.alarms.counters.received > 0 {
                self.view.interrupted = true;
            }
        }
        self.view.alarms.counters.dropped += self.service.dropped.saturating_sub(self.last_dropped);
        self.last_dropped = self.service.dropped;
    }

    pub fn status(&self, ui: &mut Ui, c: Palette) {
        if self.service.ready {
            ui.colored_label(c.accent, "Listening");
            if let Ok(endpoint) = self.endpoint() {
                let text = endpoint.local.to_string();
                ui.add_sized(
                    [175., 26.],
                    Label::new(RichText::new(&text).monospace()).truncate(),
                )
                .on_hover_text(text);
            }
        } else if self.service.active() {
            ui.weak("Starting");
        } else if let Some(error) = &self.service.error {
            ui.colored_label(c.error, "Error").on_hover_text(error);
        } else {
            ui.weak("Stopped");
        }
    }

    pub fn form(
        &mut self,
        ui: &mut Ui,
        c: Palette,
        dir: &Path,
        session: &Session,
        manager: &Connection,
        catalog: &Catalog,
    ) {
        let running = self.service.active();
        ui.add_enabled_ui(!running, |ui| {
            ui.label(c.caption("NOTIFICATION LISTENER"));
            Grid::new("Listener endpoint")
                .num_columns(2)
                .min_col_width(111.)
                .show(ui, |ui| {
                    input(ui, "Bind address", &mut self.bind, false);
                    input(ui, "UDP port", &mut self.settings.port, false);
                    input(ui, "Source IP", &mut self.settings.config.host, false);
                });
            ui.separator();
            ui.label(c.caption("SECURITY"));
            self.settings.version(ui);
            self.settings.security(ui);
        });
        self.settings.warnings(ui, c);
        ui.separator();
        if running {
            if ui.button("Stop listener").clicked() {
                self.service.stop();
                self.update(catalog);
            }
        } else {
            let endpoint = self.endpoint().ok();
            if self.consent != endpoint {
                self.consent = None;
            }
            if let Some(ep) = endpoint {
                if self.source.is_some_and(|old| old != ep.peer)
                    && self.view.alarms.counters.received > 0
                {
                    ui.colored_label(c.warn, "Starting a different source replaces active alarms and history when ready.");
                }
                if !ep.local.ip().is_loopback() {
                    let mut consent = self.consent.is_some();
                    if ui
                        .checkbox(
                            &mut consent,
                            format!("Allow listening on {} for {}", ep.local, ep.peer),
                        )
                        .changed()
                    {
                        self.consent = consent.then_some(ep);
                    }
                }
            }
            if ui.add(c.primary("Start listener")).clicked() {
                self.service.error = self.start(dir).err();
            }
        }
        if let Some(error) = &self.service.error {
            ui.colored_label(c.error, error);
        }
        ui.separator();
        ui.label(c.caption("MANAGER"));
        if session.ready || session.busy {
            let endpoint = manager.endpoint();
            ui.add(Label::new(&endpoint).truncate())
                .on_hover_text(endpoint);
            if let Some(frame) = session.traffic.iter().rev().find(|f| f.received) {
                ui.weak(format!("Last response   {} UTC", clock(&frame.time)));
            }
        } else {
            ui.weak("Disconnected");
        }
    }

    pub fn panel(&mut self, ui: &mut Ui, c: Palette, catalog: &Catalog) {
        self.view.header(ui, c, self.service.rejected);
        if let Some(reply) = self.service.last_oversize {
            ui.colored_label(
                c.warn,
                format!(
                    "Last oversized Inform reply    /    {}",
                    alarms::protocol(reply)
                ),
            );
        }
        if let Some(error) = &self.service.error {
            ui.colored_label(c.error, error);
            if error.contains("bind notification") {
                ui.weak(
                    "Check the local address and port, or stop the other listener and start again.",
                );
            }
            ui.weak("Manager requests and polling run independently.");
        }
        if self.view.alarms.history().is_empty() && self.view.alarms.active().is_empty() {
            ui.heading(if self.service.ready {
                "Waiting for notifications"
            } else {
                "Listener setup"
            });
            if let Ok(ep) = self.endpoint() {
                ui.monospace(format!("UDP {}    /    Source {}", ep.local, ep.peer));
            }
            ui.label("Receive Traps and Informs from one permitted source.");
            if catalog.entries().is_empty() {
                ui.weak(alarms::MIB_HINT);
            }
            ui.weak("Traps require no response. Informs receive an automatic protocol reply.");
            ui.weak("Acknowledge marks a condition as reviewed locally. Only a clear from the meter ends it.");
        } else {
            self.view.show(ui, c, catalog);
        }
    }
}
