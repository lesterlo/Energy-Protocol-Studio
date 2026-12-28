use super::{Workbench, Workspace};
use egui::{CentralPanel, Frame, Panel, ScrollArea, Ui};
use engine::scl::{AccessPoint, Catalog};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default)]
pub(super) struct View {
    pub pending: Option<Receiver<Result<Catalog, String>>>,
    filename: Option<String>,
    opening: Option<String>,
}

impl Workbench {
    pub(super) fn open_scl(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Substation configuration",
                &["scd", "cid", "icd", "SCD", "CID", "ICD"],
            )
            .pick_file()
        else {
            return;
        };
        self.workspace = Workspace::Scl;
        let (tx, rx) = mpsc::channel();
        self.scl.opening = path.file_name().map(|n| n.to_string_lossy().into_owned());
        self.scl.pending = Some(rx);
        self.notice = None;
        std::thread::spawn(move || {
            let _ = tx.send(Catalog::open(&path));
        });
    }

    pub(super) fn refresh_scl(&mut self) {
        let Some(rx) = &self.scl.pending else { return };
        self.notice = match rx.try_recv() {
            Ok(Ok(catalog)) => {
                self.session.scl().replace(catalog);
                self.scl.filename = self.scl.opening.take();
                Some(Ok("SCL loaded. Select an IED and access point.".into()))
            }
            Ok(Err(e)) => Some(Err(format!("SCL import failed. {e}"))),
            Err(TryRecvError::Disconnected) => Some(Err("SCL reader unavailable".into())),
            Err(TryRecvError::Empty) => return,
        };
        self.scl.pending = None;
    }

    pub(super) fn scl_toolbar(&mut self, ui: &mut Ui) {
        if self.scl.pending.is_some() {
            ui.spinner();
            ui.weak("Reading SCL…");
            return;
        }
        let loaded = self.scl.filename.is_some();
        if ui
            .add(self.colors.primary(if loaded {
                "Replace SCL…"
            } else {
                "Open SCL…"
            }))
            .clicked()
        {
            self.open_scl();
        }
        if loaded && ui.button("Unload").clicked() {
            self.session.scl().unload();
            self.scl = View::default();
            self.notice = None;
        }
        if let Some(name) = &self.scl.filename {
            ui.add(egui::Label::new(name).truncate())
                .on_hover_text(name);
        }
    }

    pub(super) fn scl_panels(&mut self, ui: &mut Ui) {
        let state = self.session.scl().snapshot();
        let c = self.colors;
        if let Some(file) = &state.catalog {
            Panel::left("access points")
                .default_size(252.)
                .size_range(180.0..=ui.available_width() * 0.4)
                .frame(c.panel(12, 9))
                .show(ui, |ui| {
                    ui.label(c.caption("IED   /   ACCESS POINT"));
                    ScrollArea::vertical()
                        .id_salt(("points", state.generation))
                        .show_rows(ui, 26., file.access_points.len(), |ui, range| {
                            for i in range {
                                let ap = &file.access_points[i];
                                if ui
                                    .add(
                                        egui::Button::selectable(
                                            state.selected == Some(i),
                                            format!("{}   /   {}", ap.ied, ap.name),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(format!("{} / {}", ap.ied, ap.name))
                                    .clicked()
                                {
                                    self.notice = self
                                        .session
                                        .scl()
                                        .select(state.generation, i)
                                        .err()
                                        .map(Err);
                                }
                            }
                        });
                });
        }
        CentralPanel::default()
            .frame(Frame::new().fill(c.canvas).inner_margin(16))
            .show(ui, |ui| {
                let Some(file) = &state.catalog else {
                    ui.add_space(ui.available_height() * 0.3);
                    ui.vertical_centered(|ui| {
                        ui.heading("Open a local station file");
                        ui.weak("Inspect datasets and control blocks in an SCD, CID or ICD file.");
                        ui.weak("Import leaves profiles and network connections unchanged.");
                        ui.add_space(10.);
                        let open = c.primary("Open SCL…");
                        if ui.add_enabled(self.scl.pending.is_none(), open).clicked() {
                            self.open_scl();
                        }
                    });
                    return;
                };
                ScrollArea::vertical()
                    .id_salt(("catalog", state.generation, state.selected))
                    .show(ui, |ui| {
                        if !file.diagnostics.is_empty() {
                            egui::CollapsingHeader::new(format!(
                                "{} configuration warnings",
                                file.diagnostics.len()
                            ))
                            .default_open(state.selected.is_none())
                            .show(ui, |ui| {
                                ScrollArea::vertical()
                                    .max_height(150.)
                                    .id_salt("warnings")
                                    .show_rows(ui, 22., file.diagnostics.len(), |ui, range| {
                                        for warning in &file.diagnostics[range] {
                                            let label = egui::RichText::new(warning).color(c.warn);
                                            ui.add(egui::Label::new(label).truncate())
                                                .on_hover_text(warning);
                                        }
                                    });
                            });
                        }
                        if let Some(ap) = state.access_point() {
                            self.catalog_details(ui, ap);
                        } else {
                            ui.heading("Select an IED and access point");
                            ui.weak("Replacing this file clears the selection.");
                        }
                    });
            });
    }

    fn catalog_details(&self, ui: &mut Ui, ap: &AccessPoint) {
        let c = self.colors;
        ui.heading(format!("{}   /   {}", ap.ied, ap.name));
        ui.label(c.caption("LOGICAL DEVICES"));
        let names = page(ui, "devices", &ap.devices);
        ui.monospace(names.join("    •    "));
        ui.separator();
        ui.label(c.caption("DATASETS    /    DOCUMENT ORDER"));
        for (i, ds) in page(ui, "datasets", &ap.datasets).iter().enumerate() {
            egui::CollapsingHeader::new(format!(
                "{}     •     {} members",
                ds.reference,
                ds.members.len()
            ))
            .id_salt(("dataset", i))
            .default_open(i == 0)
            .show(ui, |ui| {
                ScrollArea::vertical().max_height(230.).show_rows(
                    ui,
                    22.,
                    ds.members.len(),
                    |ui, range| {
                        for index in range {
                            let m = &ds.members[index];
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!("[{index}]   {}", m.label))
                                        .monospace()
                                        .color(if m.resolved { c.blue } else { c.warn }),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&m.label);
                        }
                    },
                );
            });
        }
        ui.separator();
        ui.label(c.caption("GOOSE CONTROLS"));
        for g in page(ui, "control blocks", &ap.goose) {
            ui.monospace(format!("{}   →   {}", g.reference, g.dataset));
            ui.weak(format!(
                "GoID {}    /    confRev {}",
                g.go_id,
                number(g.conf_rev)
            ));
            if let Some(t) = &g.transport {
                let mac = t
                    .mac
                    .map(|a| a.map(|b| format!("{b:02X}")).join(":"))
                    .unwrap_or_else(|| "—".into());
                let app = t
                    .app_id
                    .map(|n| format!("0x{n:04X}"))
                    .unwrap_or_else(|| "—".into());
                ui.weak(format!(
                    "APPID {app}    /    VLAN {}    /    Priority {}    /    {mac}",
                    number(t.vlan),
                    number(t.priority)
                ));
            }
        }
        ui.separator();
        ui.label(c.caption("REPORT BLOCKS    /    OFFLINE HINTS"));
        if ap.reports.is_empty() {
            ui.weak("No report blocks declared.");
        }
        for r in page(ui, "report blocks", &ap.reports) {
            ui.monospace(format!("{}   →   {}", r.reference, r.dataset));
            ui.weak(format!(
                "RptID {}    /    confRev {}    /    {} instance(s)",
                r.rpt_id,
                number(r.conf_rev),
                if r.indexed { r.max } else { 1 }
            ));
        }
    }
}

fn number(n: Option<impl ToString>) -> String {
    n.map_or_else(|| "—".into(), |v| v.to_string())
}

fn page<'a, T>(ui: &mut Ui, name: &str, items: &'a [T]) -> &'a [T] {
    const COUNT: usize = 50;
    if items.len() <= COUNT {
        return items;
    }
    let id = ui.make_persistent_id(name);
    let last = (items.len() - 1) / COUNT;
    let mut index = ui
        .data(|d| d.get_temp::<usize>(id).unwrap_or_default())
        .min(last);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(index > 0, egui::Button::new("Previous"))
            .clicked()
        {
            index -= 1;
        }
        ui.weak(format!("{} / {}", index + 1, last + 1));
        if ui
            .add_enabled(index < last, egui::Button::new("Next"))
            .clicked()
        {
            index += 1;
        }
    });
    ui.data_mut(|d| d.insert_temp(id, index));
    &items[index * COUNT..items.len().min((index + 1) * COUNT)]
}
