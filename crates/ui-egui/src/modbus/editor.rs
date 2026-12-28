use egui::{ComboBox, Grid, TextEdit, Ui};
use engine::modbus::{Config, Parity, Request, Transport};

const FUNCTIONS: &[(u8, &str)] = &[
    (1, "01   Read coils"),
    (2, "02   Read discrete inputs"),
    (3, "03   Read holding registers"),
    (4, "04   Read input registers"),
    (5, "05   Write single coil"),
    (6, "06   Write single register"),
    (15, "15   Write multiple coils"),
    (16, "16   Write multiple registers"),
    (0, "Raw PDU"),
];

pub(super) struct Editor {
    rtu: bool,
    host: String,
    port: String,
    path: String,
    baud: String,
    parity: Parity,
    stop_bits: u8,
    unit: String,
    timeout: String,
    fc: u8,
    address: String,
    quantity: String,
    values: String,
    raw_fc: String,
    data: String,
    expected: String,
    interval: String,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            rtu: false,
            host: "127.0.0.1".into(),
            port: "502".into(),
            path: String::new(),
            baud: "9600".into(),
            parity: Parity::Even,
            stop_bits: 1,
            unit: "1".into(),
            timeout: "3000".into(),
            fc: 3,
            address: "0".into(),
            quantity: "1".into(),
            values: String::new(),
            raw_fc: "3".into(),
            data: String::new(),
            expected: String::new(),
            interval: "1000".into(),
        }
    }
}

fn number(text: &str, label: &str) -> Result<u16, String> {
    let text = text.trim();
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
    hex.map_or_else(|| text.parse(), |value| u16::from_str_radix(value, 16))
        .map_err(|_| format!("{label} must be 0–65535 (decimal or 0x hex)"))
}

fn bytes(text: &str) -> Result<Vec<u8>, String> {
    let mut result = Vec::new();
    for word in text.split_whitespace() {
        let hex = word
            .strip_prefix("0x")
            .or_else(|| word.strip_prefix("0X"))
            .unwrap_or(word);
        if hex.is_empty()
            || !hex.len().is_multiple_of(2)
            || !hex.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Use complete hex bytes, e.g. 00 01 FF".into());
        }
        for i in (0..hex.len()).step_by(2) {
            result.push(u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
        }
    }
    Ok(result)
}

fn field(ui: &mut Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(
        TextEdit::singleline(value)
            .min_size(egui::vec2(179., 0.))
            .char_limit(512),
    );
    ui.end_row();
}

impl Editor {
    pub fn config(&self) -> Result<Config, String> {
        let transport = if self.rtu {
            Transport::Rtu {
                path: self.path.trim().into(),
                baud: self.baud.trim().parse().map_err(|_| "Invalid baud rate")?,
                data_bits: 8,
                parity: self.parity,
                stop_bits: self.stop_bits,
            }
        } else {
            Transport::Tcp {
                host: self.host.trim().into(),
                port: number(&self.port, "Port")?,
            }
        };
        let config = Config {
            transport,
            unit: number(&self.unit, "Unit")?
                .try_into()
                .map_err(|_| "Unit must be 0–255")?,
            timeout_ms: self.timeout.trim().parse().map_err(|_| "Invalid timeout")?,
        };
        config.validate()?;
        Ok(config)
    }

    pub fn request(&self) -> Result<Request, String> {
        let request = match self.fc {
            0 => Request::Raw {
                fc: number(&self.raw_fc, "Function")?
                    .try_into()
                    .map_err(|_| "Function must be 1–127")?,
                data: bytes(&self.data)?,
                expected_len: if self.rtu && !self.expected.trim().is_empty() {
                    Some(number(&self.expected, "Length")? as usize)
                } else {
                    None
                },
            },
            fc @ 1..=4 => Request::Read {
                fc,
                address: number(&self.address, "Address")?,
                quantity: number(&self.quantity, "Quantity")?,
            },
            fc => {
                let mut values = vec![];
                for group in self.values.split(',') {
                    if group.trim().is_empty() {
                        return Err("Enter a value for each address".into());
                    }
                    for value in group.split_whitespace() {
                        values.push(number(value, "Value")?);
                    }
                }
                Request::Write {
                    fc,
                    address: number(&self.address, "Address")?,
                    values,
                }
            }
        };
        request.validate()?;
        Ok(request)
    }

    pub fn interval(&self) -> Result<u32, String> {
        self.interval
            .trim()
            .parse()
            .ok()
            .filter(|ms| *ms >= 100)
            .ok_or_else(|| "Minimum polling interval is 100 ms".into())
    }

