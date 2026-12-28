use super::*;
use std::net::{Ipv4Addr, SocketAddrV4};

pub(super) struct Connection {
    pub host: String,
    pub port: String,
    timeout: String,
    bind: String,
    confirm_broadcast: bool,
}

impl Default for Connection {
    fn default() -> Self {
        let config = Config::default();
        Self {
            host: config.host.to_string(),
            port: config.port.to_string(),
            bind: config.bind.to_string(),
            timeout: config.timeout_ms.to_string(),
            confirm_broadcast: false,
        }
    }
}

impl Connection {
    fn config(&self, discovery: bool, broadcast: bool) -> Result<Config, String> {
        Ok(Config {
            host: if broadcast {
                Config::default().host
            } else {
                parse(&self.host, "target IPv4 address")?
            },
            port: parse(&self.port, "port")?,
            timeout_ms: parse(&self.timeout, "timeout in milliseconds")?,
            bind: if discovery {
                parse(&self.bind, "local IPv4 address")?
            } else {
                Ipv4Addr::UNSPECIFIED
            },
        })
    }

    fn target(&mut self, address: SocketAddrV4) {
        self.host = address.ip().to_string();
        self.port = address.port().to_string();
        self.confirm_broadcast = false;
    }
}

impl View {
    fn discover(&mut self, broadcast: bool) {
        self.connection.confirm_broadcast = false;
        self.tab = Tab::Devices;
        self.session.error = self
            .connection
            .config(true, broadcast)
            .and_then(|config| self.session.discover(config, broadcast))
            .err();
    }

    pub(super) fn connection(&mut self, ui: &mut Ui, c: Palette) {
        let idle = !self.session.active() && !self.updating();
        let width = ui.available_width() - 112.;
        ui.label(c.caption("CONNECTION    /    TCP"));
        ui.add_enabled_ui(idle, |ui| {
            let cfg = &mut self.connection;
            Grid::new("CIP endpoint").min_col_width(90.).show(ui, |ui| {
                for (title, input) in [
                    ("Target IPv4", &mut cfg.host),
                    ("Port", &mut cfg.port),
                    ("Timeout (ms)", &mut cfg.timeout),
                ] {
                    ui.label(title);
                    field(ui, input, width);
                    ui.end_row();
                }
            });
        });
        if idle {
            if ui.add(c.primary("Connect")).clicked() {
                self.connection.confirm_broadcast = false;
                self.session.error = self
                    .connection
                    .config(false, false)
                    .and_then(|config| self.session.connect(config))
                    .err();
                if self.session.error.is_none() {
                    self.frame = None;
                    if self.tab == Tab::Devices {
                        self.tab = Tab::Objects;
                    }
                }
            }
        } else if ui
            .add_enabled(!self.session.closing(), Button::new("Disconnect"))
            .clicked()
        {
            self.session.disconnect();
        }
        ui.add_space(8.);
        ui.separator();
        ui.label(c.caption("DISCOVERY    /    UDP LISTIDENTITY"));
        ui.add_enabled_ui(idle, |ui| {
            Grid::new("CIP discovery")
                .min_col_width(90.)
                .show(ui, |ui| {
                    ui.label("Local IPv4");
                    field(ui, &mut self.connection.bind, width);
                    ui.end_row();
                });
            ui.horizontal(|ui| {
                if ui
                    .button("Discover")
                    .on_hover_text("Query only the target IPv4 address")
                    .clicked()
                {
                    self.discover(false);
                }
                if ui.button("Local broadcast").clicked() {
                    self.connection.confirm_broadcast = true;
                }
            });
        });
        if self.connection.confirm_broadcast && idle {
            ui.colored_label(
                c.warn,
                "Send ListIdentity to 255.255.255.255 on the local network?",
            );
            ui.horizontal(|ui| {
                if ui.button("Send broadcast").clicked() {
                    self.discover(true);
                }
                if ui.button("Cancel").clicked() {
                    self.connection.confirm_broadcast = false;
                }
            });
        } else if idle {
            ui.weak(
                "Discover queries the target only. Use 0.0.0.0 for automatic interface selection.",
            );
        } else {
            ui.weak("Disconnect to discover devices.");
        }
        if self.session.connected() {
            ui.add_space(8.);
            ui.separator();
            ui.label(c.caption("SESSION"));
            ui.label("Explicit reads only");
            ui.monospace("Get_Attribute_Single");
            ui.weak("Polling continues in other views.");
        }
    }

    pub(super) fn devices(&mut self, ui: &mut Ui, c: Palette) {
        let s = &self.session;
        if s.devices.is_empty() {
            if s.connected() {
                ui.heading("Connected directly");
                ui.label("Read an Identity attribute from Objects or inspect an assembly.");
                if ui.button("Inspect objects").clicked() {
                    self.tab = Tab::Objects;
                }
            } else {
                ui.heading("Set up EtherNet/IP");
                ui.label("Connect directly to a known target or discover devices first.");
                ui.weak("The local IPv4 address applies only to UDP discovery. TCP uses the system route.");
                ui.weak("The loopback simulator listens on 127.0.0.1:44819.");
                if ui
                    .add_enabled(!s.active(), Button::new("Use simulator address"))
                    .clicked()
                {
                    self.connection
                        .target(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 44819));
                }
            }
            return;
        }
        ui.heading("Discovered devices");
        ui.weak(format!(
            "ListIdentity replies   /   {}    ·    Use target fills the address and port.",
            s.devices.len()
        ));
        ScrollArea::vertical().show(ui, |ui| {
            for device in &s.devices {
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!s.active(), Button::new("Use target"))
                        .clicked()
                    {
                        self.connection.target(device.address);
                    }
                    ui.monospace(device.address.to_string());
                    ui.add(Label::new(RichText::new(&device.name).color(c.accent)).truncate())
                        .on_hover_text(&device.name);
                });
                Grid::new(("CIP identity", device.address, device.serial))
                    .min_col_width(110.)
                    .show(ui, |ui| {
                        for (key, value) in [
                            ("Vendor ID", device.vendor.to_string()),
                            ("Device type", device.device_type.to_string()),
                            ("Product code", device.product_code.to_string()),
                            ("Revision", format!("{}.{}", device.major, device.minor)),
                            ("Serial number", format!("0x{:08X}", device.serial)),
                            ("Status", format!("0x{:04X}", device.status)),
                            ("State", device.state.to_string()),
                        ] {
                            ui.colored_label(c.quiet, key);
                            ui.monospace(value);
                            ui.end_row();
                        }
                    });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Panel, Pos2, RawInput, Rect, Shape, vec2};

    #[test]
    fn full_ipv4_addresses_fit_both_inputs() {
        let address = "255.255.255.255";
        for (size, dark) in [(vec2(960., 620.), false), (vec2(1360., 850.), true)] {
            let ctx = Context::default();
            let c = Palette::new(dark);
            c.apply(&ctx, dark);
            let mut view = View::default();
            view.connection.host = address.into();
            view.connection.bind = address.into();
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| {
                    Panel::left("rail").exact_size(72.).show(ui, |_| {});
                    view.panels(ui, c);
                },
            );
            output.textures_delta.clear();
            let mut inputs = 0;
            for shape in &output.shapes {
                if let Shape::Text(t) = &shape.shape
                    && t.galley.text() == address
                {
                    let text = t.visual_bounding_rect();
                    assert!(
                        shape.clip_rect.contains_rect(text),
                        "Address {text:?} clipped by {:?}",
                        shape.clip_rect
                    );
                    inputs += 1;
                }
            }
            assert_eq!(inputs, 2);
        }
    }
}
