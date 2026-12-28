use super::*;

impl View {
    fn target(&self) -> Result<Address, String> {
        self.device
            .as_ref()
            .map_or_else(|| self.connection.target(), |device| Ok(device.address))
    }

    fn point(&self) -> Result<Point, String> {
        let point = Point {
            address: self.target()?,
            property: Property {
                object_type: parse(&self.object_type, "object type")?,
                instance: parse(&self.instance, "object instance")?,
                property_id: parse(&self.property, "property ID")?,
                array_index: optional(&self.index, "array index")?,
            },
        };
        point.validate()?;
        Ok(point)
    }

    fn watch_page(&mut self) -> Result<(), String> {
        if let Some(page) = &self.session.page {
            let points = page
                .objects
                .iter()
                .filter(|o| matches!(o.object_type, 0..=5 | 13 | 14 | 19))
                .map(|o| {
                    (
                        Point {
                            address: page.device.address,
                            property: Property {
                                object_type: o.object_type,
                                instance: o.instance,
                                property_id: bac::PRESENT_VALUE,
                                array_index: None,
                            },
                        },
                        o.name.clone(),
                    )
                })
                .collect::<Vec<_>>();
            for (point, name) in points {
                self.session.add(point, name)?;
            }
            self.tab = Tab::Watch;
        }
        Ok(())
    }