    pub fn connection(&mut self, ui: &mut Ui, ports: &[String]) -> bool {
        let mut scan = false;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.rtu, false, "TCP");
            if ui
                .selectable_value(&mut self.rtu, true, "Serial RTU")
                .changed()
            {
                scan = true;
            }
        });
        Grid::new("modbus endpoint")
            .min_col_width(96.)
            .show(ui, |ui| {
                if self.rtu {
                    field(ui, "Serial port", &mut self.path);
                    ui.label("Available");
                    ui.horizontal(|ui| {
                        ComboBox::from_id_salt("ports")
                            .width(98.)
                            .selected_text("Select…")
                            .show_ui(ui, |ui| {
                                for port in ports {
                                    ui.selectable_value(&mut self.path, port.clone(), port);
                                }
                                if ports.is_empty() {
                                    ui.weak("No ports found");
                                }
                            });
                        scan |= ui.button("Refresh").clicked();
                    });
                    ui.end_row();
                    field(ui, "Baud", &mut self.baud);
                    ui.label("Data bits");
                    ui.label("8   (RTU)");
                    ui.end_row();
                    ui.label("Parity");
                    ui.horizontal(|ui| {
                        for value in [Parity::None, Parity::Even, Parity::Odd] {
                            ui.selectable_value(&mut self.parity, value, format!("{value:?}"));
                        }
                    });
                    ui.end_row();
                    ui.label("Stop bits");
                    ui.horizontal(|ui| {
                        for value in [1, 2] {
                            ui.selectable_value(&mut self.stop_bits, value, value.to_string());
                        }
                    });
                    ui.end_row();
                } else {
                    field(ui, "Host", &mut self.host);
                    field(ui, "TCP port", &mut self.port);
                }
                field(ui, "Unit ID", &mut self.unit);
                field(ui, "Timeout (ms)", &mut self.timeout);
            });
        scan
    }

    pub fn compose(&mut self, ui: &mut Ui) {
        ComboBox::from_id_salt("function")
            .width(282.)
            .selected_text(FUNCTIONS.iter().find(|(fc, _)| *fc == self.fc).unwrap().1)
            .show_ui(ui, |ui| {
                for &(fc, label) in FUNCTIONS {
                    ui.selectable_value(&mut self.fc, fc, label);
                }
            });
        Grid::new("modbus request")
            .min_col_width(96.)
            .show(ui, |ui| {
                if self.fc == 0 {
                    field(ui, "Function", &mut self.raw_fc);
                    if self.rtu {
                        field(ui, "Reply bytes", &mut self.expected);
                    }
                } else {
                    field(ui, "Address (0+)", &mut self.address);
                    if self.fc <= 4 {
                        field(ui, "Quantity", &mut self.quantity);
                        field(ui, "Interval (ms)", &mut self.interval);
                    }
                }
            });
        if self.fc == 0 {
            ui.weak("Function 1–127   ·   decimal or 0x hex");
            if self.rtu {
                ui.weak("Optional total reply length including unit and CRC.");
            }
            ui.label("Hex data   ·   omit function and framing");
            ui.add(
                TextEdit::multiline(&mut self.data)
                    .desired_rows(2)
                    .char_limit(4096)
                    .hint_text("00 00 00 01"),
            );
        } else {
            if self.fc > 4 {
                let coil = matches!(self.fc, 5 | 15);
                ui.label(if coil {
                    "Coil values   ·   0 or 1"
                } else {
                    "Register values"
                });
                ui.add(
                    TextEdit::multiline(&mut self.values)
                        .desired_rows(2)
                        .char_limit(16000)
                        .hint_text(if self.fc <= 6 {
                            "One value"
                        } else {
                            "Separate with commas or spaces"
                        }),
                );
            }
            ui.weak("Zero-based addresses   ·   decimal or 0x hex");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_and_rtu_limits() {
        let mut e = Editor::default();
        assert_eq!(
            e.config().unwrap(),
            Config {
                transport: Transport::Tcp {
                    host: "127.0.0.1".into(),
                    port: 502
                },
                unit: 1,
                timeout_ms: 3000
            }
        );
        assert_eq!(e.interval(), Ok(1000));
        e.interval = "99".into();
        assert!(e.interval().is_err());
        e.rtu = true;
        assert!(e.config().is_err());
        e.path = "/dev/example".into();
        assert!(matches!(
            e.config().unwrap().transport,
            Transport::Rtu {
                baud: 9600,
                data_bits: 8,
                parity: Parity::Even,
                stop_bits: 1,
                ..
            }
        ));
        e.unit = "0".into();
        assert!(e.config().is_err());
    }
    #[test]
    fn typed_values_and_address_overflow() {
        let mut e = Editor {
            fc: 16,
            address: "0xFFFE".into(),
            values: "15, 0xAA00".into(),
            ..Default::default()
        };
        assert_eq!(
            e.request().unwrap().pdu().unwrap(),
            [16, 255, 254, 0, 2, 4, 0, 15, 170, 0]
        );
        e.address = "65535".into();
        assert!(e.request().is_err());
        e.address = "0".into();
        e.fc = 6;
        assert!(e.request().is_err());
        e.fc = 15;
        assert!(e.request().is_err());
        e.values = "1,,0".into();
        assert!(e.request().is_err());
    }
    #[test]
    fn raw_payload_and_transport_specific_length() {
        let mut e = Editor {
            fc: 0,
            raw_fc: "0x7f".into(),
            data: "0x01 aAbB".into(),
            expected: "2".into(),
            ..Default::default()
        };
        assert_eq!(e.request().unwrap().pdu().unwrap(), [127, 1, 170, 187]);
        e.rtu = true;
        assert!(e.request().is_err());
        e.expected.clear();
        e.data = "A 0".into();
        assert!(e.request().is_err());
        e.data = "é".into();
        assert!(e.request().is_err());
    }
}
