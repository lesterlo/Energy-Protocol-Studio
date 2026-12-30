use super::*;
use egui::ComboBox;
use engine::snmp::{AuthProtocol as Auth, Config, PrivProtocol as Privacy, SecurityLevel as Level};

pub(super) struct Connection {
    pub config: Config,
    pub(super) port: String,
    timeout: String,
    retries: String,
}

impl Default for Connection {
    fn default() -> Self {
        let config = Config::default();
        Self {
            port: config.port.to_string(),
            timeout: config.timeout_ms.to_string(),
            retries: config.retries.to_string(),
            config,
        }
    }
}

const LEVELS: [(Level, &str); 3] = [
    (Level::NoAuthNoPriv, "noAuthNoPriv"),
    (Level::AuthNoPriv, "authNoPriv"),
    (Level::AuthPriv, "authPriv"),
];

impl Connection {
    pub(super) fn settings(&self) -> Result<Config, String> {
        Ok(Config {
            host: self.config.host.trim().to_owned(),
            port: parse(&self.port, "UDP port")?,
            timeout_ms: parse(&self.timeout, "timeout")?,
            retries: parse(&self.retries, "retries")?,
            ..self.config.clone()
        })
    }

    pub(super) fn endpoint(&self) -> String {
        let cfg = &self.config;
        let version = match cfg.version {
            Version::V2c => "v2c".to_owned(),
            Version::V3 => format!("v3   ·   {}", choice(&LEVELS, cfg.level)),
        };
        format!(
            "{version}   /   UDP   ·   {}:{}",
            cfg.host.trim(),
            self.port.trim()
        )
    }

    fn form(&mut self, ui: &mut Ui, c: Palette) {
        ui.label(c.caption("CONNECTION"));
        self.version(ui);
        let cfg = &mut self.config;
        Grid::new("SNMP endpoint")
            .num_columns(2)
            .min_col_width(111.)
            .show(ui, |ui| {
                input(ui, "Agent", &mut cfg.host, false);
                input(ui, "UDP port", &mut self.port, false);
                input(ui, "Timeout (ms)", &mut self.timeout, false);
                input(ui, "Retries", &mut self.retries, false);
            });
        ui.add_space(6.);
        ui.separator();
        ui.label(c.caption("SECURITY"));
        self.security(ui);
    }

    pub(super) fn version(&mut self, ui: &mut Ui) {
        let cfg = &mut self.config;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut cfg.version, Version::V2c, "SNMPv2c");
            ui.selectable_value(&mut cfg.version, Version::V3, "SNMPv3");
        });
    }

    pub(super) fn security(&mut self, ui: &mut Ui) {
        let cfg = &mut self.config;
        Grid::new("SNMP security")
            .num_columns(2)
            .min_col_width(111.)
            .show(ui, |ui| {
                if cfg.version == Version::V2c {
                    input(ui, "Community", &mut cfg.community, true);
                    return;
                }
                input(ui, "Username", &mut cfg.username, false);
                input(ui, "Context", &mut cfg.context, false);
                select(ui, "Security level", &mut cfg.level, &LEVELS);
                if cfg.level != Level::NoAuthNoPriv {
                    select(
                        ui,
                        "Authentication",
                        &mut cfg.auth,
                        &[
                            (Auth::Sha256, "SHA-256"),
                            (Auth::Sha384, "SHA-384"),
                            (Auth::Sha512, "SHA-512"),
                            (Auth::Sha224, "SHA-224"),
                            (Auth::Sha1, "SHA-1"),
                            (Auth::Md5, "MD5"),
                        ],
                    );
                    input(ui, "Auth password", &mut cfg.auth_password, true);
                }
                if cfg.level == Level::AuthPriv {
                    select(
                        ui,
                        "Privacy",
                        &mut cfg.privacy,
                        &[
                            (Privacy::Aes128, "AES-128"),
                            (Privacy::Aes192Blumenthal, "AES-192 (B)"),
                            (Privacy::Aes192Reeder, "AES-192 (R)"),
                            (Privacy::Aes256Blumenthal, "AES-256 (B)"),
                            (Privacy::Aes256Reeder, "AES-256 (R)"),
                        ],
                    );
                    input(ui, "Priv password", &mut cfg.priv_password, true);
                }
            });
    }

    pub(super) fn warnings(&self, ui: &mut Ui, c: Palette) {
        let cfg = &self.config;
        if cfg.version == Version::V2c {
            ui.colored_label(
                c.warn,
                "SNMPv2c sends the community in plaintext. Use a trusted network.",
            );
            return;
        }
        match cfg.level {
            Level::NoAuthNoPriv => {
                ui.colored_label(c.warn, "No authentication or encryption.");
                return;
            }
            Level::AuthNoPriv => {
                ui.colored_label(c.warn, "Authenticated but unencrypted.");
            }
            Level::AuthPriv if cfg.privacy != Privacy::Aes128 => {
                ui.weak("Key extension  ·  B = Blumenthal, R = Reeder");
            }
            _ => {}
        }
        if matches!(cfg.auth, Auth::Md5 | Auth::Sha1) {
            ui.colored_label(c.warn, "Legacy authentication. Prefer SHA-256 or stronger.");
        }
    }
}

