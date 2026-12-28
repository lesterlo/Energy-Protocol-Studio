use super::*;

impl View {
    pub(super) fn watch(&mut self, ui: &mut Ui, c: Palette) {
        ui.heading("Watch list");
        ui.horizontal(|ui| {
            ui.label("Interval (ms)");
            ui.add_enabled(
                self.ready(),
                TextEdit::singleline(&mut self.interval).desired_width(72.),
            );
            if self.session.polling() {
                if ui.button("Stop polling").clicked() {
                    self.session.cancel();
                }
            } else {
                let ready = self.ready() && !self.session.watch().is_empty();
                if ui.add_enabled(ready, c.primary("Start polling")).clicked() {
                    self.session.error = parse(&self.interval, "poll interval")
                        .and_then(|ms| self.session.poll(Some(ms)))
                        .err();
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Read once"))
                    .clicked()
                {
                    self.session.error = self.session.poll(None).err();
                }
            }
        });
        if self.session.watch().is_empty() {
            ui.colored_label(
                c.quiet,
                "Add individual properties or a page of values from Objects.",
            );
            return;
        }
        let mut remove = None;
        ScrollArea::both().show(ui, |ui| {
            Grid::new("BACnet watch").striped(true).show(ui, |ui| {
                for h in [
                    "", "OBJECT", "NAME", "VALUE", "QUALITY", "UTC", "LATENCY", "ADDRESS",
                    "PROPERTY",
                ] {
                    ui.label(c.caption(h));
                }
                ui.end_row();
                for w in self.session.watch() {
                    if ui
                        .add_enabled(self.ready(), egui::Button::new("×"))
                        .on_hover_text("Remove property")
                        .clicked()
                    {
                        remove = Some(w.point);
                    }
                    let p = w.point.property;
                    ui.monospace(bac::object_label(p.object_type, p.instance));
                    ui.label(&w.name);
                    let last = w.last.as_ref();
                    let value = last
                        .map_or_else(|| "—".into(), |s| bac::display(&s.readings[0], &s.readings));
                    ui.monospace(value);
                    let quality = w.quality();
                    let color = match quality.as_str() {
                        "Good" => c.accent,
                        "Pending" | "Unknown" => c.quiet,
                        _ => c.warn,
                    };
                    let response = ui.colored_label(color, quality);
                    if let Some(e) = &w.error {
                        response.on_hover_text(e);
                    }
                    ui.monospace(last.map_or_else(|| "—".into(), |s| bac::utc(s.time)));
                    ui.label(last.map_or_else(
                        || "—".into(),
                        |s| format!("{:.1} ms", s.latency.as_secs_f64() * 1000.),
                    ));
                    ui.label(w.point.address.to_string());
                    let index = p.array_index.map_or(String::new(), |i| format!("[{i}]"));
                    ui.label(format!(
                        "{}   {}{index}",
                        bac::property_name(p.property_id),
                        p.property_id
                    ));
                    ui.end_row();
                }
            });
        });
        if let Some(p) = remove {
            self.session.error = self.session.remove(p).err();
        }
    }

    pub(super) fn traffic(&mut self, ui: &mut Ui, c: Palette) {
        ui.horizontal(|ui| {
            ui.heading("Traffic inspector");
            ui.colored_label(
                c.quiet,
                format!("{} / 256 frames", self.session.traffic.len()),
            );
            if ui.button("Clear log").clicked() {
                self.session.traffic.clear();
                self.frame = None;
            }
            if self.frame.is_some() && ui.button("Follow latest").clicked() {
                self.frame = None;
            }
        });
        let traffic = &self.session.traffic;
        if traffic.is_empty() {
            ui.label("Open a link and discover devices or read a property to inspect traffic.");
            return;
        }
        ScrollArea::both()
            .max_height(ui.available_height() * 0.5)
            .id_salt("BACnet frames")
            .show(ui, |ui| {
                Grid::new("BACnet traffic").striped(true).show(ui, |ui| {
                    for label in ["UTC", "DIR", "ADDRESS", "BYTES", "HEX"] {
                        ui.label(c.caption(label));
                    }
                    ui.end_row();
                    for f in traffic.iter().rev() {
                        let active = self.frame.as_ref().map_or_else(
                            || traffic.back().is_some_and(|b| std::ptr::eq(b, f)),
                            |b| b.timestamp == f.timestamp && b.tx == f.tx,
                        );
                        if ui.selectable_label(active, bac::utc(f.timestamp)).clicked() {
                            self.frame = Some(f.clone());
                        }
                        ui.colored_label(
                            if f.tx { c.blue } else { c.accent },
                            if f.tx { "TX" } else { "RX" },
                        );
                        ui.monospace(f.address.to_string());
                        ui.label(f.bytes.len().to_string());
                        ui.monospace(hex(&f.bytes[..f.bytes.len().min(8)]));
                        ui.end_row();
                    }
                });
            });
        if let Some(f) = self.frame.as_ref().or_else(|| traffic.back()) {
            ui.separator();
            ui.colored_label(if f.tx { c.blue } else { c.accent }, f.summary());
            ui.label(c.caption(format!(
                "{} UTC    /    {}    /    {}    /    HEX",
                bac::utc(f.timestamp),
                if f.tx { "TX" } else { "RX" },
                f.address
            )));
            ScrollArea::both().id_salt("BACnet hex").show(ui, |ui| {
                for (row, bytes) in f.bytes.chunks(16).enumerate() {
                    ui.monospace(format!("{:04X}    {}", row * 16, hex(bytes)));
                }
            });
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}
