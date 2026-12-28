//! Isolated in-memory targets. This exercise cannot submit monitor commands.
use crate::Palette;
use egui::{Context, Id, Modal, TextEdit};
use std::net::Ipv4Addr;

const METER_MAC: &str = "02:00:00:00:00:02";

#[derive(Clone, Debug, PartialEq)]
struct Settings {
    name: String,
    ip: Ipv4Addr,
}

struct Device {
    current: Settings,
    saved: Settings,
}

impl Device {
    fn new(name: &str, ip: Ipv4Addr) -> Self {
        let current = Settings {
            name: name.into(),
            ip,
        };
        Self {
            saved: current.clone(),
            current,
        }
    }
}

struct Devices {
    meter: Device,
    fixture: Device,
}

impl Default for Devices {
    fn default() -> Self {
        Self {
            meter: Device::new("meter-lab", Ipv4Addr::new(192, 0, 2, 2)),
            fixture: Device::new("writable-lab", Ipv4Addr::new(192, 0, 2, 3)),
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Target {
    #[default]
    Meter,
    Fixture,
}

#[derive(Default)]
pub(super) struct Lab {
    visible: bool,
    target: Target,
    devices: Devices,
    address: bool,
    input: String,
    permanent: bool,
    confirmed: bool,
    preview: Option<Settings>,
    reject: bool,
    pending_readback: Option<Settings>,
    notice: Option<Result<String, String>>,
}

impl Lab {
    pub fn open(&mut self) {
        self.visible = true;
        self.cancel();
    }

    fn cancel(&mut self) {
        self.preview = None;
        self.reject = false;
        self.confirmed = false;
        self.permanent = false;
        self.input.clear();
    }

    fn settings(&self) -> &Settings {
        match self.target {
            Target::Meter => &self.devices.meter.current,
            Target::Fixture => &self.devices.fixture.current,
        }
    }

    fn device_mut(&mut self) -> &mut Device {
        match self.target {
            Target::Meter => &mut self.devices.meter,
            Target::Fixture => &mut self.devices.fixture,
        }
    }

    pub fn meter_summary(&self) -> String {
        if self.target == Target::Meter && self.pending_readback.is_some() {
            return "Meter readback pending".into();
        }
        let meter = &self.devices.meter.current;
        format!("{}   /   {}", meter.name, meter.ip)
    }

    fn request(&self) -> Result<Settings, String> {
        let mut next = self.settings().clone();
        if self.address {
            next.ip = self
                .input
                .parse::<Ipv4Addr>()
                .ok()
                .filter(|ip| !ip.is_loopback() && (1..224).contains(&ip.octets()[0]))
                .ok_or("Enter a unicast IPv4 address")?;
        } else {
            let name = &self.input;
            if name.parse::<Ipv4Addr>().is_ok()
                || !name.split('.').all(|s| {
                    (1..=63).contains(&s.len())
                        && !s.starts_with('-')
                        && !s.ends_with('-')
                        && s.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
            {
                return Err(
                    "Use lowercase DNS labels with letters, digits or internal hyphens".into(),
                );
            }
            next.name = name.clone();
        }
        if &next == self.settings() {
            return Err("Enter a different value".into());
        }
        Ok(next)
    }

    fn apply(&mut self, interrupt: bool) {
        if self.pending_readback.is_some() || (self.permanent && !self.confirmed) {
            return;
        }
        let Some(request) = self.preview.take() else {
            return;
        };
        if !self.reject {
            let (permanent, address) = (self.permanent, self.address);
            let device = self.device_mut();
            if permanent {
                // Only the selected property becomes permanent.
                if address {
                    device.saved.ip = request.ip;
                } else {
                    device.saved.name.clone_from(&request.name);
                }
            }
            device.current.clone_from(&request);
        }
        self.pending_readback = Some(request);
        self.cancel();
        if interrupt {
            self.notice = Some(Err(
                "Readback interrupted. Outcome uncertain. No retry sent.".into(),
            ));
        } else {
            self.read_back();
        }
    }

    fn read_back(&mut self) {
        let Some(request) = self.pending_readback.take() else {
            return;
        };
        self.notice = Some(if self.settings() != &request {
            Err("Synthetic meter rejected the change. Readback unchanged.".into())
        } else {
            Ok("Change applied. Readback verified.".into())
        });
    }

    fn restart(&mut self) {
        let device = self.device_mut();
        device.current.clone_from(&device.saved);
        self.cancel();
        let label = match self.target {
            Target::Meter => "Meter",
            Target::Fixture => "Fixture",
        };
        self.notice = Some(Ok(format!("{label} restarted. Temporary changes cleared.")));
    }

    pub fn dialog(&mut self, ctx: &Context, c: Palette) {
        if !self.visible {
            return;
        }
        let modal = Modal::new(Id::unique("virtual commissioning")).show(ctx, |ui| {
            ui.set_width(462.);
            ui.heading("Virtual commissioning");
            ui.weak("Synthetic link   /   Lab memory only   /   No transmission");
            ui.add_enabled_ui(
                self.preview.is_none() && self.pending_readback.is_none(),
                |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_value(
                                &mut self.target,
                                Target::Meter,
                                format!("Meter · {METER_MAC}"),
                            )
                            .changed()
                            | ui.selectable_value(
                                &mut self.target,
                                Target::Fixture,
                                "Writable · 02:00:00:00:00:03",
                            )
                            .changed()
                        {
                            self.cancel();
                            self.notice = None;
                        }
                    });
                },
            );
            if let Some(result) = &self.notice {
                match result {
                    Ok(s) => ui.colored_label(c.accent, s),
                    Err(s) => ui.colored_label(c.error, s),
                };
            }
            if self.pending_readback.is_some() {
                if ui.button("Read back").clicked() {
                    self.read_back();
                }
            } else {
                let current = self.settings();
                ui.label(format!("Current     {}   /   {}", current.name, current.ip));
                if let Some(next) = &self.preview {
                    ui.label(format!("Requested     {}   /   {}", next.name, next.ip));
                    if self.permanent {
                        ui.checkbox(
                            &mut self.confirmed,
                            "Confirm permanent change across virtual restarts",
                        );
                    } else {
                        ui.weak("Temporary until virtual restart");
                    }
                    if self.target == Target::Meter {
                        ui.checkbox(&mut self.reject, "Simulate meter rejection");
                    }
                    ui.horizontal(|ui| {
                        let enabled = !self.permanent || self.confirmed;
                        if ui.add_enabled(enabled, c.primary("Apply")).clicked() {
                            self.apply(false);
                        }
                        if ui
                            .add_enabled(enabled, egui::Button::new("Apply and interrupt readback"))
                            .clicked()
                        {
                            self.apply(true);
                        }
                        if ui.button("Cancel").clicked() {
                            self.cancel();
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_value(&mut self.address, false, "Station name")
                            .changed()
                            | ui.selectable_value(&mut self.address, true, "IPv4")
                                .changed()
                        {
                            self.cancel();
                        }
                        ui.add(
                            TextEdit::singleline(&mut self.input)
                                .char_limit(240)
                                .desired_width(230.),
                        );
                    });
                    ui.checkbox(&mut self.permanent, "Permanent within this lab session");
                    ui.horizontal(|ui| {
                        if ui.add(c.primary("Preview")).clicked() {
                            self.notice = None;
                            match self.request() {
                                Ok(request) => self.preview = Some(request),
                                Err(error) => self.notice = Some(Err(error)),
                            }
                        }
                        let restart = match self.target {
                            Target::Meter => "Restart meter",
                            Target::Fixture => "Restart fixture",
                        };
                        if ui.button(restart).clicked() {
                            self.restart();
                        }
                    });
                }
            }
            ui.separator();
            if ui.button("Close").clicked() {
                ui.close();
            }
        });
        if modal.should_close() {
            self.visible = false;
            self.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(lab: &mut Lab, address: bool, value: &str) {
        lab.address = address;
        lab.input = value.into();
        lab.preview = Some(lab.request().unwrap());
    }

    #[test]
    fn meter_matches_lab_input_and_validates_before_apply() {
        let frame = engine::profinet::lab_scenario().next().unwrap();
        assert_eq!(frame.key.unwrap().src, METER_MAC);
        let mut lab = Lab::default();
        lab.open();
        assert_eq!(lab.meter_summary(), "meter-lab   /   192.0.2.2");
        for (address, input) in [
            (false, "meter-lab"),
            (false, "BAD_NAME"),
            (false, "192.0.2.9"),
            (true, "192.0.2.2"),
            (true, "127.0.0.1"),
            (true, "224.0.0.1"),
        ] {
            lab.address = address;
            lab.input = input.into();
            assert!(lab.request().is_err());
        }
        preview(&mut lab, false, "cancelled");
        lab.cancel();
        lab.apply(false);
        assert_eq!(lab.settings().name, "meter-lab");
    }

    #[test]
    fn each_target_saves_only_the_confirmed_property() {
        let mut lab = Lab::default();
        for target in [Target::Meter, Target::Fixture] {
            lab.target = target;
            let original = lab.settings().clone();
            preview(&mut lab, false, "meter-01");
            lab.apply(false);
            assert_eq!(lab.settings().name, "meter-01");
            assert!(lab.notice.as_ref().unwrap().is_ok());
            preview(&mut lab, true, "192.0.2.15");
            lab.permanent = true;
            lab.apply(false);
            assert_eq!(lab.settings().ip, original.ip);
            lab.confirmed = true;
            lab.apply(false);
            assert!(!lab.permanent && !lab.confirmed);
            assert_eq!(lab.settings().name, "meter-01");
            lab.restart();
            assert_eq!(lab.settings().ip.to_string(), "192.0.2.15");
            assert_eq!(lab.settings().name, original.name);
        }
    }

    #[test]
    fn meter_readback_survives_reopening_and_hides_uncertain_values() {
        let mut lab = Lab::default();
        preview(&mut lab, false, "meter-01");
        lab.permanent = true;
        lab.confirmed = true;
        lab.apply(true);
        lab.open();
        assert!(lab.pending_readback.is_some() && lab.preview.is_none());
        assert_eq!(lab.meter_summary(), "Meter readback pending");
        lab.read_back();
        assert!(lab.notice.as_ref().unwrap().is_ok());
        assert_eq!(lab.settings().name, "meter-01");
        preview(&mut lab, true, "192.0.2.9");
        lab.apply(true);
        lab.read_back();
        assert_eq!(lab.settings().ip.to_string(), "192.0.2.9");
        lab.target = Target::Fixture;
        assert_eq!(lab.settings().name, "writable-lab");
        assert_eq!(lab.settings().ip.to_string(), "192.0.2.3");
        lab.restart();
        assert_eq!(lab.meter_summary(), "meter-01   /   192.0.2.9");
        lab.target = Target::Meter;
        lab.restart();
        assert_eq!(lab.meter_summary(), "meter-01   /   192.0.2.2");
    }

    #[test]
    fn simulated_rejection_changes_neither_current_nor_saved_settings() {
        let mut lab = Lab::default();
        let original = lab.settings().clone();
        for interrupt in [false, true] {
            preview(&mut lab, false, "rejected");
            lab.permanent = true;
            lab.confirmed = true;
            lab.reject = true;
            lab.apply(interrupt);
            assert!(!lab.reject);
            if interrupt {
                lab.read_back();
            }
            assert!(
                lab.notice
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap_err()
                    .contains("rejected")
            );
            assert_eq!(lab.settings(), &original);
            lab.restart();
            assert_eq!(lab.settings(), &original);
        }
    }
}