pub(super) fn input(ui: &mut Ui, label: &str, value: &mut String, secret: bool) {
    ui.label(label);
    ui.add(
        TextEdit::singleline(value)
            .id_salt(label)
            .password(secret)
            .hint_text(if label == "Context" { "Default" } else { "" })
            .desired_width(f32::INFINITY)
            .char_limit(1024),
    );
    ui.end_row();
}

fn choice<T: PartialEq>(options: &[(T, &'static str)], current: T) -> &'static str {
    options
        .iter()
        .find(|(v, _)| *v == current)
        .map_or("Choose", |(_, s)| *s)
}

fn select<T: Copy + PartialEq>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    options: &[(T, &'static str)],
) {
    ui.label(label);
    ComboBox::from_id_salt(label)
        .selected_text(choice(options, *value))
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            for &(v, s) in options {
                ui.selectable_value(value, v, s);
            }
        });
    ui.end_row();
}

impl View {
    pub(super) fn connection(&mut self, ui: &mut Ui, c: Palette) {
        ui.add_enabled_ui(!self.manager_active(), |ui| self.connection.form(ui, c));
        self.connection.warnings(ui, c);
        ui.add_space(4.);
        if !self.manager_active() {
            if ui
                .add(c.primary("Connect"))
                .on_hover_text("Prepare UDP session. Use Test agent to verify a response.")
                .clicked()
            {
                self.frame = None;
                self.session.error = self
                    .connection
                    .settings()
                    .and_then(|cfg| self.session.connect(cfg))
                    .err();
            }
        } else {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.ready(), Button::new("Test agent"))
                    .on_hover_text(
                        "Read sysUpTime.0. If missing, try one GETNEXT from 1.3.6.1.4.1.",
                    )
                    .clicked()
                {
                    self.tab = Tab::Requests;
                    self.request = Request::test_agent(&mut self.session);
                }
                if ui.button("Disconnect").clicked() {
                    self.session.disconnect();
                    self.frame = None;
                }
            });
        }
        ui.add_space(6.);
        ui.separator();
        ui.label(c.caption("AGENT STATUS"));
        let status = &self.session.status;
        ui.colored_label(
            c.quiet,
            if status.is_empty() {
                "Disconnected"
            } else {
                status
            },
        );
        if let Some(frame) = self
            .session
            .traffic
            .iter()
            .rev()
            .find(|frame| frame.received)
        {
            Grid::new("SNMP last").min_col_width(111.).show(ui, |ui| {
                ui.weak("Last response");
                ui.monospace(format!("{} UTC", clock(&frame.time)));
                ui.end_row();
                ui.weak("Latency");
                ui.monospace(latency(frame.latency));
                ui.end_row();
            });
        }
    }
}