    pub(super) fn objects(&mut self, ui: &mut Ui, c: Palette) {
        if self.session.local.is_none() {
            ui.label("Open a link to browse and read properties.");
            return;
        }
        if let Some(d) = self.device.clone() {
            let name = self
                .session
                .page
                .as_ref()
                .and_then(|page| {
                    page.objects
                        .iter()
                        .find(|o| o.object_type == bac::DEVICE && o.instance == d.instance)
                })
                .map_or("Object browser", |o| o.name.as_str());
            ui.add(egui::Label::new(RichText::new(name).heading()).truncate());
            ui.horizontal(|ui| {
                ui.colored_label(
                    c.quiet,
                    format!("Device {}   /   {}", d.instance, d.address),
                );
                if ui
                    .add_enabled(self.ready(), egui::Button::new("Use direct target"))
                    .clicked()
                {
                    self.device = None;
                    self.session.page = None;
                    self.session.sample = None;
                }
            });
        } else {
            ui.heading("Direct read");
            ui.colored_label(
                c.quiet,
                self.connection
                    .target()
                    .map_or_else(|e| e, |a| format!("Target   /   {a}")),
            );
        }
        ui.add_space(6.);
        let left = if ui.available_width() < 690. {
            199.
        } else {
            272.
        };
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(left, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(left);
                    self.object_list(ui, c);
                },
            );
            ui.separator();
            ui.vertical(|ui| {
                ScrollArea::both()
                    .id_salt("Property details")
                    .show(ui, |ui| self.inspector(ui, c));
            });
        });
    }

    fn object_list(&mut self, ui: &mut Ui, c: Palette) {
        ui.label(c.caption("OBJECT LIST"));
        let Some(page) = self.session.page.as_ref() else {
            if self.device.is_none() {
                ui.label("Browse a device from the Devices tab.");
            } else if self.session.busy() {
                ui.label("Reading object list…");
            } else if let Some(d) = &self.device
                && ui.button("Retry").clicked()
            {
                self.session.error = self.session.browse(d.clone(), 1).err();
            }
            return;
        };
        ui.add(
            TextEdit::singleline(&mut self.filter)
                .desired_width(ui.available_width() - 10.)
                .hint_text("Filter this page…"),
        );
        let query = self.filter.trim().to_lowercase();
        let mut go = None;
        let mut selected = None;
        let mut watch = false;
        let mut field = None;
        ui.horizontal(|ui| {
            let end = page
                .count
                .min(page.start.saturating_add(bac::PAGE_SIZE - 1));
            if ui
                .add_enabled(self.ready() && page.start > 1, egui::Button::new("‹"))
                .clicked()
            {
                go = Some(page.start.saturating_sub(bac::PAGE_SIZE).max(1));
            }
            ui.label(format!("{}–{} / {}", page.start.min(end), end, page.count));
            if ui
                .add_enabled(self.ready() && end < page.count, egui::Button::new("›"))
                .clicked()
            {
                go = Some(end + 1);
            }
        });
        if !page.errors.is_empty() {
            ui.colored_label(c.warn, format!("{} read errors", page.errors.len()))
                .on_hover_text(page.errors.join("\n"));
        }
        if ui
            .add_enabled(self.ready(), egui::Button::new("Watch page values"))
            .on_hover_text(
                "Add Present Value for analog, binary and multi-state objects on this page",
            )
            .clicked()
        {
            watch = true;
        }
        ScrollArea::vertical()
            .id_salt("Object rows")
            .show(ui, |ui| {
                for o in &page.objects {
                    let id = bac::object_label(o.object_type, o.instance);
                    let label = format!("{id}    {}", o.name);
                    if !query.is_empty() && !label.to_lowercase().contains(&query) {
                        continue;
                    }
                    let active = self.object_type == o.object_type.to_string()
                        && self.instance == o.instance.to_string();
                    if ui
                        .add_enabled(
                            self.ready(),
                            egui::Button::selectable(active, &label).truncate(),
                        )
                        .on_hover_text(&label)
                        .clicked()
                    {
                        selected = Some((o.object_type, o.instance));
                        field = Some(if o.object_type == bac::DEVICE {
                            bac::OBJECT_NAME
                        } else {
                            bac::PRESENT_VALUE
                        });
                    }
                }
            });
        if let Some(start) = go {
            self.session.error = self.session.browse(page.device.clone(), start).err();
        } else if watch {
            self.session.error = self.watch_page().err();
        } else if let (Some((kind, n)), Some(property)) = (selected, field) {
            self.object_type = kind.to_string();
            self.instance = n.to_string();
            self.property = property.to_string();
            self.index.clear();
            self.session.error = self.point().and_then(|p| self.session.read(p, true)).err();
        }
    }

    fn inspector(&mut self, ui: &mut Ui, c: Palette) {
        let kind = self
            .object_type
            .parse()
            .map_or("Object", |t| bac::object_kind(t).1);
        ui.label(c.caption(kind.to_uppercase()));
        ui.add_enabled_ui(self.ready(), |ui| {
            ui.horizontal(|ui| {
                for (label, value) in [
                    ("Type", &mut self.object_type),
                    ("Instance", &mut self.instance),
                    ("Property", &mut self.property),
                    ("Index", &mut self.index),
                ] {
                    ui.vertical(|ui| {
                        ui.label(c.caption(label));
                        ui.add(
                            TextEdit::singleline(value)
                                .desired_width(64.)
                                .char_limit(10),
                        );
                    });
                }
            });
            ui.horizontal(|ui| {
                let single = ui
                    .add(c.primary("Read"))
                    .on_hover_text("ReadProperty")
                    .clicked();
                let multiple = ui
                    .button("Properties")
                    .on_hover_text("ReadPropertyMultiple for common properties")
                    .clicked();
                let add = ui.button("Add to watch").clicked();
                if single || multiple {
                    self.session.error = self
                        .point()
                        .and_then(|p| self.session.read(p, multiple))
                        .err();
                } else if add {
                    self.session.error = self
                        .point()
                        .and_then(|p| {
                            let name = self
                                .session
                                .page
                                .as_ref()
                                .and_then(|pg| {
                                    pg.objects.iter().find(|o| {
                                        o.object_type == p.property.object_type
                                            && o.instance == p.property.instance
                                    })
                                })
                                .map(|o| o.name.clone())
                                .unwrap_or_default();
                            self.session.add(p, name)?;
                            self.tab = Tab::Watch;
                            Ok(())
                        })
                        .err();
                }
            });
        });
        if let Ok(id) = self.property.parse() {
            ui.colored_label(c.quiet, format!("{}   ·   ID {id}", bac::property_name(id)));
        }
        let Some(s) = &self.session.sample else {
            return;
        };
        if self.point().ok() != Some(s.point) {
            return;
        }
        ui.separator();
        ui.label(format!(
            "{} UTC   ·   {:.1} ms",
            bac::utc(s.time),
            s.latency.as_secs_f64() * 1000.
        ));
        if s.point.property.property_id == bac::PRESENT_VALUE {
            ui.colored_label(
                c.quiet,
                format!("Quality   /   {}", bac::quality(&s.readings)),
            );
        }
        Grid::new("BACnet property results")
            .striped(true)
            .show(ui, |ui| {
                for r in &s.readings {
                    let id = r.property.property_id;
                    ui.label(bac::property_name(id))
                        .on_hover_text(format!("Property ID {id}"));
                    let text = bac::display(r, &s.readings);
                    match &r.result {
                        Ok(values) => {
                            let data_type = values.first().map_or("Empty", bac::kind);
                            ui.colored_label(c.quiet, data_type);
                            ui.colored_label(c.accent, text)
                                .on_hover_text(bac::display_values(values));
                        }
                        Err(_) => {
                            ui.colored_label(c.error, "Error");
                            ui.colored_label(c.error, text);
                        }
                    }
                    ui.end_row();
                }
            });
    }
}
