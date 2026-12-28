use super::*;
use egui::ComboBox;
use engine::ethernetip::Measurement;

pub(super) struct Inspector {
    class: String,
    instance: String,
    attribute: String,
    kind: Kind,
    assembly: String,
    demo_meter: bool,
}

impl Default for Inspector {
    fn default() -> Self {
        Self {
            class: "1".into(),
            instance: "1".into(),
            attribute: "7".into(),
            kind: Kind::ShortString,
            assembly: "100".into(),
            demo_meter: false,
        }
    }
}

impl Inspector {
    fn point(&self, assembly: bool) -> Result<Point, String> {
        let point = if assembly {
            let instance = parse(&self.assembly, "assembly instance")?;
            if instance == 0 {
                return Err("Enter a nonzero assembly instance".into());
            }
            Point {
                class: 4,
                instance,
                attribute: 3,
                kind: if self.demo_meter {
                    Kind::DemoMeter
                } else {
                    Kind::Raw
                },
            }
        } else {
            Point {
                class: parse(&self.class, "class")?,
                instance: parse(&self.instance, "instance")?,
                attribute: parse(&self.attribute, "attribute")?,
                kind: self.kind,
            }
        };
        point.validate()?;
        Ok(point)
    }

    fn objects(&mut self, ui: &mut Ui, c: Palette) {
        ui.heading("CIP objects");
        ui.weak("Get_Attribute_Single    /    Service 0x0E    ·    Decimal addresses");
        let current = self.point(false).ok();
        ui.label(c.caption("PRESET"));
        ComboBox::from_id_salt("preset")
            .width(285.)
            .selected_text(current.map_or("Custom", name))
            .show_ui(ui, |ui| {
                for &(label, point) in PRESETS {
                    if ui.selectable_label(current == Some(point), label).clicked() {
                        self.class = point.class.to_string();
                        self.instance = point.instance.to_string();
                        self.attribute = point.attribute.to_string();
                        self.kind = point.kind;
                    }
                }
            });
        Grid::new("CIP path").show(ui, |ui| {
            for title in ["CLASS", "INSTANCE", "ATTRIBUTE", "TYPE"] {
                ui.label(c.caption(title));
            }
            ui.end_row();
            field(ui, &mut self.class, 75.);
            field(ui, &mut self.instance, 100.);
            field(ui, &mut self.attribute, 85.);
            ComboBox::from_id_salt("type")
                .width(160.)
                .selected_text(self.kind.label())
                .show_ui(ui, |ui| {
                    for kind in Kind::ALL {
                        ui.selectable_value(&mut self.kind, kind, kind.label());
                    }
                });
            ui.end_row();
        });
    }

    fn assemblies(&mut self, ui: &mut Ui) {
        ui.heading("Assembly data");
        ui.weak("Class 4    /    Attribute 3    ·    Enter the instance from the device map.");
        ui.horizontal(|ui| {
            ui.label("Instance");
            field(ui, &mut self.assembly, 100.);
            ui.checkbox(&mut self.demo_meter, "Decode demo meter · 4 fields");
        });
        if self.demo_meter {
            ui.weak(
                "EPT1    /    24 bytes    ·    Each little-endian REAL is followed by its quality byte",
            );
        }
    }
}

fn name(point: Point) -> &'static str {
    PRESETS
        .iter()
        .find(|(_, p)| *p == point)
        .map(|(name, _)| *name)
        .unwrap_or(if point.kind == Kind::DemoMeter {
            "Demo meter"
        } else {
            "Custom"
        })
}

impl View {
    // A later watch response can supersede a manual read. Compare the frame
    // sequence, since wall time may change during a session.
    fn latest(&self, point: Point) -> Option<(&Sample, bool)> {
        let watch = self.session.watch().iter().find(|w| w.point == point);
        let manual = self.session.sample.as_ref().filter(|s| s.point == point);
        let sample = manual
            .into_iter()
            .chain(watch.and_then(|w| w.last.as_ref()))
            .max_by_key(|s| s.frame_id)?;
        Some((sample, watch.is_some_and(|w| w.error.is_some())))
    }

