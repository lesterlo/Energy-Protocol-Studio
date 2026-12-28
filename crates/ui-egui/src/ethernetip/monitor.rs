use super::*;
use engine::ethernetip::LIMIT;
use inspector::{hex, show_sample};

impl View {
    pub(super) fn watch(&mut self, ui: &mut Ui, c: Palette) {
        ui.heading("Watch list");
        let ready = self.ready() && !self.session.watch().is_empty();
        ui.horizontal(|ui| {
            ui.label("Interval (ms)");
            ui.add_enabled_ui(!self.updating(), |ui| field(ui, &mut self.interval, 80.));
            if self.session.polling() {
                if ui.button("Stop polling").clicked() {
                    self.session.stop_poll();
                }
            } else {
                if ui.add_enabled(ready, c.primary("Start polling")).clicked() {
                    self.session.error = parse(&self.interval, "poll interval")
                        .and_then(|ms| self.session.start_poll(ms))
                        .err();
                }
                if ui.add_enabled(ready, Button::new("Read once")).clicked() {
                    self.session.error = self.session.refresh().err();
                }
            }
        });
        if self.session.watch().is_empty() {
            ui.weak("Add a point from Objects or Assemblies to start watching.");
            return;
        }
        if !self.session.connected() {
            ui.colored_label(c.warn, "Disconnected. Reconnect to the same target and start polling to update stale values.");
        } else if !self.session.polling() && !self.session.busy() {
            ui.weak("Polling stopped. Select a path to inspect its last reading.");
        }
        let mut remove = None;
        ScrollArea::both()
            .id_salt("watch list")
            .max_height(ui.available_height() * 0.42)
            .show(ui, |ui| {
                Grid::new("watch entries")
                    .striped(true)
                    .min_col_width(15.)
                    .show(ui, |ui| {
                        for title in [
                            "", "PATH", "VALUE", "QUALITY", "UTC", "LATENCY", "TYPE", "NAME",
                        ] {
                            ui.label(c.caption(title));
                        }
                        ui.end_row();
                        for watch in self.session.watch() {
                            let p = watch.point;
                            if ui
                                .add_enabled(self.ready(), Button::new("×"))
                                .on_hover_text("Remove point")
                                .clicked()
                            {
                                remove = Some(p);
                            }
                            let path = format!("{}/{}/{}", p.class, p.instance, p.attribute);
                            if ui
                                .selectable_label(self.selected == Some(p), path)
                                .clicked()
                            {
                                self.selected = Some(p);
                            }
                            let sample = watch.last.as_ref();
                            let value = sample.map_or("—", |s| s.value.as_str());
                            ui.add_sized(
                                [117., 24.],
                                Label::new(RichText::new(value).monospace()).truncate(),
                            )
                            .on_hover_text(value);
                            let quality = watch.quality();
                            let color = match quality {
                                "Good" => c.accent,
                                "Pending" => c.quiet,
                                _ => c.warn,
                            };
                            let response = ui.colored_label(color, quality);
                            if let Some(error) = &watch.error {
                                response.on_hover_text(error);
                            }
                            ui.monospace(sample.map_or_else(|| "—".into(), |s| utc(s.time)));
                            ui.label(sample.map_or_else(
                                || "—".into(),
                                |s| format!("{:.1} ms", s.latency.as_secs_f64() * 1000.),
                            ));
                            ui.label(p.kind.label());
                            ui.label(&watch.name);
                            ui.end_row();
                        }
                    });
            });
        if let Some(point) = remove {
            self.session.error = self.session.remove(point).err();
            if self.selected == Some(point) {
                self.selected = None;
            }
        }
        if let Some(watch) = self
            .session
            .watch()
            .iter()
            .find(|w| Some(w.point) == self.selected)
        {
            ui.separator();
            if let Some(e) = &watch.error {
                ui.add(Label::new(RichText::new(e).color(c.warn)).truncate())
                    .on_hover_text(e);
            }
            if let Some(sample) = &watch.last
                && show_sample(ui, c, sample, watch.quality() == "Stale")
            {
                self.show_frame(sample.frame_id);
            }
        }
    }

    pub(super) fn show_frame(&mut self, id: u64) {
        if let Some(frame) = self.session.traffic.iter().find(|f| f.id == id) {
            self.frame = Some(frame.clone());
            self.tab = Tab::Traffic;
        } else if self.frame.as_ref().is_some_and(|f| f.id == id) {
            self.tab = Tab::Traffic;
        } else {
            self.session.error = Some("Response no longer retained in Traffic".into());
        }
    }

