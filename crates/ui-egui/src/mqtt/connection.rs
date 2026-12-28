use super::*;
use std::net::IpAddr;

#[derive(Default)]
pub(super) struct Settings {
    pub role: Role,
    pub client: ClientConfig,
    pub broker: BrokerConfig,
    origins: String,
    will: Composer,
    enable_will: bool,
}

fn row(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized([98., 26.], Label::new(label).halign(egui::Align::LEFT));
        control(ui);
    });
}

fn field(ui: &mut Ui, label: &str, text: &mut String) {
    row(ui, label, |ui| edit(ui, text, ui.available_width(), ""));
}

fn credentials(ui: &mut Ui, user: &mut String, password: &mut String, plaintext: bool, c: Palette) {
    field(ui, "Username", user);
    row(ui, "Password", |ui| {
        ui.add(
            TextEdit::singleline(password)
                .password(true)
                .char_limit(4096)
                .desired_width(ui.available_width()),
        );
    });
    if plaintext && (!user.is_empty() || !password.is_empty()) {
        ui.colored_label(
            c.warn,
            "MQTT and WS send credentials in plaintext. Prefer MQTTS or WSS.",
        );
    }
}

fn pem(ui: &mut Ui, label: &str, path: &mut String) {
    ui.label(label);
    ui.horizontal(|ui| {
        edit(ui, path, ui.available_width() - 48., "PEM file path");
        if ui.button("…").on_hover_text("Choose PEM file").clicked()
            && let Some(selected) = rfd::FileDialog::new().pick_file()
        {
            *path = selected.to_string_lossy().into_owned();
        }
    });
}

fn identity(ui: &mut Ui, tls: &mut Tls) {
    pem(ui, "Certificate chain", &mut tls.cert);
    pem(ui, "Private key", &mut tls.key);
}

pub(super) fn transport(t: Transport) -> &'static str {
    match t {
        Transport::Tcp => "MQTT",
        Transport::Tls => "MQTTS",
        Transport::Ws => "WS",
        Transport::Wss => "WSS",
    }
}

pub(super) fn endpoint(cfg: &ClientConfig) -> String {
    let path = if cfg.transport.websocket() {
        cfg.path.as_str()
    } else {
        ""
    };
    let host = if cfg.host.contains(':') && !cfg.host.starts_with('[') {
        format!("[{}]", cfg.host)
    } else {
        cfg.host.clone()
    };
    format!(
        "{}://{host}:{}{path}",
        transport(cfg.transport).to_lowercase(),
        cfg.port
    )
}

pub(super) fn listeners(cfg: &BrokerConfig) -> Vec<String> {
    [
        (Transport::Tcp, cfg.tcp),
        (Transport::Tls, cfg.tls_port),
        (Transport::Ws, cfg.ws),
        (Transport::Wss, cfg.wss),
    ]
    .into_iter()
    .filter_map(|(kind, port)| {
        let path = if kind.websocket() {
            cfg.path.as_str()
        } else {
            ""
        };
        let host = if cfg.bind.contains(':') {
            format!("[{}]", cfg.bind)
        } else {
            cfg.bind.clone()
        };
        Some(format!(
            "{}://{host}:{}{path}",
            transport(kind).to_lowercase(),
            port?
        ))
    })
    .collect()
}

fn listener(ui: &mut Ui, kind: Transport, port: &mut Option<u16>) {
    let mut enabled = port.is_some();
    ui.horizontal(|ui| {
        if ui
            .add_sized(
                [98., 26.],
                egui::Checkbox::new(&mut enabled, transport(kind)),
            )
            .changed()
        {
            *port = enabled.then(|| kind.default_port());
        }
        if let Some(v) = port {
            ui.add(egui::DragValue::new(v).range(1..=u16::MAX));
        } else {
            ui.weak(kind.default_port().to_string());
        }
    });
}