    pub(super) fn inspect(&mut self, ui: &mut Ui, c: Palette) {
        let assembly = self.tab == Tab::Assemblies;
        if assembly {
            self.inspector.assemblies(ui);
        } else {
            self.inspector.objects(ui, c);
        }
        let point = self.inspector.point(assembly);
        ui.horizontal(|ui| {
            if ui.add_enabled(self.ready(), c.primary("Read")).clicked() {
                self.session.error = point.clone().and_then(|p| self.session.read(p)).err();
            }
            if ui
                .add_enabled(self.ready(), Button::new("Add to watch"))
                .clicked()
            {
                self.session.error = point
                    .clone()
                    .and_then(|p| {
                        self.session.add(p, name(p).to_owned())?;
                        self.selected = Some(p);
                        self.tab = Tab::Watch;
                        Ok(())
                    })
                    .err();
            }
        });
        ui.separator();
        if !self.session.connected() {
            ui.weak("Connect to the target to read attributes or add them to Watch.");
        } else if let Some((sample, stale)) = point.ok().and_then(|p| self.latest(p)) {
            if show_sample(ui, c, sample, stale) {
                self.show_frame(sample.frame_id);
            }
        } else {
            ui.weak("Select Read to inspect the value, size and raw bytes.");
        }
    }
}

fn quality(field: &Measurement) -> &'static str {
    match field.quality {
        0 => "Unavailable",
        1 if field.value.is_some() => "Valid",
        1 => "Invalid (non-finite)",
        2 => "Invalid",
        _ => "Unknown code",
    }
}

pub(super) fn show_sample(ui: &mut Ui, c: Palette, sample: &Sample, stale: bool) -> bool {
    let invalid =
        sample.decode_error.is_some() || sample.measurements.iter().any(|m| m.value.is_none());
    let color = if stale || invalid { c.warn } else { c.accent };
    if let Some(e) = &sample.decode_error {
        ui.colored_label(c.error, e);
    } else if sample.point.kind != Kind::Raw {
        ui.add(Label::new(RichText::new(&sample.value).size(18.).color(color)).truncate())
            .on_hover_text(&sample.value);
    }
    let mut inspect = false;
    ui.horizontal_wrapped(|ui| {
        if stale {
            ui.colored_label(c.warn, "Stale");
        }
        ui.weak(format!(
            "{}   ·   {} bytes   ·   {} UTC   ·   {:.1} ms",
            sample.point.kind.label(),
            sample.raw.len(),
            utc(sample.time),
            sample.latency.as_secs_f64() * 1000.
        ));
        inspect = ui.button("Show response").clicked();
    });
    if !sample.measurements.is_empty() {
        let height = ui.available_height() * 0.65;
        ScrollArea::both()
            .id_salt("Demo meter fields")
            .max_height(height)
            .show(ui, |ui| {
                Grid::new("Demo meter").striped(true).show(ui, |ui| {
                    for title in ["OFFSET", "MEASUREMENT", "VALUE", "UNIT", "QUALITY"] {
                        ui.label(c.caption(title));
                    }
                    ui.end_row();
                    for m in &sample.measurements {
                        ui.monospace(m.offset.to_string());
                        ui.label(m.name);
                        ui.monospace(m.value.map_or_else(|| "—".into(), |v| v.to_string()));
                        ui.label(m.unit);
                        ui.colored_label(
                            if stale || m.value.is_none() {
                                c.warn
                            } else {
                                c.accent
                            },
                            format!("{} · {}", m.quality, quality(m)),
                        )
                        .on_hover_text(format!("Quality byte at offset {}", m.offset + 4));
                        ui.end_row();
                    }
                });
            });
        ui.separator();
    }
    hex(ui, &sample.raw);
    inspect
}

pub(super) fn hex(ui: &mut Ui, bytes: &[u8]) {
    let height = ui.text_style_height(&egui::TextStyle::Monospace);
    ScrollArea::both().id_salt("CIP bytes").show_rows(
        ui,
        height,
        bytes.len().div_ceil(16),
        |ui, range| {
            for row in range {
                let offset = row * 16;
                let chunk = &bytes[offset..bytes.len().min(offset + 16)];
                let data = chunk
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                ui.monospace(format!("{offset:04X}    {data}"));
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembly_decoder_is_opt_in_and_quality_requires_a_finite_value() {
        let mut inspector = Inspector::default();
        assert_eq!(inspector.point(true).unwrap().kind, Kind::Raw);
        inspector.demo_meter = true;
        let demo_meter = inspector.point(true).unwrap();
        assert_eq!(
            (
                demo_meter.class,
                demo_meter.instance,
                demo_meter.attribute,
                demo_meter.kind
            ),
            (4, 100, 3, Kind::DemoMeter)
        );
        assert_eq!(inspector.point(false).unwrap().kind, Kind::ShortString);
        let mut field = Measurement {
            name: "Frequency",
            unit: "Hz",
            value: None,
            quality: 1,
            offset: 19,
        };
        assert_eq!(quality(&field), "Invalid (non-finite)");
        field.value = Some(0.);
        assert_eq!(quality(&field), "Valid");
        field.quality = 255;
        assert_eq!(quality(&field), "Unknown code");
    }
}