    pub(super) fn traffic(&mut self, ui: &mut Ui, c: Palette) {
        ui.horizontal(|ui| {
            ui.heading("Traffic inspector");
            ui.weak(format!("{} / {LIMIT} frames", self.session.traffic.len()));
            if ui.button("Clear log").clicked() {
                self.session.traffic.clear();
                self.frame = None;
            }
            if self.frame.is_some() && ui.button("Follow latest").clicked() {
                self.frame = None;
            }
        });
        let frames = &self.session.traffic;
        if frames.is_empty() && self.frame.is_none() {
            ui.weak("Discover a device, connect or read an attribute to inspect traffic.");
            return;
        }
        let selected = self.frame.as_ref().or_else(|| frames.back()).map(|f| f.id);
        ScrollArea::both()
            .id_salt("traffic")
            .max_height(ui.available_height() * 0.43)
            .show(ui, |ui| {
                Grid::new("frames").striped(true).show(ui, |ui| {
                    for title in ["UTC", "DIR", "LINK", "ADDRESS", "BYTES", "DECODED"] {
                        ui.label(c.caption(title));
                    }
                    ui.end_row();
                    for f in frames.iter().rev() {
                        if ui
                            .selectable_label(selected == Some(f.id), utc(f.time))
                            .clicked()
                        {
                            self.frame = Some(f.clone());
                        }
                        ui.colored_label(
                            if f.tx { c.blue } else { c.accent },
                            if f.tx { "TX" } else { "RX" },
                        );
                        ui.label(if f.udp { "UDP" } else { "TCP" });
                        ui.monospace(f.peer.to_string());
                        ui.label(f.bytes.len().to_string());
                        ui.colored_label(
                            if f.error.is_some() { c.error } else { c.text },
                            &f.summary,
                        );
                        ui.end_row();
                    }
                });
            });
        if let Some(f) = self.frame.as_ref().or_else(|| frames.back()) {
            ui.separator();
            let color = if f.tx { c.blue } else { c.accent };
            ui.add(Label::new(RichText::new(&f.summary).color(color)).truncate())
                .on_hover_text(&f.summary);
            if let Some(e) = &f.error {
                ui.add(Label::new(RichText::new(e).color(c.error)).truncate())
                    .on_hover_text(e);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(c.caption(format!(
                    "{} UTC   /   {}   /   {}   /   {} bytes   /   HEX",
                    utc(f.time),
                    if f.tx { "TX" } else { "RX" },
                    f.peer,
                    f.bytes.len()
                )));
                if let Some(latency) = f.latency {
                    ui.weak(format!("{:.1} ms", latency.as_secs_f64() * 1000.));
                }
            });
            hex(ui, &f.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Pos2, RawInput, Rect, Shape, vec2};

    #[test]
    fn pinned_response_survives_eviction_without_substituting_newer_traffic() {
        let mut view = View::default();
        let response = Frame {
            id: 1,
            time: std::time::SystemTime::UNIX_EPOCH,
            tx: false,
            peer: "127.0.0.1:44819".parse().unwrap(),
            udp: false,
            bytes: vec![0x8e, 0x00],
            summary: "Get_Attribute_Single".into(),
            error: Some("Long diagnostic ".repeat(64)),
            latency: None,
        };
        view.session.traffic.push_back(response.clone());
        view.show_frame(1);
        view.session.traffic.pop_front();
        view.session.traffic.push_back(Frame {
            id: 2,
            bytes: vec![0xFF],
            ..response
        });
        view.tab = Tab::Watch;
        view.show_frame(1);
        assert!(view.tab == Tab::Traffic);

        let ctx = Context::default();
        let c = Palette::new(false);
        c.apply(&ctx, false);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960., 620.));
        let mut output = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                Panel::left("rail").exact_size(72.).show(ui, |_| {});
                view.panels(ui, c);
            },
        );
        output.textures_delta.clear();
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text()=="0000    8E 00" && screen.contains_rect(t.visual_bounding_rect())))
        );

        view.frame = None;
        view.tab = Tab::Watch;
        view.show_frame(1);
        assert!(view.tab == Tab::Watch);
        assert!(view.session.error.is_some() && view.frame.is_none());
    }
}
