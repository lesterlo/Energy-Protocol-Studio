use super::*;
use egui::{
    Align, Button, ComboBox, Context, DragValue, Key, Layout, MenuBar, Modal, Modifiers, RichText,
    TextEdit,
};

#[derive(Clone, Copy, PartialEq)]
enum Action {
    OpenScl,
    New,
    Edit,
    Delete,
    Export,
    Exit,
    Search,
    Explorer,
    Inspector,
    Activity,
    Model,
    Watch,
    Theme,
    Connect,
    Disconnect,
    Poll,
    Mcp,
    Palette,
    About,
}

use Action::*;
const MENUS: &[(&str, &[(Action, &str)])] = &[
    (
        "File",
        &[
            (OpenScl, "Open SCL…"),
            (New, "New profile"),
            (Export, "Export CSV"),
            (Exit, "Quit"),
        ],
    ),
    (
        "Edit",
        &[
            (Edit, "Edit profile"),
            (Delete, "Delete profile"),
            (Search, "Find in device tree"),
        ],
    ),
    (
        "View",
        &[
            (Model, "Device model"),
            (Watch, "Watch table"),
            (Explorer, "Toggle device tree"),
            (Inspector, "Toggle inspector"),
            (Activity, "Toggle activity panel"),
            (Theme, "Switch light / dark theme"),
        ],
    ),
    (
        "Connection",
        &[
            (Connect, "Connect"),
            (Disconnect, "Disconnect"),
            (Poll, "Start / pause polling"),
        ],
    ),
    (
        "Tools",
        &[(Palette, "Command palette"), (Mcp, "Enable / disable MCP")],
    ),
    ("Help", &[(About, "About and shortcuts")]),
];

impl Workbench {
    fn enabled(&self, action: Action) -> bool {
        if self.workspace != Workspace::Mms
            && matches!(
                action,
                New | Edit
                    | Delete
                    | Connect
                    | Disconnect
                    | Poll
                    | Model
                    | Watch
                    | Explorer
                    | Search
            )
        {
            return false;
        }
        match action {
            Export => self.workspace != Workspace::Scl,
            OpenScl => self.scl.pending.is_none(),
            New | Edit | Delete | Connect => {
                self.snapshot.active.is_none()
                    && !self.busy()
                    && (action == New || self.profile().is_some())
            }
            Disconnect => self.snapshot.active.is_some(),
            Poll => self.snapshot.connected && !self.snapshot.watches.is_empty() && !self.busy(),
            _ => true,
        }
    }

    fn run(&mut self, ctx: &Context, action: Action) {
        if !self.enabled(action) {
            return;
        }
        match action {
            OpenScl => self.open_scl(),
            Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            New => {
                self.dialogs.editor = Some(Profile::default());
                self.notice = None;
            }
            Edit => {
                self.dialogs.editor = self.profile().cloned();
                self.notice = None;
            }
            Delete => self.dialogs.delete = self.profile().cloned(),
            Export if self.workspace == Workspace::Goose => self.export_goose(),
            Export if self.workspace == Workspace::Reports => self.export_reports(),
            Export => self.export(),
            Connect => self.send(Command::Connect(self.layout.profile.clone())),
            Disconnect => self.send(Command::Disconnect),
            Poll => self.send(Command::Poll(!self.snapshot.polling)),
            Search => {
                self.layout.explorer = true;
                self.dialogs.focus_search = true;
            }
            Explorer => self.layout.explorer ^= true,
            Inspector => self.layout.inspector ^= true,
            Activity => self.layout.activity ^= true,
            Model | Watch => self.layout.watch = action == Watch,
            Theme => {
                self.layout.dark ^= true;
                self.colors = theme::Palette::new(self.layout.dark);
                self.colors.apply(ctx, self.layout.dark);
            }
            Mcp => {
                if self.server.take().is_none() {
                    match mcp::Server::start(self.session.clone(), &self.dir) {
                        Ok(server) => self.server = Some(server),
                        Err(error) => self.notice = Some(Err(error)),
                    }
                }
                self.layout.activity = true;
                self.log_tab = LogTab::Mcp;
            }
            Palette => {
                self.dialogs.palette = Some(String::new());
                self.dialogs.focus_palette = true;
            }
            About => self.dialogs.about = true,
        }
    }