impl Settings {
    pub fn client_config(&self) -> Result<ClientConfig, String> {
        let mut cfg = self.client.clone();
        if self.enable_will {
            cfg.will = Some(self.will.message()?);
        }
        if !cfg.transport.secure() {
            cfg.tls = Tls::default();
        }
        if cfg.version == Version::V311 {
            cfg.session_expiry = 0;
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn broker_config(&self) -> Result<BrokerConfig, String> {
        let mut cfg = self.broker.clone();
        if cfg.ws.is_some() || cfg.wss.is_some() {
            cfg.origins = self
                .origins
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
        }
        if cfg.tls_port.is_none() && cfg.wss.is_none() {
            cfg.tls = Tls::default();
            cfg.require_client_cert = false;
        }
        cfg.validate()?;
        Ok(cfg)
    }

    fn client_fields(&mut self, ui: &mut Ui, c: Palette) {
        let cfg = &mut self.client;
        row(ui, "Protocol", |ui| {
            ui.selectable_value(&mut cfg.version, Version::V311, "3.1.1");
            ui.selectable_value(&mut cfg.version, Version::V5, "5.0");
        });
        row(ui, "Transport", |ui| {
            ComboBox::from_id_salt("transport")
                .selected_text(transport(cfg.transport))
                .show_ui(ui, |ui| {
                    for kind in [
                        Transport::Tcp,
                        Transport::Tls,
                        Transport::Ws,
                        Transport::Wss,
                    ] {
                        if ui
                            .selectable_value(&mut cfg.transport, kind, transport(kind))
                            .changed()
                        {
                            cfg.port = kind.default_port();
                        }
                    }
                });
        });
        field(ui, "Host", &mut cfg.host);
        row(ui, "Port", |ui| {
            ui.add(egui::DragValue::new(&mut cfg.port).range(1..=u16::MAX));
        });
        if cfg.transport.websocket() {
            field(ui, "WS path", &mut cfg.path);
        }
        field(ui, "Client ID", &mut cfg.client_id);
        row(ui, "Keepalive (s)", |ui| {
            ui.add(egui::DragValue::new(&mut cfg.keep_alive));
        });
        if cfg.version == Version::V5 {
            ui.checkbox(&mut cfg.clean, "Clean start");
            row(ui, "Expiry (s)", |ui| {
                ui.add(egui::DragValue::new(&mut cfg.session_expiry))
                    .on_hover_text("Session expiry interval");
            });
        } else {
            ui.checkbox(&mut cfg.clean, "Clean session");
        }
        ui.checkbox(&mut cfg.reconnect, "Automatic reconnect");
        credentials(
            ui,
            &mut cfg.username,
            &mut cfg.password,
            !cfg.transport.secure(),
            c,
        );
        if cfg.transport.secure() {
            ui.label("Server certificate and name verified");
            ui.collapsing("CA & client certificates", |ui| {
                pem(ui, "Custom CA (optional)", &mut cfg.tls.ca);
                ui.label("Optional client identity");
                identity(ui, &mut cfg.tls);
            });
        }
        ui.separator();
        ui.checkbox(&mut self.enable_will, "Last Will");
        if self.enable_will {
            ui.colored_label(
                c.warn,
                "The broker may publish this after a lost connection.",
            );
            self.will.fields(ui);
        }
    }

    fn broker_fields(&mut self, ui: &mut Ui, c: Palette) {
        let cfg = &mut self.broker;
        field(ui, "Bind IP", &mut cfg.bind);
        listener(ui, Transport::Tcp, &mut cfg.tcp);
        listener(ui, Transport::Tls, &mut cfg.tls_port);
        listener(ui, Transport::Ws, &mut cfg.ws);
        listener(ui, Transport::Wss, &mut cfg.wss);
        if cfg.ws.is_some() || cfg.wss.is_some() {
            field(ui, "WS path", &mut cfg.path);
            field(ui, "Origins", &mut self.origins);
            ui.weak("Comma-separated allowed origins");
            if self.origins.split(',').all(|s| s.trim().is_empty()) {
                ui.colored_label(c.warn, "Any browser origin can connect, even on loopback.");
            }
        }
        credentials(
            ui,
            &mut cfg.username,
            &mut cfg.password,
            cfg.tcp.is_some() || cfg.ws.is_some(),
            c,
        );
        if !cfg.bind.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
            ui.colored_label(
                c.warn,
                "Network access requires credentials unless you opt in below.",
            );
            ui.checkbox(&mut cfg.allow_anonymous_lan, "Anonymous isolated lab");
        } else {
            cfg.allow_anonymous_lan = false;
        }
        if cfg.tls_port.is_some() || cfg.wss.is_some() {
            ui.separator();
            ui.label(c.caption("SERVER TLS"));
            identity(ui, &mut cfg.tls);
            ui.checkbox(&mut cfg.require_client_cert, "Require client certificate");
            if cfg.require_client_cert {
                if cfg.tcp.is_some() || cfg.ws.is_some() {
                    ui.colored_label(c.warn, "Only MQTTS and WSS require a client certificate.");
                }
                pem(ui, "Client CA", &mut cfg.tls.ca);
            }
        }
    }
}

impl View {
    pub(super) fn connection(&mut self, ui: &mut Ui, c: Palette) {
        ui.horizontal(|ui| {
            for (role, name, tab) in [
                (Role::Client, "Client", Tab::Topics),
                (Role::Broker, "Broker", Tab::Broker),
            ] {
                if c.tab(ui, self.settings.role == role, name) {
                    self.settings.role = role;
                    self.tab = tab;
                }
            }
        });
        ui.separator();
        let client = self.settings.role == Role::Client;
        let state = if client {
            &self.client_state
        } else {
            &self.broker_state
        };
        let busy = active(state.state);
        let height = ui.available_height() - 52.;
        ScrollArea::vertical()
            .id_salt(("config", client))
            .max_height(height)
            .show(ui, |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    if client {
                        self.settings.client_fields(ui, c);
                    } else {
                        self.settings.broker_fields(ui, c);
                    }
                });
                if !state.detail.is_empty() {
                    ui.weak(&state.detail);
                }
            });
        ui.add_space(6.);
        if busy {
            if ui
                .add_enabled(
                    state.state != State::Stopping,
                    Button::new(if client { "Disconnect" } else { "Stop broker" }),
                )
                .clicked()
            {
                if client {
                    self.client.stop();
                } else {
                    self.broker.stop();
                }
            }
        } else if ui
            .add(c.primary(if client { "Connect" } else { "Start broker" }))
            .clicked()
        {
            self.error = if client {
                self.settings.client_config().and_then(|cfg| {
                    if cfg.will.is_some() {
                        self.review = Some(Review::Will(cfg));
                        Ok(())
                    } else {
                        self.client.start(cfg)
                    }
                })
            } else {
                self.settings.broker_config().and_then(|cfg| {
                    if cfg.bind.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
                        self.broker.start(cfg)
                    } else {
                        self.review = Some(Review::Lan(cfg));
                        Ok(())
                    }
                })
            }
            .err();
        }
    }

    pub(super) fn broker_status(&mut self, ui: &mut Ui, c: Palette) {
        ScrollArea::vertical().show(ui, |ui| self.broker_details(ui, c));
    }
    fn broker_details(&mut self, ui: &mut Ui, c: Palette) {
        let s = &self.broker_state;
        ui.heading("Embedded broker");
        if s.state != State::Running {
            ui.weak(
                "Choose listeners in Broker settings. All listeners share one in-memory broker.",
            );
            if ui.button("Broker settings").clicked() {
                self.settings.role = Role::Broker;
            }
            return;
        }
        for addr in listeners(&self.settings.broker) {
            ui.colored_label(c.accent, addr);
        }
        ui.weak(&s.detail);
        ui.label(format!(
            "{} clients    /    {} subscriptions    /    {} retained",
            s.clients.len(),
            s.subscriptions.len(),
            s.retained.len()
        ));
        for (label, items) in [
            ("CLIENTS", &s.clients),
            ("SUBSCRIPTIONS", &s.subscriptions),
            ("RETAINED", &s.retained),
        ] {
            ui.separator();
            ui.label(c.caption(label));
            if items.is_empty() {
                ui.weak("None");
            }
            for item in items {
                ui.add(Label::new(RichText::new(item).monospace()).truncate())
                    .on_hover_text(item);
            }
        }
    }
}
