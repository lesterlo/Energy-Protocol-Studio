use super::*;
use engine::bacnet::{Config, Transport};

pub(super) struct Connection {
    pub serial: bool,
    interface: String,
    port: String,
    broadcast: String,
    path: String,
    baud: String,
    mac: String,
    max_master: String,
    max_info: String,
    timeout: String,
    retries: String,
    target: String,
    target_mac: String,
    low: String,
    high: String,
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            serial: false,
            interface: "127.0.0.1".into(),
            port: "47808".into(),
            broadcast: "127.255.255.255:47808".into(),
            path: String::new(),
            baud: "38400".into(),
            mac: "0".into(),
            max_master: "1".into(),
            max_info: "1".into(),
            timeout: "1200".into(),
            retries: "0".into(),
            target: "127.0.0.1:47809".into(),
            target_mac: "1".into(),
            low: String::new(),
            high: String::new(),
        }
    }
}

pub(super) fn parse<T: std::str::FromStr>(s: &str, label: &str) -> Result<T, String> {
    s.trim().parse().map_err(|_| format!("Invalid {label}"))
}

pub(super) fn optional(s: &str, label: &str) -> Result<Option<u32>, String> {
    if s.trim().is_empty() {
        Ok(None)
    } else {
        parse(s, label).map(Some)
    }
}

fn field(ui: &mut Ui, label: &str, text: &mut String) {
    ui.label(label);
    let width = if label == "Broadcast" { 176. } else { 153. };
    ui.add(
        TextEdit::singleline(text)
            .min_size(egui::vec2(width, 0.))
            .desired_width(width)
            .char_limit(512),
    );
    ui.end_row();
}

impl Connection {
    fn config(&self) -> Result<Config, String> {
        let transport = if self.serial {
            Transport::Mstp {
                path: self.path.trim().into(),
                baud: parse(&self.baud, "baud rate")?,
                mac: parse(&self.mac, "local MAC")?,
                max_master: parse(&self.max_master, "Max Master")?,
                max_info_frames: parse(&self.max_info, "Max Info Frames")?,
            }
        } else {
            let port = parse(&self.port, "local UDP port")?;
            if port == 0 {
                return Err("Local port must be 1–65535".into());
            }
            Transport::Ip {
                bind: std::net::SocketAddrV4::new(
                    parse(&self.interface, "interface IPv4 address")?,
                    port,
                ),
                broadcast: parse(&self.broadcast, "broadcast address (IPv4:port)")?,
            }
        };
        let config = Config {
            transport,
            timeout_ms: parse(&self.timeout, "timeout")?,
            retries: parse(&self.retries, "retry count")?,
        };
        config.validate()?;
        Ok(config)
    }

    pub(super) fn target(&self) -> Result<Address, String> {
        if self.serial {
            Ok(Address::Mstp(parse(&self.target_mac, "target MAC")?))
        } else {
            Ok(Address::Ip(parse(
                &self.target,
                "target address (IPv4:port)",
            )?))
        }
    }

    fn fields(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.serial, false, "BACnet/IP");
            ui.selectable_value(&mut self.serial, true, "MS/TP");
        });
        Grid::new("BACnet transport").show(ui, |ui| {
            if self.serial {
                field(ui, "Serial port", &mut self.path);
                field(ui, "Baud", &mut self.baud);
                field(ui, "Local MAC", &mut self.mac);
                field(ui, "Max Master", &mut self.max_master);
                field(ui, "Max Info Frames", &mut self.max_info);
            } else {
                field(ui, "Interface", &mut self.interface);
                field(ui, "Local port", &mut self.port);
                field(ui, "Broadcast", &mut self.broadcast);
            }
            field(ui, "Timeout (ms)", &mut self.timeout);
            field(ui, "Retries", &mut self.retries);
        });
    }

    fn discover(&self, session: &mut Session, broadcast: bool) -> Result<(), String> {
        let target = if broadcast {
            Address::Broadcast
        } else {
            self.target()?
        };
        session.discover(
            target,
            optional(&self.low, "minimum device ID")?,
            optional(&self.high, "maximum device ID")?,
        )
    }
}

impl View {
    pub(super) fn connection(&mut self, ui: &mut Ui, c: Palette) {
        ui.label(c.caption("CONNECTION"));
        ui.add_enabled_ui(!self.session.active(), |ui| self.connection.fields(ui));
        if self.session.active() {
            if ui
                .add_enabled(!self.session.closing(), egui::Button::new("Disconnect"))
                .clicked()
            {
                self.session.disconnect();
                self.device = None;
            }
        } else {
            let config = self.connection.config();
            if ui
                .add_enabled(config.is_ok(), c.primary("Connect"))
                .clicked()
                && let Ok(config) = config.as_ref()
            {
                self.session.error = self.session.connect(config.clone()).err();
                self.device = None;
                self.frame = None;
                self.tab = Tab::Devices;
            }
            if let Err(e) = config {
                ui.colored_label(c.warn, e);
            }
        }
        ui.add_space(7.);
        ui.separator();
        ui.label(c.caption("DISCOVERY   /   WHO-IS"));
        ui.add_enabled_ui(self.ready(), |ui| {
            let link = &mut self.connection;
            Grid::new("BACnet discovery").show(ui, |ui| {
                if link.serial {
                    field(ui, "Target MAC", &mut link.target_mac);
                } else {
                    field(ui, "Target", &mut link.target);
                }
                ui.label("Device ID");
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut link.low)
                            .min_size(egui::vec2(70., 0.))
                            .desired_width(70.)
                            .hint_text("Min"),
                    );
                    ui.add(
                        TextEdit::singleline(&mut link.high)
                            .min_size(egui::vec2(70., 0.))
                            .desired_width(70.)
                            .hint_text("Max"),
                    );
                });
                ui.end_row();
            });
            ui.horizontal(|ui| {
                let direct = ui.add(c.primary("Discover")).clicked();
                let broadcast = ui
                    .button("Broadcast")
                    .on_hover_text("Send Who-Is to the local network")
                    .clicked();
                if direct || broadcast {
                    self.session.error = link.discover(&mut self.session, broadcast).err();
                    if self.session.error.is_none() {
                        self.device = None;
                        self.tab = Tab::Devices;
                    }
                }
            });
        });
        ui.colored_label(c.quiet, "Leave the ID range blank for all devices.");
    }
}
