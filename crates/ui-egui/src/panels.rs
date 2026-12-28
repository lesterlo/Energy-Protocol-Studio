use super::Workspace;
use super::*;
use egui::{Align, Button, ComboBox, Label, Layout, RichText, ScrollArea, TextEdit};
use egui_extras::{Column, TableBuilder};

fn clock(time: &str) -> &str {
    time.get(11..19).unwrap_or(time)
}

impl Workbench {
    pub(super) fn center(&mut self, ui: &mut Ui) {
        let c = self.colors;
        ui.horizontal(|ui| {
            if c.tab(
                ui,
                !self.layout.watch,
                &format!("{}   Data model", icon::TREE_VIEW),
            ) {
                self.layout.watch = false;
                if self.snapshot.connected && self.model.is_empty() && !self.busy() {
                    self.browse(None, None);
                }
            }
            if c.tab(
                ui,
                self.layout.watch,
                &format!(
                    "{}   Watch table   {}",
                    icon::PULSE,
                    self.snapshot.watches.len()
                ),
            ) {
                self.layout.watch = true;
            }
        });
        ui.separator();
        if !self.snapshot.connected && (!self.layout.watch || self.snapshot.watches.is_empty()) {
            let has_profile = self.profile().is_some();
            ui.add_space((ui.available_height() * 0.5 - 98.).max(0.));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(icon::CIRCUITRY).size(55.).color(c.accent));
                ui.add_space(6.);
                if self.busy() {
                    ui.heading("Opening session…");
                } else if has_profile {
                    ui.heading("Ready to connect");
                    ui.weak("Open the selected profile to browse its data model.");
                    ui.add_space(10.);
                    if ui
                        .add(c.primary(format!("{}  Connect", icon::PLUGS_CONNECTED)))
                        .clicked()
                    {
                        self.send(Command::Connect(self.layout.profile.clone()));
                    }
                } else {
                    ui.heading("Connect an IEC 61850 device");
                    ui.weak("Save a profile to browse the model and monitor live values.");
                    ui.add_space(10.);
                    if ui
                        .add(c.primary(format!("{}  New profile", icon::PLUS)))
                        .clicked()
                    {
                        self.dialogs.editor = Some(Profile::default());
                    }
                }
            });
        } else if self.layout.watch {
            self.watch_table(ui);
        } else {
            self.model_table(ui);
        }
    }

    fn watch_table(&mut self, ui: &mut Ui) {
        let c = self.colors;
        ui.horizontal_wrapped(|ui| {
            let label = if self.snapshot.polling {
                format!("{}  Pause", icon::PAUSE)
            } else {
                format!("{}  Start", icon::PLAY)
            };
            let ready =
                self.snapshot.connected && !self.snapshot.watches.is_empty() && !self.busy();
            if ui.add_enabled(ready, c.primary(label)).clicked() {
                self.send(Command::Poll(!self.snapshot.polling));
            }
            if !self.snapshot.connected {
                ui.colored_label(c.warn, "Disconnected · stale values");
            } else if let Some(p) = self.profile() {
                ui.weak(format!("{} ms interval", p.poll_ms));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button(format!("{}  CSV", icon::EXPORT))
                    .on_hover_text("Export the last 10,000 samples to CSV")
                    .clicked()
                {
                    self.export();
                }
            });
        });
        if self.snapshot.watches.is_empty() {
            ui.add_space(30.);
            ui.vertical_centered(|ui| {
                ui.heading("No points watched");
                ui.weak("Select a data attribute or enter a reference in the inspector.");
                if ui.link("Browse model").clicked() {
                    self.layout.watch = false;
                    self.layout.inspector = true;
                }
            });
            return;
        }
        let mut remove = None;
        let mut select = None;
        ui.spacing_mut().item_spacing.y = 2.;
        let wide = ui.available_width() > 570.;
        let mut table = TableBuilder::new(ui)
            .id_salt(("watches", wide))
            .striped(true)
            .cell_layout(Layout::left_to_right(Align::Center))
            .sense(egui::Sense::click())
            .column(Column::remainder().clip(true))
            .column(Column::exact(32.))
            .column(
                Column::initial(if wide { 161. } else { 80. })
                    .at_least(57.)
                    .resizable(true)
                    .clip(true),
            );
        if wide {
            table = table.column(Column::exact(78.)).column(Column::exact(78.));
        }
        table
            .column(Column::exact(34.))
            .header(29., |mut row| {
                for label in ["REFERENCE", "FC", "VALUE"] {
                    row.col(|ui| {
                        ui.label(c.caption(label));
                    });
                }
                if wide {
                    row.col(|ui| {
                        ui.label(c.caption("QUALITY"));
                    });
                    row.col(|ui| {
                        ui.label(c.caption("OBSERVED"))
                            .on_hover_text("Observed by the tester (UTC)");
                    });
                }
                row.col(|_| {});
            })
            .body(|body| {
                body.rows(33., self.snapshot.watches.len(), |mut row| {
                    let w = &self.snapshot.watches[row.index()];
                    let s = w.latest.as_ref();
                    row.set_selected(self.point == w.point);
                    row.col(|ui| {
                        ui.add(
                            Label::new(RichText::new(&w.point.reference).monospace()).truncate(),
                        )
                        .on_hover_text(&w.point.reference);
                    });
                    row.col(|ui| {
                        ui.colored_label(c.blue, &w.point.fc);
                    });
                    row.col(|ui| {
                        let error = s.and_then(|s| s.error.as_ref()).is_some();
                        let value = s.map_or("—", |s| s.error.as_deref().unwrap_or(&s.value));
                        ui.add(
                            Label::new(
                                RichText::new(value)
                                    .color(if error { c.error } else { c.text })
                                    .monospace(),
                            )
                            .truncate(),
                        )
                        .on_hover_text(value);
                    });
                    if wide {
                        row.col(|ui| {
                            if let Some(q) = s.and_then(|s| s.quality) {
                                ui.colored_label(
                                    if q == 0 { c.accent } else { c.warn },
                                    engine::quality_label(q),
                                )
                                .on_hover_text(format!("0x{q:04x}"));
                            } else {
                                ui.weak("—");
                            }
                        });
                        row.col(|ui| {
                            if let Some(s) = s {
                                ui.monospace(clock(&s.observed)).on_hover_text(&s.observed);
                            } else {
                                ui.weak("—");
                            }
                        });
                    }
                    row.col(|ui| {
                        if ui
                            .add_enabled(
                                self.snapshot.connected && !self.busy(),
                                Button::new(icon::X).frame_when_inactive(false),
                            )
                            .on_hover_text("Remove from watch table")
                            .clicked()
                        {
                            remove = Some(w.point.clone());
                        }
                    });
                    if row.response().clicked() {
                        select = Some(w.point.clone());
                    }
                });
            });
        if let Some(point) = select {
            self.select_point(point);
        }
        if let Some(point) = remove {
            self.send(Command::WatchRemove(point));
        }
    }

    pub(super) fn inspector(&mut self, ui: &mut Ui) {
        let c = self.colors;
        ui.horizontal(|ui| {
            ui.strong(format!("{}   Inspector", icon::SLIDERS_HORIZONTAL));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, icon::X, "Hide inspector") {
                    self.layout.inspector = false;
                }
            });
        });
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(c.caption("OBJECT REFERENCE"));
                let edit = ui.add(
                    TextEdit::singleline(&mut self.point.reference)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace)
                        .hint_text("LD0/GGIO1.Ind1.stVal"),
                );
                let mut changed = edit.changed();
                ui.horizontal(|ui| {
                    ui.weak("Functional constraint");
                    ComboBox::from_id_salt("fc")
                        .width(65.)
                        .selected_text(&self.point.fc)
                        .show_ui(ui, |ui| {
                            for fc in [
                                "MX", "ST", "SP", "SV", "CF", "DC", "SG", "SE", "SR", "OR", "BL",
                                "EX",
                            ] {
                                changed |= ui
                                    .selectable_value(&mut self.point.fc, fc.into(), fc)
                                    .changed();
                            }
                        });
                });
                if changed {
                    self.result = None;
                }
                let ready = self.snapshot.connected
                    && !self.point.reference.trim().is_empty()
                    && !self.busy();
                let watched = self.snapshot.watches.iter().any(|w| w.point == self.point);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(ready, c.primary(format!("{}  Read", icon::ARROW_DOWN)))
                        .clicked()
                        || (ready
                            && !self.dialogs.about
                            && edit.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        self.send(Command::Read(self.point.clone()));
                    }
                    let text = if watched {
                        format!("{}  Remove", icon::MINUS)
                    } else {
                        format!("{}  Watch", icon::PLUS)
                    };
                    if ui.add_enabled(ready, Button::new(text)).clicked() {
                        self.send(if watched {
                            Command::WatchRemove(self.point.clone())
                        } else {
                            Command::WatchAdd(self.point.clone())
                        });
                    }
                });
                ui.add_space(6.);
                ui.separator();
                let watch = self
                    .snapshot
                    .watches
                    .iter()
                    .find(|w| w.point == self.point)
                    .and_then(|w| w.latest.as_ref());
                let latest = watch.or(self.result.as_ref());
                if let Some(sample) = latest {
                    ui.label(c.caption("LATEST VALUE"));
                    if !self.snapshot.connected {
                        ui.colored_label(c.warn, "Stale · disconnected");
                    }
                    if let Some(error) = &sample.error {
                        ui.colored_label(c.error, error);
                        return;
                    }
                    ui.label(
                        RichText::new(&sample.value)
                            .monospace()
                            .size(22.)
                            .color(c.accent),
                    );
                    ui.weak(&sample.kind);
                    ui.add_space(6.);
                    ui.label(c.caption("QUALITY"));
                    if let Some(q) = sample.quality {
                        ui.colored_label(
                            if q == 0 { c.accent } else { c.warn },
                            format!("{}   ·   0x{q:04x}", engine::quality_label(q)),
                        );
                    } else {
                        ui.weak(sample.quality_error.as_deref().unwrap_or("Unavailable"));
                    }
                    ui.add_space(6.);
                    ui.label(c.caption("DEVICE TIME   /   UTC"));
                    if let Some(t) = &sample.timestamp {
                        ui.monospace(t);
                    } else {
                        ui.weak(sample.timestamp_error.as_deref().unwrap_or("Unavailable"));
                    }
                    if let Some(raw) = sample.timestamp_raw {
                        ui.weak(format!("{raw:02X?}"));
                    }
                    ui.add_space(6.);
                    ui.label(c.caption("OBSERVED   /   UTC"));
                    ui.monospace(&sample.observed);
                } else {
                    ui.label(c.caption("READ RESULT"));
                    ui.weak("Select an attribute or enter its reference and FC to read a value.");
                }
            });
    }

    pub(super) fn activity(&mut self, ui: &mut Ui) {
        ui.set_min_height(ui.available_height());
        let c = self.colors;
        ui.horizontal(|ui| {
            let count = if self.workspace == Workspace::Goose {
                self.goose.view.events.iter().filter(|e| e.error).count()
            } else {
                self.snapshot.log.iter().filter(|a| a.error).count()
            };
            for (tab, title) in [
                (
                    LogTab::Activity,
                    format!(
                        "{}   {}",
                        icon::TERMINAL_WINDOW,
                        if self.workspace == Workspace::Goose {
                            "Events"
                        } else {
                            "Activity"
                        }
                    ),
                ),
                (LogTab::Errors, format!("Errors   {count}")),
                (LogTab::Mcp, "MCP".into()),
            ] {
                if c.tab(ui, self.log_tab == tab, &title) {
                    self.log_tab = tab;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, icon::X, "Hide activity") {
                    self.layout.activity = false;
                }
                if self.workspace == Workspace::Goose
                    && ui
                        .button(format!("{}  CSV", icon::EXPORT))
                        .on_hover_text("Export up to 1,000 retained GOOSE events")
                        .clicked()
                {
                    self.export_goose();
                }
                ui.weak("UTC");
            });
        });
        if self.workspace == Workspace::Goose && self.log_tab != LogTab::Mcp {
            self.goose_events(ui);
            return;
        }
        let entries = self
            .snapshot
            .log
            .iter()
            .filter(|a| match self.log_tab {
                LogTab::Activity => true,
                LogTab::Errors => a.error,
                LogTab::Mcp => a.source == "MCP",
            })
            .collect::<Vec<_>>();
        if entries.is_empty() {
            ui.weak(match self.log_tab {
                LogTab::Activity => "Ready. Connection and read events will appear here.",
                LogTab::Errors => "No errors in this session.",
                LogTab::Mcp => {
                    "Enable MCP in the toolbar to allow local clients to use this session."
                }
            });
        }
        ui.spacing_mut().item_spacing.y = 2.;
        ui.spacing_mut().interact_size.y = 22.;
        ScrollArea::vertical()
            .id_salt("events")
            .stick_to_bottom(true)
            .show_rows(ui, 24., entries.len(), |ui, rows| {
                for item in &entries[rows] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(clock(&item.time)).monospace().color(c.quiet))
                            .on_hover_text(&item.time);
                        ui.add_sized(
                            [66., 20.],
                            Label::new(RichText::new(&item.source).color(
                                if item.source == "MCP" {
                                    c.accent
                                } else {
                                    c.blue
                                },
                            )),
                        );
                        let color = if item.error { c.error } else { c.text };
                        ui.add(Label::new(RichText::new(&item.message).color(color)).truncate())
                            .on_hover_text(&item.message);
                    });
                }
            });
    }
}