    pub(super) fn export(&mut self) {
        let samples = self.session.samples();
        if samples.is_empty() {
            self.notice = Some(Err("No samples yet. Read a point or start polling.".into()));
        } else if let Some(path) = rfd::FileDialog::new()
            .add_filter("CSV", &["csv"])
            .set_file_name("samples.csv")
            .save_file()
        {
            self.notice = Some(
                engine::export_csv(&path, &samples)
                    .map(|_| format!("Exported {} samples", samples.len())),
            );
        }
    }

    pub(super) fn shortcuts(&mut self, ctx: &Context) {
        if self.dialogs.editor.is_some()
            || self.dialogs.delete.is_some()
            || self.dialogs.report.is_some()
            || self.dialogs.about
            || self.dialogs.palette.is_some()
        {
            return;
        }
        for (key, action) in [
            (Key::K, Palette),
            (Key::N, New),
            (Key::F, Search),
            (Key::E, Export),
            (Key::J, Activity),
            (Key::B, Explorer),
        ] {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key)) {
                self.run(ctx, action);
            }
        }
    }

    pub(super) fn menus(&mut self, ui: &mut Ui) {
        MenuBar::new().ui(ui, |ui| {
            ui.label(
                RichText::new(icon::WAVE_SINE)
                    .size(25.)
                    .color(self.colors.accent),
            );
            let compact = ui.available_width() < 1130.;
            if !compact {
                ui.strong("Energy Protocol Studio");
            }
            ui.separator();
            for (menu, actions) in MENUS {
                ui.menu_button(*menu, |ui| {
                    for &(action, name) in *actions {
                        if ui
                            .add_enabled(self.enabled(action), Button::new(name))
                            .clicked()
                        {
                            ui.close();
                            self.run(ui.ctx(), action);
                        }
                    }
                });
            }
            ui.separator();
            if self.colors.tab(ui, self.workspace == Workspace::Mms, "MMS") {
                self.workspace = Workspace::Mms;
            }
            let label = if self.goose.view.running && self.workspace != Workspace::Goose {
                "GOOSE  •"
            } else {
                "GOOSE"
            };
            if self
                .colors
                .tab(ui, self.workspace == Workspace::Goose, label)
                && self.workspace != Workspace::Goose
            {
                self.workspace = Workspace::Goose;
                self.goose.refresh_interfaces();
            }
            if self.colors.tab(ui, self.workspace == Workspace::Scl, "SCL") {
                self.workspace = Workspace::Scl;
            }
            let title = if self.reports.active.is_some() {
                "Reports  •"
            } else {
                "Reports"
            };
            if self
                .colors
                .tab(ui, self.workspace == Workspace::Reports, title)
            {
                self.workspace = Workspace::Reports;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(
                    ui,
                    if self.layout.dark {
                        icon::SUN
                    } else {
                        icon::MOON
                    },
                    "Switch theme",
                ) {
                    self.run(ui.ctx(), Theme);
                }
                let hint = if cfg!(target_os = "macos") {
                    "⌘ K"
                } else {
                    "Ctrl K"
                };
                if ui
                    .button(if compact {
                        hint.to_owned()
                    } else {
                        format!("{}   Commands      {hint}", icon::MAGNIFYING_GLASS)
                    })
                    .clicked()
                {
                    self.run(ui.ctx(), Palette);
                }
            });
        });
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let c = self.colors;
            if self.workspace == Workspace::Goose {
                self.goose_toolbar(ui);
            } else if self.workspace == Workspace::Scl {
                self.scl_toolbar(ui);
            } else if self.workspace == Workspace::Reports {
                self.report_toolbar(ui);
            } else {
                ui.label(c.caption("PROFILE"));
                let name = self
                    .profile()
                    .map_or("Select profile", |p| p.name.as_str())
                    .to_string();
                ui.add_enabled_ui(self.snapshot.active.is_none() && !self.busy(), |ui| {
                    ComboBox::from_id_salt("profiles")
                        .width(169.)
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            for p in &self.snapshot.profiles {
                                ui.selectable_value(
                                    &mut self.layout.profile,
                                    p.id.clone(),
                                    &p.name,
                                );
                            }
                        });
                    if icon_button(ui, icon::PLUS, "New profile") {
                        self.run(ui.ctx(), New);
                    }
                    if icon_button(ui, icon::PENCIL_SIMPLE, "Edit profile") {
                        self.run(ui.ctx(), Edit);
                    }
                });
                ui.separator();
                if self.snapshot.active.is_some() {
                    if ui.button(format!("{}  Disconnect", icon::PLUGS)).clicked() {
                        self.run(ui.ctx(), Disconnect);
                    }
                } else if ui
                    .add_enabled(
                        self.enabled(Connect),
                        c.primary(format!("{}  Connect", icon::PLUGS_CONNECTED)),
                    )
                    .clicked()
                {
                    self.run(ui.ctx(), Connect);
                }
                if let Some(p) = self.profile() {
                    ui.monospace(format!("{}:{}", p.host, p.port));
                }
                if self.busy() {
                    ui.spinner();
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let state = if self.server.is_some() { "On" } else { "Off" };
                if ui
                    .add(
                        Button::new(format!("{}  MCP   {state}", icon::BROADCAST))
                            .selected(self.server.is_some()),
                    )
                    .on_hover_text("Allow local MCP clients to use this session")
                    .clicked()
                {
                    self.run(ui.ctx(), Mcp);
                }
                ui.separator();
                if self.enabled(Export) && icon_button(ui, icon::EXPORT, "Export CSV") {
                    self.run(ui.ctx(), Export);
                }
            });
        });
    }

    pub(super) fn status(&mut self, ui: &mut Ui) {
        let c = self.colors;
        ui.horizontal(|ui| {
            if self.workspace == Workspace::Goose {
                self.goose_status(ui);
            } else {
                let (label, color) = if self.snapshot.connected {
                    ("Connected", c.accent)
                } else if self.snapshot.active.is_some() {
                    ("Connecting", c.warn)
                } else {
                    ("Disconnected", c.quiet)
                };
                ui.colored_label(color, format!("{}  {label}", icon::DOT));
                ui.separator();
                ui.weak("IEC 61850   /   MMS");
                ui.separator();
                ui.weak(if self.reports.active.is_some() {
                    "Reports active"
                } else if self.workspace == Workspace::Scl {
                    "SCL   /   Local file only"
                } else {
                    "Inspection"
                });
            }
            if let Some(warning) = &self.reports.warning {
                ui.add(
                    egui::Label::new(RichText::new("Check report cleanup").color(c.error))
                        .truncate(),
                )
                .on_hover_text(warning);
            }
            if let Some(result) = &self.notice {
                let (msg, color) = match result {
                    Ok(msg) => (msg, c.accent),
                    Err(msg) => (msg, c.error),
                };
                if ui
                    .add(
                        egui::Label::new(RichText::new(msg).color(color))
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(msg)
                    .clicked()
                {
                    self.notice = None;
                }
            } else if self.workspace != Workspace::Goose {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.weak(format!("{} watched", self.snapshot.watches.len()));
                    ui.separator();
                    let mode = if self.snapshot.polling {
                        "Polling"
                    } else {
                        "Idle"
                    };
                    ui.colored_label(
                        if self.snapshot.polling {
                            c.accent
                        } else {
                            c.quiet
                        },
                        mode,
                    );
                });
            }
        });
    }

    pub(super) fn modals(&mut self, ctx: &Context) {
        if self.dialogs.report.is_some() {
            self.confirm_report(ctx);
        } else if let Some(mut profile) = self.dialogs.editor.take() {
            let mut close = false;
            let modal = Modal::new(egui::Id::unique("profile editor")).show(ctx, |ui| {
                ui.set_width(385.);
                ui.heading(if profile.id.is_empty() {
                    "New connection profile"
                } else {
                    "Edit connection profile"
                });
                ui.weak("IEC 61850   /   MMS over TCP");
                ui.add_space(8.);
                ui.label("Profile name");
                ui.add(
                    TextEdit::singleline(&mut profile.name)
                        .desired_width(f32::INFINITY)
                        .hint_text("Feeder relay"),
                );
                ui.label("Host or IP address");
                ui.add(
                    TextEdit::singleline(&mut profile.host)
                        .desired_width(f32::INFINITY)
                        .hint_text("127.0.0.1"),
                );
                egui::Grid::new("parameters")
                    .min_col_width(160.)
                    .show(ui, |ui| {
                        ui.label("TCP port");
                        ui.add(DragValue::new(&mut profile.port).range(1..=65535));
                        ui.end_row();
                        for (label, value, max) in [
                            ("Connect timeout", &mut profile.connect_ms, 60_000),
                            ("Request timeout", &mut profile.request_ms, 60_000),
                            ("Poll interval", &mut profile.poll_ms, 3_600_000),
                        ] {
                            ui.label(label);
                            ui.add(
                                DragValue::new(value)
                                    .range(100..=max)
                                    .speed(50.)
                                    .suffix(" ms"),
                            );
                            ui.end_row();
                        }
                    });
                ui.weak(format!("{} saved watch points", profile.points.len()));
                if let Some(Err(message)) = &self.notice {
                    ui.colored_label(self.colors.error, message);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let ready = self.enabled(New)
                        && !profile.name.trim().is_empty()
                        && !profile.host.trim().is_empty();
                    if ui
                        .add_enabled(ready, self.colors.primary("Save profile"))
                        .clicked()
                    {
                        self.send(Command::Save(profile.clone()));
                    }
                    close = ui.button("Cancel").clicked();
                });
            });
            if !close && !modal.should_close() {
                self.dialogs.editor = Some(profile);
            }
        } else if let Some(p) = self.dialogs.delete.take() {
            let mut close = false;
            let modal = Modal::new(egui::Id::unique("delete")).show(ctx, |ui| {
                ui.heading(format!("Delete {}?", p.name));
                ui.label("This removes the profile and its saved watch points.");
                ui.horizontal(|ui| {
                    if ui.button("Delete profile").clicked() {
                        self.send(Command::Delete(p.id.clone()));
                        close = true;
                    }
                    close |= ui.button("Cancel").clicked();
                });
            });
            if !close && !modal.should_close() {
                self.dialogs.delete = Some(p);
            }
        } else if let Some(mut query) = self.dialogs.palette.take() {
            let mut selected = None;
            let modal = Modal::new(egui::Id::unique("commands")).show(ctx, |ui| {
                ui.set_width(430.);
                let filter = ui.add(
                    TextEdit::singleline(&mut query)
                        .hint_text("Find a command…")
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut self.dialogs.focus_palette) {
                    filter.request_focus();
                }
                let enter = ui.input(|i| i.key_pressed(Key::Enter));
                let q = query.to_lowercase();
                egui::ScrollArea::vertical()
                    .max_height(345.)
                    .show(ui, |ui| {
                        for &(action, name) in MENUS.iter().flat_map(|(_, items)| *items) {
                            if name.to_lowercase().contains(&q)
                                && self.enabled(action)
                                && (ui.selectable_label(false, name).clicked() || enter)
                            {
                                selected = Some(action);
                                break;
                            }
                        }
                    });
            });
            if let Some(action) = selected {
                self.run(ctx, action);
            } else if !modal.should_close() {
                self.dialogs.palette = Some(query);
            }
        } else if self.dialogs.about {
            self.dialogs.show_about(ctx, self.colors);
        }
    }
}
